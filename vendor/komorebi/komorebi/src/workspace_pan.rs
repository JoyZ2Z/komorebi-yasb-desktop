//! Interactive workspace transitions on a single display using real HWNDs.

use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use color_eyre::eyre;
use komorebi_scrolling::snap_pan;
use parking_lot::Mutex;

use crate::animation::native_frame::{self, PanLanding};
use crate::animation::transition::{self, shifted};
use crate::core::{CycleDirection, HidingBehaviour, Rect, SocketMessage};
use crate::pan::ReleaseMotion;
use crate::state::State;
use crate::transparency_manager;
use crate::window_manager::WindowManager;
use crate::workspace::Workspace;
use crate::{HIDDEN_HWNDS, HIDING_BEHAVIOUR, Notification, NotificationEvent, Window, WindowsApi};

/// The gain is constant while the fingers are down. A full view takes 4 cm.
const CM_PER_VIEW: f64 = 4.0;

static MANAGER: OnceLock<Weak<Mutex<WindowManager>>> = OnceLock::new();

// Location changes are delivered on the WinEvent thread. Wake at most
// one waiter while staging; the high-volume move path never blocks.
static STAGING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static POSITIONED: OnceLock<(
    crossbeam_channel::Sender<()>,
    crossbeam_channel::Receiver<()>,
)> = OnceLock::new();

pub(crate) fn position_changed() {
    if STAGING.load(std::sync::atomic::Ordering::Relaxed)
        && let Some((tx, _)) = POSITIONED.get()
    {
        let _ = tx.try_send(());
    }
}

pub(crate) fn register(manager: &Arc<Mutex<WindowManager>>) {
    let _ = MANAGER.set(Arc::downgrade(manager));
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum GestureAxis {
    Undecided(Option<f64>),
    Horizontal,
    Vertical,
}

impl Default for GestureAxis {
    fn default() -> Self {
        Self::Undecided(None)
    }
}

#[derive(Debug)]
struct Motion {
    height: i32,
    /// Positive for a workspace entering from above.
    sign: i32,
    distance: f64,
}

impl Motion {
    fn push(&mut self, dy: f64) -> f64 {
        let delta = dy * f64::from(self.sign) * f64::from(self.height) / CM_PER_VIEW;
        self.distance = (self.distance + delta).clamp(0.0, f64::from(self.height));
        delta
    }

    fn offset(&self) -> i32 {
        self.distance.round() as i32 * self.sign
    }

    fn commit(&self, velocity: f64) -> bool {
        let height = f64::from(self.height);
        // Like Scrolling, project the release and choose the closest alignment.
        // Vertical gestures have just two possible alignments.
        snap_pan(self.distance, velocity, &[height, 0.0], 0.0, height) > 0.0
    }
}

type Windows = Vec<(isize, Rect)>;

#[derive(Debug)]
pub(crate) struct WorkspacePan {
    monitor: usize,
    source: usize,
    target: usize,
    token: u64,
    clip: Rect,
    foreground: Option<isize>,
    top_bar: Option<isize>,
    motion: Motion,
    release: ReleaseMotion,
    outgoing: Windows,
    parked_outgoing: Windows,
    incoming: Windows,
    preview_transparency: Vec<isize>,
    settling: Option<bool>,
}

/// One scalar for the same frame that moves the windows. Never wait for a bar,
/// open a new connection or serialize the window tree on the compositor thread.
#[derive(Clone, Copy)]
pub(crate) struct BarProgress {
    hwnd: isize,
    route: usize,
    height: i32,
    from: i32,
    to: i32,
}

impl BarProgress {
    fn value(self, time: f64) -> i32 {
        use crate::animation::lerp::Lerp;
        let pixels = self
            .from
            .lerp(self.to, time, crate::core::AnimationStyle::EaseOutCubic);
        ((i64::from(pixels).abs() * 10000) / i64::from(self.height)).min(10000) as i32
    }

    pub(crate) fn publish(self, time: f64) {
        self.post(self.value(time));
    }

    fn post(self, value: i32) {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, RegisterWindowMessageW};
        static MESSAGE: OnceLock<u32> = OnceLock::new();
        // SAFETY: The message name is a static, nul-terminated UTF-16 string.
        let message = *MESSAGE.get_or_init(|| unsafe {
            RegisterWindowMessageW(windows::core::w!("CosmicBar.WorkspacePan.v1"))
        });
        if message != 0 {
            // SAFETY: Both fields are integers, never addresses. If YASB has
            // closed or Windows rejects this optional notification, just skip it.
            let _ = unsafe {
                PostMessageW(
                    Some(HWND(self.hwnd as *mut _)),
                    message,
                    WPARAM(self.route),
                    LPARAM(value as isize),
                )
            };
        }
    }
}

