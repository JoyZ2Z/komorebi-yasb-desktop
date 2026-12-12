use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use color_eyre::eyre;
use color_eyre::eyre::OptionExt;
use crossbeam_utils::atomic::AtomicConsume;
use parking_lot::Mutex;

use crate::core::Rect;
use crate::core::WindowContainerBehaviour;

use crate::CURRENT_VIRTUAL_DESKTOP;
use crate::DefaultLayout;
use crate::FLOATING_APPLICATIONS;
use crate::HIDDEN_HWNDS;
use crate::Layout;
use crate::Notification;
use crate::NotificationEvent;
use crate::REGEX_IDENTIFIERS;
use crate::TRAY_AND_MULTI_WINDOW_IDENTIFIERS;
use crate::VirtualDesktopNotification;
use crate::Window;
use crate::border_manager;
use crate::current_virtual_desktop;
use crate::notify_subscribers;
use crate::splash;
use crate::splash::mdm_enrollment;
use crate::stackbar_manager;
use crate::state::State;
use crate::transparency_manager;
use crate::window::should_act;
use crate::window::{InitialPlacement, RuleDebug};
use crate::window_manager::WindowManager;
use crate::window_manager_event::WindowManagerEvent;
use crate::windows_api::WindowsApi;
use crate::winevent::WinEvent;
use crate::workspace::Workspace;
use crate::workspace::WorkspaceLayer;

// A foreground event can arrive before Show, after Hide, or while rules move
// a window. Only an explicit switcher selection may revive a minimized owner.
fn owns_event_target(workspace: &Workspace, hwnd: isize, shell_selection: bool) -> bool {
    workspace.contains_window(hwnd)
        || (shell_selection && workspace.minimized_origins.contains_key(&hwnd))
}

fn should_skip_focus_change(foreground_hwnd: Option<isize>, window_hwnd: isize) -> bool {
    matches!(foreground_hwnd, Some(hwnd) if hwnd != window_hwnd)
}

fn can_activate_inactive_workspace(
    foreground_hwnd: Option<isize>,
    window_hwnd: isize,
    sliding_out: bool,
) -> bool {
    !sliding_out && foreground_hwnd == Some(window_hwnd)
}

fn should_begin_native_switcher(
    foreground: Option<isize>,
    shell_surface: isize,
    alt_down: bool,
) -> bool {
    alt_down && foreground == Some(shell_surface)
}

fn confirmed_switch_selection(
    foreground: Option<isize>,
    hwnd: isize,
    alt_down: bool,
    native_switcher: bool,
    inactive_owner: bool,
    passive_transition: bool,
) -> bool {
    // A click in the native switcher can commit before the user releases Alt.
    // The switcher has yielded the real foreground in that case.
    foreground == Some(hwnd)
        && (native_switcher || (!alt_down && inactive_owner && !passive_transition))
}

fn reveal_current_scrolling_selection(
    workspace: &Workspace,
    hwnd: isize,
    foreground: Option<isize>,
) -> bool {
    foreground == Some(hwnd)
        && workspace.is_scrolling()
        && workspace.tile
        && workspace.monocle_container.is_none()
        && workspace.maximized_window.is_none()
        && workspace.container_idx_for_window(hwnd).is_some()
}

/// Rescue a foreground window already managed by the current Scrolling workspace.
fn offscreen_scrolling_focus_event(
    event: WindowManagerEvent,
    workspace: &Workspace,
    foreground: Option<isize>,
) -> Option<WindowManagerEvent> {
    let (winevent, window) = match event {
        WindowManagerEvent::FocusChange(
            winevent @ (WinEvent::SystemForeground | WinEvent::ObjectFocus),
            window,
        )
        | WindowManagerEvent::Show(winevent, window)
        | WindowManagerEvent::Uncloak(winevent, window) => (winevent, window),
        _ => return None,
    };

    if !reveal_current_scrolling_selection(workspace, window.hwnd, foreground) {
        return None;
    }

    let front = workspace
        .container_for_window(window.hwnd)?
        .focused_window()?;
    workspace
        .scrolling_lefts()
        .iter()
        .any(|&(hwnd, _, on_screen)| hwnd == front.hwnd && !on_screen)
        .then_some(WindowManagerEvent::FocusChange(winevent, window))
}

fn should_retry_scrolling_foreground(
    event: WindowManagerEvent,
    workspace: &Workspace,
    foreground: Option<isize>,
) -> bool {
    matches!(
        event,
        WindowManagerEvent::FocusChange(WinEvent::SystemForeground, _)
    ) && foreground != Some(event.hwnd())
        && offscreen_scrolling_focus_event(event, workspace, Some(event.hwnd())).is_some()
}

struct ScrollingForegroundRetry {
    event: WindowManagerEvent,
    workspace: (usize, usize),
    timer: crossbeam_channel::Receiver<Instant>,
}

/// After a managed window is destroyed, Windows may promote no successor, leaving
/// the foreground null with no FocusChange to reconcile from. The selection then
/// never regains focus: every border renders unfocused and keystrokes fall through
/// to nothing until the user refocuses by hand. Refocus only in that case, otherwise
/// foreground successor is left to FocusChange so we don't fight the OS or desync
/// focus.
fn should_refocus_after_destroy(foreground_hwnd: Option<isize>) -> bool {
    matches!(foreground_hwnd, None | Some(0))
}

#[cfg(test)]
mod focus_change_tests {
    use super::{can_activate_inactive_workspace, should_skip_focus_change};

    #[test]
    fn a_background_uncloak_cannot_reverse_a_workspace_switch() {
        assert!(!can_activate_inactive_workspace(Some(2), 1, false));
        assert!(!can_activate_inactive_workspace(Some(1), 1, true));
        assert!(!can_activate_inactive_workspace(None, 1, false));
        assert!(can_activate_inactive_workspace(Some(1), 1, false));
    }

    #[test]
    fn skips_focus_change_from_background_window() {
        assert!(should_skip_focus_change(Some(1), 2));
    }

    #[test]
    fn allows_focus_change_for_foreground_window() {
        assert!(!should_skip_focus_change(Some(1), 1));
    }

    #[test]
    fn allows_focus_change_when_foreground_unknown() {
        assert!(!should_skip_focus_change(None, 1));
    }
}

#[cfg(test)]
mod destroy_focus_tests {
    use super::should_refocus_after_destroy;

    #[test]
    fn refocuses_when_foreground_is_null() {
        assert!(should_refocus_after_destroy(Some(0)));
    }

    #[test]
    fn refocuses_when_foreground_is_unavailable() {
        assert!(should_refocus_after_destroy(None));
    }

    #[test]
    fn defers_when_a_successor_took_the_foreground() {
        assert!(!should_refocus_after_destroy(Some(12345)));
    }
}

