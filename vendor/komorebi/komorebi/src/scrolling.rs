//! The glue between a [`Workspace`] and the strip of columns of the Scrolling layout.
//!
//! Everything that does not touch Windows lives in [`komorebi_layouts::scrolling`] and the
//! `komorebi-scrolling` crate, so that every komorebi shares it. What is here is what needs a
//! [`Workspace`]: a container is a tile in the strip, and is known to it by its id.

use crate::WINDOW_HANDLING_BEHAVIOUR;
use crate::animation::ANIMATION_ENABLED_GLOBAL;
use crate::animation::ANIMATION_ENABLED_PER_ANIMATION;
use crate::animation::ANIMATION_MANAGER;
use crate::animation::native_dispatcher::NativeDispatcher;
use crate::animation::prefix::AnimationPrefix;
use crate::container::Container;
use crate::core::DefaultLayout;
use crate::core::Layout;
use crate::core::LayoutOptions;
use crate::core::OperationDirection;
use crate::core::Rect;
use crate::core::ScrollingLayoutOptions;
use crate::core::Sizing;
use crate::core::WindowHandlingBehaviour;
use crate::window::Window;
use crate::windows_api::WindowsApi;
use crate::workspace::Workspace;
use color_eyre::eyre;
use komorebi_layouts::scrolling;
use komorebi_layouts::scrolling::ScrollingPlacement;
use komorebi_scrolling::ColumnRecord;
use komorebi_scrolling::ColumnWidth;
use komorebi_scrolling::Options;
use komorebi_scrolling::ScrollingSpace;
use komorebi_scrolling::Visibility;
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::atomic::Ordering;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ScrollingWidthTarget {
    container_id: String,
    hwnd: isize,
    rect: Rect,
    width: i32,
    previous_widths: Vec<i32>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ScrollingMinWidth {
    container_id: String,
    width: i32,
}

#[derive(Debug, Clone, PartialEq)]
struct MinimizedTile {
    container: String,
    window_index: usize,
    column: Vec<String>,
    width: Option<ColumnRecord>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct ScrollingMinimized {
    slots: HashMap<isize, MinimizedTile>,
    // Neither these slots nor their window handles are part of the layout or its IPC state.
    order: Vec<String>,
}

impl ScrollingMinimized {
    pub(crate) fn contains(&self, hwnd: isize) -> bool {
        self.slots.contains_key(&hwnd)
    }

    pub(crate) fn forget(&mut self, hwnd: isize) {
        if self.slots.remove(&hwnd).is_some() && self.slots.is_empty() {
            self.order.clear();
        }
    }

    // Incorporate real moves and new containers while retaining slots for missing containers.
    fn reconcile_order(&mut self, live: &[String]) {
        let missing: HashSet<_> = self.slots.values().map(|slot| &slot.container).collect();
        let known: HashSet<_> = self.order.iter().cloned().collect();
        let mut existing = live.iter().filter(|id| known.contains(*id));
        self.order.retain_mut(|id| {
            if live.contains(id) {
                if let Some(current) = existing.next() {
                    id.clone_from(current);
                }
                true
            } else {
                missing.contains(id)
            }
        });
        for (idx, id) in live.iter().enumerate().rev() {
            if !known.contains(id) {
                let at = live
                    .get(idx + 1)
                    .and_then(|next| self.order.iter().position(|key| key == next))
                    .unwrap_or(self.order.len());
                self.order.insert(at, id.clone());
            }
        }
    }
}

/// What the layout options of a workspace come to for the model.
pub(crate) fn scrolling_options(layout_options: Option<LayoutOptions>) -> Options {
    scrolling::scrolling_options(layout_options)
}

/// How much wider than its column a window can be before it is taken to refuse to be narrower.
const WIDTH_TOLERANCE: i32 = 16;
const PREVIOUS_WIDTH_TOLERANCE: u32 = 2;

/// A fullscreen surface has chosen the monitor's bounds itself. Its width is
/// not a response to the tile's latest placement, even after animations settle.
fn measurable_width_excess(actual: &Rect, placed: &Rect, monitors: &[Rect]) -> Option<i32> {
    let excess = actual.right - placed.right;
    if excess <= WIDTH_TOLERANCE {
        return None;
    }

    const FULLSCREEN_TOLERANCE: u32 = 2;
    let fullscreen = monitors.iter().any(|monitor| {
        actual.left.abs_diff(monitor.left) <= FULLSCREEN_TOLERANCE
            && actual.top.abs_diff(monitor.top) <= FULLSCREEN_TOLERANCE
            && (actual.left + actual.right).abs_diff(monitor.left + monitor.right)
                <= FULLSCREEN_TOLERANCE
            && (actual.top + actual.bottom).abs_diff(monitor.top + monitor.bottom)
                <= FULLSCREEN_TOLERANCE
    });

    (!fullscreen).then_some(excess)
}

/// Whether what windows say about their size can be trusted to be what they will stay at: their
/// moves are done by the time they are asked, and none is being animated.
fn window_sizes_are_settled() -> bool {
    matches!(
        WINDOW_HANDLING_BEHAVIOUR.load(),
        WindowHandlingBehaviour::Sync
    ) && ANIMATION_MANAGER.lock().count() == 0
}

/// How much of a window that has scrolled out of view is left on the screen, so that it has an
/// edge to slide back in from.
const PARKED_VISIBLE_PIXELS: i32 = 5;

/// Where a window with this rectangle rests when the strip says how much of it is in view.
///
/// A window that scrolled out of view comes to rest at the edge of the screen that it left by,
/// with a few pixels of it still on screen, and keeps its size, so that nothing has to be resized
/// to bring it back and an animation back into view is short. One that is partly or wholly in
/// view is where the strip puts it.
pub(crate) fn parked(rect: Rect, visibility: Visibility, work_area: &Rect) -> Rect {
    match visibility {
        Visibility::OffLeft => Rect {
            left: work_area.left - rect.right + PARKED_VISIBLE_PIXELS,
            ..rect
        },
        Visibility::OffRight => Rect {
            left: work_area.left + work_area.right - PARKED_VISIBLE_PIXELS,
            ..rect
        },
        _ => rect,
    }
}

/// Whether two rectangles have any area in common.
fn overlaps(a: &Rect, b: &Rect) -> bool {
    a.left < b.left + b.right
        && b.left < a.left + a.right
        && a.top < b.top + b.bottom
        && b.top < a.top + a.bottom
}

/// The monitors other than the one that has the work area, which is the one that contains it.
pub(crate) fn other_monitors(work_area: &Rect, monitors: &[Rect]) -> Vec<Rect> {
    monitors
        .iter()
        .filter(|monitor| {
            !(monitor.left <= work_area.left
                && monitor.top <= work_area.top
                && monitor.left + monitor.right >= work_area.left + work_area.right
                && monitor.top + monitor.bottom >= work_area.top + work_area.bottom)
        })
        .copied()
        .collect()
}

/// Cut a rectangle down to what is inside the work area.
pub(crate) fn clamp_to_work_area(rect: &mut Rect, work_area: &Rect) {
    if rect.left < work_area.left {
        rect.right -= work_area.left - rect.left;
        rect.left = work_area.left;
    }

    let right_edge = work_area.left + work_area.right;
    if rect.left + rect.right > right_edge {
        rect.right = right_edge - rect.left;
    }

    if rect.top < work_area.top {
        rect.bottom -= work_area.top - rect.top;
        rect.top = work_area.top;
    }

    let bottom_edge = work_area.top + work_area.bottom;
    if rect.top + rect.bottom > bottom_edge {
        rect.bottom = bottom_edge - rect.top;
    }
}

/// Where a window rests, and whether it has to be hidden to rest there, when `others` are the
/// other monitors.
///
/// A window is seen on whichever monitor it overlaps. One that rests or overhangs past an edge that
/// another monitor is next to would be seen there, so a window that scrolled out of view is hidden
/// instead of parked, and a window that is partly in view is made narrower to fit the work area.
/// Without a monitor next to it, the window is where [`parked`] puts it.
pub(crate) fn rest(
    rect: Rect,
    visibility: Visibility,
    work_area: &Rect,
    others: &[Rect],
) -> (Rect, bool) {
    let at = parked(rect, visibility, work_area);
    let seen_elsewhere = others.iter().any(|monitor| overlaps(&at, monitor));

    match visibility {
        Visibility::Visible => (at, false),
        Visibility::Clipped if seen_elsewhere => {
            let mut clamped = at;
            clamp_to_work_area(&mut clamped, work_area);
            (clamped, false)
        }
        Visibility::OffLeft | Visibility::OffRight if seen_elsewhere => (at, true),
        _ => (at, false),
    }
}

/// Whether a window that is about to be put where the strip says should be shown first, because it
/// was hidden when it went out of view past an edge with another monitor next to it.
///
/// Only the window that is showing in its container is: the others are the tabs at the back of a
/// stack, which are hidden because they are at the back, and showing them would put them in front
/// of the one that is in front, and the system would take the one that was shown for the one that
/// was chosen.
pub(crate) fn should_restore_when_placed(
    window: isize,
    focused_in_container: Option<isize>,
    hidden: &[isize],
) -> bool {
    focused_in_container == Some(window) && hidden.contains(&window)
}

/// Whether windows that are moved are animated to where they go.
pub(crate) fn animations_enabled() -> bool {
    ANIMATION_ENABLED_GLOBAL.load(Ordering::SeqCst)
        || ANIMATION_ENABLED_PER_ANIMATION
            .lock()
            .get(&AnimationPrefix::Movement)
            .is_some_and(|enabled| *enabled)
}

impl Workspace {
    /// Pair each requested width with the window that actually received it.
    pub(crate) fn record_scrolling_width_targets(&mut self, hidden: &[bool], parked: &[bool]) {
        let mut prior: HashMap<_, _> = self
            .scrolling_width_targets
            .drain(..)
            .map(|target| (target.hwnd, target))
            .collect();
        let Some(space) = self.scrolling.as_ref() else {
            return;
        };

        for (idx, (container, rect)) in self
            .containers
            .elements()
            .iter()
            .zip(&self.latest_layout)
            .enumerate()
        {
            if hidden.get(idx).copied().unwrap_or_default()
                || parked.get(idx).copied().unwrap_or_default()
            {
                continue;
            }
            if let Some(window) = container.focused_window()
                && let Some(width) = space.column_width(&container.id)
            {
                let width = width.round() as i32;
                // Several placements can be queued before the window reports new
                // bounds. None of their widths can establish a new minimum.
                let mut previous_widths = Vec::new();
                if let Some(old) = prior.remove(&window.hwnd)
                    && old.container_id == container.id
                {
                    previous_widths = old.previous_widths;
                    if old.rect.right != rect.right && !previous_widths.contains(&old.rect.right) {
                        previous_widths.push(old.rect.right);
                    }
                }
                self.scrolling_width_targets.push(ScrollingWidthTarget {
                    container_id: container.id.clone(),
                    hwnd: window.hwnd,
                    rect: *rect,
                    width,
                    previous_widths,
                });
            }
        }
    }

    /// Only the windows currently shown in a column can set its inferred floor.
    fn sync_scrolling_width_limits(&mut self) {
        let Some(space) = self.scrolling.as_mut() else {
            return;
        };
        let containers = self.containers.elements();
        self.scrolling_min_widths.retain(|hwnd, minimum| {
            containers.iter().any(|container| {
                container.id == minimum.container_id && container.contains_window(*hwnd)
            })
        });

        let mut columns: HashMap<String, Option<i32>> = HashMap::new();
        for container in containers {
            let Some(column) = space.column_of(&container.id) else {
                continue;
            };
            let minimum = columns.entry(column[0].clone()).or_default();
            if let Some(window) = container.focused_window()
                && let Some(learned) = self.scrolling_min_widths.get(&window.hwnd)
            {
                *minimum = Some(minimum.unwrap_or_default().max(learned.width));
            }
        }

        for (id, minimum) in columns {
            if let Some((previous, maximum)) = space.width_limits(&id)
                && previous != minimum
            {
                space.set_width_limits(&id, minimum, maximum);
            }
        }
    }

    /// Learn from what windows turned out to be when they were sent to where the layout put them,
    /// which is that some of them are wider than the layout said and will not be any narrower.
    ///
    /// A column is never made narrower than the window in it needs, and everything after it is
    /// placed where it ends. Only ever wider: what an app will not do is a fact about the app, and
    /// a limit that came and went would make the strip bounce between two layouts.
    ///
    /// `around_window` is what a column takes up around its window on either side, and the strip
    /// is `viewport_width` wide. Returns whether any column changed.
    pub(crate) fn adopt_actual_widths(
        &mut self,
        around_window: i32,
        viewport_width: i32,
        monitors: &[Rect],
    ) -> bool {
        // a window that is still on its way, or whose move was only asked for, is not what it
        // is going to be, and taking its size for a minimum would make the column too wide for good
        if !window_sizes_are_settled() {
            return false;
        }

        self.adopt_settled_scrolling_widths(around_window, viewport_width, monitors, |hwnd| {
            if WindowsApi::is_zoomed(hwnd) || WindowsApi::is_iconic(hwnd) {
                return None;
            }
            WindowsApi::window_rect(hwnd).ok()
        })
    }

    fn adopt_settled_scrolling_widths(
        &mut self,
        around_window: i32,
        viewport_width: i32,
        monitors: &[Rect],
        mut measure: impl FnMut(isize) -> Option<Rect>,
    ) -> bool {
        let Some(space) = self.scrolling.as_ref() else {
            return false;
        };

        let mut adopted = false;

        for target in &mut self.scrolling_width_targets {
            // Stack/unstack may replace the front window or make it a new
            // container, and consume/expel can give an existing tile a new width.
            let same_target = self.containers.elements().iter().any(|container| {
                container.id == target.container_id
                    && container
                        .focused_window()
                        .is_some_and(|window| window.hwnd == target.hwnd)
            });
            if !same_target
                || NativeDispatcher::position_pending(target.hwnd)
                || crate::live_resize::is_dragging(target.hwnd)
                || crate::live_resize::tracked_by_pan(target.hwnd)
                || crate::animation::native_frame::settling_to(target.hwnd, &target.rect)
                || crate::HIDDEN_HWNDS.lock().contains(&target.hwnd)
                || space
                    .column_width(&target.container_id)
                    .is_none_or(|width| width.round() as i32 != target.width)
            {
                continue;
            }
            let Some(actual) = measure(target.hwnd).filter(|actual| {
                // A resize response should still be at the requested origin.
                actual.left.abs_diff(target.rect.left) <= WIDTH_TOLERANCE as u32
                    && actual.top.abs_diff(target.rect.top) <= WIDTH_TOLERANCE as u32
            }) else {
                continue;
            };
            // DWM can still report the previous allocation after the native resize returns.
            if actual.right - target.rect.right <= WIDTH_TOLERANCE {
                target.previous_widths.clear();
                continue;
            }
            if target
                .previous_widths
                .iter()
                .any(|width| actual.right.abs_diff(*width) <= PREVIOUS_WIDTH_TOLERANCE)
            {
                continue;
            }
            let Some(excess) = measurable_width_excess(&actual, &target.rect, monitors) else {
                continue;
            };
            target.previous_widths.clear();

            let needed = (target.width + excess)
                .min(viewport_width)
                .max(around_window);

            if self
                .scrolling_min_widths
                .get(&target.hwnd)
                .is_some_and(|minimum| {
                    minimum.container_id == target.container_id && minimum.width >= needed
                })
            {
                continue;
            }

            tracing::info!(
                "a window in column {} is {excess}px wider than the {}px that it was placed at, so the column will not be narrower than {needed}px",
                target.container_id,
                target.rect.right
            );

            self.scrolling_min_widths.insert(
                target.hwnd,
                ScrollingMinWidth {
                    container_id: target.container_id.clone(),
                    width: needed,
                },
            );
            adopted = true;
        }

        if adopted {
            self.sync_scrolling_width_limits();
        }
        adopted
    }

    /// Whether the workspace is laid out as a strip of columns.
    pub(crate) fn is_scrolling(&self) -> bool {
        matches!(self.layout, Layout::Default(DefaultLayout::Scrolling))
    }

    pub(crate) fn remember_scrolling_minimize(&mut self, hwnd: isize) {
        if !self.is_scrolling() {
            return;
        }
        let Some(container) = self
            .container_idx_for_window(hwnd)
            .and_then(|idx| self.containers().get(idx))
        else {
            return;
        };
        let id = container.id.clone();
        let window_index = container.idx_for_window(hwnd).unwrap_or_default();
        let live = self.scrolling_ids();
        self.scrolling_minimized.reconcile_order(&live);
        let mut column = self
            .scrolling
            .as_ref()
            .and_then(|space| space.column_of(&id))
            .unwrap_or_else(|| vec![id.clone()]);
        // A sibling minimized earlier may already be absent from the real column.
        for slot in self.scrolling_minimized.slots.values() {
            if slot.column.contains(&id) {
                column.extend(
                    slot.column
                        .iter()
                        .filter(|member| !live.contains(member))
                        .cloned(),
                );
            }
        }
        let width = self
            .scrolling
            .as_ref()
            .and_then(|space| space.column_record(&id));
        self.scrolling_minimized.slots.insert(
            hwnd,
            MinimizedTile {
                container: id,
                window_index,
                column,
                width,
            },
        );
    }

    pub(crate) fn restore_scrolling_minimized(&mut self, window: Window) -> bool {
        if !self.scrolling_minimized.contains(window.hwnd) || !self.is_scrolling() {
            return false;
        }
        let live = self.scrolling_ids();
        self.scrolling_minimized.reconcile_order(&live);
        let Some(slot) = self.scrolling_minimized.slots.remove(&window.hwnd) else {
            return false;
        };
        let order = &self.scrolling_minimized.order;
        let at = order
            .iter()
            .position(|id| id == &slot.container)
            .unwrap_or(order.len());
        let before = &order[..at];
        let after = order.get(at + 1..).unwrap_or_default();
        let locate = |id: &String| live.iter().position(|current| current == id);

        if let Some(idx) = locate(&slot.container) {
            let container = &mut self.containers_mut()[idx];
            let index = slot.window_index.min(container.windows().len());
            container.windows_mut().insert(index, window);
            container.focus_window(index);
            container.load_focused_window();
            self.focus_container(idx);
        } else {
            let mut insertion = after
                .iter()
                .find_map(locate)
                .or_else(|| before.iter().rev().find_map(locate).map(|idx| idx + 1))
                .unwrap_or(live.len());
            let sibling = after
                .iter()
                .find(|id| slot.column.contains(id) && live.contains(id))
                .map(|id| (id, false))
                .or_else(|| {
                    before
                        .iter()
                        .rev()
                        .find(|id| slot.column.contains(id) && live.contains(id))
                        .map(|id| (id, true))
                });
            let join = sibling.and_then(|(sibling, after_sibling)| {
                let column = self.scrolling.as_ref()?.column_of(sibling)?;
                let tile_index =
                    column.iter().position(|id| id == sibling)? + usize::from(after_sibling);
                insertion = locate(sibling)? + usize::from(after_sibling);
                Some((sibling.clone(), tile_index))
            });

            let id = slot.container;
            let mut container = Container::default();
            container.id.clone_from(&id);
            container.add_window(window);
            let actual = self.insert_container_at_idx(insertion, container);
            if let Some(space) = &mut self.scrolling {
                if let Some((sibling, index)) = join.filter(|_| actual == insertion) {
                    space.restore_tile(&sibling, id, index);
                } else if let Some(width) = slot.width {
                    space.arrive(id, width);
                }
            }
        }
        if self.scrolling_minimized.slots.is_empty() {
            self.scrolling_minimized.order.clear();
        }
        true
    }

    fn scrolling_ids(&self) -> Vec<String> {
        self.containers()
            .iter()
            .map(|container| container.id.clone())
            .collect()
    }

    /// Set how many columns the Scrolling layout shows at once, keeping every other layout option.
    pub fn set_scrolling_columns(&mut self, columns: usize) {
        let mut options = self.layout_options.unwrap_or(LayoutOptions {
            scrolling: None,
            grid: None,
            column_ratios: None,
            row_ratios: None,
        });

        match &mut options.scrolling {
            Some(scrolling) => scrolling.columns = columns,
            None => {
                options.scrolling = Some(ScrollingLayoutOptions {
                    columns,
                    center_focused_column: None,
                });
            }
        }

        self.layout_options = Some(options);
    }

    /// Make the space match the containers, and the focus, as they are now.
    fn sync_scrolling(&mut self, viewport: komorebi_scrolling::Viewport) {
        let options = scrolling_options(self.effective_layout_options());
        let ids = self.scrolling_ids();
        let focused = self
            .focused_container()
            .map(|container| container.id.clone());

        scrolling::sync(
            &mut self.scrolling,
            options,
            viewport,
            &ids,
            focused.as_ref(),
        );
    }

    /// Say what the column of the container at this index was given, as it is about to be taken
    /// out of the workspace, for the workspace that it is put in to find.
    pub(crate) fn note_scrolling_departure(&self, idx: usize) {
        if let Some(space) = &self.scrolling
            && let Some(container) = self.containers().get(idx)
            && let Some(record) = space.column_record(&container.id)
        {
            scrolling::note_departure(&container.id, record);
        }
    }

    /// Make the space match the containers and the focus as they are now, for a space that is
    /// there to be made to match.
    ///
    /// This is for a change that is about to be made to the containers, and that the space is
    /// going to be told about directly. The space has to know what there is before it is told
    /// what goes.
    pub(crate) fn sync_scrolling_containers(&mut self) {
        let ids = self.scrolling_ids();
        let focused = self
            .focused_container()
            .map(|container| container.id.clone());

        if let Some(space) = self.scrolling.as_mut() {
            scrolling::tell_of_arrivals(space, &ids);
            space.reconcile(&ids, focused.as_ref());
        }
    }

    /// Give focus to what the strip says should have it after the container `removed` has gone,
    /// and tell whether the strip had anything to say.
    ///
    /// Focus goes back to the column that the closed one was opened next to, if nothing has
    /// moved focus since, and otherwise to the column that takes its place on the right. Focus that
    /// is not on the closed column stays where it is. This is not what the other layouts do, which
    /// always move focus to the left.
    pub(crate) fn focus_after_scrolling_removal(&mut self, removed: &str) -> bool {
        let Some(space) = self.scrolling.as_mut() else {
            return false;
        };

        if !space.remove_column(&removed.to_string()) {
            return false;
        }

        // a container is a tile, and the strip says where in reading order the one that has focus
        // is, which is the index of the container
        if let Some(idx) = space.active_tile_index() {
            self.focus_container(idx);
        }

        true
    }

    /// Where every container goes in `work_area`, from left to right, with `container_padding`
    /// taken off every side of each.
    pub(crate) fn layout_scrolling(
        &mut self,
        work_area: &Rect,
        container_padding: i32,
    ) -> Vec<ScrollingPlacement> {
        self.sync_scrolling(scrolling::viewport_of(work_area));
        if let Some(space) = self.scrolling.as_mut() {
            space.set_focus_inset(
                container_padding + self.globals.border_offset + self.globals.border_width,
            );
        }
        self.sync_scrolling_width_limits();

        let Some(space) = &self.scrolling else {
            return Vec::new();
        };
        let placements = scrolling::place(space, work_area, container_padding);

        // Windows owns the dragged HWND until release. Lay out its neighbours
        // against the real edge, even if normal fit/centering moved the strip.
        if let Some((hwnd, actual_left)) = crate::live_resize::resize_preview_anchor()
            && let Some(idx) = self.container_idx_for_window(hwnd)
            && let Some(placement) = placements.get(idx)
        {
            let tile_left =
                placement.rect.left + self.globals.border_offset + self.globals.border_width;
            if tile_left != actual_left {
                // Preview coordinates do not feed the committed Scrolling model.
                let mut preview = space.clone();
                preview.pan_by(f64::from(actual_left - tile_left));
                return scrolling::place(&preview, work_area, container_padding);
            }
        }

        placements
    }

    /// Where the container that a new window gets goes, if the strip has a say: after the last
    /// tile of the column that has focus.
    ///
    /// A new window is a column of its own beside the focused one, and not a tile in the middle of
    /// it, which is what the container after the focused one would be if the column has other
    /// tiles below.
    pub(crate) fn scrolling_insertion_idx(&self) -> Option<usize> {
        if !self.is_scrolling() {
            return None;
        }

        let space = self.scrolling.as_ref()?;
        let focused = self.focused_container()?.id.clone();
        let last = space.column_of(&focused)?.pop()?;

        self.containers()
            .iter()
            .position(|container| container.id == last)
            .map(|idx| idx + 1)
    }

    /// Where focus would go from the focused container in this direction, in the strip as it is
    /// now, or `None` if it would not go anywhere.
    ///
    /// Left and right are the neighbouring columns, and focus goes to the tile that had it last
    /// in the one it arrives at. Up and down are the tiles of the focused column, and stop at
    /// the ends.
    pub(crate) fn scrolling_idx_for_direction(
        &self,
        direction: OperationDirection,
    ) -> Option<usize> {
        // the strip may not have heard about everything that happened since the last layout, so
        // this goes by a copy of it that has
        let mut probe = self.scrolling.clone()?;
        let ids = self.scrolling_ids();
        let focused = self
            .focused_container()
            .map(|container| container.id.clone());
        probe.reconcile(&ids, focused.as_ref());

        let moved = match direction {
            OperationDirection::Left => probe.focus_left(),
            OperationDirection::Right => probe.focus_right(),
            OperationDirection::Up => probe.focus_up(),
            OperationDirection::Down => probe.focus_down(),
        };

        if moved {
            probe.active_tile_index()
        } else {
            None
        }
    }

    /// Make the order of the containers the order of the tiles of the strip, and focus the tile
    /// that the strip says has it.
    ///
    /// Most of what the strip does leaves the order alone. What moves a tile past another does
    /// not, and the list of containers is what is true, so it is made to match.
    fn apply_scrolling_order(&mut self) {
        let Some(space) = self.scrolling.as_ref() else {
            return;
        };

        let order = space.ids();
        let focused = space.active_tile_index();

        let containers = self.containers_mut();
        let mut containers_in_order: Vec<_> = containers.drain(..).collect();
        containers_in_order.sort_by_key(|container| {
            order
                .iter()
                .position(|id| *id == container.id)
                .unwrap_or(usize::MAX)
        });
        containers.extend(containers_in_order);

        if let Some(idx) = focused {
            self.focus_container(idx);
        }

        // resize adjustments are not used in this layout, and must not follow a container
        // to where it no longer is
        self.resize_dimensions = vec![None; self.containers().len()];
    }

    /// Make the space agree with which container has focus, and give back the id of that
    /// container, for a command that is about the focused column.
    ///
    /// There is nothing to do until a layout has made the space, and in a layout that is not
    /// Scrolling.
    fn focused_scrolling_column(&mut self) -> Option<String> {
        if !self.is_scrolling() || self.scrolling.is_none() {
            return None;
        }

        self.sync_scrolling_containers();

        self.focused_container()
            .map(|container| container.id.clone())
    }

    /// Move the focused column one place to the left or right, or the focused tile one place up
    /// or down in its column, and tell whether anything moved.
    ///
    /// A column moves with all of its tiles.
    pub(crate) fn move_scrolling(&mut self, direction: OperationDirection) -> bool {
        let Some(id) = self.focused_scrolling_column() else {
            return false;
        };

        let Some(space) = self.scrolling.as_mut() else {
            return false;
        };

        let moved = match direction {
            OperationDirection::Up => space.move_tile_up(),
            OperationDirection::Down => space.move_tile_down(),
            OperationDirection::Left | OperationDirection::Right => match space.position(&id) {
                Some(at) => {
                    let to = match direction {
                        OperationDirection::Left => at.checked_sub(1),
                        _ => Some(at + 1).filter(|to| *to < space.len()),
                    };

                    match to {
                        Some(to) => {
                            space.move_column(&id, to);
                            true
                        }
                        None => false,
                    }
                }
                None => false,
            },
        };

        if moved {
            self.apply_scrolling_order();
        }

        moved
    }

    /// Take the neighbouring tile on one side into the focused column: the first tile of the
    /// column on the right to the bottom of it, or the last tile of the column on the left to the
    /// top of it. Up and down mean nothing here.
    pub(crate) fn consume_scrolling(&mut self, direction: OperationDirection) {
        if self.focused_scrolling_column().is_none() {
            return;
        }

        let Some(space) = self.scrolling.as_mut() else {
            return;
        };

        let changed = match direction {
            OperationDirection::Left => space.consume_left(),
            OperationDirection::Right => space.consume_right(),
            OperationDirection::Up | OperationDirection::Down => false,
        };

        if changed {
            self.apply_scrolling_order();
        }
    }

    /// Take the focused tile out of its column and put it in a column of its own on the right.
    pub(crate) fn expel_scrolling(&mut self) {
        if self.focused_scrolling_column().is_none() {
            return;
        }

        let Some(space) = self.scrolling.as_mut() else {
            return;
        };

        if space.expel() {
            self.apply_scrolling_order();
        }
    }

    /// Stack the windows of the focused column in one tile, or spread the stack in the focused tile
    /// out into the tiles of a column, whichever it is, and tell whether there was anything to do.
    ///
    /// A column of several tiles becomes one tile that is a stack of all of their windows, in the
    /// order that they were in, with the window that had focus still showing. A tile that is a stack
    /// becomes a column of a tile for each of its windows, in the order of its tabs, with focus on
    /// the window that had it. Either way the column keeps its width, but the heights that its tiles
    /// were given are not remembered for when it is toggled back.
    pub(crate) fn toggle_scrolling_column_stack(&mut self) -> eyre::Result<bool> {
        let Some(id) = self.focused_scrolling_column() else {
            return Ok(false);
        };

        let Some(column) = self
            .scrolling
            .as_ref()
            .and_then(|space| space.column_of(&id))
        else {
            return Ok(false);
        };

        if column.len() > 1 {
            self.stack_scrolling_column(&column);

            return Ok(true);
        }

        Ok(self.unstack_scrolling_column())
    }

    /// Put the windows of all of the containers with these ids in the first of them, in order.
    fn stack_scrolling_column(&mut self, column: &[String]) {
        let focused_window = self
            .focused_container()
            .and_then(Container::focused_window)
            .map(|window| window.hwnd);

        let mut windows = vec![];
        for id in &column[1..] {
            if let Some(idx) = self.containers().iter().position(|c| c.id == *id)
                && let Some(container) = self.remove_container_by_idx(idx)
            {
                windows.extend(container.windows().iter().copied());
            }
        }

        let Some(idx) = self.containers().iter().position(|c| c.id == column[0]) else {
            return;
        };

        if let Some(container) = self.containers_mut().get_mut(idx) {
            for window in windows {
                container.add_window(window);
            }

            // the window that had focus is the one that is showing
            if let Some(focused) = focused_window
                && let Some(at) = container.idx_for_window(focused)
            {
                container.focus_window(at);
            }

            if !cfg!(test) {
                container.load_focused_window();
            }
        }

        self.focus_container(idx);
    }

    /// Put each of the windows of the focused container in a container of its own, in the same
    /// column, and tell whether it had more than one.
    fn unstack_scrolling_column(&mut self) -> bool {
        let idx = self.focused_container_idx();

        let Some(container) = self.containers_mut().get_mut(idx) else {
            return false;
        };

        if container.windows().len() < 2 {
            return false;
        }

        let focused = container.focused_window().map(|window| window.hwnd);
        let first_id = container.id.clone();

        let mut windows: Vec<_> = container.windows_mut().drain(..).collect();
        let rest = windows.split_off(1);
        container.windows_mut().extend(windows);
        container.focus_window(0);

        // the window that stays was one of the tabs, and may be the one that was out of sight, so
        // it is put where it is shown as well, or its column is left empty until focus reaches it
        container.restore();

        // the strip is about to be told that there are more containers than it has columns for,
        // and so each of them is a column, until they are put in this one
        let mut count = 0;
        for (offset, window) in rest.into_iter().enumerate() {
            let mut container = Container::default();
            container.add_window(window);

            // it was one of the tabs that were out of sight, and has to be put where it is shown
            container.restore();

            self.insert_container_at_idx(idx + 1 + offset, container);
            count += 1;
        }

        // inserting a container gives it focus, and the strip scrolls to bring the focused column
        // into view, which it would do for a column that is only there until it is put in this
        // one, and then not scroll back. Focus stays on the column that they are put in.
        self.focus_container(idx);
        self.sync_scrolling_containers();

        if let Some(space) = self.scrolling.as_mut() {
            space.focus(&first_id);
            for _ in 0..count {
                space.consume_right();
            }
        }

        // focus is on the tile that had the window that had it
        let focused_idx = focused
            .and_then(|focused| self.container_idx_for_window(focused))
            .unwrap_or(idx);
        self.focus_container(focused_idx);

        true
    }

    /// Put every column back to the width that the `columns` option gives, which forgets every
    /// width that was set by resizing, by a preset, or by taking the full width, and every window
    /// back to an equal share of the height of its column. The narrowest that windows were found
    /// to accept is forgotten as well.
    ///
    /// The focused column stays where it is on screen unless it has to scroll to stay in view.
    pub(crate) fn reset_scrolling_sizes(&mut self) {
        self.scrolling_width_targets.clear();
        self.scrolling_min_widths.clear();
        if let Some(space) = self.scrolling.as_mut() {
            space.reset_widths();
            space.reset_heights();

            // what windows were found to refuse is forgotten too, to be found out again if it is
            // still so: a limit that was learned wrongly would otherwise survive the one command
            // that is there to put everything back
            for id in space.ids() {
                space.set_width_limits(&id, None, None);
            }
        }
    }

    /// Make the focused column as wide as the screen, or give it back the width that it had.
    pub(crate) fn toggle_scrolling_full_width(&mut self) {
        if let Some(id) = self.focused_scrolling_column()
            && let Some(space) = self.scrolling.as_mut()
        {
            space.toggle_full_width(&id);
        }
    }

    /// Make the focused column as wide as it can be without scrolling anything else out of view,
    /// which is to fill the room that the columns in view leave. Only the Scrolling layout has
    /// columns to expand.
    pub(crate) fn expand_scrolling_column(&mut self) {
        if self.is_scrolling()
            && self.focused_scrolling_column().is_some()
            && let Some(space) = self.scrolling.as_mut()
        {
            space.expand_to_available_width();
        }
    }

    /// Start moving the strip across the screen by hand, and give back the strip as it is, for
    /// putting it back if the pan is given up. Only the Scrolling layout has a strip to move, and
    /// not before a layout has made it.
    pub(crate) fn begin_scrolling_pan(&mut self) -> Option<ScrollingSpace<String>> {
        if !self.is_scrolling() || self.scrolling.is_none() {
            return None;
        }

        self.sync_scrolling_containers();

        let space = self.scrolling.as_mut()?;
        let saved = space.clone();
        space.begin_pan();

        Some(saved)
    }

    /// Move the strip by `dx` pixels on the screen, to the right if it is positive. Nothing else
    /// changes: not which container has focus, nor the width of any.
    pub(crate) fn pan_scrolling(&mut self, dx: f64) {
        if let Some(space) = self.scrolling.as_mut() {
            space.pan_by(dx);
        }
    }

    pub(crate) fn pan_scrolling_within_view(&mut self, dx: f64) {
        if let Some(space) = self.scrolling.as_mut() {
            space.pan_within_view(dx);
        }
    }

    /// Let go of the strip, going at `velocity` pixels a second on the screen, to the right if it
    /// is positive, and let it come to rest, which is with a column against an edge of the screen.
    /// Focus goes to the nearest column that is fully in view if the focused one is not, and
    /// this tells whether it moved.
    pub(crate) fn end_scrolling_pan(&mut self, velocity: f64) -> bool {
        let Some(space) = self.scrolling.as_mut() else {
            return false;
        };

        if space.pan_end(velocity).is_none() {
            return false;
        }

        let focused = space.active_tile_index();
        let before = self.focused_container_idx();

        match focused {
            Some(idx) if idx != before => {
                self.focus_container(idx);
                true
            }
            _ => false,
        }
    }

    /// Give up a pan: the strip is put back to what it was when it began.
    pub(crate) fn cancel_scrolling_pan(&mut self, saved: ScrollingSpace<String>) {
        if self.scrolling.is_some() {
            self.scrolling = Some(saved);
        }
    }

    /// How far into the strip the left edge of the screen is, in pixels. A strip that is moved
    /// by `dx` has this smaller by `dx`.
    pub(crate) fn scrolling_view_offset(&self) -> Option<f64> {
        self.scrolling.as_ref().map(ScrollingSpace::view_offset)
    }

    /// Where the strip puts the window that shows in each container, as how far its left edge
    /// is from the left edge of the screen, and whether it is on the screen there and so
    /// where it really is: windows that are not are parked at an edge.
    pub(crate) fn scrolling_lefts(&self) -> Vec<(isize, i32, bool)> {
        let Some(space) = self.scrolling.as_ref() else {
            return vec![];
        };

        self.containers()
            .iter()
            .zip(space.layout())
            .filter_map(|(container, placement)| {
                let hwnd = container.focused_window()?.hwnd;
                let on_screen = !matches!(
                    placement.visibility,
                    Visibility::OffLeft | Visibility::OffRight
                );

                Some((hwnd, placement.rect.x, on_screen))
            })
            .collect()
    }

    /// How wide the screen is that the strip is moved across, in pixels.
    pub(crate) fn scrolling_view_width(&self) -> Option<i32> {
        self.scrolling.as_ref().map(|space| space.viewport().width)
    }

    /// How far one step of a pan goes, if nothing says: a column of the width that a new one
    /// is given.
    pub(crate) fn scrolling_pan_step(&self) -> Option<i32> {
        let space = self.scrolling.as_ref()?;
        let viewport = f64::from(space.viewport().width);

        let step = match space.options().default_width {
            ColumnWidth::Proportion(share) => viewport * share,
            ColumnWidth::Fixed(width) => f64::from(width),
        };

        Some(step.round() as i32)
    }

    /// Centre the focused column on the screen, this once.
    pub(crate) fn center_scrolling_column(&mut self) {
        if self.focused_scrolling_column().is_some()
            && let Some(space) = self.scrolling.as_mut()
        {
            space.center_column();
        }
    }

    /// Make the focused column wider or narrower with the horizontal edges, and the focused window
    /// taller or shorter in its column with the vertical ones.
    pub(crate) fn resize_scrolling_column(
        &mut self,
        direction: OperationDirection,
        sizing: Sizing,
        delta: i32,
    ) {
        let Some(id) = self
            .focused_container()
            .map(|container| container.id.clone())
        else {
            return;
        };

        if let Some(space) = self.scrolling.as_mut() {
            scrolling::resize(space, &id, direction, sizing, delta);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HIDDEN_HWNDS;
    use crate::window::Window;

    const AREA: Rect = Rect {
        left: 100,
        top: 50,
        right: 1200,
        bottom: 800,
    };

    fn workspace(columns: usize, count: isize) -> Workspace {
        workspace_from(columns, 1, count)
    }

    /// A workspace of containers of one window each, with window handles from `first` on.
    fn workspace_from(columns: usize, first: isize, count: isize) -> Workspace {
        let mut workspace = Workspace {
            layout: Layout::Default(DefaultLayout::Scrolling),
            ..Workspace::default()
        };
        workspace.set_scrolling_columns(columns);

        for hwnd in first..first + count {
            let mut container = Container::default();
            container.add_window(Window::from(hwnd));
            let idx = workspace.containers().len();
            workspace.insert_container_at_idx(idx, container);
        }

        workspace
    }

    #[test]
    fn focus_ignores_only_clipped_padding_and_reveals_real_clipping() {
        let area = Rect {
            left: 4,
            top: 72,
            right: 3112,
            bottom: 2004,
        };
        for extra in [7, 8, 300] {
            let mut ws = workspace(2, 3);
            ws.globals.border_offset = -1;
            ws.globals.border_width = 4;
            ws.container_padding = Some(4);
            ws.focus_container(0);
            ws.layout_scrolling(&area, 4);
            let first = ws.containers()[0].id.clone();
            ws.scrolling
                .as_mut()
                .unwrap()
                .set_width(&first, ColumnWidth::Fixed(1556 + extra));
            let before = ws.layout_scrolling(&area, 4);
            assert_eq!(before[0].rect.left, 8);
            for _ in 0..4 {
                ws.focus_container(1);
                let right = ws.layout_scrolling(&area, 4);
                let shift = if extra <= 7 { 0 } else { extra };
                assert_eq!(right[0].rect.left, before[0].rect.left - shift);
                assert_eq!(right[1].rect.left, before[1].rect.left - shift);
                ws.focus_container(0);
                let left = ws.layout_scrolling(&area, 4);
                assert_eq!(left[0].rect, before[0].rect);
            }
            ws.focus_container(2);
            let third = ws.layout_scrolling(&area, 4);
            assert_eq!(third[2].visibility, Visibility::Visible);
        }
    }

    fn hwnds(workspace: &Workspace) -> Vec<isize> {
        workspace
            .containers()
            .iter()
            .filter_map(|container| container.focused_window().map(|window| window.hwnd))
            .collect()
    }

    fn minimize_tile(workspace: &mut Workspace, hwnd: isize) {
        workspace.remember_scrolling_minimize(hwnd);
        let index = workspace.container_idx_for_window(hwnd).unwrap();
        let container = workspace.remove_container_by_idx(index).unwrap();
        assert!(workspace.focus_after_scrolling_removal(&container.id));
        workspace.layout_scrolling(&AREA, 0);
    }

    #[test]
    fn minimized_scrolling_tiles_return_to_their_slots_in_either_restore_order() {
        for order in [[2, 3], [3, 2]] {
            let mut workspace = workspace(2, 4);
            workspace.layout_scrolling(&AREA, 0);
            minimize_tile(&mut workspace, 3);
            minimize_tile(&mut workspace, 2);
            assert_eq!(hwnds(&workspace), [1, 4]);

            for hwnd in order {
                workspace.focus_container(1);
                assert!(workspace.restore_scrolling_minimized(Window::from(hwnd)));
                workspace.layout_scrolling(&AREA, 0);
                assert!(!workspace.restore_scrolling_minimized(Window::from(hwnd)));
            }
            assert_eq!(hwnds(&workspace), [1, 2, 3, 4]);
        }
    }

    #[test]
    fn minimized_scrolling_tiles_keep_their_split_column() {
        for order in [[2, 3], [3, 2]] {
            let mut workspace = workspace(2, 4);
            workspace.layout_scrolling(&AREA, 0);
            workspace.focus_container(1);
            workspace.consume_scrolling(OperationDirection::Right);
            let original_columns = workspace.scrolling.as_ref().unwrap().ids();
            assert_eq!(workspace.scrolling.as_ref().unwrap().len(), 3);
            minimize_tile(&mut workspace, 3);
            minimize_tile(&mut workspace, 2);

            for hwnd in order {
                assert!(workspace.restore_scrolling_minimized(Window::from(hwnd)));
                workspace.layout_scrolling(&AREA, 0);
            }
            let space = workspace.scrolling.as_ref().unwrap();
            assert_eq!(space.ids(), original_columns);
            assert_eq!(space.len(), 3);
            assert_eq!(
                space.column_of(&original_columns[1]).unwrap(),
                original_columns[1..3]
            );
        }
    }

    #[test]
    fn forgotten_scrolling_slot_does_not_apply_to_a_reused_handle() {
        let mut workspace = workspace(2, 3);
        workspace.layout_scrolling(&AREA, 0);
        minimize_tile(&mut workspace, 2);
        let mut other = workspace_from(2, 4, 2);
        assert!(!other.restore_scrolling_minimized(Window::from(2)));
        workspace.scrolling_minimized.forget(2);
        assert!(!workspace.restore_scrolling_minimized(Window::from(2)));
        assert_eq!(hwnds(&workspace), [1, 3]);
    }

    #[test]
    fn opening_a_window_does_not_resize_the_others() {
        let mut workspace = workspace(3, 1);
        let before = workspace.layout_scrolling(&AREA, 0)[0].rect.right;

        for hwnd in 2..=5 {
            let mut container = Container::default();
            container.add_window(Window::from(hwnd));
            let idx = workspace
                .scrolling_insertion_idx()
                .unwrap_or_else(|| workspace.containers().len());
            workspace.insert_container_at_idx(idx, container);
        }

        let placements = workspace.layout_scrolling(&AREA, 0);

        assert_eq!(placements.len(), 5);
        assert!(placements.iter().all(|p| p.rect.right == before));
        assert_eq!(before, AREA.right / 3);
    }

    #[test]
    fn consuming_puts_two_windows_in_one_column_and_expelling_takes_one_out() {
        let mut workspace = workspace(3, 3);
        workspace.layout_scrolling(&AREA, 0);
        workspace.focus_container(0);

        workspace.consume_scrolling(OperationDirection::Right);
        let placements = workspace.layout_scrolling(&AREA, 0);

        // the first two windows are one above the other, in the same column
        assert_eq!(placements[0].rect.left, placements[1].rect.left);
        assert!(placements[1].rect.top > placements[0].rect.top);
        assert_ne!(placements[1].rect.left, placements[2].rect.left);
        assert_eq!(hwnds(&workspace), vec![1, 2, 3]);

        workspace.expel_scrolling();
        let placements = workspace.layout_scrolling(&AREA, 0);
        assert_ne!(placements[0].rect.left, placements[1].rect.left);
    }

    #[test]
    fn a_column_moves_whole_and_the_containers_follow_its_order() {
        let mut workspace = workspace(3, 3);
        workspace.layout_scrolling(&AREA, 0);
        workspace.focus_container(0);

        assert!(workspace.move_scrolling(OperationDirection::Right));
        assert_eq!(hwnds(&workspace), vec![2, 1, 3]);
        assert_eq!(workspace.focused_container_idx(), 1);
    }

    #[test]
    fn the_commands_do_nothing_in_a_layout_that_is_not_scrolling() {
        let mut workspace = workspace(3, 3);
        workspace.layout_scrolling(&AREA, 0);
        workspace.layout = Layout::Default(DefaultLayout::BSP);

        assert!(!workspace.move_scrolling(OperationDirection::Right));
        workspace.expel_scrolling();
        assert_eq!(hwnds(&workspace), vec![1, 2, 3]);
    }

    #[test]
    fn a_window_out_of_view_rests_at_the_edge_that_it_left_by() {
        let rect = Rect {
            left: -500,
            top: 50,
            right: 400,
            bottom: 800,
        };

        let left = parked(rect, Visibility::OffLeft, &AREA);
        assert_eq!(left.left + left.right, AREA.left + PARKED_VISIBLE_PIXELS);
        assert_eq!(left.right, 400);

        let right = parked(rect, Visibility::OffRight, &AREA);
        assert_eq!(right.left, AREA.left + AREA.right - PARKED_VISIBLE_PIXELS);

        assert_eq!(parked(rect, Visibility::Visible, &AREA), rect);
    }

    #[test]
    fn scrolling_resize_preview_follows_the_dragged_edge_without_moving_the_model() {
        let mut workspace = workspace(2, 3);
        workspace.focus_container(1);
        let normal = workspace.layout_scrolling(&AREA, 3);
        let actual_left = normal[1].rect.left + 438;
        let preview = {
            let _resize = crate::live_resize::Snapping::for_drag(2, actual_left);
            workspace.layout_scrolling(&AREA, 3)
        };

        assert_eq!(preview[1].rect.left, actual_left);
        assert_eq!(
            preview[1].rect.left - preview[0].rect.left - preview[0].rect.right,
            normal[1].rect.left - normal[0].rect.left - normal[0].rect.right
        );
        assert_eq!(workspace.layout_scrolling(&AREA, 3), normal);
    }

    #[test]
    fn fullscreen_bounds_do_not_become_a_columns_minimum_width() {
        let monitor = Rect {
            left: 0,
            top: 0,
            right: 3120,
            bottom: 2080,
        };
        let previous_tile = Rect {
            left: 1229,
            top: 79,
            right: 1542,
            bottom: 1990,
        };
        assert_eq!(
            measurable_width_excess(&monitor, &previous_tile, &[monitor]),
            None
        );

        let application_minimum = Rect {
            right: 1700,
            ..previous_tile
        };
        assert_eq!(
            measurable_width_excess(&application_minimum, &previous_tile, &[monitor]),
            Some(158)
        );
        let near_full_tiled_window = Rect {
            left: 11,
            right: 3098,
            ..previous_tile
        };
        assert!(
            measurable_width_excess(&near_full_tiled_window, &previous_tile, &[monitor]).is_some()
        );
    }

    #[test]
    fn a_lone_tiles_old_width_does_not_become_a_minimum_after_opening_a_second() {
        let mut workspace = workspace_from(1, 5301, 1);
        workspace.latest_layout = workspace
            .layout_scrolling(&AREA, 0)
            .into_iter()
            .map(|p| p.rect)
            .collect();
        let full_width = workspace.latest_layout[0];
        workspace.record_scrolling_width_targets(&[], &[]);
        assert_eq!(full_width.right, AREA.right);

        let mut second = Container::default();
        second.add_window(Window::from(5302));
        workspace.insert_container_at_idx(1, second);
        workspace.set_scrolling_columns(2);
        for _ in 0..2 {
            workspace.latest_layout = workspace
                .layout_scrolling(&AREA, 0)
                .into_iter()
                .map(|p| p.rect)
                .collect();
            let tile = workspace.latest_layout[0];
            workspace.record_scrolling_width_targets(&[], &[]);
            assert_eq!(tile.right, AREA.right / 2);

            // The move has been requested, but the old work-area width is still reported.
            let stale = Rect {
                right: full_width.right,
                ..tile
            };
            assert!(
                !workspace.adopt_settled_scrolling_widths(0, AREA.right, &[], |hwnd| {
                    (hwnd == 5301).then_some(stale)
                })
            );
        }

        // An actual resize response can still establish a smaller, genuine minimum.
        let minimum = Rect {
            right: 675,
            ..workspace.latest_layout[0]
        };
        assert!(
            workspace.adopt_settled_scrolling_widths(0, AREA.right, &[], |hwnd| {
                (hwnd == 5301).then_some(minimum)
            })
        );
        workspace.focus_container(0);
        workspace.resize_scrolling_column(OperationDirection::Right, Sizing::Decrease, 100);
        assert_eq!(workspace.layout_scrolling(&AREA, 0)[0].rect.right, 675);
    }

    #[test]
    fn successive_smaller_layouts_cannot_learn_an_older_non_full_width() {
        let mut workspace = workspace_from(2, 5321, 2);
        workspace.focus_container(0);
        for right in [1600, 1400, 1200] {
            let area = Rect { right, ..AREA };
            workspace.latest_layout = workspace
                .layout_scrolling(&area, 0)
                .into_iter()
                .map(|p| p.rect)
                .collect();
            assert_eq!(workspace.latest_layout[0].right, right / 2);
            workspace.record_scrolling_width_targets(&[], &[]);
        }

        let tile = workspace.latest_layout[0];
        for right in [800, 700] {
            assert!(
                !workspace.adopt_settled_scrolling_widths(0, AREA.right, &[], |hwnd| {
                    (hwnd == 5321).then_some(Rect { right, ..tile })
                })
            );
        }
        assert!(
            workspace.adopt_settled_scrolling_widths(0, AREA.right, &[], |hwnd| {
                (hwnd == 5321).then_some(Rect { right: 740, ..tile })
            })
        );
        assert_eq!(workspace.layout_scrolling(&AREA, 0)[0].rect.right, 740);
    }

    #[test]
    fn width_sampling_waits_for_all_queued_placements_of_the_window() {
        let mut workspace = workspace_from(2, 5311, 2);
        workspace.latest_layout = workspace
            .layout_scrolling(&AREA, 0)
            .into_iter()
            .map(|p| p.rect)
            .collect();
        workspace.record_scrolling_width_targets(&[], &[]);
        let tile = workspace.latest_layout[0];
        let at_minimum = Rect { right: 675, ..tile };
        let pending = || {
            NativeDispatcher::new(
                5311,
                at_minimum,
                tile,
                false,
                crate::core::AnimationStyle::EaseOutSine,
            )
        };
        let first = pending();
        let second = pending();
        drop(first);

        assert!(
            !workspace.adopt_settled_scrolling_widths(0, AREA.right, &[], |hwnd| {
                assert_ne!(hwnd, 5311);
                None
            })
        );

        drop(second);
        assert!(
            workspace.adopt_settled_scrolling_widths(0, AREA.right, &[], |hwnd| {
                (hwnd == 5311).then_some(at_minimum)
            })
        );
    }

    #[test]
    fn unstack_does_not_turn_the_old_stack_width_into_a_minimum() {
        let mut workspace = workspace_from(2, 5101, 2);
        workspace.focus_container(0);
        let unstacked_hwnd = 5103;
        workspace
            .focused_container_mut()
            .unwrap()
            .add_window(Window::from(unstacked_hwnd));
        workspace.layout_scrolling(&AREA, 0);
        workspace.toggle_scrolling_full_width();
        workspace.latest_layout = workspace
            .layout_scrolling(&AREA, 0)
            .into_iter()
            .map(|p| p.rect)
            .collect();
        workspace.record_scrolling_width_targets(&[], &[]);
        let former_stack_rect = workspace.latest_layout[0];

        // This is the detach used by Alt+semicolon. Another layout operation
        // can already have synced the new strip before old physical sizes settle.
        workspace.new_container_for_focused_window().unwrap();
        workspace.sync_scrolling_containers();
        let detached_idx = workspace.container_idx_for_window(unstacked_hwnd).unwrap();
        assert_eq!(detached_idx, 1);
        let detached_id = workspace.containers().get(detached_idx).unwrap().id.clone();
        let space = workspace.scrolling.as_ref().unwrap();
        assert_eq!(space.column_width(&detached_id), Some(600.0));
        // The previous index-only check attributes the stack's 1200px rectangle
        // to the 600px tile that occupied position 1 before unstack.
        assert_eq!(
            measurable_width_excess(
                &former_stack_rect,
                &workspace.latest_layout[detached_idx],
                &[]
            ),
            Some(600)
        );

        assert!(
            !workspace.adopt_settled_scrolling_widths(0, AREA.right, &[], |hwnd| {
                (hwnd == unstacked_hwnd).then_some(former_stack_rect)
            })
        );
        assert_eq!(
            workspace.layout_scrolling(&AREA, 0)[detached_idx]
                .rect
                .right,
            600
        );
        workspace.latest_layout = workspace
            .layout_scrolling(&AREA, 0)
            .into_iter()
            .map(|p| p.rect)
            .collect();
        workspace.record_scrolling_width_targets(&[], &[]);

        // A genuinely wider window can still be measured after its own placement.
        let actual = Rect {
            right: 675,
            ..workspace.latest_layout[detached_idx]
        };
        assert!(
            workspace.adopt_settled_scrolling_widths(0, AREA.right, &[], |hwnd| {
                (hwnd == unstacked_hwnd).then_some(actual)
            })
        );
        assert_eq!(
            workspace.layout_scrolling(&AREA, 0)[detached_idx]
                .rect
                .right,
            675
        );
    }

    #[test]
    fn a_verified_floor_follows_the_visible_tab_and_ignores_a_stale_position() {
        let mut workspace = workspace_from(2, 5201, 2);
        workspace.focus_container(0);
        workspace
            .focused_container_mut()
            .unwrap()
            .add_window(Window::from(5203));
        workspace.latest_layout = workspace
            .layout_scrolling(&AREA, 0)
            .into_iter()
            .map(|p| p.rect)
            .collect();
        workspace.record_scrolling_width_targets(&[], &[]);
        let tile = workspace.latest_layout[0];

        let stale = Rect {
            left: tile.left + 250,
            right: 1200,
            ..tile
        };
        assert!(
            !workspace.adopt_settled_scrolling_widths(0, AREA.right, &[], |hwnd| {
                (hwnd == 5203).then_some(stale)
            })
        );

        let accepted = Rect { right: 900, ..tile };
        assert!(
            workspace.adopt_settled_scrolling_widths(0, AREA.right, &[], |hwnd| {
                (hwnd == 5203).then_some(accepted)
            })
        );
        assert_eq!(workspace.layout_scrolling(&AREA, 0)[0].rect.right, 900);

        workspace.focused_container_mut().unwrap().focus_window(0);
        assert_eq!(workspace.layout_scrolling(&AREA, 0)[0].rect.right, 600);
        workspace.focused_container_mut().unwrap().focus_window(1);
        assert_eq!(workspace.layout_scrolling(&AREA, 0)[0].rect.right, 900);
    }

    #[test]
    fn retiling_forgets_what_windows_were_found_to_refuse() {
        let mut workspace = workspace(3, 3);
        workspace.layout_scrolling(&AREA, 0);

        let id = workspace.containers().iter().next().unwrap().id.clone();
        workspace.scrolling_min_widths.insert(
            1,
            ScrollingMinWidth {
                container_id: id,
                width: 900,
            },
        );
        assert_eq!(workspace.layout_scrolling(&AREA, 0)[0].rect.right, 900);

        workspace.reset_scrolling_sizes();

        assert_eq!(
            workspace.layout_scrolling(&AREA, 0)[0].rect.right,
            AREA.right / 3
        );
    }

    fn monitor(left: i32) -> Rect {
        Rect {
            left,
            top: 0,
            right: 1400,
            bottom: 900,
        }
    }

    #[test]
    fn the_monitor_with_the_work_area_is_not_one_of_the_others() {
        let monitors = [monitor(-1400), monitor(0), monitor(1400)];
        let others = other_monitors(&AREA, &monitors);

        assert_eq!(others, vec![monitor(-1400), monitor(1400)]);
    }

    #[test]
    fn a_window_that_would_be_seen_on_a_neighbouring_monitor_is_hidden_or_made_narrower() {
        let work_area = Rect {
            left: 0,
            top: 0,
            right: 1400,
            bottom: 900,
        };
        let others = [monitor(1400)];
        let wide = Rect {
            left: -1000,
            top: 0,
            right: 400,
            bottom: 900,
        };

        // out to the left, with nothing there, it rests at the edge
        let (rect, hidden) = rest(wide, Visibility::OffLeft, &work_area, &others);
        assert!(!hidden);
        assert_eq!(rect.left + rect.right, PARKED_VISIBLE_PIXELS);

        // out to the right, where there is a monitor, it is hidden
        let off_right = Rect { left: 2000, ..wide };
        let (_, hidden) = rest(off_right, Visibility::OffRight, &work_area, &others);
        assert!(hidden);

        // partly in view at the right edge it is cut down to the work area
        let clipped = Rect { left: 1200, ..wide };
        let (rect, hidden) = rest(clipped, Visibility::Clipped, &work_area, &others);
        assert!(!hidden);
        assert_eq!(rect.left + rect.right, 1400);

        // and without a monitor there it is left as it is
        let (rect, _) = rest(clipped, Visibility::Clipped, &work_area, &[]);
        assert_eq!(rect, clipped);
    }

    #[test]
    fn only_the_window_at_the_front_of_a_stack_is_shown_when_it_is_placed() {
        let hidden = [10, 11];

        // the one at the front, if it was hidden, is shown
        assert!(should_restore_when_placed(10, Some(10), &hidden));
        // the one at the back stays hidden, whatever is hidden
        assert!(!should_restore_when_placed(11, Some(10), &hidden));
        // one that is not hidden has nothing to be shown from
        assert!(!should_restore_when_placed(12, Some(12), &hidden));
        // and a container with no window in front shows none
        assert!(!should_restore_when_placed(10, None, &hidden));
    }

    fn lefts(placements: &[ScrollingPlacement]) -> Vec<i32> {
        placements.iter().map(|p| p.rect.left).collect()
    }

    #[test]
    fn stacking_a_column_and_spreading_it_out_again_leaves_everything_where_it_was() {
        // three columns fit across, and the strip is exactly as wide as the screen, as in a
        // column of two windows that is the last of three
        let mut workspace = workspace(3, 4);
        workspace.layout_scrolling(&AREA, 0);
        workspace.focus_container(0);
        workspace.layout_scrolling(&AREA, 0);
        workspace.focus_container(2);
        workspace.layout_scrolling(&AREA, 0);
        workspace.consume_scrolling(OperationDirection::Right);

        let before = lefts(&workspace.layout_scrolling(&AREA, 0));
        let focused = workspace.focused_container_idx();

        assert!(workspace.toggle_scrolling_column_stack().unwrap());
        assert_eq!(workspace.containers().len(), 3);
        workspace.layout_scrolling(&AREA, 0);

        assert!(workspace.toggle_scrolling_column_stack().unwrap());
        assert_eq!(workspace.containers().len(), 4);

        assert_eq!(lefts(&workspace.layout_scrolling(&AREA, 0)), before);
        assert_eq!(workspace.focused_container_idx(), focused);
    }

    #[test]
    fn every_window_of_a_stack_that_is_spread_out_is_shown() {
        // handles of their own, since the list of what is hidden is shared with every test
        let mut workspace = workspace_from(3, 9001, 3);
        workspace.layout_scrolling(&AREA, 0);
        workspace.focus_container(1);
        workspace.consume_scrolling(OperationDirection::Right);
        workspace.layout_scrolling(&AREA, 0);

        assert!(workspace.toggle_scrolling_column_stack().unwrap());

        // the tab at the back is the one that is hidden, whichever of the two it is
        for (focused, hidden) in [(1, 9002), (0, 9003)] {
            let idx = workspace.focused_container_idx();
            let container = workspace.containers_mut().get_mut(idx).unwrap();
            container.focus_window(focused);
            container.load_focused_window();
            assert!(HIDDEN_HWNDS.lock().contains(&hidden));

            assert!(workspace.toggle_scrolling_column_stack().unwrap());
            assert_eq!(workspace.containers().len(), 3);
            assert!(
                !HIDDEN_HWNDS.lock().contains(&hidden),
                "window {hidden} was left hidden by spreading the stack out"
            );

            assert!(workspace.toggle_scrolling_column_stack().unwrap());
        }
    }

    #[test]
    fn expanding_fills_the_room_that_the_columns_in_view_leave() {
        let mut workspace = workspace(3, 2);
        workspace.layout_scrolling(&AREA, 0);
        workspace.focus_container(1);
        let before = workspace.layout_scrolling(&AREA, 0);

        workspace.expand_scrolling_column();
        let after = workspace.layout_scrolling(&AREA, 0);

        // the focused column takes the third of the screen that was empty, and no more
        let width = |placements: &[ScrollingPlacement], idx: usize| {
            placements[idx].rect.right - placements[idx].rect.left
        };
        assert!(width(&after, 1) > width(&before, 1) + AREA.right / 4);
        assert_eq!(after[1].rect.right, before[1].rect.right + (AREA.right / 3));
        assert_eq!(after[0], before[0]);
    }

    #[test]
    fn expanding_does_nothing_where_there_are_no_columns() {
        let mut workspace = Workspace {
            layout: Layout::Default(DefaultLayout::BSP),
            ..Workspace::default()
        };
        let mut container = Container::default();
        container.add_window(Window::from(9101));
        workspace.insert_container_at_idx(0, container);

        workspace.expand_scrolling_column();

        assert!(workspace.scrolling.is_none());
    }

    #[test]
    fn panning_moves_the_strip_and_leaves_focus_where_it_is_until_it_is_let_go() {
        let mut workspace = workspace(3, 6);
        workspace.layout_scrolling(&AREA, 0);
        workspace.focus_container(0);
        let before = workspace.layout_scrolling(&AREA, 0);

        assert!(workspace.begin_scrolling_pan().is_some());
        workspace.pan_scrolling(-300.0);
        let panned = workspace.layout_scrolling(&AREA, 0);

        assert_eq!(
            panned[1].rect.left,
            before[1].rect.left - 300,
            "the strip moved"
        );
        assert_eq!(workspace.focused_container_idx(), 0, "and focus did not");
    }

    #[test]
    fn a_strip_that_is_let_go_comes_to_rest_and_focus_goes_to_a_column_in_view() {
        let mut workspace = workspace(3, 6);
        workspace.layout_scrolling(&AREA, 0);
        workspace.focus_container(0);

        assert!(workspace.begin_scrolling_pan().is_some());
        // three columns to the left of the screen, which is where the first three are
        workspace.pan_scrolling(-1200.0);
        assert!(workspace.end_scrolling_pan(0.0), "focus moved");

        let rested = workspace.layout_scrolling(&AREA, 0);
        let focused = workspace.focused_container_idx();

        assert!(focused >= 3, "to a column that is in view, not {focused}");
        assert_eq!(rested[focused].visibility, Visibility::Visible);
    }

    #[test]
    fn there_is_no_strip_to_pan_in_another_layout_or_before_there_is_one() {
        let mut workspace = workspace(3, 6);
        assert!(workspace.begin_scrolling_pan().is_none(), "no layout yet");
        assert!(!workspace.end_scrolling_pan(0.0));

        workspace.layout_scrolling(&AREA, 0);
        workspace.layout = Layout::Default(DefaultLayout::BSP);
        assert!(workspace.begin_scrolling_pan().is_none());
    }

    #[test]
    fn a_step_of_a_pan_is_a_column_of_the_width_that_a_new_one_has() {
        let mut workspace = workspace(3, 6);
        assert_eq!(workspace.scrolling_pan_step(), None, "no layout yet");

        workspace.layout_scrolling(&AREA, 0);
        assert_eq!(workspace.scrolling_pan_step(), Some(400));

        workspace.set_scrolling_columns(4);
        workspace.layout_scrolling(&AREA, 0);
        assert_eq!(workspace.scrolling_pan_step(), Some(300));
    }

    #[test]
    fn a_pan_that_is_given_up_puts_the_strip_back() {
        let mut workspace = workspace(3, 6);
        workspace.layout_scrolling(&AREA, 0);
        workspace.focus_container(1);
        let before = workspace.layout_scrolling(&AREA, 0);

        let saved = workspace.begin_scrolling_pan().expect("a strip to pan");
        workspace.pan_scrolling(-500.0);
        workspace.cancel_scrolling_pan(saved);

        assert_eq!(workspace.layout_scrolling(&AREA, 0), before);
        assert_eq!(workspace.focused_container_idx(), 1);
    }

    #[test]
    fn the_strip_is_moved_across_a_screen_as_wide_as_the_work_area() {
        let mut workspace = workspace(3, 6);
        assert_eq!(workspace.scrolling_view_width(), None, "no layout yet");

        workspace.layout_scrolling(&AREA, 0);
        assert_eq!(workspace.scrolling_view_width(), Some(1200));
    }
}