impl WorkspacePan {
    fn bar_progress(&self, to: i32) -> Option<BarProgress> {
        Some(BarProgress {
            hwnd: self.top_bar?,
            route: self.source * 2 + usize::from(self.motion.sign < 0),
            height: self.motion.height,
            from: self.motion.offset(),
            to,
        })
    }

    pub(crate) fn preserves_preview_transparency(&self, hwnd: isize) -> bool {
        self.preview_transparency.contains(&hwnd)
    }

    fn keep_bar_in_front(&self) {
        let Some(bar) = self.top_bar else { return };
        let window = Window::from(bar);
        if !window.is_visible() {
            return;
        }
        let mut raise = !WindowsApi::is_topmost(bar);
        let mut next = WindowsApi::top_window().ok();
        for _ in 0..128 {
            let Some(hwnd) = next else { break };
            if hwnd == bar || raise {
                break;
            }
            if self
                .outgoing
                .iter()
                .chain(&self.incoming)
                .any(|&(id, _)| id == hwnd)
            {
                raise = true;
                break;
            }
            next = WindowsApi::next_window(hwnd).ok();
        }
        if raise
            && window
                .exe()
                .is_ok_and(|exe| exe.eq_ignore_ascii_case("yasb.exe"))
        {
            WindowsApi::pin_appbar(bar);
        }
    }

    fn positions(&self, offset: i32) -> Windows {
        self.outgoing
            .iter()
            .map(|&(hwnd, rect)| (hwnd, shifted(rect, offset)))
            .chain(self.incoming.iter().map(|&(hwnd, rect)| {
                (
                    hwnd,
                    shifted(rect, offset - self.motion.height * self.motion.sign),
                )
            }))
            .collect()
    }

    fn matches(&self, wm: &WindowManager) -> bool {
        wm.focused_monitor_idx() == self.monitor
            && wm.focused_workspace_idx().ok() == Some(self.source)
            && wm
                .focused_monitor()
                .is_some_and(|monitor| monitor.size == self.clip)
    }
}

fn matches_top_appbar(frame: Rect, monitor: Rect, work_area: Rect) -> bool {
    work_area.top > monitor.top
        && (frame.top - monitor.top).abs() <= 2
        && (frame.top + frame.bottom - work_area.top).abs() <= 2
        && (frame.left - work_area.left).abs() <= 2
        && (frame.right - work_area.right).abs() <= 2
}

fn find_top_yasb_bar(monitor: Rect, work_area: Rect) -> Option<isize> {
    if work_area.top <= monitor.top {
        return None;
    }
    let mut hwnd = WindowsApi::top_window().ok()?;
    for _ in 0..512 {
        let window = Window::from(hwnd);
        if window.is_visible()
            && WindowsApi::window_rect(hwnd)
                .is_ok_and(|rect| matches_top_appbar(rect, monitor, work_area))
            && window
                .exe()
                .is_ok_and(|exe| exe.eq_ignore_ascii_case("yasb.exe"))
        {
            return Some(hwnd);
        }
        hwnd = WindowsApi::next_window(hwnd).ok()?;
    }
    None
}

fn intersects(rect: Rect, clip: Rect) -> bool {
    rect.right > 0
        && rect.bottom > 0
        && rect.left < clip.left + clip.right
        && rect.left + rect.right > clip.left
        && rect.top < clip.top + clip.bottom
        && rect.top + rect.bottom > clip.top
}