#[tracing::instrument]
pub fn listen_for_events(wm: Arc<Mutex<WindowManager>>) {
    crate::workspace_pan::register(&wm);
    let receiver = wm.lock().incoming_events.clone();

    std::thread::spawn(|| {
        loop {
            if let Ok((mdm, server)) = mdm_enrollment() {
                #[allow(clippy::collapsible_if)]
                if mdm && splash::should().map(|f| f.into()).unwrap_or(true) {
                    let mut args = vec!["splash".to_string()];
                    if let Some(server) = server {
                        if !server.trim().is_empty() {
                            args.push(server);
                        }
                    }

                    let _ = Command::new("komorebic").args(&args).spawn();
                }
            }

            std::thread::sleep(std::time::Duration::from_secs(14400));
        }
    });

    std::thread::spawn(move || {
        tracing::info!("listening");
        let mut pending: Option<ScrollingForegroundRetry> = None;
        loop {
            let timer = pending
                .as_ref()
                .map_or_else(crossbeam_channel::never, |retry| retry.timer.clone());
            let (event, retry_workspace) = crossbeam_channel::select_biased! {
                recv(timer) -> _ => {
                    let Some(retry) = pending.take() else { continue };
                    (retry.event, Some(retry.workspace))
                }
                recv(receiver) -> event => {
                    let Ok(event) = event else { break };
                    (event, None)
                }
            };

            let mut guard = wm.lock();
            let workspace_key = guard
                .focused_workspace_idx()
                .ok()
                .map(|workspace| (guard.focused_monitor_idx(), workspace));
            if let Some(expected_workspace) = retry_workspace {
                if workspace_key != Some(expected_workspace)
                    || guard.switcher_active
                    || WindowsApi::alt_is_down()
                    || !guard.focused_workspace().is_ok_and(|workspace| {
                        offscreen_scrolling_focus_event(
                            event,
                            workspace,
                            WindowsApi::foreground_window().ok(),
                        )
                        .is_some()
                    })
                {
                    continue;
                }
            } else if matches!(
                event,
                WindowManagerEvent::FocusChange(WinEvent::SystemForeground, _)
            ) {
                // Some activations notify the hook before GetForegroundWindow changes.
                // Keep only the most recent pending activation and check it once.
                pending = workspace_key
                    .filter(|_| {
                        !guard.is_paused && !guard.switcher_active && !WindowsApi::alt_is_down()
                    })
                    .filter(|_| {
                        guard.focused_workspace().is_ok_and(|workspace| {
                            should_retry_scrolling_foreground(
                                event,
                                workspace,
                                WindowsApi::foreground_window().ok(),
                            )
                        })
                    })
                    .map(|workspace| ScrollingForegroundRetry {
                        event,
                        workspace,
                        timer: crossbeam_channel::after(Duration::from_millis(32)),
                    });
            }

            if let Err(error) = guard.process_event(event) {
                if cfg!(debug_assertions) {
                    tracing::error!("{:?}", error)
                } else {
                    tracing::error!(winevent = ?event.winevent(), hwnd = event.hwnd(), "{}", error)
                }
            }
        }
    });
}

impl WindowManager {
    fn forget_minimized_window(&mut self, hwnd: isize) {
        for monitor in self.monitors_mut() {
            for workspace in monitor.workspaces_mut() {
                workspace.scrolling_minimized.forget(hwnd);
                workspace.minimized_origins.remove(&hwnd);
            }
        }
    }

    fn minimized_window_origin(&self, hwnd: isize) -> Option<(usize, usize)> {
        self.monitors()
            .iter()
            .enumerate()
            .find_map(|(monitor_idx, monitor)| {
                monitor
                    .workspaces()
                    .iter()
                    .position(|workspace| workspace.minimized_origins.contains_key(&hwnd))
                    .map(|workspace_idx| (monitor_idx, workspace_idx))
            })
    }

