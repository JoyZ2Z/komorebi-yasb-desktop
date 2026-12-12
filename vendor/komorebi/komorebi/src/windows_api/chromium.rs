//! Verify only suspected Chromium child offsets. No recurring timer and no
//! application resize. Never wait for the renderer on the WM thread.
use super::*;
use crate::animation::transition;
use std::sync::{
    LazyLock,
    atomic::{AtomicU64, Ordering},
};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetClientRect, GetParent};

#[derive(Clone, Copy, PartialEq)]
struct Surface {
    child: isize,
    parent_owner: (u32, u32),
    gpu_owner: (u32, u32),
    origin: POINT,
    client: RECT,
    rect: RECT,
}

impl Surface {
    fn same_target(self, other: Self) -> bool {
        self.child == other.child
            && self.parent_owner == other.parent_owner
            && self.gpu_owner == other.gpu_owner
            && self.origin == other.origin
            && self.client == other.client
    }

    fn should_repair(self, next: Self) -> bool {
        self.same_target(next)
            && self.rect.left == next.rect.left
            && self.rect.top == next.rect.top
            && displaced_surface(next.origin, next.client, next.rect)
    }
}

fn sample(hwnd: isize) -> Option<Surface> {
    if !WindowsApi::is_window(hwnd)
        || WindowsApi::is_iconic(hwnd)
        || !WindowsApi::is_window_visible(hwnd)
        || WindowsApi::real_window_class_w(hwnd).ok()? != "Chrome_WidgetWin_1"
        || crate::live_resize::is_dragging(hwnd)
        || crate::live_resize::tracked_by_pan(hwnd)
        || transition::is_entering(hwnd)
        || transition::is_exiting(hwnd)
        || WindowsApi::is_window_cloaked(hwnd).ok()?
    {
        return None;
    }
    let parent = HWND(hwnd as *mut _);
    let class = windows::core::w!("Intermediate D3D Window");
    let mut client = RECT::default();
    let mut origin = POINT::default();
    let mut rect = RECT::default();
    // SAFETY: output buffers are local, and the class is a static wide string.
    let child = unsafe {
        let child = FindWindowExW(Some(parent), None, class, PCWSTR::null()).ok()?;
        if !WindowsApi::is_window_visible(child.0 as isize) || GetParent(child).ok()? != parent {
            return None;
        }
        GetClientRect(parent, &mut client).ok()?;
        ClientToScreen(parent, &mut origin).ok().ok()?;
        GetWindowRect(child, &mut rect).ok()?;
        child.0 as isize
    };
    let parent_owner = WindowsApi::window_thread_process_id(hwnd);
    let gpu_owner = WindowsApi::window_thread_process_id(child);
    if [parent_owner.0, parent_owner.1, gpu_owner.0, gpu_owner.1].contains(&0) {
        return None;
    }
    Some(Surface {
        child,
        parent_owner,
        gpu_owner,
        origin,
        client,
        rect,
    })
}

static NEXT: AtomicU64 = AtomicU64::new(1);
static CHECKS: LazyLock<parking_lot::Mutex<std::collections::HashMap<isize, u64>>> =
    LazyLock::new(Default::default);

pub(crate) fn forget(hwnd: isize) {
    if let Some(checks) = LazyLock::get(&CHECKS) {
        checks.lock().remove(&hwnd);
    }
}

struct Check(isize, u64);
impl Drop for Check {
    fn drop(&mut self) {
        let mut checks = CHECKS.lock();
        if checks.get(&self.0) == Some(&self.1) {
            checks.remove(&self.0);
        }
    }
}

pub(crate) struct AfterResize(pub(crate) isize);
impl Drop for AfterResize {
    fn drop(&mut self) {
        observe(self.0);
    }
}