fn preview_windows(workspace: &Workspace, clip: Rect, incoming: bool) -> Windows {
    let parked: std::collections::HashSet<_> = workspace
        .scrolling_lefts()
        .into_iter()
        .filter_map(|(hwnd, _, visible)| (!visible).then_some(hwnd))
        .collect();
    workspace
        .windows_on_show()
        .into_iter()
        .filter(|window| {
            !window.is_miminized()
                && window.is_visible()
                && !parked.contains(&window.hwnd)
                && !window.is_maximized()
        })
        .filter_map(|window| {
            let actual = WindowsApi::window_rect(window.hwnd).ok()?;
            let layout = workspace
                .container_idx_for_window(window.hwnd)
                .and_then(|index| workspace.latest_layout.get(index));
            // A hidden window from an earlier discrete transition may still be off-screen.
            // Use its last layout origin and keep the HWND's current size for translation.
            let rect = if incoming
                && workspace.tile
                && let Some(layout) = layout
            {
                Rect {
                    left: layout.left,
                    top: layout.top,
                    ..actual
                }
            } else {
                actual
            };
            let available = if incoming {
                HIDDEN_HWNDS.lock().contains(&window.hwnd)
            } else {
                window.is_cloaked().is_ok_and(|cloaked| !cloaked)
            };
            (available && intersects(rect, clip)).then_some((window.hwnd, rect))
        })
        .collect()
}

fn parked_preview_columns(workspace: &Workspace) -> impl Iterator<Item = (isize, bool)> {
    let previewing_tiles =
        workspace.tile && workspace.is_scrolling() && workspace.monocle_container.is_none();
    workspace
        .scrolling_lefts()
        .into_iter()
        .filter_map(move |(hwnd, left, visible)| {
            (previewing_tiles && !visible).then_some((hwnd, left < 0))
        })
}

fn outside_preview_edge(rect: Rect, clip: Rect, on_left: bool) -> Rect {
    // Leave enough room for the native DWM shadow as well as the window frame.
    let left = if on_left {
        clip.left - clip.right - rect.right
    } else {
        clip.left + 2 * clip.right
    };
    Rect { left, ..rect }
}

