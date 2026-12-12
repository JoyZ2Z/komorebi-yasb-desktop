#![deny(clippy::unwrap_used, clippy::expect_used)]

use crossbeam_channel::Receiver;
use crossbeam_channel::Sender;
use crossbeam_utils::atomic::AtomicConsume;
use parking_lot::Mutex;
use regex::Regex;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU8;

use crate::REGEX_IDENTIFIERS;
use crate::TRANSPARENCY_BLACKLIST;
use crate::Window;
use crate::WindowManager;
use crate::WindowsApi;
use crate::core::config_generation::MatchingRule;
use crate::should_act;
use crate::workspace::Workspace;

pub static TRANSPARENCY_ENABLED: AtomicBool = AtomicBool::new(false);
pub static TRANSPARENCY_ALPHA: AtomicU8 = AtomicU8::new(200);

// Tracks styles installed by Komorebi until they have actually been removed.
static OWNED_LAYERS: LazyLock<Mutex<HashMap<isize, Arc<()>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub struct Notification;

static CHANNEL: OnceLock<(Sender<Notification>, Receiver<Notification>)> = OnceLock::new();

pub fn known_hwnds() -> Vec<isize> {
    OWNED_LAYERS.lock().keys().copied().collect()
}

pub fn owns_layer(hwnd: isize) -> bool {
    OWNED_LAYERS.lock().contains_key(&hwnd)
}

pub fn begin(window: Window, opaque: bool) -> color_eyre::Result<Option<Arc<()>>> {
    let mut layers = OWNED_LAYERS.lock();
    if !layers.contains_key(&window.hwnd)
        && (opaque
            || window
                .ex_style()?
                .contains(crate::styles::ExtendedWindowStyle::LAYERED))
    {
        return Ok(None);
    }
    let revision = Arc::new(());
    layers.insert(window.hwnd, Arc::clone(&revision));
    Ok(Some(revision))
}

pub fn apply(
    hwnd: isize,
    revision: &Arc<()>,
    finishing: bool,
    update: impl FnOnce() -> color_eyre::Result<()>,
) -> color_eyre::Result<()> {
    let mut layers = OWNED_LAYERS.lock();
    if layers
        .get(&hwnd)
        .is_some_and(|current| Arc::ptr_eq(current, revision))
    {
        update()?;
        if finishing {
            layers.remove(&hwnd);
        }
    }
    Ok(())
}

pub fn release(hwnd: isize) {
    let mut layers = OWNED_LAYERS.lock();
    let Some(revision) = layers.get_mut(&hwnd) else {
        return;
    };
    // Invalidate queued frames before touching the real window, even if the
    // window is restored and gets a new transition before those frames run.
    *revision = Arc::new(());
    let window = Window::from(hwnd);
    if window.is_window()
        && let Err(error) = window.clear_layered_style()
    {
        tracing::warn!("could not release transparency for {hwnd}: {error}");
        return;
    }
    layers.remove(&hwnd);
}

fn is_blacklisted(
    window: Window,
    rules: &[MatchingRule],
    identifiers: &HashMap<String, Regex>,
) -> bool {
    if rules.is_empty() {
        return false;
    }
    let (Ok(title), Ok(exe), Ok(class), Ok(path)) =
        (window.title(), window.exe(), window.class(), window.path())
    else {
        return false;
    };
    should_act(&title, &exe, &class, &path, rules, identifiers).is_some()
}

fn preview_targets(
    workspace: &Workspace,
    incoming: impl IntoIterator<Item = isize>,
) -> Vec<Window> {
    if !workspace.tile
        || workspace.monocle_container.is_some()
        || workspace.maximized_window.is_some()
    {
        return Vec::new();
    }
    let Some(focused) = workspace
        .focused_container()
        .and_then(|container| container.focused_window())
    else {
        return Vec::new();
    };
    incoming
        .into_iter()
        .filter(|&hwnd| hwnd != focused.hwnd)
        .filter_map(|hwnd| {
            let front = workspace.container_for_window(hwnd)?.focused_window()?;
            (front.hwnd == hwnd).then_some(*front)
        })
        .collect()
}

pub(crate) fn prepare_workspace_preview(
    workspace: &Workspace,
    incoming: impl IntoIterator<Item = isize>,
) -> Vec<isize> {
    if !TRANSPARENCY_ENABLED.load_consume() {
        return Vec::new();
    }

    let blacklist = TRANSPARENCY_BLACKLIST.lock();
    let identifiers = REGEX_IDENTIFIERS.lock();
    let mut prepared = Vec::new();
    for window in preview_targets(workspace, incoming) {
        if is_blacklisted(window, &blacklist, &identifiers) {
            continue;
        }
        match window.transparent_for_workspace_preview() {
            Ok(true) => prepared.push(window.hwnd),
            Ok(false) => {}
            Err(error) => tracing::debug!(
                "could not prepare transparency for {}: {error}",
                window.hwnd
            ),
        }
    }
    prepared
}