pub(crate) fn observe(hwnd: isize) {
    let Some(first) = sample(hwnd) else { return };
    if first.origin.x == first.rect.left && first.origin.y == first.rect.top {
        forget(hwnd);
        return;
    }
    let check = {
        let mut checks = CHECKS.lock();
        if checks.contains_key(&hwnd) || checks.len() >= 8 {
            return;
        }
        let ticket = NEXT.fetch_add(1, Ordering::Relaxed);
        checks.insert(hwnd, ticket);
        Check(hwnd, ticket)
    };
    // Only anomalies schedule work. A failed spawn also drops the ticket.
    if let Err(error) = std::thread::Builder::new()
        .name("surface-check".into())
        .spawn(move || {
            recheck(check, first);
        })
    {
        tracing::debug!("surface verification unavailable: {error}");
    }
}

fn recheck(check: Check, first: Surface) {
    let hwnd = check.0;
    std::thread::sleep(std::time::Duration::from_millis(24));
    let Some(next) = sample(hwnd) else { return };
    if !first.should_repair(next)
        || sample(hwnd) != Some(next)
        || CHECKS.lock().get(&hwnd) != Some(&check.1)
    {
        return;
    }
    let flags = SetWindowPosition::NO_SIZE
        | SetWindowPosition::NO_ACTIVATE
        | SetWindowPosition::NO_Z_ORDER
        | SetWindowPosition::NO_OWNER_Z_ORDER
        | SetWindowPosition::ASYNC_WINDOW_POS;
    if let Err(e) = WindowsApi::set_window_pos(
        HWND(next.child as *mut _),
        &Rect::default(),
        HWND_TOP,
        flags.bits(),
    ) {
        tracing::debug!("surface alignment failed: {e}");
        return;
    }
    std::thread::sleep(std::time::Duration::from_millis(32));
    if CHECKS.lock().get(&hwnd) == Some(&check.1)
        && let Some(last) = sample(hwnd)
        && next.same_target(last)
        && displaced_surface(last.origin, last.client, last.rect)
    {
        tracing::debug!("Chromium child still displaced after one correction, hwnd={hwnd}");
    }
}

#[test]
fn stale_or_replaced_surfaces_are_ignored() {
    let probe = Surface {
        child: 17,
        parent_owner: (5, 6),
        gpu_owner: (7, 8),
        origin: POINT { x: 120, y: 10 },
        client: RECT {
            left: 0,
            top: 0,
            right: 600,
            bottom: 700,
        },
        rect: RECT {
            left: 100,
            top: 10,
            right: 700,
            bottom: 710,
        },
    };
    assert!(probe.should_repair(probe));
    assert!(!probe.should_repair(Surface { child: 18, ..probe }));
    assert!(!probe.should_repair(Surface {
        gpu_owner: (7, 9),
        ..probe
    }));
    assert!(!probe.should_repair(Surface {
        parent_owner: (9, 6),
        ..probe
    }));
    assert!(!probe.should_repair(Surface {
        origin: POINT { x: 100, y: 10 },
        ..probe
    }));
    assert!(!probe.should_repair(Surface {
        rect: RECT {
            right: 800,
            ..probe.rect
        },
        ..probe
    }));
}

fn displaced_surface(origin: POINT, client: RECT, surface: RECT) -> bool {
    client.right > 0
        && client.bottom > 0
        && surface.right.checked_sub(surface.left) == Some(client.right)
        && surface.bottom.checked_sub(surface.top) == Some(client.bottom)
        && (surface.left != origin.x || surface.top != origin.y)
}

#[test]
fn only_correct_displaced_full_client_surfaces() {
    let origin = POINT { x: 1576, y: 79 };
    let client = RECT {
        left: 0,
        top: 0,
        right: 1538,
        bottom: 1988,
    };
    let surface = |x, y| RECT {
        left: x,
        top: y,
        right: x + 1538,
        bottom: y + 1988,
    };
    assert!(displaced_surface(origin, client, surface(1556, 79)));
    assert!(displaced_surface(origin, client, surface(1576, 141)));
    assert!(!displaced_surface(origin, client, surface(1576, 79)));
    assert!(!displaced_surface(
        origin,
        client,
        RECT {
            right: 3100,
            ..surface(1556, 79)
        }
    ));
    assert!(!displaced_surface(origin, RECT::default(), RECT::default()));
}
