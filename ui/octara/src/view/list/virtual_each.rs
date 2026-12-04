//! Virtual viewport planning, observations, and region setup.

mod mount;

use super::{
    AnchorState, ExtentPosition, VirtualOptions, VirtualRowText,
    extent_index::ExtentIndex,
    keyed::{MountedRow, RenderRow, RowObservation},
    mount_scheduler::MountScheduler,
    options::LogicalGroup,
    residency_pool::ResidencyPool,
    viewport_planner::{ViewportPlan, ViewportPlanner},
};
#[cfg(test)]
use crate::view::tests::{VirtualPlanCount, VirtualPlanCountKey};
use crate::view::{El, View, control::next_region};
use octara_core::model::{
    geometry::{Point, Size, SlotOrigin, Vec2, VirtualExtent},
    scroll::{ScrollActivity, ScrollState, ScrollWindow},
};
use octara_core::runtime::{
    BuildCx, ReadCx, ScopedState, Signal, Trigger,
    graph::list::{IntoReadList, ReadList, RowSignal, seq::RowSize},
    window::{CopyRow, ScrollSnapshot, VirtualViewportSample},
};
use octara_core::tree::{NodeChange, NodeId, NodeRef, Retirement};
use rustc_hash::FxHashMap;
use std::{hash::Hash, time::Duration};

type RowText<K, T> = dyn Fn(&K, &T) -> VirtualRowText;

struct Resident {
    row: MountedRow,
    observation: RowObservation,
    origin: Option<SlotOrigin>,
    placeholder: bool,
    last_measurement: Option<(f32, Size)>,
}

struct VirtualRows<K> {
    order: ExtentIndex<K>,
    rows: ResidencyPool<K, Resident>,
    container: Signal<Option<VirtualViewportSample>>,
    was_live_resize: bool,
    window: Signal<ScrollWindow>,
    window_state: Signal<ScrollState>,
    scroll: ScopedState<ScrollSnapshot>,
    next_frame: Trigger,
    prefetch_permit: Signal<Option<Duration>>,
    requested_prefetch: Option<Duration>,
    requested_frame: Option<Duration>,
    frame_plan: u64,
    scheduler: MountScheduler,
    region: u64,
    extent: VirtualExtent,
    pending_offset: ScopedState<Option<Vec2>>,
    restore_position: bool,
    last_hint: Vec<K>,
    last_hint_width: Option<f32>,
    prefetched_at: FxHashMap<K, Duration>,
    #[cfg(test)]
    plan_count: Option<VirtualPlanCount>,
}

#[derive(PartialEq)]
struct PlannedSlot<K> {
    key: K,
    rank: usize,
    origin: SlotOrigin,
    height: f32,
}

#[derive(PartialEq)]
struct Plan<K> {
    slots: Vec<PlannedSlot<K>>,
    removed: Vec<K>,
    viewport: ViewportPlan<K>,
    viewport_height: f32,
    viewport_width: f32,
    scroll: ScrollState,
    extent: VirtualExtent,
    adjustment: Option<(Vec2, Vec2)>,
    restore_tail: Option<bool>,
    frame_plan: u64,
    prefetch_permit: Option<Duration>,
}

