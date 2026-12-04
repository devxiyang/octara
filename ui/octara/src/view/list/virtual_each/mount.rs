//! Applies each viewport plan to the resident row scopes and tree.

use super::{Plan, PlannedSlot, Resident, VirtualRows};
use crate::view::list::{
    MountBudget, VirtualOptions,
    keyed::{RenderRow, build_row, row_identity},
    residency_pool::ResidencyPool,
    viewport_planner::ViewportPlanner,
};
use crate::view::{Target, style::Styled};
use octara_core::model::scroll::ScrollActivity;
use octara_core::runtime::{BuildCx, MountCx, graph::list::ReadList, task::WorkPriority};
use octara_core::tree::{NodeChange, Retirement};
use rustc_hash::{FxHashMap, FxHashSet, FxHasher};
use std::{
    hash::{Hash, Hasher},
    time::Duration,
};

impl<K: Clone + Eq + Hash + 'static> VirtualRows<K> {
    pub(super) fn apply<T: 'static>(
        &mut self,
        cx: &mut MountCx<'_>,
        target: &Target,
        list: ReadList<K, T>,
        options: &VirtualOptions<K, T>,
        plan: &Plan<K>,
        render: &mut RenderRow<K, T>,
    ) {
        let frame = cx.frame_time();
        if let Some(prefetch) = &options.on_prefetch {
            // Data work runs ahead of offscreen UI mounting. The larger band
            // gives workers a lead even when the next scroll input advances the viewport.
            let hint =
                ViewportPlanner::plan(&self.order, plan.scroll, plan.viewport_height, options.prefetch_viewports.max(0.0) + 0.75).hint;
            if self.last_hint != hint.keys || self.last_hint_width != Some(plan.viewport_width) {
                let keys: FxHashSet<_> = hint.keys.iter().collect();
                self.prefetched_at.retain(|key, _| keys.contains(key));
                for key in &hint.keys {
                    self.prefetched_at.entry(key.clone()).or_insert(frame);
                }
                self.last_hint.clone_from(&hint.keys);
                self.last_hint_width = Some(plan.viewport_width);
                cx.build(|cx| prefetch(cx, &hint));
            }
        }
        let parent = cx.resolve_node(target.parent_handle(cx)).expect("mounted viewport");
        if self.extent != plan.extent {
            self.extent = plan.extent;
            cx.change(parent, NodeChange::VirtualExtent(Some(plan.extent)));
        }
        if let Some((host_offset, target)) = plan.adjustment {
            cx.stage_virtual_scroll_adjustment(parent, self.pending_offset, host_offset, target, plan.restore_tail);
        }

        for key in &plan.removed {
            self.rows.remove(key).expect("removed resident").row.retire(cx, Retirement::Destroy);
        }

        let mut identities = self.rows.parked().chain(self.rows.active()).map(|(_, resident)| resident.row.identity.clone()).collect();
        let fast = options.placeholder.is_some() && plan.scroll.velocity.y.abs() > options.fast_fling_threshold;
        let mut mount = |cx: &mut MountCx<'_>, rows: &mut ResidencyPool<K, Resident>, slot: &PlannedSlot<K>| {
            let previous = rows.remove(&slot.key);
            let identity = if let Some(resident) = previous {
                let identity = resident.row.identity.clone();
                resident.row.retire(cx, Retirement::Destroy);
                identity
            } else {
                let label = options.row_label.as_ref().map_or_else(
                    || {
                        let mut hash = FxHasher::default();
                        slot.key.hash(&mut hash);
                        format!("{:016x}", hash.finish())
                    },
                    |label| label(&slot.key),
                );
                let group = options.logical_group.as_ref().map(|group| group(&slot.key));
                row_identity(self.region, label, group, &mut identities)
            };
            let mut build = |cx: &mut BuildCx<'_>| {
                let item = cx.row_signal(list, slot.key.clone());
                if let Some(placeholder) = options.placeholder.as_ref().filter(|_| fast) {
                    placeholder(cx, &slot.key, item)
                        .height(f64::from(slot.height))
                        .min_height(f64::from(slot.height))
                        .max_height(f64::from(slot.height))
                        .a11y_hidden()
                        .pointer_events_none()
                } else {
                    render(cx, &slot.key, item)
                }
            };
            let (row, observation) = build_row(cx, target, identity, &mut build, true);
            let observation = observation.expect("virtual rows observe geometry and pinning");
            rows.active_mut()
                .insert(slot.key.clone(), Resident { row, observation, origin: None, placeholder: fast, last_measurement: None });
        };

        let mut observe = false;
        for slot in &plan.slots {
            let visible = plan.viewport.visible.contains(&slot.rank);
            if let Some(resident) = self.rows.take_parked(&slot.key) {
                self.rows.active_mut().insert(slot.key.clone(), resident);
                observe = true;
            }
            if visible && needs_mount(&self.rows, &slot.key, fast) {
                mount(cx, &mut self.rows, slot);
                observe = true;
            }
        }

        let by_key: FxHashMap<_, _> = plan.slots.iter().map(|slot| (&slot.key, slot)).collect();
        let budget = options.mount_budget.unwrap_or_else(|| MountBudget::for_frame(cx.frame_interval()));
        self.scheduler.begin_frame(frame, budget);
        let mut deferred = false;
        for key in &plan.viewport.hint.keys {
            if !needs_mount(&self.rows, key, fast) {
                continue;
            }
            if !budget.allows_prefetch() {
                break;
            }
            if matches!(plan.scroll.activity, ScrollActivity::Idle) && self.prefetched_at.get(key) == Some(&frame) {
                deferred = true;
                continue;
            }
            if plan.prefetch_permit != Some(frame) {
                if self.requested_prefetch != Some(frame) {
                    self.requested_prefetch = Some(frame);
                    let permit = self.prefetch_permit;
                    cx.build(|build| {
                        build.spawn_at(WorkPriority::P2, "Virtual viewport prefetch", move |task| async move {
                            task.write(|write| write.set_if_changed(permit, Some(frame)));
                        });
                    });
                }
                break;
            }
            if !self.scheduler.try_prefetch(|| mount(cx, &mut self.rows, by_key[key])) {
                deferred = true;
                break;
            }
            observe = true;
        }

        let mut outgoing: Vec<_> = self
            .rows
            .active()
            .keys()
            .filter(|key| !by_key.contains_key(key))
            .map(|key| (self.order.rank(key).expect("deleted keys were removed"), key.clone()))
            .collect();
        outgoing.sort_unstable_by_key(|(rank, _)| *rank);
        for (_, key) in outgoing {
            let resident = &self.rows.active()[&key];
            let node = cx.resolve_node(resident.row.node).expect("mounted virtual row");
            if self.rows.can_retain_parked() && !resident.placeholder && cx.can_park(node) {
                let resident = self.rows.active_mut().get_mut(&key).expect("active row");
                cx.park(node);
                cx.set_if_changed(resident.observation.size, None);
                resident.origin = None;
                resident.last_measurement = None;
                if let Some((_, evicted)) = self.rows.park(&key) {
                    evicted.row.retire(cx, Retirement::Destroy);
                }
            } else {
                self.rows.remove(&key).expect("outgoing resident").row.retire(cx, Retirement::Destroy);
            }
        }

        let mut nodes = Vec::new();
        for slot in &plan.slots {
            if let Some(resident) = self.rows.active_mut().get_mut(&slot.key) {
                if resident.origin != Some(slot.origin) {
                    let node = cx.resolve_node(resident.row.node).expect("mounted virtual row");
                    cx.change(node, NodeChange::SlotOrigin(Some(slot.origin)));
                    resident.origin = Some(slot.origin);
                }
                nodes.push(resident.row.node);
            }
        }
        target.set_nodes(cx, nodes);
        if observe {
            cx.refresh_current_structure();
        }

        let mut contiguous = plan.viewport.visible.clone();
        while contiguous.start > plan.viewport.prefetch.start && self.is_active_at(contiguous.start - 1) {
            contiguous.start -= 1;
        }
        while contiguous.end < plan.viewport.prefetch.end && self.is_active_at(contiguous.end) {
            contiguous.end += 1;
        }
        let window = plan.viewport.window_for_resident(&self.order, plan.scroll, plan.viewport_height, contiguous);
        cx.set_if_changed(self.window, window);
        if deferred || fast && self.rows.active().values().any(|row| row.placeholder) {
            self.schedule_frame(cx, frame);
        } else if self.requested_frame != Some(frame) {
            self.requested_frame = None;
        }
    }

    fn is_active_at(&self, rank: usize) -> bool {
        self.order.key_at(rank).is_some_and(|key| self.rows.active().contains_key(key))
    }

    fn schedule_frame(&mut self, cx: &mut MountCx<'_>, frame: Duration) {
        if self.requested_frame != Some(frame) {
            self.requested_frame = Some(frame);
            cx.request_next_frame(self.next_frame);
        }
    }
}

fn needs_mount<K: Clone + Eq + Hash>(rows: &ResidencyPool<K, Resident>, key: &K, fast: bool) -> bool {
    rows.active().get(key).is_none_or(|resident| resident.placeholder && !fast)
}
