//! Layout and workspace animations composed from the original Windows HWNDs.
use crate::animation::lerp::Lerp;
use crate::animation::prefix::{AnimationPrefix, new_animation_key};
use crate::animation::{ANIMATION_MANAGER, RenderDispatcher, native_frame, transition};
use crate::core::{AnimationStyle, Rect};
use crate::window::Window;
use crate::{WindowsApi, border_manager, focus_manager, stackbar_manager, transparency_manager};
use color_eyre::eyre;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

// The animation manager registers after scheduling and releases before the final placement.
#[derive(Default)]
struct Pending {
    count: usize,
    current: u64,
}
static PENDING_POSITIONS: LazyLock<Mutex<HashMap<isize, Pending>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Move,
    SlideOut,
    SlideIn,
}

pub(crate) struct NativeDispatcher {
    mode: Mode,
    hwnd: isize,
    start: Rect,
    target: Rect,
    top: bool,
    style: AnimationStyle,
    slide_ticket: Option<u64>,
    revision: u64,
    entering_ready: AtomicBool,
}

impl NativeDispatcher {
    pub(crate) const PREFIX: AnimationPrefix = AnimationPrefix::Movement;

    pub(crate) fn new(
        hwnd: isize,
        start: Rect,
        target: Rect,
        top: bool,
        style: AnimationStyle,
    ) -> Self {
        Self::with_mode(Mode::Move, hwnd, start, target, top, style, None)
    }

    pub(crate) fn slide_out(
        hwnd: isize,
        start: Rect,
        target: Rect,
        style: AnimationStyle,
        ticket: u64,
    ) -> Self {
        Self::with_mode(
            Mode::SlideOut,
            hwnd,
            start,
            target,
            false,
            style,
            Some(ticket),
        )
    }

    pub(crate) fn slide_in(
        hwnd: isize,
        start: Rect,
        target: Rect,
        top: bool,
        style: AnimationStyle,
        ticket: u64,
    ) -> Self {
        Self::with_mode(Mode::SlideIn, hwnd, start, target, top, style, Some(ticket))
    }

    fn with_mode(
        mode: Mode,
        hwnd: isize,
        start: Rect,
        target: Rect,
        top: bool,
        style: AnimationStyle,
        slide_ticket: Option<u64>,
    ) -> Self {
        let revision = {
            let mut all = PENDING_POSITIONS.lock();
            let pending = all.entry(hwnd).or_default();
            pending.count += 1;
            pending.current = pending.current.wrapping_add(1);
            pending.current
        };
        Self {
            mode,
            hwnd,
            start,
            target,
            top,
            style,
            slide_ticket,
            revision,
            entering_ready: AtomicBool::new(false),
        }
    }

    pub(crate) fn position_pending(hwnd: isize) -> bool {
        PENDING_POSITIONS.lock().contains_key(&hwnd)
    }

    fn is_current(&self) -> bool {
        match self.slide_ticket {
            Some(ticket) => transition::owns_slide(self.hwnd, ticket),
            None => PENDING_POSITIONS
                .lock()
                .get(&self.hwnd)
                .is_some_and(|pending| pending.current == self.revision),
        }
    }

    fn finish_slide(&self) -> bool {
        self.slide_ticket
            .is_some_and(|ticket| transition::finish_slide(self.hwnd, ticket))
    }

    fn complete_enter(&self) {
        if !self.finish_slide() {
            return;
        }
        border_manager::set_held(self.hwnd, false);
        if !self.entering_ready.load(Ordering::Relaxed) {
            Window { hwnd: self.hwnd }.restore();
        }
        border_manager::send_notification(Some(self.hwnd));
        transition::focus_if_asked(self.hwnd);
    }

    fn hide_exit(&self) {
        if self.finish_slide() {
            border_manager::set_held(self.hwnd, false);
            Window { hwnd: self.hwnd }.hide();
            // Keep the last resting geometry for a later interactive preview,
            // especially for floating windows with no tiled layout rectangle.
            let _ = WindowsApi::complete_workspace_slide(self.hwnd, &self.start);
        }
    }

    pub(crate) fn supersede_move(hwnd: isize) {
        if let Some(pending) = PENDING_POSITIONS.lock().get_mut(&hwnd) {
            pending.current = pending.current.wrapping_add(1);
        }
    }

    pub(crate) fn cancel_movement(hwnd: isize) {
        crate::windows_api::chromium::forget(hwnd);
        Self::supersede_move(hwnd);
        let key = new_animation_key(Self::PREFIX, hwnd.to_string());
        if ANIMATION_MANAGER.lock().in_progress(&key) {
            crate::animation::engine::AnimationEngine::cancel(&key);
        }
    }

