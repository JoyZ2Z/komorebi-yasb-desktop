#![deny(clippy::unwrap_used, clippy::expect_used)]

use crate::DATA_DIR;
use crate::HIDING_BEHAVIOUR;
use crate::HidingBehaviour;
use crate::NotificationEvent;
use crate::Window;
use crate::WindowManager;
use crate::WindowManagerEvent;
use crate::border_manager;
use crate::notify_subscribers;
use crate::winevent::WinEvent;

use crossbeam_channel::Receiver;
use crossbeam_channel::Sender;
use lazy_static::lazy_static;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::Duration;

lazy_static! {
    pub static ref HWNDS_CACHE: Arc<Mutex<HashMap<isize, (usize, usize)>>> =
        Arc::new(Mutex::new(HashMap::new()));
}

pub struct ReaperNotification(pub HashMap<isize, (usize, usize)>);

static CHANNEL: OnceLock<(Sender<ReaperNotification>, Receiver<ReaperNotification>)> =
    OnceLock::new();

pub fn channel() -> &'static (Sender<ReaperNotification>, Receiver<ReaperNotification>) {
    CHANNEL.get_or_init(|| crossbeam_channel::bounded(50))
}

fn event_tx() -> Sender<ReaperNotification> {
    channel().0.clone()
}

fn event_rx() -> Receiver<ReaperNotification> {
    channel().1.clone()
}

pub fn send_notification(hwnds: HashMap<isize, (usize, usize)>) {
    if event_tx().try_send(ReaperNotification(hwnds)).is_err() {
        tracing::warn!("channel is full; dropping notification")
    }
}

pub fn listen_for_notifications(
    wm: Arc<Mutex<WindowManager>>,
    known_hwnds: HashMap<isize, (usize, usize)>,
) {
    watch_for_orphans(known_hwnds);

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

fn handle_notifications(wm: Arc<Mutex<WindowManager>>) -> color_eyre::Result<()> {
    tracing::info!("listening");

    let receiver = event_rx();

    for notification in receiver {
        let orphan_hwnds = notification.0;
        let mut wm = wm.lock();
        let hiding_behaviour = *HIDING_BEHAVIOUR.lock();

        let mut update_borders = false;

        for (hwnd, (m_idx, w_idx)) in orphan_hwnds.iter() {
            if wm.known_hwnds.get(hwnd) != Some(&(*m_idx, *w_idx)) {
                continue;
            }
            let window = Window::from(*hwnd);
            if !is_orphan(window, hiding_behaviour) {
                // The window became visible after the reaper queued the event.
                HWNDS_CACHE.lock().insert(*hwnd, (*m_idx, *w_idx));
                continue;
            }
            if let Some(monitor) = wm.monitors_mut().get_mut(*m_idx) {
                let focused_workspace_idx = monitor.focused_workspace_idx();

                if let Some(workspace) = monitor.workspaces_mut().get_mut(*w_idx) {
                    // Remove orphan window
                    if let Err(error) = workspace.remove_window(*hwnd) {
                        tracing::warn!(
                            "error reaping orphan window ({}) on monitor: {}, workspace: {}. Error: {}",
                            hwnd,
                            m_idx,
                            w_idx,
                            error,
                        );
                    }

                    if focused_workspace_idx == *w_idx {
                        // If this is not a focused workspace there is no need to update the
                        // workspace or the borders. That will already be done when the user
                        // changes to this workspace.
                        workspace.update()?;
                        update_borders = true;
                    }
                    tracing::info!(
                        "reaped orphan window ({}) on monitor: {}, workspace: {}",
                        hwnd,
                        m_idx,
                        w_idx,
                    );
                }
            }

            crate::transparency_manager::release(*hwnd);
            wm.known_hwnds.remove(hwnd);

            notify_subscribers(
                crate::Notification {
                    event: NotificationEvent::WindowManager(WindowManagerEvent::Destroy(
                        WinEvent::ObjectDestroy,
                        window,
                    )),
                    state: wm.as_ref().into(),
                },
                true,
            )?;
        }

        if update_borders {
            border_manager::send_notification(None);
        }

        // Save to file
        let hwnd_json = DATA_DIR.join("komorebi.hwnd.json");
        let file = OpenOptions::new()
            .write(true)
            .truncate(true)
            .create(true)
            .open(hwnd_json)?;

        serde_json::to_writer_pretty(&file, &wm.known_hwnds.keys().collect::<Vec<_>>())?;
    }

    Ok(())
}

// Coalesce shell hide/destroy bursts. A low-rate fallback still covers
// applications that disappear without a WinEvent.
static WAKE: OnceLock<(Sender<()>, Receiver<()>)> = OnceLock::new();

pub(crate) fn wake() {
    if let Some((tx, _)) = WAKE.get() {
        let _ = tx.try_send(());
    }
}

#[test]
fn orphan_wake_bursts_are_bounded() {
    let pair = WAKE.get_or_init(|| crossbeam_channel::bounded(1));
    for _ in 0..100 {
        wake();
    }
    assert_eq!(pair.1.len(), 1);
    assert!(pair.1.try_recv().is_ok());
}

fn watch_for_orphans(known_hwnds: HashMap<isize, (usize, usize)>) {
    // Cache current hwnds
    {
        let mut cache = HWNDS_CACHE.lock();
        *cache = known_hwnds;
    }

    std::thread::spawn(move || {
        loop {
            match find_orphans() {
                Ok(()) => {
                    tracing::warn!("restarting finished thread");
                }
                Err(error) => {
                    if cfg!(debug_assertions) {
                        tracing::error!("restarting failed thread: {:?}", error)
                    } else {
                        tracing::error!("restarting failed thread: {}", error)
                    }
                }
            }
        }
    });
}

#[allow(deprecated)]
fn is_orphan(window: Window, hiding_behaviour: HidingBehaviour) -> bool {
    // Some apps leave invisible native handles alive when their window closes.
    // With Hide, an invisible handle can legitimately belong to another workspace.
    !window.is_window()
        || (!window.is_visible() && !matches!(hiding_behaviour, HidingBehaviour::Hide))
}

fn find_orphans() -> color_eyre::Result<()> {
    tracing::info!("watching");

    loop {
        let (_, rx) = WAKE.get_or_init(|| crossbeam_channel::bounded(1));
        if rx.recv_timeout(Duration::from_secs(1)).is_ok() {
            std::thread::sleep(Duration::from_millis(20));
            let _ = rx.try_recv();
        }
        let hiding_behaviour = *HIDING_BEHAVIOUR.lock();

        let mut cache = HWNDS_CACHE.lock();
        let mut orphan_hwnds = HashMap::new();

        for (hwnd, (m_idx, w_idx)) in cache.iter() {
            let window = Window::from(*hwnd);

            if is_orphan(window, hiding_behaviour) {
                orphan_hwnds.insert(window.hwnd, (*m_idx, *w_idx));
            }
        }

        if !orphan_hwnds.is_empty() {
            // Update reaper cache
            cache.retain(|h, _| !orphan_hwnds.contains_key(h));

            // Never wait for capacity while holding the cache needed by the receiver.
            drop(cache);
            event_tx().send(ReaperNotification(orphan_hwnds))?;
        }
    }
}
