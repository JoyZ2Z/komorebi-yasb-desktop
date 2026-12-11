use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DWMWA_WINDOW_CORNER_PREFERENCE};
use windows::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, HRGN, NULLREGION, RGN_DIFF,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LWIN, VK_RWIN};
use windows::Win32::UI::WindowsAndMessaging::GetShellWindow;

use crate::DEFAULT_CONTAINER_PADDING;
use crate::border_manager::{BORDER_OFFSET, BORDER_WIDTH};
use crate::window::Window;
use crate::windows_api::WindowsApi;
use crate::workspace::{Workspace, WorkspaceLayer};

#[derive(Clone, Copy, Debug, PartialEq)]
struct Frame {
    bounds: RECT,
    radius: i32,
}

fn visible(hwnd: isize) -> bool {
    Window::from(hwnd).is_visible()
        && !WindowsApi::is_iconic(hwnd)
        && WindowsApi::is_window_cloaked(hwnd).is_ok_and(|cloaked| !cloaked)
}

fn frame(hwnd: isize) -> Option<Frame> {
    if !visible(hwnd) {
        return None;
    }
    let mut bounds = RECT::default();
    WindowsApi::dwm_get_window_attribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut bounds).ok()?;
    if bounds.left >= bounds.right || bounds.top >= bounds.bottom {
        return None;
    }
    let mut corner = 0_u32;
    let _ = WindowsApi::dwm_get_window_attribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &mut corner);
    let radius = if corner == 1 || WindowsApi::is_zoomed(hwnd) {
        0
    } else if corner == 3 {
        4
    } else {
        8
    };
    // SAFETY: This lookup only reads DPI for a window whose visible frame we just read.
    let dpi = unsafe { GetDpiForWindow(HWND(hwnd as *mut _)) }.max(96);
    Some(Frame {
        bounds,
        radius: (radius * dpi).div_ceil(96) as i32,
    })
}

struct Region(HRGN);

impl Drop for Region {
    fn drop(&mut self) {
        // SAFETY: Each non-null handle is uniquely owned by this Region.
        let _ = unsafe { DeleteObject(self.0.into()) };
    }
}

impl Frame {
    fn region(self) -> Option<Region> {
        let RECT {
            left,
            top,
            right,
            bottom,
        } = self.bounds;
        // SAFETY: GDI takes coordinates and returns a newly allocated region.
        let handle = unsafe {
            if self.radius == 0 {
                CreateRectRgn(left, top, right, bottom)
            } else {
                CreateRoundRectRgn(
                    left,
                    top,
                    right + 1,
                    bottom + 1,
                    self.radius * 2,
                    self.radius * 2,
                )
            }
        };
        (!handle.0.is_null()).then(|| Region(handle))
    }
}

fn fully_covered(target: Frame, covers: impl IntoIterator<Item = Frame>) -> bool {
    let Some(remaining) = (Frame {
        radius: 0,
        ..target
    })
    .region() else {
        return false;
    };
    for cover in covers {
        let Some(cover) = cover.region() else {
            return false;
        };
        // SAFETY: Both regions stay live, and GDI allows the destination to be a source.
        let result = unsafe {
            CombineRgn(
                Some(remaining.0),
                Some(remaining.0),
                Some(cover.0),
                RGN_DIFF,
            )
        };
        if result.0 <= NULLREGION.0 {
            return result == NULLREGION;
        }
    }
    false
}

fn interior_seams(tiles: &[Frame], limit: i32) -> Vec<Frame> {
    let mut seams = Vec::new();
    for (idx, first) in tiles.iter().enumerate() {
        for second in &tiles[idx + 1..] {
            for vertical in [false, true] {
                let ranges = |f: &Frame| {
                    let r = f.bounds;
                    if vertical {
                        (r.top, r.bottom, r.left + f.radius, r.right - f.radius)
                    } else {
                        (r.left, r.right, r.top + f.radius, r.bottom - f.radius)
                    }
                };
                let a = ranges(first);
                let b = ranges(second);
                let (near, far) = if a.0 <= b.0 { (a, b) } else { (b, a) };
                let cross_start = near.2.max(far.2);
                let cross_end = near.3.min(far.3);
                if (1..=limit).contains(&(far.0 - near.1)) && cross_end > cross_start {
                    let bounds = if vertical {
                        RECT {
                            left: cross_start,
                            right: cross_end,
                            top: near.1,
                            bottom: far.0,
                        }
                    } else {
                        RECT {
                            left: near.1,
                            right: far.0,
                            top: cross_start,
                            bottom: cross_end,
                        }
                    };
                    seams.push(Frame { bounds, radius: 0 });
                }
            }
        }
    }
    seams
}

fn covered_in_z_order(entries: &[(isize, Frame, bool)], gap: i32) -> HashMap<isize, Frame> {
    let mut tiles = Vec::new();
    let mut seams = None;
    let mut covered = HashMap::new();
    for &(hwnd, frame, tiled) in entries {
        if tiled {
            tiles.push(frame);
            seams = None;
        } else if fully_covered(frame, tiles.iter().copied())
            || (gap > 0
                && tiles.len() > 1
                && fully_covered(
                    frame,
                    tiles.iter().copied().chain(
                        seams
                            .get_or_insert_with(|| interior_seams(&tiles, gap))
                            .iter()
                            .copied(),
                    ),
                ))
        {
            covered.insert(hwnd, frame);
        }
    }
    covered
}

