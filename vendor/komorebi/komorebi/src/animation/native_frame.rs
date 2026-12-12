//! Positions real HWNDs in one batch per frame and paces gesture frames on DWM.
use crate::WindowsApi;
use crate::animation::lerp::Lerp;
use crate::core::{AnimationStyle, Rect};
use parking_lot::{Condvar, Mutex};
use std::cell::RefCell;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

type Positions = Vec<(isize, Rect)>;

#[derive(Default)]
struct Frame {
    placements: Positions,
    translations: Positions,
}

thread_local! {
    static FRAME: RefCell<Option<Frame>> = const { RefCell::new(None) };
}

/// Layout-animation render calls on the same thread share a native position batch.
pub(crate) fn with_frame<T>(render: impl FnOnce() -> T) -> T {
    FRAME.with(|frame| *frame.borrow_mut() = Some(Frame::default()));
    let result = render();
    if let Some(frame) = FRAME.with(|frame| frame.borrow_mut().take()) {
        if !frame.placements.is_empty() {
            WindowsApi::position_animation_frame(&frame.placements);
        }
        if !frame.translations.is_empty() {
            WindowsApi::translate_workspace_frame(&frame.translations);
        }
    }
    result
}

pub(crate) fn position(hwnd: isize, rect: Rect) {
    if !FRAME.with(|frame| {
        if let Some(frame) = frame.borrow_mut().as_mut() {
            frame.placements.push((hwnd, rect));
            true
        } else {
            false
        }
    }) {
        WindowsApi::position_animation_frame(&[(hwnd, rect)]);
    }
}

pub(crate) fn translate(hwnd: isize, rect: Rect) {
    if !FRAME.with(|frame| {
        let mut frame = frame.borrow_mut();
        frame.as_mut().is_some_and(|frame| {
            frame.translations.push((hwnd, rect));
            true
        })
    }) {
        WindowsApi::translate_workspace_frame(&[(hwnd, rect)]);
    }
}

#[derive(Clone, Copy)]
enum PanView {
    Scrolling(Rect),
    Workspace(Option<crate::workspace_pan::BarProgress>),
}

enum PanFrame {
    Follow {
        positions: Positions,
        view: PanView,
    },
    Settle {
        positions: Vec<PanLanding>,
        started: Instant,
        duration: Duration,
        view: PanView,
    },
}

pub(crate) struct PanLanding {
    pub(crate) hwnd: isize,
    pub(crate) from: Rect,
    pub(crate) to: Rect,
    pub(crate) layout: Rect,
}

impl PanFrame {
    fn positions(&self) -> (Positions, bool, f64) {
        match self {
            Self::Follow { positions, .. } => (positions.clone(), true, 1.0),
            Self::Settle {
                positions,
                started,
                duration,
                ..
            } => {
                let progress = if duration.is_zero() {
                    1.0
                } else {
                    (started.elapsed().as_secs_f64() / duration.as_secs_f64()).min(1.0)
                };
                let positions = positions
                    .iter()
                    .map(|landing| {
                        let rect = if progress >= 1.0 {
                            landing.layout
                        } else {
                            landing
                                .from
                                .lerp(landing.to, progress, AnimationStyle::EaseOutCubic)
                        };
                        (landing.hwnd, rect)
                    })
                    .collect();
                (positions, progress >= 1.0, progress)
            }
        }
    }

    fn view(&self) -> PanView {
        match self {
            Self::Follow { view, .. } | Self::Settle { view, .. } => *view,
        }
    }
}

#[derive(Default)]
struct PanState {
    pending: Option<PanFrame>,
    revision: u64,
    completion: Option<Box<dyn FnOnce() + Send>>,
}

#[derive(Default)]
struct PanWorker {
    state: Mutex<PanState>,
    ready: Condvar,
}

static PAN_WORKER: OnceLock<PanWorker> = OnceLock::new();

fn pan_worker() -> &'static PanWorker {
    PAN_WORKER.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("native-pan-render".into())
            .spawn(|| {
                let worker = PAN_WORKER.get_or_init(PanWorker::default);
                loop {
                    let (revision, placements, completed, progress) = {
                        let mut state = worker.state.lock();
                        while state.pending.is_none() {
                            worker.ready.wait(&mut state);
                        }
                        let (positions, completed, progress) = state
                            .pending
                            .as_ref()
                            .map_or_else(|| (Vec::new(), true, 1.0), PanFrame::positions);
                        (state.revision, positions, completed, progress)
                    };
                    let placements: Positions = placements
                        .into_iter()
                        .filter(|(hwnd, _)| {
                            !crate::HIDDEN_HWNDS.lock().contains(hwnd)
                                && !crate::live_resize::is_dragging(*hwnd)
                        })
                        .collect();
                    let settled = {
                        let mut state = worker.state.lock();
                        if state.revision != revision {
                            continue;
                        }
                        // Keep this critical section to one asynchronous Win32 batch.
                        // The compositor wait must never run with either lock held.
                        let settled =
                            completed && matches!(state.pending, Some(PanFrame::Settle { .. }));
                        let view = state.pending.as_ref().map(PanFrame::view);
                        let submitted = if let Some(PanView::Scrolling(view)) = view {
                            WindowsApi::position_scrolling_pan_frame(&placements, &view, settled)
                        } else if settled {
                            WindowsApi::position_animation_endpoint(&placements);
                            true
                        } else {
                            WindowsApi::position_pan_frame(&placements)
                        };
                        if submitted && let Some(PanView::Workspace(Some(bar))) = view {
                            bar.publish(progress);
                        }
                        if completed && submitted {
                            state.pending = None;
                        }
                        settled && submitted
                    };
                    // SAFETY: DwmFlush takes no pointers and has no window ownership requirements.
                    if unsafe { windows::Win32::Graphics::Dwm::DwmFlush() }.is_err() {
                        std::thread::sleep(Duration::from_millis(8));
                    }
                    if settled {
                        let completion = {
                            let mut state = worker.state.lock();
                            if state.revision != revision {
                                continue;
                            }
                            state.completion.take()
                        };
                        // A completion may acquire the WM lock. Never call it with
                        // the compositor worker's state locked.
                        if let Some(complete) = completion {
                            complete();
                        } else {
                            for &(hwnd, _) in &placements {
                                WindowsApi::invalidate_window_surface(hwnd);
                            }
                            crate::transparency_manager::send_notification();
                        }
                    }
                }
            });
        PanWorker::default()
    })
}

