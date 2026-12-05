//! Entity allocation, attachment, and reclamation.

use super::*;

impl Tree {
    pub(super) fn allocate(&mut self, spec: NodeSpec, delta: &mut TreeDelta) -> NodeId {
        let mut core = NodeCore::new(spec.content.kind());
        if core.kind == NodeKind::TextInput {
            core.flags.insert(NodeFlags::FOCUSABLE);
        }
        core.present.insert(TableMask::PROVENANCE);
        let node = self.nodes.insert(core);
        self.style_interner.retain(self.initial_style);
        self.resolved_styles.insert(node, self.initial_style);
        self.tables
            .provenance
            .insert(node, Provenance { id: None, test_id: None, row_key: spec.row_key, component: spec.component, origin: spec.origin });
        match spec.content {
            NodeContent::Box => {}
            NodeContent::Text(text) => {
                self.nodes[node].present.insert(TableMask::TEXTS);
                self.tables.texts.insert(node, TextSlot { text, ..Default::default() });
            }
            NodeContent::TextInput(editor) => {
                self.nodes[node].present.insert(TableMask::EDITORS);
                self.tables.editors.insert(node, *editor);
            }
            NodeContent::Image { image, fit } => {
                self.nodes[node].present.insert(TableMask::IMAGES);
                self.tables.images.insert(node, ImageSlot { image, fit });
            }
            NodeContent::ImageSource { source, fit } => {
                self.nodes[node].present.insert(TableMask::MEDIA_SOURCES);
                self.tables.media_sources.insert(node, MediaSourceSlot::new(source, fit));
            }
            NodeContent::Icon(icon) => {
                self.nodes[node].present.insert(TableMask::ICONS);
                self.tables.icons.insert(node, icon);
            }
            NodeContent::Canvas(canvas) => {
                self.nodes[node].present.insert(TableMask::CANVASES);
                self.tables.canvases.insert(node, canvas);
            }
            NodeContent::Native { kind, slot } => {
                self.nodes[node].flags.insert(NodeFlags::HAS_NATIVE);
                self.nodes[node].present.insert(TableMask::NATIVES);
                self.tables.natives.insert(node, NativeSlot { kind, slot, props: None, props_rev: 0, live: false, frame: None });
                self.native_index.insert(node);
            }
        }
        delta.created.push(node);
        self.refresh_style_bloom(node);
        self.sync_scroll_slot(node, delta);
        self.content_changed(node, delta);
        node
    }

    pub(super) fn layout_changed(&mut self, node: NodeId, delta: &mut TreeDelta) {
        let rev = &mut self.nodes[node].layout_rev;
        *rev = rev.wrapping_add(1);
        delta.layout_dirty.insert(node);
    }

    pub(super) fn paint_changed(&mut self, node: NodeId, delta: &mut TreeDelta) {
        let rev = &mut self.nodes[node].paint_rev;
        *rev = rev.wrapping_add(1);
        delta.paint_color.remove(node);
        delta.spatial_only.remove(node);
        delta.paint_dirty.insert(node);
    }

    pub(super) fn semantics_changed(&mut self, node: NodeId, delta: &mut TreeDelta) {
        let rev = &mut self.nodes[node].semantics_rev;
        *rev = rev.wrapping_add(1);
        delta.semantics_dirty.insert(node);
    }

    pub(super) fn logical_semantics_changed(&mut self, root: NodeId, delta: &mut TreeDelta) {
        let mut pending: SmallVec<[NodeId; 8]> = smallvec::smallvec![root];
        while let Some(node) = pending.pop() {
            self.semantics_changed(node, delta);
            pending.extend(self.logical_children(node));
        }
    }

    pub(super) fn content_changed(&mut self, node: NodeId, delta: &mut TreeDelta) {
        self.layout_changed(node, delta);
        self.paint_changed(node, delta);
        self.semantics_changed(node, delta);
    }

    pub(super) fn index_names(&mut self, node: NodeId, add: bool) {
        if !self.has_table(node, TableMask::PROVENANCE) {
            return;
        }
        let provenance = &self.tables.provenance[node];
        for (id, index) in [(provenance.id.as_ref(), &mut self.id_index), (provenance.test_id.as_ref(), &mut self.test_id_index)] {
            let Some(id) = id else { continue };
            if add {
                index.entry(id.clone()).or_default().push(node);
            } else if let Some(nodes) = index.get_mut(id) {
                nodes.retain(|other| *other != node);
                if nodes.is_empty() {
                    index.remove(id);
                }
            }
        }
    }

    pub(super) fn set_attachment(&mut self, root: NodeId, attached: bool, delta: &mut TreeDelta) {
        if self.nodes[root].flags.contains(NodeFlags::ATTACHED) == attached {
            return;
        }
        let subtree: SmallVec<[NodeId; 16]> = self.subtree(root).collect();
        for node in subtree {
            let core = &mut self.nodes[node];
            if core.flags.contains(NodeFlags::EXITING) {
                continue;
            }
            core.flags.set(NodeFlags::ATTACHED, attached);
            self.index_names(node, attached);
            self.semantics_changed(node, delta);
        }
    }