impl WindowManager {
    pub(crate) fn workspace_pan_begin(
        &mut self,
        dy: f64,
        first_t: Option<f64>,
    ) -> eyre::Result<()> {
        self.abort_pan_for_workspace_switch();
        let Some(monitor) = self.focused_monitor() else {
            return Ok(());
        };
        let count = monitor.workspaces().len();
        if count < 2
            || WindowsApi::monitor_rects().len() != 1
            || !matches!(*HIDING_BEHAVIOUR.lock(), HidingBehaviour::Cloak)
            || !crate::animation::workspace_transitions_enabled()
            || monitor.size.bottom <= 0
        {
            return Ok(());
        }
        let clip = monitor.size;
        let top_bar = find_top_yasb_bar(clip, monitor.work_area_size);
        let source = monitor.focused_workspace_idx();
        let sign = if dy < 0.0 { -1 } else { 1 };
        let target = if sign < 0 {
            (source + 1) % count
        } else {
            (source + count - 1) % count
        };
        let (Some(leaving), Some(entering)) = (
            monitor.workspaces().get(source),
            monitor.workspaces().get(target),
        ) else {
            return Ok(());
        };
        if leaving.maximized_window.is_some() || entering.maximized_window.is_some() {
            return Ok(());
        }
        // A keyboard transition is still the owner of these HWNDs until it finishes.
        if leaving
            .windows_on_show()
            .into_iter()
            .chain(entering.windows_on_show())
            .any(|window| {
                transition::is_entering(window.hwnd)
                    || transition::is_exiting(window.hwnd)
                    || crate::live_resize::is_dragging(window.hwnd)
            })
        {
            return Ok(());
        }
        let outgoing = preview_windows(leaving, clip, false);
        let incoming = preview_windows(entering, clip, true);
        let mut prepared = Vec::new();
        let entry_offset = -clip.bottom * sign;
        for (hwnd, rect) in incoming {
            crate::animation::native_dispatcher::NativeDispatcher::cancel_movement(hwnd);
            if WindowsApi::post_workspace_slide(hwnd, &shifted(rect, entry_offset)).is_ok() {
                prepared.push((hwnd, rect));
            }
        }
        // One shared, bounded staging budget. Never reveal a window at its old
        // coordinates. Slow clients stay cloaked until normal workspace restore.
        let staged = |&(hwnd, rect): &(isize, Rect)| {
            let target = shifted(rect, entry_offset);
            WindowsApi::window_rect(hwnd).is_ok_and(|actual| {
                actual.left.abs_diff(target.left) <= 1 && actual.top.abs_diff(target.top) <= 1
            })
        };
        if !prepared.iter().all(staged) {
            let (_, rx) = POSITIONED.get_or_init(|| crossbeam_channel::bounded(1));
            let deadline = std::time::Instant::now() + Duration::from_millis(12);
            STAGING.store(true, std::sync::atomic::Ordering::Relaxed);
            while std::time::Instant::now() < deadline && !prepared.iter().all(staged) {
                if rx.recv_deadline(deadline).is_err() {
                    break;
                }
            }
            STAGING.store(false, std::sync::atomic::Ordering::Relaxed);
        }
        prepared.retain(|pair| {
            if staged(pair) {
                return true;
            }
            let _ = WindowsApi::post_workspace_slide(pair.0, &pair.1);
            false
        });

        // Set the preview alpha while the destination surfaces are still cloaked.
        let preview_transparency = transparency_manager::prepare_workspace_preview(
            entering,
            prepared.iter().map(|&(hwnd, _)| hwnd),
        );
        // Parked columns have a thin visible edge for horizontal Pan. Suppress
        // that edge for the vertical gesture without changing Scrolling's viewport.
        let mut parked_outgoing = Vec::new();
        for (hwnd, on_left) in parked_preview_columns(leaving) {
            let window = Window::from(hwnd);
            if window.is_miminized()
                || !window.is_visible()
                || !window.is_cloaked().is_ok_and(|cloaked| !cloaked)
            {
                continue;
            }
            let Ok(rect) = WindowsApi::window_rect(hwnd) else {
                continue;
            };
            crate::animation::native_dispatcher::NativeDispatcher::cancel_movement(hwnd);
            crate::border_manager::set_held(hwnd, true);
            if WindowsApi::post_workspace_slide(hwnd, &outside_preview_edge(rect, clip, on_left))
                .is_ok()
            {
                parked_outgoing.push((hwnd, rect));
            } else {
                crate::border_manager::set_held(hwnd, false);
            }
        }
        self.workspace_pan_token = self.workspace_pan_token.wrapping_add(1);
        self.workspace_pan = Some(WorkspacePan {
            monitor: self.focused_monitor_idx(),
            source,
            target,
            token: self.workspace_pan_token,
            foreground: WindowsApi::foreground_window().ok(),
            top_bar,
            clip,
            motion: Motion {
                height: clip.bottom,
                sign,
                distance: 0.0,
            },
            release: ReleaseMotion::new(first_t),
            outgoing,
            parked_outgoing,
            incoming: prepared,
            preview_transparency,
            settling: None,
        });
        let pan = self
            .workspace_pan
            .as_ref()
            .expect("workspace pan was just installed");
        for &(hwnd, _) in pan.outgoing.iter().chain(&pan.incoming) {
            crate::animation::native_dispatcher::NativeDispatcher::cancel_movement(hwnd);
            crate::border_manager::set_held(hwnd, true);
        }
        for &(hwnd, _) in &pan.incoming {
            Window { hwnd }.restore_real(false);
        }
        pan.keep_bar_in_front();
        tracing::debug!(source, target, "interactive workspace preview started");
        Ok(())
    }