fn submit_pan(frame: PanFrame, completion: Option<Box<dyn FnOnce() + Send>>) {
    let worker = pan_worker();
    let mut state = worker.state.lock();
    state.revision = state.revision.wrapping_add(1);
    state.pending = Some(frame);
    state.completion = completion;
    worker.ready.notify_one();
}

pub(crate) fn follow_pan(positions: Positions, bar: Option<crate::workspace_pan::BarProgress>) {
    submit_follow(positions, PanView::Workspace(bar));
}

pub(crate) fn follow_scrolling_pan(positions: Positions, view: Rect) {
    submit_follow(positions, PanView::Scrolling(view));
}

fn submit_follow(positions: Positions, view: PanView) {
    submit_pan(PanFrame::Follow { positions, view }, None);
}

pub(crate) fn settle_scrolling_pan(positions: Vec<PanLanding>, duration: Duration, view: Rect) {
    submit_settle(positions, duration, PanView::Scrolling(view), None);
}

pub(crate) fn settle_workspace_pan(
    positions: Vec<PanLanding>,
    duration: Duration,
    bar: Option<crate::workspace_pan::BarProgress>,
    completion: impl FnOnce() + Send + 'static,
) {
    submit_settle(
        positions,
        duration,
        PanView::Workspace(bar),
        Some(Box::new(completion)),
    );
}

fn submit_settle(
    positions: Vec<PanLanding>,
    duration: Duration,
    view: PanView,
    completion: Option<Box<dyn FnOnce() + Send>>,
) {
    submit_pan(
        PanFrame::Settle {
            positions,
            started: Instant::now(),
            duration,
            view,
        },
        completion,
    );
}

pub(crate) fn cancel_pan() -> bool {
    let Some(worker) = PAN_WORKER.get() else {
        return false;
    };
    let mut state = worker.state.lock();
    state.revision = state.revision.wrapping_add(1);
    state.completion = None;
    state.pending.take().is_some()
}

pub(crate) fn settling_to(hwnd: isize, target: &Rect) -> bool {
    PAN_WORKER.get().is_some_and(|worker| {
        let state = worker.state.lock();
        match &state.pending {
            Some(PanFrame::Settle { positions, .. }) => positions
                .iter()
                .any(|landing| landing.hwnd == hwnd && &landing.layout == target),
            _ => false,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_settle_callback_is_delivered_once_and_cancel_drops_old_callback() {
        let (old_tx, old_rx) = std::sync::mpsc::channel();
        settle_workspace_pan(Vec::new(), Duration::from_secs(10), None, move || {
            let _ = old_tx.send(());
        });
        assert!(cancel_pan());
        assert!(matches!(
            old_rx.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        ));

        let (new_tx, new_rx) = std::sync::mpsc::channel();
        settle_workspace_pan(Vec::new(), Duration::ZERO, None, move || {
            let _ = new_tx.send(());
        });
        assert_eq!(new_rx.recv_timeout(Duration::from_secs(3)), Ok(()));
        assert!(matches!(
            new_rx.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        ));
    }

    #[test]
    fn pan_preserves_window_dimensions_until_the_endpoint() {
        let from = Rect {
            left: 20,
            top: 30,
            right: 950,
            bottom: 700,
        };
        let to = Rect {
            left: -930,
            top: 30,
            right: 880,
            bottom: 680,
        };
        let duration = Duration::from_secs(10);
        let frame = PanFrame::Settle {
            positions: vec![PanLanding {
                hwnd: 42,
                from,
                to: Rect {
                    right: from.right,
                    bottom: from.bottom,
                    ..to
                },
                layout: to,
            }],
            started: Instant::now() - Duration::from_secs(5),
            duration,
            view: PanView::Workspace(None),
        };
        let (interim, completed, _) = frame.positions();
        assert!(!completed);
        assert!(interim[0].1.left < from.left);
        assert_eq!(interim[0].1.right, from.right);
        assert_eq!(interim[0].1.bottom, from.bottom);
        let final_frame = PanFrame::Settle {
            positions: vec![PanLanding {
                hwnd: 42,
                from,
                to: Rect {
                    right: from.right,
                    bottom: from.bottom,
                    ..to
                },
                layout: to,
            }],
            started: Instant::now(),
            duration: Duration::ZERO,
            view: PanView::Workspace(None),
        };
        assert_eq!(final_frame.positions(), (vec![(42, to)], true, 1.0));
    }
}