    pub(super) fn detach(&mut self, child: NodeId, delta: &mut TreeDelta) {
        let Some(parent) = self.nodes[child].parent.take() else { return };
        self.nodes.remove_child(parent, child);
        self.remove_row_index(parent, child);
        if self.nodes[child].style_bloom & !sensitivity::DEFAULT != 0 {
            self.refresh_style_bloom(parent);
        }
        self.set_attachment(child, false, delta);
        delta.topology_dirty.insert(parent);
        self.layout_changed(parent, delta);
    }

    pub(super) fn attach(&mut self, parent: NodeId, index: usize, child: NodeId, delta: &mut TreeDelta) {
        self.forget_parked_owner(child);
        self.set_parked(child, self.is_parked(parent), delta);
        self.nodes[child].parent = Some(parent);
        let children = self.nodes.children(parent);
        let candidates =
            children.iter().enumerate().filter(|&(_, &id)| id != self.overlay_root && !self.nodes[id].flags.contains(NodeFlags::EXITING));
        let index = candidates
            .map(|(index, _)| index)
            .nth(index)
            .unwrap_or_else(|| children.iter().position(|&id| id == self.overlay_root).unwrap_or(children.len()));
        self.nodes.insert_child(parent, index, child);
        if let Some(key) = self.provenance(child).and_then(|p| p.row_key.clone()) {
            self.row_children.insert((parent, key), child);
        }
        self.set_attachment(child, self.is_live(parent), delta);
        self.add_style_bloom(parent, self.nodes[child].style_bloom);
        delta.topology_dirty.insert(parent);
        self.layout_changed(parent, delta);
    }

    pub(super) fn set_parked(&mut self, root: NodeId, parked: bool, delta: &mut TreeDelta) {
        if self.is_parked(root) != parked {
            let nodes: SmallVec<[NodeId; 16]> = self.subtree(root).collect();
            for node in nodes {
                self.nodes[node].flags.set(NodeFlags::PARKED, parked);
                if parked && let Some(slot) = self.tables.scrolls.get_mut(node) {
                    let stationary = ScrollSlot {
                        overscroll: Vec2::default(),
                        velocity: Vec2::default(),
                        activity: ScrollActivity::Idle,
                        track: None,
                        ..*slot
                    };
                    if stationary != *slot {
                        *slot = stationary;
                        delta.scroll_dirty.insert(node);
                    }
                }
            }
        }
    }

    pub(super) fn park(&mut self, node: NodeId, delta: &mut TreeDelta) {
        let owner = self.physical_parent(node).expect("validated resident");
        let transient = State::PRESSED | State::HOVER | State::DRAG_OVER | State::DRAGGING | State::DROP_HOVER;
        let affected: SmallVec<[NodeId; 2]> = self.subtree(node).filter(|&child| self.nodes[child].state.intersects(transient)).collect();
        for child in affected {
            delta.merge(self.apply_runtime(RuntimeOp::SetState { node: child, state: transient, on: false }));
        }
        self.detach(node, delta);
        self.set_parked(node, true, delta);
        self.parked_owners.insert(node, owner);
        self.parked_children.entry(owner).expect("live parking owner").or_default().push(node);
        self.set_slot_origin(node, None, delta);
    }

    pub(super) fn forget_parked_owner(&mut self, node: NodeId) {
        if let Some(owner) = self.parked_owners.remove(node)
            && let Some(children) = self.parked_children.get_mut(owner)
        {
            children.retain(|&child| child != node);
            if children.is_empty() {
                self.parked_children.remove(owner);
            }
        }
    }

    pub(super) fn set_slot_origin(&mut self, node: NodeId, origin: Option<SlotOrigin>, delta: &mut TreeDelta) {
        if self.slot_origin(node) == origin {
            return;
        }
        self.nodes[node].present.set(TableMask::SLOT_ORIGIN, origin.is_some());
        if let Some(origin) = origin {
            self.tables.slot_origins.insert(node, origin);
        } else {
            self.tables.slot_origins.remove(node);
        }
        delta.virtual_origins.insert(node);
    }

    pub(super) fn adjust_virtual_scroll(&mut self, node: NodeId, shift: Vec2, delta: &mut TreeDelta) {
        if !(self.is_live(node) || self.is_parked(node)) || shift == Vec2::default() {
            return;
        }
        let Some(scroll) = self.tables.scrolls.get_mut(node) else { return };
        let add = |position: Vec2| Vec2::new(position.x + shift.x, position.y + shift.y);
        let position = add(scroll.offset);
        if !position.x.is_finite() || !position.y.is_finite() {
            return;
        }
        scroll.offset = position;
        if let Some((_, target)) = &mut scroll.requested {
            *target = add(*target);
        }
        if let Some(track) = &mut scroll.track {
            track.track = track.track.translated(shift);
        }
        delta.scroll_dirty.insert(node);
    }

