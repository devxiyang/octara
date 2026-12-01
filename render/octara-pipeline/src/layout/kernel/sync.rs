//! Incremental layout inputs and dirty-boundary scheduling.

use super::*;

impl LayoutKernel {
    pub(super) fn sync(&mut self, tree: &Tree, delta: &TreeDelta, initial: bool, projection: &mut Projection) {
        // Remove retired generations before adding a node that reuses the same slot.
        for retired in &delta.retired {
            let node = retired.node();
            self.queue_anchor_watchers(tree, node, projection);
            self.set_frame(tree, node, None, projection);
            self.links.remove(node);
            self.deferred_resize.remove(&node);
            self.pending_boundaries.remove(&node);
            if let Some(meta) = self.meta.get_mut(node) {
                meta.flags.remove(LayoutFlags::DEFERRED_RESIZE_DIRTY);
            }
            if let RetiredNode::Destroyed(_) = retired {
                self.meta.remove(node);
                self.revisions.remove(node);
                self.layouts.remove(node);
                self.excluded_children.remove(node);
                self.virtual_ports.remove(node);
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
        let mut topology = delta.topology_dirty.clone();
        if initial {
            for (node, _) in tree.nodes() {
                self.sync_meta(tree, node);
                if !tree.children(node).is_empty() || tree.virtual_extent(node).is_some() {
                    topology.insert(node);
                }
            }
            for node in tree.overlay_nodes() {
                self.anchors.sync(tree, node);
                if tree.overlay(node).is_some_and(|slot| slot.target.is_some()) {
                    projection.queue_anchor(tree, node);
                }
            }
        } else {
            for node in delta.created.iter().copied().chain(delta.semantics_dirty.iter()) {
                if self.sync_meta(tree, node) {
                    projection.layout_dirty.insert(node);
                }
            }
            for node in delta.overlay_dirty.iter() {
                let previous = self.anchors.targets.contains_key(node);
                self.anchors.sync(tree, node);
                if self.anchors.targets.contains_key(node) != previous {
                    if let Some(parent) = tree.physical_parent(node) {
                        topology.insert(parent);
                        self.invalidate(tree, parent, false);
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

        self.sync_virtual_inputs(tree, delta, &mut topology, projection);

        let mut slot_topology_only = DirtyBitmap::default();
        let mut virtual_flow_changed = DirtyBitmap::default();
        for node in topology.iter() {
            self.sync_flow_children(tree, node, &mut slot_topology_only, &mut virtual_flow_changed);
            for &child in tree.children(node) {
                if self.revisions.get(child).is_none_or(|previous| previous.parent != Some(node)) {
                    for moved in tree.subtree(child) {
                        if self.sync_meta(tree, moved) {
                            projection.layout_dirty.insert(moved);
                        }
                    }
                }
                self.sync_virtual_slot(tree, child, projection);
            }
        }

        for node in delta.layout_dirty.iter().chain(topology.iter().filter(|node| !delta.layout_dirty.contains(node))) {
            let Some(core) = tree.node(node).filter(|core| core.kind != NodeKind::Link) else { continue };
            let previous = self.revisions.get(node).copied();
            let revision = InputRevision { layout: core.layout_rev, style: core.style_rev, parent: tree.physical_parent(node) };
            if previous == Some(revision) && !virtual_flow_changed.contains(&node) {
                continue;
            }
            self.revisions.insert(node, revision);
            self.sync_meta(tree, node);
            if !tree.is_live(node) {
                self.invalidate(tree, node, false);
                continue;
            }

            let style_changed = previous.is_none_or(|old| old.style != revision.style);
            if style_changed {
                self.boundary_probes.remove(node);
            }
            let slot_topology_only = slot_topology_only.contains(&node);
            let children_changed = topology.contains(&node) && !slot_topology_only;
            let measured = is_measure_leaf(core.kind);
            let measurement_changed = measured && self.sync_measurement(tree, node);
            let placement_echo = delta.overlay_dirty.contains(&node) && previous.is_some() && !style_changed && !children_changed;
            if style_changed || children_changed || measurement_changed || (!measured && !placement_echo && !slot_topology_only) {
                let allow_self = !style_changed && children_changed && tree.layout_style_ref(node).contain.contains(Contain::SIZE);
                projection.layout_dirty.insert(node);
                self.invalidate(tree, node, allow_self);
            }
        }
        if initial {
            for (node, core) in tree.nodes().filter(|(_, core)| core.kind != NodeKind::Link) {
                self.revisions.entry(node).expect("live tree key").or_insert(InputRevision {
                    layout: core.layout_rev,
                    style: core.style_rev,
                    parent: core.parent,
                });
            }
        }
    }

    fn sync_meta(&mut self, tree: &Tree, node: NodeId) -> bool {
        let Some(core) = tree.node(node).filter(|core| core.kind != NodeKind::Link) else { return false };
        let meta = self.meta.entry(node).expect("live layout node").or_default();
        meta.depth = physical_depth(tree, node).try_into().unwrap_or(u16::MAX);
        let live = tree.is_live(node);
        let attachment_changed = meta.flags.contains(LayoutFlags::LIVE) != live;
        meta.flags.set(LayoutFlags::LIVE, live);
        let parent_changed = self.revisions.get(node).is_some_and(|revision| revision.parent != core.parent);
        if parent_changed {
            self.revisions[node].parent = core.parent;
        }
        attachment_changed || parent_changed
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
                self.pending_boundaries.entry(node).or_insert(input);
                self.work.boundaries_hit += 1;
                projection.layout_dirty.insert(node);
                continue;
            }
            let mut compute = Compute::new(self, tree, text);
            if node == tree.root() {
                compute.root(node, projection.viewport.size);
            } else if let Some(previous) = compute.kernel.boundary_states.get(node).map(|state| (**state).clone()) {
                let (output, probes_changed) = compute.boundary(node, previous.input);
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
            Measurement::Text { revision: text.text_rev, style: tree.text_style(node), mono: tree.theme_at(node).font_mono }
        } else {
            Measurement::Leaf(tree.node(node).expect("retained measure node").layout_rev)
        };
        self.measurements.insert(node, measurement) != Some(measurement)
    }
}