    pub(crate) fn workspace_pan_move(
        &mut self,
        dy: f64,
        t: f64,
        pressure: Option<f64>,
    ) -> eyre::Result<()> {
        let Some(pan) = self.workspace_pan.as_ref() else {
            return Ok(());
        };
        if !pan.matches(self) {
            return self.cancel_workspace_pan();
        }
        let Some(pan) = self
            .workspace_pan
            .as_mut()
            .filter(|pan| pan.settling.is_none())
        else {
            return Ok(());
        };
        let delta = pan.motion.push(dy);
        pan.release.record(t, delta, pressure);
        pan.keep_bar_in_front();
        let offset = pan.motion.offset();
        native_frame::follow_pan(pan.positions(offset), pan.bar_progress(offset));
        Ok(())
    }

    pub(crate) fn workspace_pan_release(&mut self) -> eyre::Result<()> {
        let Some(pan) = self
            .workspace_pan
            .as_mut()
            .filter(|pan| pan.settling.is_none())
        else {
            return Ok(());
        };
        let velocity = pan.release.velocity();
        let commit = pan.motion.commit(velocity);
        tracing::info!(
            source = pan.source,
            target = pan.target,
            offset = pan.motion.offset(),
            height = pan.motion.height,
            velocity,
            commit,
            "interactive workspace gesture released"
        );
        pan.settling = Some(commit);
        pan.keep_bar_in_front();
        let from = pan.motion.offset();
        let to = if commit {
            pan.motion.height * pan.motion.sign
        } else {
            0
        };
        let duration = crate::animation::workspace_transition_duration();
        let fraction = f64::from((to - from).abs()) / f64::from(pan.motion.height);
        let duration = duration
            .mul_f64(fraction.sqrt().max(0.40))
            .clamp(Duration::from_millis(40), Duration::from_millis(220));
        let positions = pan
            .positions(from)
            .into_iter()
            .zip(pan.positions(to))
            .map(|((hwnd, from), (_, to))| PanLanding {
                hwnd,
                from,
                to,
                layout: to,
            })
            .collect();
        let token = pan.token;
        native_frame::settle_workspace_pan(positions, duration, pan.bar_progress(to), move || {
            if let Some(wm) = MANAGER.get().and_then(Weak::upgrade)
                && let Err(error) = wm.lock().finish_workspace_pan(token)
            {
                tracing::warn!("failed to finish interactive workspace transition: {error}");
            }
        });
        Ok(())
    }

    pub(crate) fn cancel_workspace_pan(&mut self) -> eyre::Result<()> {
        self.finish_active_workspace_pan(false)
    }

    pub(crate) fn interrupt_workspace_pan_for_gesture(&mut self) -> eyre::Result<()> {
        let commit = self
            .workspace_pan
            .as_ref()
            .and_then(|pan| pan.settling)
            .unwrap_or(false);
        self.finish_active_workspace_pan(commit)
    }

    fn finish_workspace_pan(&mut self, token: u64) -> eyre::Result<()> {
        if let Some(pan) = self.workspace_pan.as_ref().filter(|pan| pan.token == token) {
            let commit = pan.settling.unwrap_or(false);
            self.finish_active_workspace_pan(commit)?;
        }
        Ok(())
    }