    #[allow(clippy::too_many_lines, clippy::cognitive_complexity)]
    #[tracing::instrument(skip(self, event), fields(event = event.title(), winevent = event.winevent(), hwnd = event.hwnd()))]
    pub fn process_event(&mut self, mut event: WindowManagerEvent) -> eyre::Result<()> {
        if matches!(
            event,
            WindowManagerEvent::Destroy(_, _) | WindowManagerEvent::Unmanage(_)
        ) {
            crate::animation::native_dispatcher::NativeDispatcher::supersede_move(event.hwnd());
            crate::windows_api::chromium::forget(event.hwnd());
            self.forget_minimized_window(event.hwnd());
        }
        if self.is_paused {
            tracing::trace!("ignoring while paused");
            return Ok(());
        }

        if matches!(
            event,
            WindowManagerEvent::FocusChange(WinEvent::SystemSwitchStart, _)
        ) {
            self.cancel_workspace_pan()?;
            self.switcher_active = true;
            return Ok(());
        }
        let legacy_switcher_selection = matches!(
            event,
            WindowManagerEvent::FocusChange(WinEvent::SystemSwitchEnd, _)
        );
        let native_foreground = matches!(
            event,
            WindowManagerEvent::FocusChange(WinEvent::SystemForeground, _)
        );
        let hwnd = event.hwnd();
        let alt_down = native_foreground && WindowsApi::alt_is_down();
        if native_foreground && (alt_down || self.switcher_active) {
            let window = event.window();
            let switcher_surface = window.class().is_ok_and(|class| {
                matches!(
                    class.as_str(),
                    "ForegroundStaging" | "XamlExplorerHostIslandWindow"
                )
            }) && window
                .exe()
                .is_ok_and(|exe| exe.eq_ignore_ascii_case("explorer.exe"));
            if switcher_surface {
                // The Windows 11 switcher can emit only foreground events for its
                // Explorer surfaces, without SYSTEM_SWITCHSTART or SYSTEM_SWITCHEND.
                // A delayed Explorer event must not reopen a completed selection.
                if should_begin_native_switcher(
                    WindowsApi::foreground_window().ok(),
                    hwnd,
                    alt_down,
                ) {
                    self.cancel_workspace_pan()?;
                    self.switcher_active = true;
                }
                return Ok(());
            }
        }
        let known_owner = self.known_hwnds.get(&hwnd).copied();
        if known_owner.is_some() && !self.pan_active && native_foreground {
            crate::windows_api::chromium::observe(hwnd);
        }
        let inactive_owner = known_owner.is_some_and(|(monitor, workspace)| {
            self.monitors()
                .get(monitor)
                .is_some_and(|m| m.focused_workspace_idx() != workspace)
        });
        let switcher_selected = legacy_switcher_selection
            || (native_foreground
                && (self.switcher_active || inactive_owner)
                && confirmed_switch_selection(
                    WindowsApi::foreground_window().ok(),
                    hwnd,
                    alt_down,
                    self.switcher_active,
                    inactive_owner,
                    crate::animation::transition::is_exiting(hwnd)
                        || crate::animation::transition::is_passive_departure(hwnd),
                ));
        if switcher_selected {
            self.switcher_active = false;
        }

        let mut scroll_current_workspace = false;
        let switcher_target = if switcher_selected {
            let hwnd = event.hwnd();
            if !WindowsApi::is_window(hwnd) {
                return Ok(());
            }
            if self
                .known_hwnds
                .get(&hwnd)
                .is_some_and(|&(monitor, workspace)| {
                    monitor == self.focused_monitor_idx()
                        && self.focused_workspace_idx().ok() == Some(workspace)
                })
                && !event.window().is_miminized()
                && event.window().is_cloaked().is_ok_and(|cloaked| !cloaked)
            {
                // The foreground event itself can be the only confirmation of Alt+Tab.
                // Let the normal Scrolling focus path reveal a tile on this workspace.
                let foreground = WindowsApi::foreground_window().ok();
                scroll_current_workspace = self.focused_workspace().is_ok_and(|workspace| {
                    reveal_current_scrolling_selection(workspace, hwnd, foreground)
                });
                if !scroll_current_workspace {
                    return Ok(());
                }
                None
            } else {
                known_owner.or_else(|| self.minimized_window_origin(hwnd))
            }
        } else {
            None
        };
        if switcher_selected && switcher_target.is_none() && !scroll_current_workspace {
            return Ok(());
        }

        // Windows may send the restore notification before committing the selection.
        // Do not let Show attach that window to the workspace the switcher opened on.
        if self.switcher_active
            && matches!(
                event,
                WindowManagerEvent::Show(..) | WindowManagerEvent::Uncloak(..)
            )
            && self.minimized_window_origin(event.hwnd()).is_some()
        {
            return Ok(());
        }

        if !switcher_selected
            && !self.switcher_active
            && matches!(
                event,
                WindowManagerEvent::FocusChange(..)
                    | WindowManagerEvent::Show(..)
                    | WindowManagerEvent::Uncloak(..)
            )
            && let Some(focus_event) = self.focused_workspace().ok().and_then(|workspace| {
                offscreen_scrolling_focus_event(
                    event,
                    workspace,
                    WindowsApi::foreground_window().ok(),
                )
            })
            && !WindowsApi::alt_is_down()
            && !event.window().is_miminized()
            && !crate::animation::transition::is_passive_departure(hwnd)
            && !crate::animation::transition::is_exiting(hwnd)
        {
            // An already managed tile can be parked or cloaked. Use its workspace
            // membership instead of checking whether it qualifies as a new window.
            event = focus_event;
            scroll_current_workspace = true;
        }

        let mut rule_debug = RuleDebug::default();

        let should_manage = switcher_selected
            || scroll_current_workspace
            || event.window().should_manage(Some(event), &mut rule_debug)?;

        if should_manage && !switcher_selected && self.workspace_pan_event(event)? {
            return Ok(());
        }

        // All event handlers below this point should only be processed if the event is
        // related to a window that should be managed by the WindowManager.
        if !should_manage {
            let mut transparency_override = false;

            if transparency_manager::TRANSPARENCY_ENABLED.load_consume() {
                for m in self.monitors() {
                    for w in m.workspaces() {
                        let event_hwnd = event.window().hwnd;

                        let visible_hwnds = w
                            .visible_windows()
                            .iter()
                            .flatten()
                            .map(|w| w.hwnd)
                            .collect::<Vec<_>>();

                        let contains_managed_window = w.contains_managed_window(event_hwnd);

                        // this is for an old stackbar clicking fix
                        if contains_managed_window && !visible_hwnds.contains(&event_hwnd) {
                            transparency_override = true;
                        }

                        // but we always want to handle a minimize event when transparency overrides
                        // are applied
                        if !transparency_override
                            && contains_managed_window
                            && matches!(event, WindowManagerEvent::Minimize(_, _))
                        {
                            transparency_override = true;
                        }
                    }
                }
            }

            if !transparency_override {
                if rule_debug.matches_ignore_identifier.is_some() {
                    border_manager::send_notification(Option::from(event.hwnd()));
                }

                return Ok(());
            }
        }

        let mut last_known_virtual_desktop_id = CURRENT_VIRTUAL_DESKTOP.lock();

        if let Some(virtual_desktop_id) = &self.virtual_desktop_id {
            let latest_virtual_desktop_id = current_virtual_desktop();
            if let Some(id) = latest_virtual_desktop_id {
                // if we are on the vd associated with komorebi
                let should_retile = id == *virtual_desktop_id
                    // and we came from a vd not associated with komorebi
                    && (*last_known_virtual_desktop_id).clone().unwrap_or_default() != id;

                *last_known_virtual_desktop_id = Some(id.clone());
                if id != *virtual_desktop_id {
                    tracing::info!(
                        "ignoring events and commands while not on virtual desktop {:?}",
                        virtual_desktop_id
                    );

                    // TODO: when returning from another VD to the VD associated with komorebi
                    // if borders are enabled, they will not be drawn again until the user interacts
                    // with the workspace or forces a retile
                    border_manager::destroy_all_borders()?;

                    // to be consumed by integrating gui applications like bars to know
                    // when to hide visual components which don't make sense when not on
                    // komorebi's associated virtual desktop
                    tracing::debug!(
                        "notifying subscribers that we have left komorebi's associated virtual desktop"
                    );
                    notify_subscribers(
                        Notification {
                            event: NotificationEvent::VirtualDesktop(
                                VirtualDesktopNotification::LeftAssociatedVirtualDesktop,
                            ),
                            state: self.as_ref().into(),
                        },
                        true,
                    )?;

                    return Ok(());
                }

                if should_retile {
                    self.retile_all(true)?;

                    // to be consumed by integrating gui applications like bars to know
                    // when to show visual components associated with komorebi's virtual
                    // desktop
                    tracing::debug!(
                        "notifying subscribers that we are back on komorebi's associated virtual desktop"
                    );
                    notify_subscribers(
                        Notification {
                            event: NotificationEvent::VirtualDesktop(
                                VirtualDesktopNotification::EnteredAssociatedVirtualDesktop,
                            ),
                            state: self.as_ref().into(),
                        },
                        true,
                    )?;
                }
            }
        }

        #[allow(clippy::useless_asref)]
        // We don't have From implemented for &mut WindowManager
        let initial_state = State::from(self.as_ref());
        let mut reconciled_focus = false;

        if let Some(target) = switcher_target {
            self.cancel_workspace_pan()?;
            self.perform_reconciliation(event.window(), target, true)?;
            self.forget_minimized_window(event.hwnd());
            reconciled_focus = true;
        }

        if !reconciled_focus
            && matches!(
                event,
                WindowManagerEvent::Show(_, _)
                    | WindowManagerEvent::Uncloak(_, _)
                    | WindowManagerEvent::FocusChange(_, _)
            )
            && crate::animation::transition::is_entering(event.hwnd())
        {
            // The switch already selected a focus target. A window exposed for
            // drawing before that target lands must not change the selected tile.
            return Ok(());
        }

        if !reconciled_focus
            && matches!(
                event,
                WindowManagerEvent::Show(_, _)
                    | WindowManagerEvent::Uncloak(_, _)
                    | WindowManagerEvent::FocusChange(_, _)
            )
            && let Some(&(monitor_idx, workspace_idx)) = self.known_hwnds.get(&event.hwnd())
            && self
                .monitors()
                .get(monitor_idx)
                .is_some_and(|monitor| workspace_idx != monitor.focused_workspace_idx())
        {
            let window = event.window();
            if self.switcher_active && WindowsApi::alt_is_down() {
                return Ok(());
            }
            let sliding_out = crate::animation::transition::is_exiting(window.hwnd);
            let foreground = WindowsApi::foreground_window().ok();
            let cloaked = window.is_cloaked().unwrap_or_default();
            let passive_departure = crate::animation::transition::is_passive_departure(window.hwnd);
            if cloaked
                || passive_departure
                || !can_activate_inactive_workspace(foreground, window.hwnd, sliding_out)
            {
                // Show and uncloak also occur when an application updates a background
                // window. Only real activation can switch to a different workspace.
                if !cloaked
                    && (passive_departure
                        || !matches!(event, WindowManagerEvent::FocusChange(_, _)))
                {
                    window.hide();
                }
                return Ok(());
            }

            if !matches!(event, WindowManagerEvent::FocusChange(_, _)) {
                // For another workspace, only the actual activation event is
                // authoritative; uncloak and show can arrive on their own.
                return Ok(());
            }
            self.perform_reconciliation(window, (monitor_idx, workspace_idx), false)?;
            reconciled_focus = true;
        }

        // Make sure we have the most recently focused monitor from any event
        match event {
            WindowManagerEvent::FocusChange(_, window)
            | WindowManagerEvent::Show(_, window)
            | WindowManagerEvent::MoveResizeEnd(_, window)
                if !reconciled_focus && !scroll_current_workspace =>
            {
                if let Some(monitor_idx) = self.monitor_idx_from_window(window) {
                    // This is a hidden window apparently associated with COM support mechanisms (based
                    // on a post from http://www.databaseteam.org/1-ms-sql-server/a5bb344836fb889c.htm)
                    //
                    // The hidden window, OLEChannelWnd, associated with this class (spawned by
                    // explorer.exe), after some debugging, is observed to always be tied to the primary
                    // display monitor, or (usually) monitor 0 in the WindowManager state.
                    //
                    // Due to this, at least one user in the Discord has witnessed behaviour where, when
                    // a MonitorPoll event is triggered by OLEChannelWnd, the focused monitor index gets
                    // set repeatedly to 0, regardless of where the current foreground window is actually
                    // located.
                    //
                    // This check ensures that we only update the focused monitor when the window
                    // triggering monitor reconciliation is known to not be tied to a specific monitor.
                    if let Ok(class) = window.class()
                        && class != "OleMainThreadWndClass"
                        && self.focused_monitor_idx() != monitor_idx
                    {
                        self.focus_monitor(monitor_idx)?;
                    }
                }
            }
            _ => {}
        }

        self.enforce_workspace_rules()?;

        if matches!(event, WindowManagerEvent::MouseCapture(..)) {
            tracing::trace!(
                "only reaping orphans and enforcing workspace rules for mouse capture event"
            );
            return Ok(());
        }

        match event {
            WindowManagerEvent::Raise(window) => {
                window.focus(false)?;
                self.has_pending_raise_op = false;
            }
            WindowManagerEvent::Destroy(_, window) | WindowManagerEvent::Unmanage(window) => {
                if self.focused_workspace()?.contains_window(window.hwnd) {
                    self.focused_workspace_mut()?.remove_window(window.hwnd)?;

                    // With refocus true, update_focused_workspace focuses the surviving
                    // selection (maximized/monocle/tiling); with refocus false it only
                    // re-tiles.
                    let refocus =
                        should_refocus_after_destroy(WindowsApi::foreground_window().ok());
                    self.update_focused_workspace(refocus, refocus)?;

                    let mut already_moved_window_handles = self.already_moved_window_handles.lock();

                    already_moved_window_handles.remove(&window.hwnd);
                }
            }
            WindowManagerEvent::Minimize(_, window) => {
                // During transient display connection changes (e.g. monitor
                // briefly disconnecting and reconnecting), Windows may fire
                // SystemMinimizeStart for windows on the affected monitor.
                // We must not treat these OS-initiated minimizes as user
                // actions, otherwise the window gets removed from the
                // workspace and the reconciliator cannot restore it.
                if crate::monitor_reconciliator::display_change_in_progress(
                    std::time::Duration::from_secs(10),
                ) {
                    tracing::debug!(
                        "ignoring minimize during display connection change for hwnd: {}",
                        window.hwnd
                    );
                } else {
                    let mut hide = false;

                    {
                        let programmatically_hidden_hwnds = HIDDEN_HWNDS.lock();
                        if !programmatically_hidden_hwnds.contains(&window.hwnd) {
                            hide = true;
                        }
                    }

                    if hide && self.focused_workspace()?.contains_window(window.hwnd) {
                        let workspace = self.focused_workspace_mut()?;
                        workspace.remember_minimized_window(window.hwnd);
                        workspace.remove_window(window.hwnd)?;
                        self.update_focused_workspace(false, false)?;
                    }
                }
            }
            WindowManagerEvent::Hide(_, window) => {
                let mut hide = false;
                // Some major applications unfortunately send the HIDE signal when they are being
                // minimized or destroyed. Applications that close to the tray also do the same,
                // and will have is_window() return true, as the process is still running even if
                // the window is not visible.
                // Minimize/Destroy may have already removed it, or we may now be
                // on another workspace. Don't read metadata or delete a border
                // for a window no longer owned here. Still retire the move token.
                if owns_event_target(self.focused_workspace()?, window.hwnd, false) {
                    let tray_and_multi_window_identifiers =
                        TRAY_AND_MULTI_WINDOW_IDENTIFIERS.lock();
                    let regex_identifiers = REGEX_IDENTIFIERS.lock();

                    let title = &window.title()?;
                    let exe_name = &window.exe()?;
                    let class = &window.class()?;
                    let path = &window.path()?;

                    // We don't want to purge windows that have been deliberately hidden by us, eg. when
                    // they are not on the top of a container stack.
                    let programmatically_hidden_hwnds = HIDDEN_HWNDS.lock();
                    let should_act = should_act(
                        title,
                        exe_name,
                        class,
                        path,
                        &tray_and_multi_window_identifiers,
                        &regex_identifiers,
                    )
                    .is_some();

                    if !window.is_window()
                        || (should_act && !programmatically_hidden_hwnds.contains(&window.hwnd))
                    {
                        hide = true;
                    }
                }

                if hide {
                    let workspace = self.focused_workspace_mut()?;
                    if window.is_miminized() {
                        workspace.remember_minimized_window(window.hwnd);
                    }
                    workspace.remove_window(window.hwnd)?;

                    // Closing a window sends Hide and not Destroy to many applications, so
                    // hand focus on to the surviving window as the Destroy arm does
                    let refocus =
                        should_refocus_after_destroy(WindowsApi::foreground_window().ok());
                    self.update_focused_workspace(refocus, refocus)?;
                }

                let mut already_moved_window_handles = self.already_moved_window_handles.lock();

                already_moved_window_handles.remove(&window.hwnd);
            }
            WindowManagerEvent::FocusChange(_, _) if reconciled_focus => {}
            WindowManagerEvent::FocusChange(_, window)
                if !owns_event_target(self.focused_workspace()?, window.hwnd, false) =>
            {
                // Keep the common state/notification tail, without changing the
                // layer, stealing focus from an unmanaged window or retiling.
                tracing::debug!("focus outside the current workspace: {}", window.hwnd);
            }
            WindowManagerEvent::FocusChange(_, window) => {
                if should_skip_focus_change(WindowsApi::foreground_window().ok(), window.hwnd) {
                    tracing::debug!(
                        "ignoring stale focus change for hwnd {} as it is not the foreground window",
                        window.hwnd
                    );
                    return Ok(());
                }
                // don't want to trigger the full workspace updates when there are no managed
                // containers - this makes floating windows on empty workspaces go into very
                // annoying focus change loops which prevents users from interacting with them
                if !matches!(
                    self.focused_workspace()?.layout,
                    Layout::Default(DefaultLayout::Scrolling)
                ) && !self.focused_workspace()?.containers().is_empty()
                {
                    self.update_focused_workspace(self.mouse_follows_focus, false)?;
                }

                let workspace = self.focused_workspace_mut()?;
                let floating_window_idx = workspace
                    .floating_windows()
                    .iter()
                    .position(|w| w.hwnd == window.hwnd);

                match floating_window_idx {
                    None => {
                        if let Some(w) = &workspace.maximized_window
                            && w.hwnd == window.hwnd
                        {
                            return Ok(());
                        }

                        if let Some(monocle) = &workspace.monocle_container {
                            if let Some(window) = monocle.focused_window() {
                                window.focus(false)?;
                            }
                        } else {
                            workspace.focus_container_by_window(window.hwnd)?;
                        }

                        workspace.layer = WorkspaceLayer::Tiling;

                        if matches!(
                            self.focused_workspace()?.layout,
                            Layout::Default(DefaultLayout::Scrolling)
                        ) && !self.focused_workspace()?.containers().is_empty()
                        {
                            self.update_focused_workspace(self.mouse_follows_focus, false)?;
                        }
                    }
                    Some(idx) => {
                        if let Some(_window) = workspace.floating_windows().get(idx) {
                            workspace.layer = WorkspaceLayer::Floating;
                        }
                    }
                }
            }
            WindowManagerEvent::Show(_, window)
            | WindowManagerEvent::Manage(window)
            | WindowManagerEvent::Uncloak(_, window) => {
                if matches!(event, WindowManagerEvent::Uncloak(_, _))
                    && self.uncloack_to_ignore >= 1
                {
                    tracing::info!("ignoring uncloak after monocle move by mouse across monitors");
                    self.uncloack_to_ignore = self.uncloack_to_ignore.saturating_sub(1);
                } else {
                    let focused_monitor_idx = self.focused_monitor_idx();
                    let focused_workspace_idx =
                        self.focused_workspace_idx_for_monitor_idx(focused_monitor_idx)?;

                    let mut needs_reconciliation = None;

                    // There are some applications such as Firefox where, if they are focused when a
                    // workspace switch takes place, it will fire an additional Show event, which will
                    // result in them being associated with both the original workspace and the workspace
                    // being switched to. This loop is to try to ensure that we don't end up with
                    // duplicates across multiple workspaces, as it results in ghost layout tiles.
                    let mut proceed = true;

                    // Check for potential `alt-tab` event
                    if matches!(
                        event,
                        WindowManagerEvent::Uncloak(_, _) | WindowManagerEvent::Show(_, _)
                    ) {
                        needs_reconciliation = self.needs_reconciliation(window)?;

                        if let Some((m_idx, ws_idx)) = needs_reconciliation {
                            self.perform_reconciliation(window, (m_idx, ws_idx), false)?;

                            // Since there was a reconciliation after an `alt-tab`, that means this
                            // window is already handled by komorebi so we shouldn't proceed with
                            // adding it as a new window.
                            proceed = false;
                        }
                    }

                    if let Some((m_idx, w_idx)) = self.known_hwnds.get(&window.hwnd)
                        && let Some(focused_workspace_idx) = self
                            .monitors()
                            .get(*m_idx)
                            .map(|m| m.focused_workspace_idx())
                        && *m_idx != self.focused_monitor_idx()
                        && *w_idx != focused_workspace_idx
                    {
                        tracing::debug!(
                            "ignoring show event for window already associated with another workspace"
                        );

                        window.hide();
                        proceed = false;
                    }

                    // after enforce_workspace_rules() has run, check if window exists in ANY workspace
                    // to prevent duplication when workspace rules move windows across workspaces
                    if proceed {
                        let window_already_managed = self
                            .monitors()
                            .iter()
                            .flat_map(|m| m.workspaces())
                            .any(|ws| ws.contains_window(window.hwnd));

                        if window_already_managed {
                            tracing::debug!(
                                "skipping window addition, already managed after workspace rule enforcement"
                            );

                            proceed = false;
                        }
                    }

                    if proceed
                        && (!window.is_miminized()
                            || matches!(event, WindowManagerEvent::Manage(_)))
                    {
                        let first_placement =
                            !matches!(
                                event,
                                WindowManagerEvent::Show(WinEvent::SystemMinimizeEnd, _)
                            ) && self.minimized_window_origin(window.hwnd).is_none();
                        let behaviour = self.window_management_behaviour(
                            focused_monitor_idx,
                            focused_workspace_idx,
                        );
                        let workspace = self.focused_workspace_mut()?;
                        let workspace_contains_window = workspace.contains_window(window.hwnd);
                        let monocle_container = workspace.monocle_container.clone();

                        if !workspace_contains_window && needs_reconciliation.is_none() {
                            let restored = !matches!(event, WindowManagerEvent::Manage(_))
                                && workspace.restore_scrolling_minimized(window);
                            if restored {
                                workspace.layer = WorkspaceLayer::Tiling;
                                self.update_focused_workspace(false, false)?;
                            } else {
                                let floating_applications = FLOATING_APPLICATIONS.lock();
                                let mut should_float = false;

                                if !floating_applications.is_empty() {
                                    let regex_identifiers = REGEX_IDENTIFIERS.lock();

                                    if let (Ok(title), Ok(exe_name), Ok(class), Ok(path)) = (
                                        window.title(),
                                        window.exe(),
                                        window.class(),
                                        window.path(),
                                    ) {
                                        should_float = should_act(
                                            &title,
                                            &exe_name,
                                            &class,
                                            &path,
                                            &floating_applications,
                                            &regex_identifiers,
                                        )
                                        .is_some();
                                    }
                                }

                                if behaviour.float_override
                                    || behaviour.floating_layer_override
                                    || (should_float
                                        && !matches!(event, WindowManagerEvent::Manage(_)))
                                {
                                    let placement = if behaviour.floating_layer_override {
                                        // Floating layer override placement
                                        behaviour.floating_layer_placement
                                    } else if behaviour.float_override {
                                        // Float override placement
                                        behaviour.float_override_placement
                                    } else {
                                        // Float rule placement
                                        behaviour.float_rule_placement
                                    };
                                    // Center floating windows according to the proper placement if not
                                    // on a floating workspace
                                    let center_spawned_floats =
                                        placement.should_center() && workspace.tile;
                                    workspace.floating_windows_mut().push_back(window);
                                    workspace.layer = WorkspaceLayer::Floating;
                                    if center_spawned_floats {
                                        let _placement = first_placement
                                            .then(|| InitialPlacement::begin(window));
                                        let mut floating_window = window;
                                        floating_window.center(
                                            &workspace.globals.work_area,
                                            placement.should_resize(),
                                        )?;
                                    }
                                    self.update_focused_workspace(false, false)?;
                                } else {
                                    let _placement = (first_placement
                                        && workspace.tile
                                        && workspace.monocle_container.is_none()
                                        && workspace.maximized_window.is_none())
                                    .then(|| InitialPlacement::begin(window));
                                    match behaviour.current_behaviour {
                                        WindowContainerBehaviour::Create => {
                                            workspace.new_container_for_window(window);
                                            workspace.layer = WorkspaceLayer::Tiling;
                                            self.update_focused_workspace(false, false)?;
                                        }
                                        WindowContainerBehaviour::Append => {
                                            workspace
                                                .focused_container_mut()
                                                .ok_or_eyre("there is no focused container")?
                                                .add_window(window);
                                            workspace.layer = WorkspaceLayer::Tiling;
                                            self.update_focused_workspace(true, false)?;
                                            stackbar_manager::send_notification();
                                        }
                                    }
                                }
                            }
                            // A minimized window opened elsewhere follows the usual placement
                            // rules there. Its old slot cannot be used by a later event.
                            self.forget_minimized_window(window.hwnd);

                            if (self.focused_workspace()?.containers().len() == 1
                                && self.focused_workspace()?.floating_windows().is_empty())
                                || (self.focused_workspace()?.containers().is_empty()
                                    && self.focused_workspace()?.floating_windows().len() == 1)
                            {
                                // If after adding this window the workspace only contains 1 window, it
                                // means it was previously empty and we focused the desktop to unfocus
                                // any previous window from other workspace, so now we need to focus
                                // this window again. This is needed because sometimes some windows
                                // first send the `FocusChange` event and only the `Show` event after
                                // and we will be focusing the desktop on the `FocusChange` event since
                                // it is still empty.
                                window.focus(self.mouse_follows_focus)?;
                            }
                        }

                        if workspace_contains_window {
                            let mut monocle_window_event = false;
                            if let Some(ref monocle) = monocle_container
                                && let Some(monocle_window) = monocle.focused_window()
                                && monocle_window.hwnd == window.hwnd
                            {
                                monocle_window_event = true;
                            }

                            let workspace = self.focused_workspace()?;
                            if !(monocle_window_event || workspace.layer != WorkspaceLayer::Tiling)
                                && monocle_container.is_some()
                            {
                                window.hide();
                            }
                        }
                    }
                }
            }
            WindowManagerEvent::MoveResizeStart(_, window) => {
                let monitor_idx = self.focused_monitor_idx();
                let workspace_idx = self
                    .focused_monitor()
                    .ok_or_eyre("there is no monitor with this idx")?
                    .focused_workspace_idx();

                WindowsApi::bring_window_to_top(window.hwnd)?;

                let started_from = WindowsApi::window_rect(window.hwnd)?;

                let pending_move_op = Arc::make_mut(&mut self.pending_move_op);
                *pending_move_op =
                    Option::from((monitor_idx, workspace_idx, window.hwnd, started_from));

                self.live_resize_begin(window.hwnd, started_from);
            }
            WindowManagerEvent::MoveResizeEnd(_, window) => {
                // the workspace is as it was when the user took hold, which is what the
                // end of a drag is worked out from, with steps or without
                let _snapping = self.live_resize_end();
                let _verify =
                    known_owner.map(|_| crate::windows_api::chromium::AfterResize(window.hwnd));

                // We need this because if the event ends on a different monitor,
                // that monitor will already have been focused and updated in the state
                let pending = *self.pending_move_op;
                // Always consume the pending move op whenever this event is handled
                let pending_move_op = Arc::make_mut(&mut self.pending_move_op);
                *pending_move_op = None;

                // If the window handles don't match then something went wrong and the pending move
                // is not related to this current move, if so abort this operation.
                if let Some((_, _, w_hwnd, _)) = pending
                    && w_hwnd != window.hwnd
                {
                    color_eyre::eyre::bail!(
                        "window handles for move operation don't match: {} != {}",
                        w_hwnd,
                        window.hwnd
                    );
                }

                let target_monitor_idx = self
                    .monitor_idx_from_current_pos()
                    .ok_or_eyre("cannot get monitor idx from current position")?;

                let focused_monitor_idx = self.focused_monitor_idx();
                let focused_workspace_idx = self.focused_workspace_idx().unwrap_or_default();
                let window_management_behaviour =
                    self.window_management_behaviour(focused_monitor_idx, focused_workspace_idx);

                let workspace = self.focused_workspace_mut()?;
                let focused_container_idx = workspace.focused_container_idx();
                let new_position = WindowsApi::window_rect(window.hwnd)?;
                // Measure against the rect the window had when the drag started, which is what
                // the user had under the pointer; a window is not always exactly on its tile
                // (cell grids, minimum sizes, border insets)
                let old_position = match pending {
                    Some((_, _, _, started_from)) => started_from,
                    None => *workspace
                        .latest_layout
                        .get(focused_container_idx)
                        // If the move was to another monitor with an empty workspace, the
                        // workspace here will refer to that empty workspace, which won't
                        // have any latest layout set. We fall back to a Default for Rect
                        // which allows us to make a reasonable guess that the drag has taken
                        // place across a monitor boundary to an empty workspace
                        .unwrap_or(&Rect::default()),
                };

                // This will be true if we have moved to another monitor
                let mut moved_across_monitors = false;

                if let Some((m_idx, _)) = self.known_hwnds.get(&window.hwnd)
                    && *m_idx != target_monitor_idx
                {
                    moved_across_monitors = true;
                }

                if let Some((origin_monitor_idx, origin_workspace_idx, _, _)) = pending {
                    // If we didn't move to another monitor with an empty workspace, it is
                    // still possible that we moved to another monitor with a populated workspace
                    if !moved_across_monitors {
                        // So we'll check if the origin monitor index and the target monitor index
                        // are different, if they are, we can set the override
                        moved_across_monitors = origin_monitor_idx != target_monitor_idx;

                        if moved_across_monitors {
                            // Want to make sure that we exclude unmanaged windows from cross-monitor
                            // moves with a mouse, otherwise the currently focused idx container will
                            // be moved when we just want to drag an unmanaged window
                            let origin_workspace = self
                                .monitors()
                                .get(origin_monitor_idx)
                                .ok_or_eyre("cannot get monitor idx")?
                                .workspaces()
                                .get(origin_workspace_idx)
                                .ok_or_eyre("cannot get workspace idx")?;

                            let managed_window = origin_workspace.contains_window(window.hwnd);

                            if !managed_window {
                                moved_across_monitors = false;
                            }
                        }
                    }
                }

                let workspace = self.focused_workspace_mut()?;
                if (workspace.tile && workspace.contains_managed_window(window.hwnd))
                    || moved_across_monitors
                {
                    // If we have moved across the monitors, use that override, otherwise determine
                    // if a move has taken place by ruling out a resize
                    let is_move = moved_across_monitors
                        || (new_position.right == old_position.right
                            && new_position.bottom == old_position.bottom);

                    if is_move {
                        tracing::info!("moving with mouse");

                        if moved_across_monitors {
                            if let Some((origin_monitor_idx, origin_workspace_idx, w_hwnd, _)) =
                                pending
                            {
                                let target_workspace_idx = self
                                    .monitors()
                                    .get(target_monitor_idx)
                                    .ok_or_eyre("there is no monitor at this idx")?
                                    .focused_workspace_idx();

                                let target_container_idx = self
                                    .monitors()
                                    .get(target_monitor_idx)
                                    .ok_or_eyre("there is no monitor at this idx")?
                                    .focused_workspace()
                                    .ok_or_eyre("there is no focused workspace for this monitor")?
                                    .container_idx_from_current_point()
                                    // Default to 0 in the case of an empty workspace
                                    .unwrap_or(0);

                                let origin = (origin_monitor_idx, origin_workspace_idx, w_hwnd);
                                let target = (
                                    target_monitor_idx,
                                    target_workspace_idx,
                                    target_container_idx,
                                );
                                self.transfer_window(origin, target)?;

                                // We want to make sure both the origin and target monitors are updated,
                                // so that we don't have ghost tiles until we force an interaction on
                                // the origin monitor's focused workspace
                                self.focus_monitor(origin_monitor_idx)?;
                                let origin_monitor = self
                                    .monitors_mut()
                                    .get_mut(origin_monitor_idx)
                                    .ok_or_eyre("there is no monitor at this idx")?;
                                origin_monitor.focus_workspace(origin_workspace_idx)?;
                                self.update_focused_workspace(false, false)?;

                                self.focus_monitor(target_monitor_idx)?;
                                let target_monitor = self
                                    .monitors_mut()
                                    .get_mut(target_monitor_idx)
                                    .ok_or_eyre("there is no monitor at this idx")?;
                                target_monitor.focus_workspace(target_workspace_idx)?;
                                self.update_focused_workspace(false, false)?;

                                // Make sure to give focus to the moved window again
                                window.focus(self.mouse_follows_focus)?;
                            }
                        } else if window_management_behaviour.float_override {
                            workspace.floating_windows_mut().push_back(window);
                            self.update_focused_workspace(false, false)?;
                        } else {
                            match window_management_behaviour.current_behaviour {
                                WindowContainerBehaviour::Create => {
                                    match workspace.container_idx_from_current_point() {
                                        Some(target_idx) => {
                                            workspace
                                                .swap_containers(focused_container_idx, target_idx);
                                            self.update_focused_workspace(false, false)?;
                                        }
                                        None => {
                                            self.update_focused_workspace(
                                                self.mouse_follows_focus,
                                                false,
                                            )?;
                                        }
                                    }
                                }
                                WindowContainerBehaviour::Append => {
                                    match workspace.container_idx_from_current_point() {
                                        Some(target_idx) => {
                                            workspace.move_window_to_container(target_idx)?;
                                            self.update_focused_workspace(false, false)?;
                                        }
                                        None => {
                                            self.update_focused_workspace(
                                                self.mouse_follows_focus,
                                                false,
                                            )?;
                                        }
                                    }

                                    stackbar_manager::send_notification();
                                }
                            }
                        }
                    } else {
                        tracing::info!("resizing with mouse");
                        // Resize the container of the dragged window, which is not necessarily
                        // the focused one if the press that began the drag did not focus it yet
                        let workspace = self.focused_workspace_mut()?;
                        let mut tile = None;
                        if let Some(idx) = workspace.container_idx_for_window(window.hwnd) {
                            workspace.focus_container(idx);
                            tile = workspace.latest_layout.get(idx).copied();
                        }

                        // The window has moved some way by the time the start of the drag is
                        // handled, so what was read then is not where the edge was taken from
                        let old_position = crate::live_resize::drag_origin(
                            &old_position,
                            &new_position,
                            tile.as_ref(),
                        );

                        for (edge, sizing, by) in
                            crate::live_resize::edges_moved(&old_position, &new_position)
                        {
                            self.resize_window(edge, sizing, by, false)?;
                        }

                        // Also puts back a window dragged by an edge with no neighbour
                        if new_position != old_position {
                            self.update_focused_workspace(false, false)?;
                        }
                    }
                }
            }
            WindowManagerEvent::Maximize(_, window) => {
                // The user maximized a tiled window themselves, with its button or by
                // double-clicking its title bar: it is the window that is maximized as if it had
                // been by the command. It may have been restored again by the time this is read,
                // and a maximize that the command made is already known.
                let workspace = self.focused_workspace_mut()?;

                if WindowsApi::is_zoomed(window.hwnd)
                    && workspace.maximized_window.is_none()
                    && workspace.monocle_container.is_none()
                    && workspace.container_idx_for_window(window.hwnd).is_some()
                {
                    tracing::info!("window maximized by the user");
                    workspace.focus_container_by_window(window.hwnd)?;
                    workspace.layer = WorkspaceLayer::Tiling;
                    workspace.new_maximized_window()?;
                    self.update_focused_workspace(false, false)?;
                }
            }
            WindowManagerEvent::Unmaximize(_, window) => {
                // The user restored the window that is maximized, which puts it back in its
                // tile as the command does. A restore that the command made is already known.
                let workspace = self.focused_workspace_mut()?;

                if !WindowsApi::is_zoomed(window.hwnd)
                    && workspace
                        .maximized_window
                        .is_some_and(|maximized| maximized.hwnd == window.hwnd)
                {
                    tracing::info!("window restored by the user");
                    workspace.reintegrate_maximized_window()?;
                    self.update_focused_workspace(false, false)?;
                }
            }
            WindowManagerEvent::MouseCapture(..)
            | WindowManagerEvent::Cloak(..)
            | WindowManagerEvent::TitleUpdate(..) => {}
        };

        // If we unmanaged a window, it shouldn't be immediately hidden behind managed windows
        if let WindowManagerEvent::Unmanage(mut window) = event {
            window.center(&self.focused_monitor_work_area()?, true)?;
        }

        // Update list of known_hwnds and their monitor/workspace index pair
        self.update_known_hwnds();

        notify_subscribers(
            Notification {
                event: NotificationEvent::WindowManager(event),
                state: self.as_ref().into(),
            },
            initial_state.has_been_modified(self.as_ref()),
        )?;

        border_manager::send_notification(Some(event.hwnd()));
        transparency_manager::send_notification();
        stackbar_manager::send_notification();

        // Too many spammy OBJECT_NAMECHANGE events from JetBrains IDEs
        if !matches!(
            event,
            WindowManagerEvent::Show(WinEvent::ObjectNameChange, _)
        ) {
            tracing::info!("processed: {}", event.window().to_string());
        } else {
            tracing::trace!("processed: {}", event.window().to_string());
        }

        Ok(())
    }