pub fn channel() -> &'static (Sender<Notification>, Receiver<Notification>) {
    CHANNEL.get_or_init(|| crossbeam_channel::bounded(1))
}

fn event_tx() -> Sender<Notification> {
    channel().0.clone()
}

fn event_rx() -> Receiver<Notification> {
    channel().1.clone()
}

pub fn send_notification() {
    // The worker reads the latest focus when it wakes, so one queued refresh is enough.
    let _ = event_tx().try_send(Notification);
}

pub fn listen_for_notifications(wm: Arc<Mutex<WindowManager>>) {
    std::thread::spawn(move || {
        loop {
            match handle_notifications(wm.clone()) {
                Ok(()) => {
                    tracing::warn!("restarting finished thread");
                }
                Err(error) => {
                    tracing::warn!("restarting failed thread: {}", error);
                }
            }
        }
    });
}

pub fn handle_notifications(wm: Arc<Mutex<WindowManager>>) -> color_eyre::Result<()> {
    tracing::info!("listening");

    let receiver = event_rx();
    send_notification();

    'receiver: for _ in receiver {
        // Serialize changes to window ownership with the event and command paths.
        let state = wm.lock();
        if !TRANSPARENCY_ENABLED.load_consume() {
            for hwnd in known_hwnds() {
                release(hwnd);
            }

            continue 'receiver;
        }

        let focused_monitor_idx = state.focused_monitor_idx();
        let foreground_hwnd = WindowsApi::foreground_window().unwrap_or_default();

        'monitors: for (monitor_idx, m) in state.monitors.elements().iter().enumerate() {
            let focused_workspace_idx = m.focused_workspace_idx();

            'workspaces: for (workspace_idx, ws) in m.workspaces().iter().enumerate() {
                // Only operate on the focused workspace of each monitor
                // Workspaces with tiling disabled don't have transparent windows
                if !ws.tile || workspace_idx != focused_workspace_idx {
                    for window in ws.visible_windows().iter().flatten() {
                        // A vertical gesture owns the incoming preview until it settles.
                        if state
                            .workspace_pan
                            .as_ref()
                            .is_some_and(|pan| pan.preserves_preview_transparency(window.hwnd))
                        {
                            continue;
                        }
                        if let Err(error) = window.opaque() {
                            let hwnd = window.hwnd;
                            tracing::error!("failed to make window {hwnd} opaque: {error}")
                        }
                    }

                    continue 'workspaces;
                }

                // Monocle container is never transparent
                if let Some(monocle) = &ws.monocle_container {
                    if let Some(window) = monocle.focused_window() {
                        if monitor_idx == focused_monitor_idx {
                            if let Err(error) = window.opaque() {
                                let hwnd = window.hwnd;
                                tracing::error!(
                                    "failed to make monocle window {hwnd} opaque: {error}"
                                )
                            }
                        } else if let Err(error) = window.transparent() {
                            let hwnd = window.hwnd;
                            tracing::error!(
                                "failed to make monocle window {hwnd} transparent: {error}"
                            )
                        }
                    }

                    continue 'monitors;
                }

                let is_maximized = WindowsApi::is_zoomed(foreground_hwnd);

                if is_maximized {
                    if let Err(error) = Window::from(foreground_hwnd).opaque() {
                        let hwnd = foreground_hwnd;
                        tracing::error!("failed to make maximized window {hwnd} opaque: {error}")
                    }

                    continue 'monitors;
                }

                let transparency_blacklist = TRANSPARENCY_BLACKLIST.lock();
                let regex_identifiers = REGEX_IDENTIFIERS.lock();

                let opaque = if monitor_idx == focused_monitor_idx {
                    let cached = ws
                        .focused_container()
                        .and_then(|container| container.focused_window())
                        .map(|window| window.hwnd);
                    select_tiled_focus(foreground_hwnd, cached, |hwnd| {
                        ws.is_scrolling() && ws.container_idx_for_window(hwnd).is_some()
                    })
                } else {
                    None
                };

                for container in ws.containers() {
                    for (idx, window) in container.windows().iter().enumerate() {
                        let hwnd = window.hwnd;
                        if Some(hwnd) == opaque {
                            if let Err(error) = window.opaque() {
                                tracing::error!(
                                    "failed to make focused window {hwnd} opaque: {error}"
                                );
                            }
                            continue;
                        }
                        if idx != container.focused_window_idx() {
                            continue;
                        }

                        if is_blacklisted(*window, &transparency_blacklist, &regex_identifiers) {
                            release(hwnd);
                        } else if let Err(error) = window.transparent() {
                            tracing::error!(
                                "failed to make unfocused window {hwnd} transparent: {error}"
                            );
                        }
                    }
                }
            }
        }
    }

    Ok(())
}

