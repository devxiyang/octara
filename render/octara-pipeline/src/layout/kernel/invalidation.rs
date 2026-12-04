//! Layout invalidation driven by the retained arena's dirty columns.

use super::*;
use crate::layout::slots::virtual_axes;
use octara_core::tree::{DirtyMask, GeometryDemand};

impl LayoutKernel {
    /// Reuse the current text leaf frames when the host's cached size queries
    /// still match. Any change requiring scroll or anchor feedback uses project.
    pub fn reuse_text_frames(&mut self, tree: &Tree, delta: &TreeDelta, viewport: WindowViewport, text: &mut impl TextMeasure) -> bool {
        let focus = tree.focus().filter(|&node| tree.node(node).is_some_and(|core| core.state.contains(State::FOCUS_VISIBLE)));
        if delta.layout_dirty.is_empty()
            || self.viewport != Some(viewport)
            || self.resize_budget != 0
            || !self.pending_boundaries.is_empty()
            || self.text_revision != text.revision()
            || self.keyboard_focus != focus
            || !self.anchors.targets.is_empty()
            || !self.deferred_resize.is_empty()
            || !self.rollback_dirty.is_empty()
            || !self.dirty_roots.is_empty()
            || !self.native_dirty.is_empty()
            || !delta.created.is_empty()
            || !delta.retired.is_empty()
            || delta.dirty_mask().contains(DirtyMask::SPATIAL_ONLY)
            || !delta.topology_dirty.iter().all(|node| delta.layout_dirty.contains(&node))
            || !delta.virtual_extents.is_empty()
            || !delta.virtual_origins.is_empty()
            || !delta.semantics_dirty.iter().all(|node| delta.layout_dirty.contains(&node))
            || !delta.geometry_demands.iter().all(|demand| matches!(demand, GeometryDemand::Editor(_)))
        {
            return false;
        }
        for node in delta.layout_dirty.iter() {
            let Some(core) = tree.node(node) else { return false };
            let Some(previous) = self.meta.get(node).and_then(|meta| meta.inputs) else { return false };
            if !matches!(core.kind, NodeKind::Text | NodeKind::TextInput)
                || previous.virtual_port
                || previous.style != core.style_rev
                || previous.parent != tree.physical_parent(node)
                || previous.flow != tree.layout_children_revision(node)
                || !tree.is_shown(node)
                || tree.text(node).is_some_and(|slot| !slot.links.is_empty())
                || !text.measurements_unchanged(tree, node)
            {
                return false;
            }
        }
        for node in delta.editor_dirty.iter() {
            let Some(content) = self.local_content(node) else { return false };
            if tree.scroll(node).is_some_and(|scroll| scroll.requested.is_some() || scroll.offset != Vec2::default())
                || self.scroll_range(node).is_some_and(|range| range.max != Vec2::default())
                || text.editor_scroll_range(tree, node, content.w, content.h) > 0.0
            {
                return false;
            }
        }
        for node in delta.layout_dirty.iter() {
            self.sync_measurement(tree, node);
            if let Some(revision) = tree.node(node).map(|core| core.layout_rev)
                && let Some(inputs) = &mut self.meta[node].inputs
            {
                inputs.layout = revision;
            }
        }
        self.changed.clear();
        self.local_changed.clear();
        self.scroll_changed.clear();
        true
    }