impl<K: Clone + Eq + Hash + 'static> VirtualRows<K> {
    fn position(&self, offset: Vec2, follow_tail: bool) -> ExtentPosition<K> {
        let anchor = if follow_tail {
            Some(AnchorState::End)
        } else {
            let rank = self.order.rank_at(f64::from(offset.y));
            self.order
                .key_at(rank)
                .map(|key| AnchorState::Row { key: key.clone(), offset: f64::from(offset.y) - f64::from(self.order.offset(rank) as f32) })
        };
        ExtentPosition { anchor, offset }
    }

    fn copy_between<T: 'static>(
        &self,
        read: &mut ReadCx<'_>,
        list: ReadList<K, T>,
        endpoints: (NodeId, NodeId),
        markdown: bool,
        group: Option<&LogicalGroup<K>>,
        copy: Option<&RowText<K, T>>,
    ) -> Option<Result<Vec<CopyRow>, ()>> {
        let active = self.rows.active();
        let rank = |node| {
            active.iter().find_map(|(key, resident)| {
                matches!(read.resolve_node(resident.row.node), Some(NodeRef::Existing { id, .. }) if id == node)
                    .then(|| self.order.rank(key))
                    .flatten()
            })
        };
        let (start, end) = (rank(endpoints.0)?, rank(endpoints.1)?);
        let bounds = if markdown { start..end + 1 } else { start + 1..end };
        Some(
            bounds
                .map(|rank| {
                    let key = self.order.key_at(rank).expect("selected row rank");
                    if !markdown
                        && let Some(resident) = active.get(key).filter(|row| !row.placeholder)
                        && let Some(NodeRef::Existing { id, .. }) = read.resolve_node(resident.row.node)
                    {
                        return Ok(CopyRow::Mounted(id));
                    }
                    let copy = copy.ok_or(())?;
                    read.with_row(list, key, |row| {
                        row.map(|row| {
                            let text = copy(key, row);
                            if markdown {
                                CopyRow::Markdown { group: group.map(|group| group(key)), source: text.markdown.unwrap_or(text.plain) }
                            } else {
                                CopyRow::Unmounted(text.plain)
                            }
                        })
                        .ok_or(())
                    })
                })
                .collect(),
        )
    }

    fn plan<T: 'static>(
        &mut self,
        read: &mut ReadCx<'_>,
        list: ReadList<K, T>,
        options: &VirtualOptions<K, T>,
        defer_background: bool,
    ) -> Option<Plan<K>> {
        #[cfg(test)]
        if let Some(VirtualPlanCount(count)) = &self.plan_count {
            count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        let container = read.get(self.container)?;
        let Size { width, height } = container.size;
        let settled_resize = self.was_live_resize && !container.live_resize;
        self.was_live_resize = container.live_resize;
        // Only band exits and explicit frame requests react to scroll. Other
        // invalidations still plan against the latest sampled scroll state.
        let _ = read.get(self.window_state);
        read.track(self.next_frame);
        if self.requested_frame.is_some() {
            self.frame_plan = self.frame_plan.wrapping_add(1);
        }
        let snapshot = *read.scoped_state(self.scroll).expect("live scroll snapshot");
        let mut scroll = snapshot.state;
        let pending = *read.scoped_state(self.pending_offset).expect("live scroll adjustment");
        scroll.offset = pending.unwrap_or(snapshot.state.offset);

        let restored =
            std::mem::take(&mut self.restore_position).then(|| options.extent_cache.and_then(|cache| cache.position(read))).flatten();
        let restore = restored.is_some();
        let saved = restored.or_else(|| {
            if snapshot.follow_tail && scroll.activity == ScrollActivity::Idle {
                Some(self.position(scroll.offset, true))
            } else if snapshot.maintain_anchor && !matches!(scroll.activity, ScrollActivity::ThumbDrag { .. }) {
                Some(self.position(scroll.offset, false))
            } else {
                None
            }
        });

        self.order.topology(read, list, width, container.live_resize, options);
        let mut pinned = Vec::new();
        for (key, resident) in self.rows.active_mut() {
            let Some(rank) = self.order.rank(key) else { continue };
            if read.get(resident.observation.pinned) {
                pinned.push(rank);
            }
            if resident.placeholder {
                continue;
            }
            let sample = read.get(resident.observation.size).map(|size| (width, size));
            let previous = std::mem::replace(&mut resident.last_measurement, sample);
            if let Some((_, size)) = sample {
                let size = RowSize { height: f64::from(size.height), width: size.width };
                let cache = options.extent_cache.filter(|_| sample != previous || settled_resize);
                self.order.record_measurement(read, key, size, cache);
            }
        }
        let removed = self
            .rows
            .parked()
            .chain(self.rows.active())
            .filter(|(key, _)| self.order.rank(key).is_none())
            .map(|(key, _)| key.clone())
            .collect();

        let summary = self.order.summary();
        let extent = VirtualExtent { content_size: Size::new(summary.max_width.max(width), summary.total_height as f32) };
        let max_y = (extent.content_size.height - height).max(0.0);
        let mut restore_tail = None;
        let mut adjustment = None;
        if let Some(saved) = saved {
            let (y, follow_tail) = match saved.anchor {
                Some(AnchorState::End) => (max_y, true),
                Some(AnchorState::Row { key, offset }) => {
                    let y = self.order.rank(&key).map(|rank| (f64::from(self.order.offset(rank) as f32) + offset) as f32);
                    (y.unwrap_or(saved.offset.y), false)
                }
                None => (saved.offset.y, false),
            };
            // Use the host's resolved offset on every plan. Only predict staged
            // shifts until commit, and let the host resolve end and range clamps.
            let target = Vec2::new(saved.offset.x, y.clamp(0.0, max_y));
            if restore {
                restore_tail = Some(follow_tail);
            }
            if restore || !follow_tail && y != scroll.offset.y && target != scroll.offset {
                adjustment = Some((snapshot.state.offset, target));
            }
            scroll.offset = target;
        }

        let prefetch = if defer_background { 0.0 } else { options.prefetch_viewports };
        let viewport = ViewportPlanner::plan(&self.order, scroll, height, prefetch);
        pinned.extend(viewport.prefetch.clone());
        pinned.sort_unstable();
        pinned.dedup();
        let slots = pinned
            .into_iter()
            .map(|rank| {
                let key = self.order.key_at(rank).expect("resident slot rank");
                PlannedSlot {
                    key: key.clone(),
                    rank,
                    origin: SlotOrigin(Point::new(0.0, self.order.offset(rank) as f32)),
                    height: self.order.size_of(key).expect("resident slot size").height as f32,
                }
            })
            .collect();
        Some(Plan {
            slots,
            removed,
            viewport,
            viewport_height: height,
            viewport_width: width,
            scroll,
            extent,
            adjustment,
            restore_tail,
            frame_plan: self.frame_plan,
            prefetch_permit: read.get(self.prefetch_permit),
        })
    }
}