    fn finish_active_workspace_pan(&mut self, commit: bool) -> eyre::Result<()> {
        let Some(pan) = self.workspace_pan.take() else {
            return Ok(());
        };
        native_frame::cancel_pan();
        // Moving the foreground HWND off-screen can itself cause a focus
        // notification. Only the originating workspace and an explicit
        // interruption can invalidate the release decision.
        let commit = commit && pan.matches(self);
        // After cancel_pan the worker cannot post an older frame. Let the pill
        // hold the endpoint until the authoritative workspace snapshot arrives.
        if let Some(bar) = pan.bar_progress(0) {
            bar.post(if commit { 10001 } else { 10002 });
        }
        if commit {
            transition::remember_departure(
                pan.outgoing
                    .iter()
                    .chain(&pan.parked_outgoing)
                    .map(|&(hwnd, _)| hwnd),
            );
            // Preserve the old hotkey behavior, but only once the change is committed.
            if let Err(error) = self.minimize_floats_before_switch(pan.target) {
                tracing::warn!("could not minimize an outgoing floating window: {error}");
            }
        }
        let (hidden, visible) = if commit {
            (&pan.outgoing, &pan.incoming)
        } else {
            (&pan.incoming, &pan.outgoing)
        };
        for &(hwnd, _) in hidden {
            if WindowsApi::is_window(hwnd) && !WindowsApi::is_iconic(hwnd) {
                Window { hwnd }.hide();
            }
        }
        for &(hwnd, rect) in hidden.iter().chain(visible) {
            if WindowsApi::is_window(hwnd) && !WindowsApi::is_iconic(hwnd) {
                let _ = WindowsApi::post_workspace_slide(hwnd, &rect);
            }
            crate::border_manager::set_held(hwnd, false);
        }
        for &(hwnd, rect) in &pan.parked_outgoing {
            if WindowsApi::is_window(hwnd) && !WindowsApi::is_iconic(hwnd) {
                if commit {
                    Window::from(hwnd).hide();
                }
                let _ = WindowsApi::post_workspace_slide(hwnd, &rect);
            }
            crate::border_manager::set_held(hwnd, false);
        }

        if !commit {
            for &hwnd in &pan.preview_transparency {
                transparency_manager::release(hwnd);
            }
        }

        let handoff = if commit {
            let _in_place = crate::live_resize::InPlace::new();
            let focus = self.focus_workspace_towards(pan.target, None, |_| {});
            self.update_known_hwnds();
            let direction = if pan.motion.sign < 0 {
                CycleDirection::Next
            } else {
                CycleDirection::Previous
            };
            let published = crate::notify_subscribers(
                Notification {
                    event: NotificationEvent::Socket(SocketMessage::CycleFocusWorkspace(direction)),
                    state: State::from(&*self),
                },
                true,
            );
            focus.and(published)
        } else {
            Ok(())
        };
        // Converge client painting with the final hit-test geometry once at rest.
        for &(hwnd, _) in visible {
            WindowsApi::invalidate_window_surface(hwnd);
        }
        crate::border_manager::send_force_update();
        crate::transparency_manager::send_notification();
        crate::stackbar_manager::send_notification();
        pan.keep_bar_in_front();
        tracing::info!(
            source = pan.source,
            target = pan.target,
            commit,
            "interactive workspace preview completed"
        );
        handoff
    }