    fn notify_managers(&self) {
        if ANIMATION_MANAGER.lock().count_in_progress(Self::PREFIX) == 0 {
            if WindowsApi::foreground_window().ok() == Some(self.hwnd) {
                focus_manager::send_notification(self.hwnd);
            }
            stackbar_manager::STACKBAR_TEMPORARILY_DISABLED.store(false, Ordering::SeqCst);
            stackbar_manager::send_notification();
            transparency_manager::send_notification();
        }
    }
}

impl Drop for NativeDispatcher {
    fn drop(&mut self) {
        let mut pending = PENDING_POSITIONS.lock();
        if let Some(count) = pending.get_mut(&self.hwnd) {
            count.count -= 1;
            if count.count == 0 {
                pending.remove(&self.hwnd);
            }
        }
    }
}

impl RenderDispatcher for NativeDispatcher {
    fn get_animation_key(&self) -> String {
        new_animation_key(Self::PREFIX, self.hwnd.to_string())
    }

    fn pre_render(&self) -> eyre::Result<()> {
        if self.mode == Mode::SlideIn && self.is_current() {
            // Put the hidden real window off the display before revealing it.
            let same_size = WindowsApi::window_rect(self.hwnd).is_ok_and(|rect| {
                rect.right == self.start.right && rect.bottom == self.start.bottom
            });
            let ready = if same_size {
                WindowsApi::complete_workspace_slide(self.hwnd, &self.start).is_ok()
            } else {
                WindowsApi::position_window(self.hwnd, &self.start, self.top, false).is_ok()
            };
            if ready && self.is_current() {
                // Keep the transition's held state until the whole slide lands.
                Window { hwnd: self.hwnd }.restore_real(false);
                self.entering_ready.store(true, Ordering::Relaxed);
                if let Some(ticket) = self.slide_ticket {
                    transition::try_focus_on_entry(self.hwnd, ticket);
                }
            }
        }

        stackbar_manager::STACKBAR_TEMPORARILY_DISABLED.store(true, Ordering::SeqCst);
        stackbar_manager::send_notification();
        Ok(())
    }

    fn paces_with_compositor(&self) -> bool {
        true
    }

    fn render(&self, progress: f64) -> eyre::Result<()> {
        if self.mode == Mode::Move && crate::live_resize::tracked_by_pan(self.hwnd) {
            return Ok(());
        }
        if !self.is_current()
            || self.mode == Mode::SlideIn && !self.entering_ready.load(Ordering::Relaxed)
        {
            return Ok(());
        }
        // Final placement below owns the last frame, so it cannot be overtaken by
        // an asynchronous render request queued by this dispatcher at progress 1.
        if progress < 1.0 {
            let rect = self.start.lerp(self.target, progress, self.style);
            if self.slide_ticket.is_some() {
                native_frame::translate(self.hwnd, rect);
            } else {
                native_frame::position(self.hwnd, rect);
            }
        }
        Ok(())
    }

    fn post_render(&self) -> eyre::Result<()> {
        let refresh = self.mode != Mode::SlideOut
            && self.is_current()
            && !crate::live_resize::tracked_by_pan(self.hwnd);
        let result = match self.mode {
            Mode::Move if !self.is_current() || crate::live_resize::tracked_by_pan(self.hwnd) => {
                Ok(())
            }
            Mode::Move => WindowsApi::position_window(self.hwnd, &self.target, self.top, false),
            Mode::SlideOut => {
                self.hide_exit();
                Ok(())
            }
            Mode::SlideIn if !self.is_current() => Ok(()),
            Mode::SlideIn => {
                let result = if self.entering_ready.load(Ordering::Relaxed) {
                    WindowsApi::complete_workspace_slide(self.hwnd, &self.target)
                } else {
                    WindowsApi::position_window(self.hwnd, &self.target, self.top, false)
                };
                self.complete_enter();
                result
            }
        };
        if refresh && result.is_ok() {
            WindowsApi::invalidate_window_surface(self.hwnd);
        }
        border_manager::send_notification(Some(self.hwnd));
        self.notify_managers();
        result
    }

    fn cleanup_on_cancel(&self) {
        match self.mode {
            Mode::Move => {}
            Mode::SlideOut => self.hide_exit(),
            Mode::SlideIn => self.complete_enter(),
        }
        self.notify_managers();
    }
}

#[test]
fn superseded_moves_never_regain_ownership() {
    let hwnd = -15973;
    let make = || {
        NativeDispatcher::new(
            hwnd,
            Rect::default(),
            Rect::default(),
            false,
            AnimationStyle::Linear,
        )
    };
    let first = make();
    let second = make();
    assert!(!first.is_current() && second.is_current());
    drop(second);
    assert!(!first.is_current());
    let last = make();
    NativeDispatcher::supersede_move(hwnd);
    assert!(!last.is_current());
    drop((first, last));
    assert!(!NativeDispatcher::position_pending(hwnd));
}