    pub(super) fn invalidate_inputs(
        &mut self,
        tree: &Tree,
        delta: &TreeDelta,
        initial: bool,
        text: &mut impl LayoutText,
        projection: &mut Projection,
    ) {
        for retired in &delta.retired {
            let node = retired.node();
            self.queue_anchor_watchers(tree, node, projection);
            self.set_frame(tree, node, None, projection);
            self.links.remove(node);
            self.clear_deferred_resize(node);
            self.pending_boundaries.remove(node);
            if let RetiredNode::Destroyed(_) = retired {
                self.meta.remove(node);
                self.layouts.remove(node);
                self.virtual_axes.remove(node);
                self.virtual_slots.remove(node);
                self.caches.remove(node);
                self.boundary_states.remove(node);
                self.boundary_probes.remove(node);
                self.grid_info.remove(node);
                self.hoisted_by.remove(node);
                for child in self.hoisted_oof.remove(node).into_iter().flatten() {
                    if self.hoisted_by.get(child) == Some(&node) {
                        self.hoisted_by.remove(child);
                    }
                }
                self.clip_cache.get_mut().expect("clip cache lock poisoned").remove(node);
                self.anchors.watchers.remove(node);
                self.fits.remove(node);
                self.placement.remove(node);
                self.natural_sizes.remove(node);
                self.measurements.remove(node);
                self.native_sizes.remove(node);
                self.anchors.sync(tree, node);
            }
        }
        let mut pending = std::mem::take(&mut self.topology_scratch);
        pending.union_with(&delta.topology_dirty);
        pending.union_with(&delta.layout_dirty);
        pending.union_with(&delta.virtual_extents);
        if initial {
            for (node, core) in tree.nodes() {
                if core.kind != NodeKind::Link {
                    self.update_meta(tree, node);
                    pending.insert(node);
                }
            }
            for node in tree.overlay_nodes() {
                self.anchors.sync(tree, node);
                if tree.is_isolated_anchor(node) {
                    projection.queue_anchor(tree, node);
                }
            }
        } else {
            for node in delta.created.iter().copied().chain(delta.semantics_dirty.iter()) {
                if self.update_meta(tree, node) {
                    projection.layout_dirty.insert(node);
                }
            }
            for node in delta.overlay_dirty.iter() {
                let previous = self.anchors.targets.contains_key(node);
                self.anchors.sync(tree, node);
                if self.anchors.targets.contains_key(node) != previous {
                    if let Some(parent) = tree.physical_parent(node) {
                        pending.insert(parent);
                    }
                    if !self.anchors.targets.contains_key(node) {
                        self.placement.remove(node);
                        self.fits.remove(node);
                        self.natural_sizes.remove(node);
                    }
                    self.invalidate(tree, node, false);
                }
            }
        }

        self.invalidate_virtual_sizes(tree, delta, projection);
        for node in delta.virtual_origins.iter() {
            self.update_virtual_slot(tree, node, projection);
            projection.layout_dirty.insert(node);
        }
        for parent in delta.topology_dirty.iter() {
            for &child in tree.children(parent) {
                if self.meta.get(child).and_then(|meta| meta.inputs).is_none_or(|previous| previous.parent != Some(parent)) {
                    for moved in tree.subtree(child) {
                        if self.update_meta(tree, moved) {
                            projection.layout_dirty.insert(moved);
                        }
                    }
                    pending.insert(child);
                }
                self.update_virtual_slot(tree, child, projection);
            }
        }

        for node in pending.iter() {
            let Some(core) = tree.node(node).filter(|core| core.kind != NodeKind::Link) else { continue };
            let previous = self.meta.get(node).and_then(|meta| meta.inputs);
            let current = LayoutDependencies {
                layout: core.layout_rev,
                style: core.style_rev,
                parent: tree.physical_parent(node),
                flow: tree.layout_children_revision(node),
                virtual_port: tree.virtual_extent(node).is_some(),
            };
            if previous == Some(current) {
                continue;
            }
            self.update_meta(tree, node);
            self.meta[node].inputs = Some(current);
            if current.virtual_port {
                self.virtual_axes.entry(node).expect("retained virtual port").or_insert_with(|| virtual_axes(tree, node));
            } else {
                self.virtual_axes.remove(node);
            }
            if !tree.is_live(node) {
                self.invalidate(tree, node, false);
                continue;
            }
            let style_changed = previous.is_none_or(|old| old.style != current.style || old.parent != current.parent);
            let children_changed = previous.is_none_or(|old| old.flow != current.flow || old.virtual_port != current.virtual_port);
            if style_changed {
                self.boundary_probes.remove(node);
            }
            let measured = is_measure_leaf(core.kind);
            let measurement_changed = measured
                && self.sync_measurement(tree, node)
                && (style_changed
                    || children_changed
                    || !matches!(core.kind, NodeKind::Text | NodeKind::TextInput)
                    || !text.measurements_unchanged(tree, node));
            let placement_echo = delta.overlay_dirty.contains(&node) && previous.is_some() && !style_changed && !children_changed;
            let slot_topology_only = current.virtual_port && delta.topology_dirty.contains(&node) && !children_changed;
            if style_changed || children_changed || measurement_changed || (!measured && !placement_echo && !slot_topology_only) {
                let allow_self = !style_changed && children_changed && tree.layout_style_ref(node).contain.contains(Contain::SIZE);
                projection.layout_dirty.insert(node);
                self.invalidate(tree, node, allow_self);
            }
        }
        pending.clear();
        self.topology_scratch = pending;
    }