    /// Checks if this window is from another unfocused workspace or is an unfocused window on a
    /// stack container. If it is it will return the monitor/workspace index pair of this window so
    /// that a reconciliation of that monitor/workspace can be done.
    fn needs_reconciliation(&self, window: Window) -> color_eyre::Result<Option<(usize, usize)>> {
        let focused_monitor_idx = self.focused_monitor_idx();
        let focused_workspace_idx =
            self.focused_workspace_idx_for_monitor_idx(focused_monitor_idx)?;

        let focused_pair = (focused_monitor_idx, focused_workspace_idx);

        let mut needs_reconciliation = None;

        if let Some((m_idx, ws_idx)) = self.known_hwnds.get(&window.hwnd) {
            if (*m_idx, *ws_idx) == focused_pair {
                if let Some(target_workspace) = self
                    .monitors()
                    .get(*m_idx)
                    .and_then(|m| m.workspaces().get(*ws_idx))
                {
                    if let Some(monocle_with_window) = target_workspace
                        .monocle_container
                        .as_ref()
                        .and_then(|m| m.contains_window(window.hwnd).then_some(m))
                    {
                        if monocle_with_window.focused_window() != Some(&window) {
                            tracing::debug!("Needs reconciliation within a monocled stack");
                            needs_reconciliation = Some((*m_idx, *ws_idx));
                        }
                    } else {
                        let c_idx = target_workspace.container_idx_for_window(window.hwnd);

                        if let Some(target_container) =
                            c_idx.and_then(|c_idx| target_workspace.containers().get(c_idx))
                            && target_container.focused_window() != Some(&window)
                        {
                            tracing::debug!(
                                "Needs reconciliation within a stack on the focused workspace"
                            );
                            needs_reconciliation = Some((*m_idx, *ws_idx));
                        }
                    }
                }
            } else {
                tracing::debug!("Needs reconciliation for a different monitor/workspace pair");
                needs_reconciliation = Some((*m_idx, *ws_idx));
            }
        }

        Ok(needs_reconciliation)
    }