// A Scrolling preview can advance the layout selection while the native foreground
// remains on the previous column. Clicking that same foreground need not emit a WinEvent.
fn select_tiled_focus(
    foreground: isize,
    cached: Option<isize>,
    is_scrolling_member: impl FnOnce(isize) -> bool,
) -> Option<isize> {
    if foreground != 0 && is_scrolling_member(foreground) {
        Some(foreground)
    } else {
        cached
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn releasing_a_window_clears_its_layer_and_rejects_queued_animation_frames()
    -> color_eyre::Result<()> {
        use crate::styles::ExtendedWindowStyle;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_POPUP,
        };
        use windows::core::w;

        // No WS_VISIBLE: verify the real style without showing a window or taking focus.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                0,
                0,
                100,
                100,
                None,
                None,
                None,
                None,
            )?
        };
        let result = (|| -> color_eyre::Result<()> {
            let window = Window::from(hwnd);
            let revision = begin(window, false)?
                .ok_or_else(|| color_eyre::eyre::eyre!("expected an owned layer"))?;
            apply(window.hwnd, &revision, false, || {
                let style = window.ex_style()? | ExtendedWindowStyle::LAYERED;
                window.update_ex_style(&style)?;
                WindowsApi::set_transparent(window.hwnd, 235)
            })?;
            assert_eq!(WindowsApi::get_transparent(window.hwnd)?, 235);

            release(window.hwnd);
            assert!(!window.ex_style()?.contains(ExtendedWindowStyle::LAYERED));
            assert!(!owns_layer(window.hwnd));

            let _ = begin(window, false)?;
            apply(window.hwnd, &revision, false, || {
                panic!("a retired animation must not run")
            })?;
            release(window.hwnd);
            // Repeated previews must reacquire the layer and cancel cleanly every time.
            for _ in 0..8 {
                assert!(window.transparent_for_workspace_preview()?);
                assert_eq!(
                    WindowsApi::get_transparent(window.hwnd)?,
                    TRANSPARENCY_ALPHA.load_consume()
                );
                release(window.hwnd);
                assert!(!window.ex_style()?.contains(ExtendedWindowStyle::LAYERED));
                assert!(!owns_layer(window.hwnd));
            }
            Ok(())
        })();
        // The test creates and destroys this HWND on the same thread.
        unsafe { DestroyWindow(hwnd)? };
        result
    }

    #[test]
    fn workspace_preview_only_dims_incoming_unfocused_tiles() {
        let mut workspace = Workspace::default();
        let mut inactive = crate::container::Container::default();
        // Build the stack without producing HWND operations for synthetic handles.
        inactive
            .windows_mut()
            .extend([Window::from(-11), Window::from(-12)]);
        inactive.focus_window(1);
        workspace.insert_container_at_idx(0, inactive);
        workspace.new_container_for_window(Window::from(-13));
        workspace.new_container_for_window(Window::from(-14));
        workspace
            .floating_windows_mut()
            .push_back(Window::from(-15));
        workspace
            .focus_container_by_window(-13)
            .expect("fixture contains -13");

        let incoming = [-11, -12, -13, -15];
        assert_eq!(
            preview_targets(&workspace, incoming),
            vec![Window::from(-12)]
        );
        workspace.tile = false;
        assert!(preview_targets(&workspace, incoming).is_empty());
    }

    #[test]
    fn scrolling_keeps_the_real_foreground_opaque_when_the_preview_focus_differs() {
        let a = 10;
        let b = 20;
        let is_tiled = |hwnd| [a, b].contains(&hwnd);
        assert_eq!(select_tiled_focus(a, Some(b), is_tiled), Some(a));
        assert_eq!(select_tiled_focus(b, Some(a), is_tiled), Some(b));
        assert_eq!(select_tiled_focus(30, Some(b), is_tiled), Some(b));
        assert_eq!(select_tiled_focus(0, Some(b), is_tiled), Some(b));
    }
}