    fn update_meta(&mut self, tree: &Tree, node: NodeId) -> bool {
        let Some(core) = tree.node(node).filter(|core| core.kind != NodeKind::Link) else { return false };
        let meta = self.meta.get_or_default(node).expect("retained layout node");
        meta.depth = physical_depth(tree, node).try_into().unwrap_or(u16::MAX);
        let live = tree.is_live(node);
        let attachment_changed = meta.flags.contains(LayoutFlags::LIVE) != live;
        meta.flags.set(LayoutFlags::LIVE, live);
        attachment_changed || meta.inputs.is_some_and(|inputs| inputs.parent != core.parent)
    }

    pub(in crate::layout) fn invalidate(&mut self, tree: &Tree, node: NodeId, allow_self: bool) {
        if tree.link(node).is_some() {
            return;
        }
        if !tree.is_live(node) {
            if tree.is_parked(node) {
                // A detached subtree can be reattached with its warm layout. Clear
                // the affected caches immediately since it has no active layout root.
                for at in std::iter::successors(Some(node), |&at| tree.physical_parent(at)) {
                    self.caches.remove(at);
                    self.meta[at].flags.insert(LayoutFlags::SUBTREE_DIRTY);
                }
            }
            return;
        }
        let mut current = Some(node);
        while let Some(at) = current {
            let meta = &mut self.meta[at];
            meta.flags.insert(if at == node { LayoutFlags::DIRTY } else { LayoutFlags::SUBTREE_DIRTY });
            self.dirty_caches.insert(at);
            let is_root = at == tree.root() || isolated_anchor(tree, at) || virtual_parent(tree, at).is_some();
            let is_boundary = (at != node || allow_self)
                && self.frames.contains_key(at)
                && meta.flags.intersects(LayoutFlags::BOUNDARY_IMPLICIT | LayoutFlags::BOUNDARY_EXPLICIT)
                && self.boundary_states.contains_key(at);
            if is_root || is_boundary {
                self.dirty_roots.insert((meta.depth, at));
                return;
            }
            current = tree.physical_parent(at);
        }
    }