    /// When there was an `alt-tab` to a hidden window we need to perform a reconciliation, meaning
    /// we need to update the focused monitor, workspace, container and window indices to the ones
    /// corresponding to the window the user just alt-tabbed into.
    fn perform_reconciliation(
        &mut self,
        window: Window,
        reconciliation_pair: (usize, usize),
        shell_selection: bool,
    ) -> color_eyre::Result<()> {
        let (m_idx, ws_idx) = reconciliation_pair;

        // Ownership can change between an event being queued and reconciliation.
        // Never leave the current workspace on the strength of a stale cache hit.
        if !self
            .monitors()
            .get(m_idx)
            .and_then(|m| m.workspaces().get(ws_idx))
            .is_some_and(|ws| owns_event_target(ws, window.hwnd, shell_selection))
        {
            self.update_known_hwnds();
            return Ok(());
        }
        tracing::debug!("performing reconciliation");
        let changed_workspace = self.focused_workspace_idx_for_monitor_idx(m_idx)? != ws_idx;
        if changed_workspace {
            self.abort_pan_for_workspace_switch();
            crate::animation::transition::relinquish_workspace_slides();
        }
        self.focus_monitor(m_idx)?;
        let mouse_follows_focus = self.mouse_follows_focus;
        let offset = self.work_area_offset;

        if let Some(monitor) = self.focused_monitor_mut() {
            if ws_idx != monitor.focused_workspace_idx() {
                let previous_idx = monitor.focused_workspace_idx();
                monitor.last_focused_workspace = Option::from(previous_idx);
                monitor.focus_workspace(ws_idx)?;
            }
            if let Some(workspace) = monitor.focused_workspace_mut() {
                if shell_selection
                    && !workspace.contains_window(window.hwnd)
                    && let Some(layer) = workspace.minimized_origins.get(&window.hwnd)
                {
                    match layer {
                        WorkspaceLayer::Floating => {
                            workspace.floating_windows_mut().push_back(window)
                        }
                        WorkspaceLayer::Tiling => {
                            if !workspace.restore_scrolling_minimized(window) {
                                workspace.new_container_for_window(window);
                            }
                        }
                    }
                }
                let mut layer = WorkspaceLayer::Tiling;
                if let Some((monocle, idx)) = workspace
                    .monocle_container
                    .as_mut()
                    .and_then(|m| m.idx_for_window(window.hwnd).map(|i| (m, i)))
                {
                    monocle.focus_window(idx);
                } else if let Some(idx) = workspace
                    .floating_windows()
                    .iter()
                    .position(|w| w.hwnd == window.hwnd)
                {
                    workspace.floating_windows.focus(idx);
                    layer = WorkspaceLayer::Floating;
                } else if workspace
                    .maximized_window
                    .is_none_or(|w| w.hwnd != window.hwnd)
                {
                    // If the window is the maximized window do nothing, else we
                    // reintegrate the monocle if it exists and then focus the
                    // container
                    if workspace.monocle_container.is_some() {
                        tracing::info!("disabling monocle");
                        for container in workspace.containers_mut() {
                            container.restore();
                        }
                        for window in workspace.floating_windows_mut() {
                            window.restore();
                        }
                        workspace.reintegrate_monocle_container()?;
                    }
                    workspace.focus_container_by_window(window.hwnd)?;
                }
                workspace.layer = layer;
            }
            if changed_workspace {
                let _in_place = crate::live_resize::InPlace::new();
                monitor.update_focused_workspace(offset)?;
                if shell_selection && window.is_miminized() {
                    WindowsApi::restore_window(window.hwnd);
                }
                monitor.load_focused_workspace(mouse_follows_focus)?;
            } else {
                if shell_selection && window.is_miminized() {
                    WindowsApi::restore_window(window.hwnd);
                }
                monitor.load_focused_workspace(mouse_follows_focus)?;
                monitor.update_focused_workspace(offset)?;
            }
        }

        if shell_selection && WindowsApi::foreground_window().ok() != Some(window.hwnd) {
            window.focus(mouse_follows_focus)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod switcher_workspace_tests {
    use super::confirmed_switch_selection;
    use super::offscreen_scrolling_focus_event;
    use super::reveal_current_scrolling_selection;
    use super::should_begin_native_switcher;
    use super::should_retry_scrolling_foreground;
    use crate::DefaultLayout;
    use crate::Layout;
    use crate::Rect;
    use crate::Window;
    use crate::container::Container;
    use crate::window_manager_event::WindowManagerEvent;
    use crate::winevent::WinEvent;
    use crate::workspace::{Workspace, WorkspaceLayer};

    #[test]
    fn a_late_hide_after_minimize_keeps_the_remembered_origin() {
        let mut ws = Workspace::default();
        ws.floating_windows_mut().push_back(Window::from(-42));
        ws.remember_minimized_window(-42);
        ws.floating_windows_mut().clear();
        assert!(!ws.contains_window(-42));
        assert!(!super::owns_event_target(&ws, -42, false));
        assert!(super::owns_event_target(&ws, -42, true));
    }

    #[test]
    fn stale_focus_cannot_restore_or_select_unmanaged_windows() {
        let mut ws = Workspace::default();
        let mut tile = Container::default();
        tile.add_window(Window::from(1));
        ws.insert_container_at_idx(0, tile);
        ws.floating_windows_mut().push_back(Window::from(2));
        ws.minimized_origins.insert(3, WorkspaceLayer::Tiling);
        ws.minimized_origins.insert(4, WorkspaceLayer::Floating);
        for hwnd in [1, 2] {
            assert!(super::owns_event_target(&ws, hwnd, false));
        }
        for hwnd in [3, 4] {
            assert!(!super::owns_event_target(&ws, hwnd, false));
            assert!(super::owns_event_target(&ws, hwnd, true));
        }
        assert!(!super::owns_event_target(&ws, 5, true));
        assert!(!super::owns_event_target(&ws, 5, false));
    }

    #[test]
    fn windows_11_foreground_commits_the_cross_workspace_selection_before_uncloak() {
        // Explorer is focused during the switcher. On release the selected
        // application is the real foreground even though it is still cloaked.
        assert!(!confirmed_switch_selection(
            Some(17),
            42,
            true,
            true,
            true,
            false
        ));
        assert!(!confirmed_switch_selection(
            Some(17),
            42,
            false,
            true,
            true,
            false
        ));
        assert!(confirmed_switch_selection(
            Some(42),
            42,
            false,
            true,
            true,
            false
        ));
        // Old events arriving from the outgoing workspace must not bounce back.
        assert!(!confirmed_switch_selection(
            Some(42),
            42,
            false,
            false,
            true,
            true
        ));
        assert!(confirmed_switch_selection(
            Some(42),
            42,
            false,
            false,
            true,
            false
        ));
    }

    #[test]
    fn clicking_a_preview_commits_while_alt_is_still_held() {
        let shell = 17;
        let selected = 42;
        assert!(should_begin_native_switcher(Some(shell), shell, true));
        assert!(!confirmed_switch_selection(
            Some(shell),
            selected,
            true,
            true,
            true,
            false,
        ));
        assert!(confirmed_switch_selection(
            Some(selected),
            selected,
            true,
            true,
            true,
            false,
        ));
        assert!(!should_begin_native_switcher(Some(selected), shell, true));
        assert!(!confirmed_switch_selection(
            Some(selected),
            selected,
            true,
            false,
            true,
            false,
        ));
    }

    #[test]
    fn a_same_workspace_switcher_selection_reveals_the_offscreen_scrolling_tile() {
        let foreground = 4;
        let area = Rect {
            left: 0,
            top: 0,
            right: 1200,
            bottom: 800,
        };
        let mut workspace = Workspace {
            layout: Layout::Default(DefaultLayout::Scrolling),
            ..Workspace::default()
        };
        workspace.set_scrolling_columns(2);
        for hwnd in 1..=foreground {
            let mut container = Container::default();
            container.add_window(Window::from(hwnd));
            workspace.insert_container_at_idx(workspace.containers().len(), container);
        }
        workspace.focus_container(0);
        workspace.layout_scrolling(&area, 0);
        assert!(!workspace.scrolling_lefts()[3].2);
        assert!(!reveal_current_scrolling_selection(
            &workspace,
            foreground,
            Some(2)
        ));
        assert!(reveal_current_scrolling_selection(
            &workspace,
            foreground,
            Some(foreground)
        ));

        workspace.focus_container_by_window(foreground).unwrap();
        workspace.layout_scrolling(&area, 0);

        assert_eq!(workspace.focused_container_idx(), 3);
        assert_eq!(
            workspace
                .scrolling_lefts()
                .into_iter()
                .filter(|tile| tile.2)
                .map(|tile| tile.0)
                .collect::<Vec<_>>(),
            [3, 4]
        );
        workspace.tile = false;
        assert!(!reveal_current_scrolling_selection(
            &workspace,
            foreground,
            Some(foreground)
        ));
    }

    #[test]
    fn an_external_activation_reveals_an_existing_offscreen_tile() {
        let area = Rect {
            left: 0,
            top: 0,
            right: 1200,
            bottom: 800,
        };
        let mut workspace = Workspace {
            layout: Layout::Default(DefaultLayout::Scrolling),
            ..Workspace::default()
        };
        workspace.set_scrolling_columns(2);
        for hwnd in 1..=4 {
            let mut container = Container::default();
            container.add_window(Window::from(hwnd));
            workspace.insert_container_at_idx(workspace.containers().len(), container);
        }
        workspace.focus_container(0);
        workspace.layout_scrolling(&area, 0);

        let target = Window::from(4);
        for event in [
            WindowManagerEvent::FocusChange(WinEvent::SystemForeground, target),
            WindowManagerEvent::Show(WinEvent::ObjectShow, target),
            WindowManagerEvent::Uncloak(WinEvent::ObjectUncloaked, target),
        ] {
            assert!(offscreen_scrolling_focus_event(event, &workspace, Some(1)).is_none());
            assert!(matches!(
                offscreen_scrolling_focus_event(event, &workspace, Some(4)),
                Some(WindowManagerEvent::FocusChange(_, window)) if window.hwnd == 4
            ));
        }

        let activation = WindowManagerEvent::FocusChange(WinEvent::SystemForeground, target);
        assert!(should_retry_scrolling_foreground(
            activation,
            &workspace,
            Some(1)
        ));
        assert!(!should_retry_scrolling_foreground(
            activation,
            &workspace,
            Some(4)
        ));
        let background_show = WindowManagerEvent::Show(WinEvent::ObjectShow, target);
        assert!(!should_retry_scrolling_foreground(
            background_show,
            &workspace,
            Some(1)
        ));

        let unrelated = WindowManagerEvent::Show(WinEvent::ObjectShow, Window::from(99));
        assert!(offscreen_scrolling_focus_event(unrelated, &workspace, Some(99)).is_none());

        workspace.focus_container_by_window(target.hwnd).unwrap();
        workspace.layout_scrolling(&area, 0);
        assert_eq!(workspace.focused_container_idx(), 3);
        assert!(workspace.scrolling_lefts()[3].2);
        let repeated = WindowManagerEvent::Show(WinEvent::ObjectShow, target);
        assert!(offscreen_scrolling_focus_event(repeated, &workspace, Some(4)).is_none());
    }

    #[test]
    fn minimized_window_remembers_its_workspace_and_layer_after_detaching() {
        let mut source = Workspace::default();
        let current = Workspace::default();
        let floating = Window::from(41);
        source.floating_windows_mut().push_back(floating);
        source.remember_minimized_window(floating.hwnd);
        source.floating_windows_mut().clear();
        assert!(source.is_empty());
        assert_eq!(
            source.minimized_origins.get(&floating.hwnd),
            Some(&WorkspaceLayer::Floating)
        );
        assert!(!current.minimized_origins.contains_key(&floating.hwnd));

        let tiled = Window::from(42);
        let mut container = Container::default();
        container.add_window(tiled);
        source.insert_container_at_idx(0, container);
        source.remember_minimized_window(tiled.hwnd);
        source.remove_container_by_idx(0);
        assert!(source.is_empty());
        assert_eq!(
            source.minimized_origins.get(&tiled.hwnd),
            Some(&WorkspaceLayer::Tiling)
        );
    }
}