    pub(super) fn remove_row_index(&mut self, parent: NodeId, node: NodeId) {
        if let Some(key) = self.provenance(node).and_then(|p| p.row_key.clone())
            && self.row_children.get(&(parent, key.clone())) == Some(&node)
        {
            self.row_children.remove(&(parent, key));
        }
    }

    pub(super) fn clear_node(&mut self, node: NodeId, delta: &mut TreeDelta) {
        if !self.is_parked(node)
            && let Some(key) = self.visual(node).matched_geometry
        {
            delta.matched_departures.insert(node, key);
        }
        self.forget_parked_owner(node);
        if let Some(parent) = self.physical_parent(node) {
            self.remove_row_index(parent, node);
        }
        self.index_names(node, false);
        self.overlay_index.remove(node);
        self.native_index.remove(node);
        self.doc_selections.remove(node);
        self.input_mode_previews.remove(node);
        self.search_marks.remove(node);
        #[cfg(debug_assertions)]
        self.layout_probes.remove(node);
        if self.nodes[node].present.contains(TableMask::STYLES) {
            self.nodes[node].present.remove(TableMask::STYLES);
            self.tables.styles.remove(node).expect("style slot");
        }
        if let Some(resolved) = self.resolved_styles.remove(node) {
            self.style_interner.release(resolved);
        }
        if self.nodes[node].present.contains(TableMask::NATIVES) {
            delta.retired_native_props.extend(self.tables.natives[node].props.take());
        }
        if let Some(asset) = self.tables.remove(node, self.nodes[node].present) {
            delta.retired_assets.push(asset);
        }
        self.nodes.remove(node);
        delta.retired.push(RetiredNode::Destroyed(node));
    }

    pub(super) fn replace_text(&mut self, node: NodeId, mut rich: RichText, delta: &mut TreeDelta) {
        let old = &mut self.tables.texts[node];
        if old.links.is_empty() && rich.links.is_empty() && old.attachments.is_empty() && rich.attachments.is_empty() {
            let same_runs = old.runs == rich.runs;
            if same_runs && old.text == rich.text {
                return;
            }
            old.text = rich.text;
            if !same_runs {
                old.runs = rich.runs;
            }
            old.text_rev = old.text_rev.wrapping_add(1);
            delta.topology_dirty.insert(node);
            self.content_changed(node, delta);
            return;
        }
        rich.attachments.sort_by_key(|attachment| (attachment.range.start, attachment.range.end));
        if old.links.is_empty()
            && rich.links.is_empty()
            && old.runs == rich.runs
            && old.attachments == rich.attachments
            && old.text == rich.text
        {
            return;
        }
        let revision = old.text_rev.wrapping_add(1);
        let retired = std::mem::take(&mut old.links);
        for link in retired {
            self.clear_node(link, delta);
        }
        let mut links = Vec::with_capacity(rich.links.len());
        let attached = self.is_live(node);
        let parked = self.is_parked(node);
        for link in rich.links {
            let mut core = NodeCore { parent: Some(node), ..NodeCore::new(NodeKind::Link) };
            core.flags.set(NodeFlags::ATTACHED, attached);
            core.flags.set(NodeFlags::PARKED, parked);
            core.flags.insert(NodeFlags::FOCUSABLE);
            let id = self.nodes.insert(core);
            self.style_interner.retain(self.initial_style);
            self.resolved_styles.insert(id, self.initial_style);
            let from = self.inherited_at(Some(node));
            self.resolve_implicit_style(id, from, delta);
            self.nodes[id].present.insert(TableMask::LINKS);
            self.tables.links.insert(id, link);
            self.nodes.set_inline_ordinal(id, links.len());
            links.push(id);
            delta.created.push(id);
            self.semantics_changed(id, delta);
        }
        if self.has_table(node, TableMask::INLINE_MEDIA)
            || rich.attachments.iter().any(|attachment| matches!(attachment.content, crate::model::text::InlineContent::ImageSource { .. }))
        {
            use crate::model::text::InlineContent;
            // Reconcile image occurrences in text order even when preceding objects change their indices.
            let mut previous = self.tables.inline_media.remove(node).into_iter().flat_map(BTreeMap::into_values);
            let slots: BTreeMap<_, _> = rich
                .attachments
                .iter()
                .enumerate()
                .filter_map(|(index, attachment)| {
                    let InlineContent::ImageSource { source, fit, .. } = &attachment.content else { return None };
                    let slot = previous
                        .next()
                        .filter(|slot| slot.source == *source && slot.fit == *fit)
                        .unwrap_or_else(|| MediaSourceSlot::new(source.clone(), *fit));
                    Some((index, slot))
                })
                .collect();
            self.nodes[node].present.set(TableMask::INLINE_MEDIA, !slots.is_empty());
            if !slots.is_empty() {
                self.tables.inline_media.insert(node, slots);
            }
        }
        self.nodes[node].present.insert(TableMask::TEXTS);
        self.tables
            .texts
            .insert(node, TextSlot { text: rich.text, runs: rich.runs, attachments: rich.attachments, links, text_rev: revision });
        delta.topology_dirty.insert(node);
        self.content_changed(node, delta);
    }
}