    // Self-generated show/uncloak notifications never get to decide the workspace.
    // Interrupt for actual activation or structural change and then let normal handling run.
    pub(crate) fn workspace_pan_event(
        &mut self,
        event: crate::window_manager_event::WindowManagerEvent,
    ) -> eyre::Result<bool> {
        use crate::window_manager_event::WindowManagerEvent::*;
        let Some(pan) = self.workspace_pan.as_ref() else {
            return Ok(false);
        };
        let hwnd = event.hwnd();
        let preview = pan.incoming.iter().any(|&(id, _)| id == hwnd);
        let participating = preview
            || pan
                .outgoing
                .iter()
                .chain(&pan.parked_outgoing)
                .any(|&(id, _)| id == hwnd);
        match event {
            Show(..) | Uncloak(..) if preview => return Ok(true),
            FocusChange(..) => {
                let foreground = WindowsApi::foreground_window().ok();
                if foreground == Some(hwnd)
                    && foreground != pan.foreground
                    && WindowsApi::mouse_button_is_down()
                {
                    tracing::info!(
                        "interactive workspace preview interrupted by a mouse focus change"
                    );
                    self.cancel_workspace_pan()?;
                } else {
                    // Ignore transient focus caused by the preview itself;
                    // the shell switcher has its own explicit interruption.
                    return Ok(true);
                }
            }
            event
                if participating
                    && match event {
                        Destroy(..) => !WindowsApi::is_window(hwnd),
                        Hide(..) => !WindowsApi::is_window_visible(hwnd),
                        Minimize(..) => WindowsApi::is_iconic(hwnd),
                        Maximize(..) => WindowsApi::is_zoomed(hwnd),
                        Unmanage(..) => true,
                        _ => false,
                    } =>
            {
                tracing::info!(
                    event = event.title(),
                    "interactive workspace window changed"
                );
                self.cancel_workspace_pan()?;
            }
            MoveResizeStart(..) => self.cancel_workspace_pan()?,
            _ => {}
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identify_only_the_reserved_top_bar_not_windows_or_popups() {
        let monitor = Rect {
            left: 0,
            top: 0,
            right: 3120,
            bottom: 2080,
        };
        let area = Rect {
            top: 68,
            bottom: 2012,
            ..monitor
        };
        let bar = Rect {
            bottom: 68,
            ..monitor
        };
        assert!(matches_top_appbar(bar, monitor, area));
        assert!(!matches_top_appbar(bar, monitor, monitor));
        assert!(!matches_top_appbar(
            Rect { right: 400, ..bar },
            monitor,
            area
        ));
        assert!(!matches_top_appbar(Rect { top: 70, ..bar }, monitor, area));
    }

    #[test]
    fn bar_motion_tracks_window_pixels_in_both_directions_and_during_settle() {
        for sign in [-1, 1] {
            let frame = BarProgress {
                hwnd: 0,
                route: 0,
                height: 2000,
                from: 500 * sign,
                to: 2000 * sign,
            };
            assert_eq!(frame.value(0.0), 2500);
            assert_eq!(frame.value(0.5), 9065);
            assert_eq!(frame.value(1.0), 10000);
            let back = BarProgress { to: 0, ..frame };
            assert_eq!(back.value(1.0), 0);
            assert!(back.value(0.5) < back.value(0.0));
        }
    }

    #[test]
    fn motion_reverses_before_release_and_commit_uses_the_remaining_distance() {
        let mut motion = Motion {
            height: 1600,
            sign: -1,
            distance: 0.0,
        };
        motion.push(-2.4);
        assert_eq!(motion.offset(), -960);
        assert!(motion.commit(0.0));
        motion.push(1.0);
        assert_eq!(motion.offset(), -560);
        assert!(!motion.commit(0.0));
        motion.push(2.0);
        assert_eq!(motion.offset(), 0);
        motion.push(-0.5);
        assert_eq!(motion.offset(), -200);
    }

    #[test]
    fn workspace_pan_flick_can_commit_below_half_and_reversal_can_cancel() {
        for sign in [-1, 1] {
            let mut motion = Motion {
                height: 1600,
                sign,
                distance: 0.0,
            };
            let mut release = ReleaseMotion::new(Some(0.0));
            let forward = f64::from(sign);
            let delta = motion.push(forward * 0.8);
            release.record(55.0, delta, Some(0.3));
            assert_eq!(motion.distance, 320.0);
            assert!(!motion.commit(0.0));
            assert!(motion.commit(release.velocity()));
            let delta = motion.push(-forward * 0.2);
            release.record(70.0, delta, Some(0.3));
            assert!(!motion.commit(release.velocity()));
        }
    }

    #[test]
    fn workspace_pan_pressure_can_break_a_close_release_decision() {
        let motion = Motion {
            height: 1600,
            sign: 1,
            distance: 480.0,
        };
        let mut light = ReleaseMotion::new(Some(0.0));
        let mut firm = ReleaseMotion::new(Some(0.0));
        light.record(100.0, 90.0, None);
        firm.record(100.0, 90.0, Some(0.8));
        assert!(!motion.commit(light.velocity()));
        assert!(motion.commit(firm.velocity()));
    }

    #[test]
    fn workspace_pan_commits_after_release_despite_unrelated_show_event() {
        use crate::window_manager_event::WindowManagerEvent;
        use crate::winevent::WinEvent;

        let (_, receiver) = crossbeam_channel::bounded(1);
        let socket =
            std::path::PathBuf::from(format!("workspace-pan-{}.sock", uuid::Uuid::new_v4()));
        let clip = Rect {
            left: 0,
            top: 0,
            right: 1600,
            bottom: 1000,
        };
        let mut wm = WindowManager::new(receiver, Some(socket.clone())).unwrap();
        let mut monitor = crate::monitor::new(
            0,
            clip,
            clip,
            "Test".into(),
            "Test".into(),
            "Test".into(),
            None,
        );
        monitor.focus_workspace(1).unwrap();
        monitor.focus_workspace(0).unwrap();
        wm.monitors_mut().push_back(monitor);
        wm.workspace_pan = Some(WorkspacePan {
            monitor: 0,
            source: 0,
            target: 1,
            token: 1,
            clip,
            foreground: None,
            top_bar: None,
            motion: Motion {
                height: clip.bottom,
                sign: -1,
                distance: 760.0,
            },
            release: ReleaseMotion::new(None),
            outgoing: vec![],
            parked_outgoing: vec![],
            incoming: vec![],
            preview_transparency: vec![],
            settling: None,
        });

        assert!(
            !wm.workspace_pan_event(WindowManagerEvent::Show(
                WinEvent::ObjectShow,
                Window { hwnd: 0 },
            ))
            .unwrap()
        );
        assert_eq!(wm.focused_workspace_idx().unwrap(), 0);
        wm.workspace_pan_release().unwrap();
        assert_eq!(wm.focused_workspace_idx().unwrap(), 0);
        wm.finish_workspace_pan(1).unwrap();
        assert_eq!(wm.focused_workspace_idx().unwrap(), 1);
        assert!(wm.workspace_pan.is_none());
        drop(wm);
        std::fs::remove_file(socket).unwrap();
    }

    #[test]
    fn vertical_preview_suppresses_parked_columns_on_their_own_screen_edges() {
        use crate::container::Container;
        use crate::{DefaultLayout, Layout};

        let clip = Rect {
            left: 100,
            top: 0,
            right: 1200,
            bottom: 800,
        };
        let mut workspace = Workspace {
            layout: Layout::Default(DefaultLayout::Scrolling),
            ..Workspace::default()
        };
        workspace.set_scrolling_columns(2);
        for hwnd in -30..=-25 {
            let mut container = Container::default();
            container.add_window(Window::from(hwnd));
            workspace.insert_container_at_idx(workspace.containers().len(), container);
        }
        for (index, expect_left, expect_right) in
            [(0, false, true), (3, true, true), (5, true, false)]
        {
            workspace.focus_container(index);
            workspace.layout_scrolling(&clip, 0);
            let parked = parked_preview_columns(&workspace).collect::<Vec<_>>();
            assert_eq!(parked.iter().any(|&(_, left)| left), expect_left);
            assert_eq!(parked.iter().any(|&(_, left)| !left), expect_right);
            for (_, on_left) in parked {
                let rect = Rect {
                    left: if on_left {
                        clip.left - 595
                    } else {
                        clip.left + clip.right - 5
                    },
                    top: 42,
                    right: 600,
                    bottom: 740,
                };
                assert!(intersects(rect, clip));
                let suppressed = outside_preview_edge(rect, clip, on_left);
                assert!(!intersects(suppressed, clip));
                assert_eq!(suppressed.top, rect.top);
                assert_eq!(suppressed.right, rect.right);
                assert_eq!(suppressed.bottom, rect.bottom);
            }
        }
    }

    #[test]
    fn preview_moves_both_workspaces_together_without_resizing_windows() {
        let rect = Rect {
            left: 20,
            top: 30,
            right: 700,
            bottom: 600,
        };
        let mut pan = WorkspacePan {
            monitor: 0,
            source: 0,
            target: 1,
            token: 1,
            clip: rect,
            foreground: None,
            top_bar: None,
            motion: Motion {
                height: 1000,
                sign: 1,
                distance: 0.0,
            },
            release: ReleaseMotion::new(None),
            outgoing: vec![(11, rect)],
            parked_outgoing: vec![(33, rect)],
            incoming: vec![(22, rect)],
            preview_transparency: vec![22],
            settling: None,
        };
        assert!(pan.preserves_preview_transparency(22));
        assert!(!pan.preserves_preview_transparency(11));
        pan.motion.push(2.0);
        let positions = pan.positions(pan.motion.offset());
        assert_eq!(
            positions,
            vec![(11, shifted(rect, 500)), (22, shifted(rect, -500))]
        );
        assert!(pan.motion.commit(0.0));
        pan.outgoing.clear();
        assert_eq!(pan.positions(1000), vec![(22, rect)]);
    }
}