    pub(super) fn next_epoch(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            self.epoch = 1;
            self.meta.values_mut().for_each(|meta| meta.layout_epoch = 0);
        }
    }

    pub(in crate::layout) fn stamp(&mut self, node: NodeId) {
        if let Some(meta) = self.meta.get_mut(node) {
            meta.layout_epoch = self.epoch;
            self.layout_touched.insert(node);
            self.stage_layout_touched.insert(node);
        }
    }

    pub(super) fn relayout(&mut self, tree: &Tree, text: &mut impl LayoutText, projection: &mut Projection) {
        while let Some((_, node)) = self.dirty_roots.pop_first() {
            for dirty in self.dirty_caches.iter() {
                if let Some(cache) = self.caches.get_mut(dirty) {
                    cache.clear();
                }
            }
            self.dirty_caches.clear();
            let Some(meta) = self.meta.get(node) else { continue };
            if !tree.is_live(node) || !meta.flags.intersects(LayoutFlags::DIRTY | LayoutFlags::SUBTREE_DIRTY) {
                continue;
            }
            if isolated_anchor(tree, node) {
                self.natural_sizes.remove(node);
                projection.queue_anchor(tree, node);
                continue;
            }
            if virtual_parent(tree, node).is_some() {
                projection.layout_dirty.insert(node);
                continue;
            }
            if self.split_boundaries
                && tree.layout_style_ref(node).contain.contains(Contain::LAYOUT | Contain::SIZE)
                && let Some(input) = self.boundary_states.get(node).map(|state| state.input)
            {
                self.pending_boundaries.entry(node).expect("retained layout boundary").or_insert(input);
                self.work.boundaries_hit += 1;
                projection.layout_dirty.insert(node);
                continue;
            }
            let mut compute = Compute::new(self, tree, text);
            if node == tree.root() {
                compute.root(node, projection.viewport.size);
            } else if let Some(previous) = compute.kernel.boundary_states.get(node).map(|state| (**state).clone()) {
                let (output, probes_changed) = compute.boundary(node, previous.input);
                drop(compute);
                self.work.boundaries_hit += 1;
                let contained = tree.layout_style_ref(node).contain.contains(Contain::LAYOUT | Contain::SIZE);
                if probes_changed
                    || output.size != previous.output.size
                    || (!contained
                        && (output.scrollable_overflow_rect != previous.output.scrollable_overflow_rect
                            || output.baselines != previous.output.baselines))
                    || !output.oof_candidates.is_empty()
                {
                    self.work.escalations += 1;
                    self.meta[node].flags.remove(LayoutFlags::BOUNDARY_IMPLICIT | LayoutFlags::BOUNDARY_EXPLICIT);
                    self.boundary_states.remove(node);
                    if let Some(parent) = tree.physical_parent(node) {
                        self.invalidate(tree, parent, true);
                    }
                }
            }
        }
    }

    #[cfg(any(feature = "paint", all(test, feature = "text")))]
    pub(crate) fn copy_measure_inputs_to(&self, tree: &Tree, cold: &mut Self) {
        cold.eager_boundaries = true;
        cold.native_sizes = self.native_sizes.clone();
        cold.keyboard_focus = self.keyboard_focus;
        cold.cold_editor_size = tree.focus().and_then(|node| Some((node, rect_size(self.local_content(node)?))));
        for (node, &anchor) in self.scroll_anchors.iter() {
            cold.scroll_anchors.insert(node, anchor);
        }
    }

    fn sync_measurement(&mut self, tree: &Tree, node: NodeId) -> bool {
        let measurement = if let Some(editor) = tree.editor(node) {
            let style = tree.text_style(node);
            let min_rows = editor.rows.0.max(1);
            if !editor.committed_attachments().is_empty() || !editor.committed_decorations().is_empty() {
                Measurement::Multiline { value_rev: editor.value_rev(), secure: editor.is_secure(), rows: editor.rows, style }
            } else if !editor.multiline {
                Measurement::SingleLine(style.line_height)
            } else if min_rows >= editor.rows.1 {
                Measurement::FixedRows { rows: min_rows, line_height: style.line_height }
            } else {
                Measurement::Multiline { value_rev: editor.value_rev(), secure: editor.is_secure(), rows: editor.rows, style }
            }
        } else if let Some(text) = tree.text(node) {
            Measurement::Text { revision: text.text_rev, style: tree.text_style(node), mono: tree.theme_at(node).typography.mono }
        } else {
            Measurement::Leaf(tree.node(node).expect("retained measure node").layout_rev)
        };
        self.measurements.insert(node, measurement) != Some(measurement)
    }
}