fn coverage(workspace: &Workspace, foreground: isize, gap: i32) -> Option<HashMap<isize, Frame>> {
    let tiles: HashSet<_> = if let Some(window) = workspace.maximized_window {
        [window.hwnd].into()
    } else if let Some(container) = &workspace.monocle_container {
        container
            .focused_window()
            .map(|window| window.hwnd)
            .into_iter()
            .collect()
    } else {
        workspace
            .containers()
            .iter()
            .filter_map(|c| c.focused_window().map(|w| w.hwnd))
            .collect()
    };
    if !tiles.contains(&foreground) {
        return None;
    }
    let mut frames: HashMap<_, _> = workspace
        .floating_windows()
        .iter()
        .filter_map(|window| {
            (!tiles.contains(&window.hwnd))
                .then(|| frame(window.hwnd))
                .flatten()
                .map(|f| (window.hwnd, (f, false)))
        })
        .collect();
    if frames.is_empty() {
        return None;
    }
    frames.extend(
        tiles
            .into_iter()
            .filter_map(|hwnd| frame(hwnd).map(|f| (hwnd, (f, true)))),
    );
    if !frames.contains_key(&foreground) {
        return None;
    }
    let mut order = Vec::new();
    let mut hwnd = WindowsApi::top_window().ok()?;
    let mut visited = HashSet::new();
    for _ in 0..1024 {
        if !visited.insert(hwnd) {
            return None;
        }
        if let Some((frame, tiled)) = frames.remove(&hwnd) {
            order.push((hwnd, frame, tiled));
            if frames.is_empty() {
                return Some(covered_in_z_order(&order, gap));
            }
        }
        hwnd = WindowsApi::next_window(hwnd).ok()?;
    }
    None
}

pub(crate) fn minimize_covered(workspace: &Workspace, hwnd: isize) {
    let Some(tick) = WindowsApi::last_input_tick() else {
        return;
    };
    let same_focus = || {
        WindowsApi::foreground_window().ok() == Some(hwnd)
            && WindowsApi::last_input_tick() == Some(tick)
    };
    if !workspace.tile || !same_focus() {
        return;
    }
    let padding = workspace
        .container_padding
        .unwrap_or_else(|| DEFAULT_CONTAINER_PADDING.load(Ordering::Relaxed));
    let gap = 2
        * (padding + BORDER_WIDTH.load(Ordering::Relaxed) + BORDER_OFFSET.load(Ordering::Relaxed))
            .max(0);
    if let Some(first) = coverage(workspace, hwnd, gap)
        && !first.is_empty()
        && same_focus()
        && let Some(confirmed) = coverage(workspace, hwnd, gap)
    {
        for (target, bounds) in confirmed {
            if !same_focus() {
                break;
            }
            if first.get(&target) == Some(&bounds) && frame(target) == Some(bounds) && same_focus()
            {
                WindowsApi::minimize_without_activating(target);
            }
        }
    }
}

pub(crate) fn recover_focus(workspace: &Workspace, hwnd: isize) {
    let selected = workspace
        .monocle_container
        .as_ref()
        .or_else(|| workspace.focused_container())
        .and_then(|container| container.focused_window());
    // SAFETY: These reads neither activate windows nor simulate keystrokes.
    let shell = unsafe { GetShellWindow() }.0 as isize;
    let win_key_down = unsafe {
        GetAsyncKeyState(i32::from(VK_LWIN.0)) < 0 || GetAsyncKeyState(i32::from(VK_RWIN.0)) < 0
    };
    if !workspace.tile
        || workspace.layer != WorkspaceLayer::Floating
        || !workspace.floating_windows().is_empty()
        || workspace.maximized_window.is_some()
        || selected.is_none_or(|selected| selected.hwnd != hwnd)
        || WindowsApi::alt_is_down()
        || win_key_down
        || !visible(hwnd)
    {
        return;
    }
    let before = WindowsApi::foreground_window().ok();
    if before == Some(hwnd)
        || before.is_some_and(|active| {
            active != shell
                && visible(active)
                && !Window::from(active)
                    .class()
                    .is_ok_and(|class| matches!(class.as_str(), "Progman" | "WorkerW"))
        })
    {
        return;
    }
    if WindowsApi::foreground_window().ok() == before && visible(hwnd) {
        let _ = Window::from(hwnd).focus(false);
    }
}

#[test]
fn requires_tiles_above_the_float_and_only_bridges_narrow_interior_seams() {
    let rect = |left, right| Frame {
        bounds: RECT {
            left,
            right,
            top: 10,
            bottom: 90,
        },
        radius: 0,
    };
    let left = (1, rect(0, 100), true);
    let right = (2, rect(114, 214), true);
    let float = (3, rect(90, 124), false);
    assert!(covered_in_z_order(&[left, right, float], 14).contains_key(&3));
    assert!(!covered_in_z_order(&[left, float, right], 14).contains_key(&3));
    assert!(!covered_in_z_order(&[left, right, float], 13).contains_key(&3));
    assert!(!covered_in_z_order(&[left, right, (3, rect(90, 220), false)], 14).contains_key(&3));
}