/// Mounts a windowed list directly inside its vertical scrollport. Place spacing
/// inside each row. Focused, captured, and selected endpoints remain active.
#[track_caller]
pub fn virtual_each<K, T>(
    list: impl IntoReadList<K, T>,
    options: VirtualOptions<K, T>,
    render: impl FnMut(&mut BuildCx<'_>, &K, RowSignal<T>) -> El + 'static,
) -> View
where
    K: Clone + Eq + Hash + 'static,
    T: 'static,
{
    virtual_rows(list.into_read_list(), options, Box::new(render), None)
}

/// Mounts a virtual list that can copy a selection across unmounted rows.
/// The callback supplies text for a whole row in selection order.
#[track_caller]
pub fn virtual_each_with_copy<K, T>(
    list: impl IntoReadList<K, T>,
    options: VirtualOptions<K, T>,
    render: impl FnMut(&mut BuildCx<'_>, &K, RowSignal<T>) -> El + 'static,
    copy_text: impl Fn(&K, &T) -> VirtualRowText + 'static,
) -> View
where
    K: Clone + Eq + Hash + 'static,
    T: 'static,
{
    virtual_rows(list.into_read_list(), options, Box::new(render), Some(Box::new(copy_text)))
}

#[inline(never)]
fn virtual_rows<K, T>(
    list: ReadList<K, T>,
    options: VirtualOptions<K, T>,
    mut render: Box<RenderRow<K, T>>,
    copy_text: Option<Box<RowText<K, T>>>,
) -> View
where
    K: Clone + Eq + Hash + 'static,
    T: 'static,
{
    View::region(move |cx, target| {
        cx.with_scope(|cx| {
            let parent_handle = target.parent_handle(cx);
            let parent = cx.resolve_node(parent_handle).expect("mounted viewport");
            let (container, window, window_state, next_frame, prefetch_permit, pressure, pacing) = cx.build(|cx| {
                (
                    cx.signal(None::<VirtualViewportSample>),
                    cx.signal(ScrollWindow::default()),
                    cx.signal(ScrollState::default()),
                    cx.trigger(),
                    cx.signal(None::<Duration>),
                    cx.memory_pressure(),
                    cx.frame_backpressure(),
                )
            });
            let scroll = cx.alloc_scoped_state(ScrollSnapshot::default());
            let extent = VirtualExtent::default();
            cx.own_virtual_viewport(parent);
            cx.change(parent, NodeChange::VirtualExtent(Some(extent)));
            cx.observe_virtual_viewport(parent, container);
            cx.observe_scroll_window(parent, window, window_state);
            cx.observe_scroll_snapshot(parent, scroll);
            let pending_offset = cx.alloc_scoped_state(None::<Vec2>);

            #[cfg(test)]
            let plan_count = cx.build(|cx| cx.env_key::<VirtualPlanCountKey>());
            let rows = cx.alloc_scoped_state(VirtualRows::<K> {
                order: ExtentIndex::new(options.estimated_row_height),
                rows: ResidencyPool::new(options.park_capacity),
                container,
                was_live_resize: false,
                window,
                window_state,
                scroll,
                next_frame,
                prefetch_permit,
                requested_prefetch: None,
                requested_frame: None,
                frame_plan: 0,
                scheduler: MountScheduler::default(),
                region: next_region(),
                extent,
                pending_offset,
                restore_position: options.extent_cache.is_some(),
                last_hint: Vec::new(),
                last_hint_width: None,
                prefetched_at: FxHashMap::default(),
                #[cfg(test)]
                plan_count,
            });
            if let Some(cache) = options.extent_cache {
                cx.build(|cx| {
                    cx.on_cleanup(move |cx| {
                        cx.read(|read| {
                            let rows = read.scoped_state(rows).expect("viewport state through cleanup");
                            if !rows.restore_position {
                                let snapshot = read.scoped_state(scroll).expect("scroll snapshot through cleanup");
                                let position = rows.position(snapshot.state.offset, snapshot.follow_tail);
                                cache.save_position(read, position);
                            }
                        });
                    })
                });
            }
            let group = options.logical_group.clone();
            cx.on_copy_rows(parent, options.markdown_copy && copy_text.is_some(), move |read, first, last, markdown| {
                read.with_scoped_state(rows, |read, rows| {
                    rows.copy_between(read, list, (first, last), markdown, group.as_deref(), copy_text.as_deref())
                })
                .flatten()
            });
            cx.on_reveal(parent, move |w, key: &K, offset| {
                let Some(rows) = w.scoped_state(rows) else { return };
                if let Some(index) = rows.order.rank(key)
                    && let Some(NodeRef::Existing { id, .. }) = w.resolve_node(parent_handle)
                {
                    w.scroll_to(id, Vec2::new(offset.x, rows.order.offset(index) as f32));
                }
            });
            let read_options = options.clone();
            cx.structure(
                move |read| {
                    let pressure = pressure.map(|pressure| read.get(pressure)).unwrap_or_default();
                    let defer = pacing.is_some_and(|pacing| read.get(pacing).defer_background());
                    (pressure, read.with_scoped_state(rows, |read, rows| rows.plan(read, list, &read_options, defer)).flatten())
                },
                move |cx, (pressure, plan)| {
                    cx.with_scoped_state(rows, |cx, rows| {
                        rows.rows.set_pressure(*pressure);
                        if let Some(plan) = plan {
                            rows.apply(cx, &target, list, &options, plan, render.as_mut());
                        }
                        while let Some(evicted) = rows.rows.pop_oldest_over_limit() {
                            evicted.row.retire(cx, Retirement::Destroy);
                        }
                    });
                },
            );
        });
    })
}
