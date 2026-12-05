//! Authored payload changes and interaction reconciliation.

use super::*;

impl Tree {
    pub(super) fn commit_change(
        &mut self,
        node: NodeId,
        change: NodeChange,
        resolve: &impl Fn(NodeRef) -> NodeId,
        style_roots: &mut DirtyBitmap,
        theme_roots: &mut DirtyBitmap,
        delta: &mut TreeDelta,
    ) {
        let sensitivity_changed = matches!(
            change,
            NodeChange::Style(_)
                | NodeChange::Theme(_)
                | NodeChange::Text(_)
                | NodeChange::RichText(_)
                | NodeChange::SpliceText { .. }
                | NodeChange::TextReveal(_)
                | NodeChange::Paint(_)
                | NodeChange::Overlay(_)
        );
        match change {
            NodeChange::InputModePreview(touch) => {
                if self.input_mode_previews.insert(node, touch) != Some(touch) {
                    style_roots.insert(node);
                }
            }
            NodeChange::VirtualExtent(extent) => {
                if self.virtual_extent(node) != extent {
                    self.nodes[node].present.set(TableMask::VIRTUAL_EXTENT, extent.is_some());
                    if let Some(extent) = extent {
                        self.tables.virtual_extents.insert(node, extent);
                    } else {
                        self.tables.virtual_extents.remove(node);
                    }
                    delta.virtual_extents.insert(node);
                }
            }
            NodeChange::SlotOrigin(origin) => self.set_slot_origin(node, origin, delta),
            NodeChange::AdjustVirtualScroll { .. } => unreachable!("scroll adjustment follows style resolution"),
            NodeChange::Style(authored) => {
                let from = self.inherited_at(self.logical_parent(node));
                self.nodes[node].present.insert(TableMask::STYLES);
                let compiled = authored.compiled.map_or(0, |preset| self.compiled_styles.sensitivity(preset));
                let style = self.tables.styles.entry(node).expect("style target key").or_insert_with(|| StyleSlot {
                    theme_revision: self.root_theme_revision,
                    sensitivity: 0,
                    authored: AuthoredStyle::default(),
                    inherited: from,
                    inherited_from: from,
                    scroll_policy: None,
                });
                style.sensitivity = sensitivity::authored(&authored) | compiled;
                style.authored = *authored;
                style_roots.insert(node);
            }
            NodeChange::Theme(patch) => {
                if self.authored_theme(node) == patch.as_deref() {
                    return;
                }
                if let Some(scope) = self.tables.theme_scopes.get_mut(node) {
                    scope.base_revision = None;
                }
                self.nodes[node].present.set(TableMask::AUTHORED_THEMES, patch.is_some());
                if let Some(patch) = patch {
                    self.tables.authored_themes.insert(node, *patch);
                } else {
                    self.tables.authored_themes.remove(node);
                }
                theme_roots.insert(node);
            }
            NodeChange::Flags(flags) => {
                let core = &mut self.nodes[node];
                let pointer_events_none = flags.contains(NodeFlags::POINTER_EVENTS_NONE);
                if core.authored_pointer_events_none != pointer_events_none {
                    core.authored_pointer_events_none = pointer_events_none;
                    style_roots.insert(node);
                }
                let authored = flags & NodeFlags::AUTHORED;
                let inert_changed = core.flags.contains(NodeFlags::INERT) != authored.contains(NodeFlags::INERT);
                core.flags = (core.flags - NodeFlags::AUTHORED) | authored;
                if inert_changed {
                    self.logical_semantics_changed(node, delta);
                } else {
                    self.semantics_changed(node, delta);
                }
            }
            NodeChange::Disabled(on) | NodeChange::Busy(on) => {
                let state = if matches!(change, NodeChange::Busy(_)) { State::BUSY } else { State::DISABLED };
                if self.nodes[node].state.contains(state) == on {
                    return;
                }
                self.nodes[node].state.set(state, on);
                style_roots.insert(node);
                self.logical_semantics_changed(node, delta);
            }
            NodeChange::Text(text) => self.replace_text(node, RichText { text, ..Default::default() }, delta),
            NodeChange::RichText(rich) => self.replace_text(node, *rich, delta),
            NodeChange::SpliceText { range, insert } => {
                let mut text = self.tables.texts[node].text.to_string();
                text.replace_range(range, &insert);
                self.replace_text(node, RichText { text: text.into(), ..Default::default() }, delta);
            }
            NodeChange::EditorValue(value) => {
                if self.tables.editors[node].replace_value(value) {
                    self.editor_changed(node, delta);
                }
            }
            NodeChange::EditorRichText(rich) => {
                if self.tables.editors[node].set_rich_text(*rich) {
                    self.editor_changed(node, delta);
                }
            }
            NodeChange::EditorPlaceholder(placeholder) => {
                self.tables.editors[node].placeholder = placeholder;
                self.editor_changed(node, delta);
            }
            NodeChange::EditorSecure(secure) => {
                if self.tables.editors[node].set_secure(secure) {
                    self.editor_changed(node, delta);
                }
            }
            NodeChange::EditorInputTraits(traits) => {
                let editor = &mut self.tables.editors[node];
                if editor.input_traits != traits {
                    editor.input_traits = traits;
                    delta.editor_traits_dirty.insert(node);
                }
            }
            NodeChange::TextReveal(reveal) => {
                if self.text_reveal(node).copied() == reveal {
                    return;
                }
                self.nodes[node].present.set(TableMask::TEXT_REVEALS, reveal.is_some());
                if let Some(reveal) = reveal {
                    self.tables.text_reveals.insert(node, reveal);
                } else {
                    self.tables.text_reveals.remove(node);
                }
                self.paint_changed(node, delta);
            }
            NodeChange::Image { image, fit } => {
                self.nodes[node].present.insert(TableMask::IMAGES);
                self.tables.images.insert(node, ImageSlot { image, fit });
                self.content_changed(node, delta);
            }
            NodeChange::ImageSource { source, fit } => {
                self.nodes[node].present.insert(TableMask::MEDIA_SOURCES);
                if let Some(slot) = self.tables.media_sources.get_mut(node)
                    && slot.source == source
                {
                    if slot.fit == fit {
                        return;
                    }
                    slot.fit = fit;
                } else {
                    self.tables.media_sources.insert(node, MediaSourceSlot::new(source, fit));
                }
                self.content_changed(node, delta);
            }
            NodeChange::Icon(icon) => {
                self.nodes[node].present.insert(TableMask::ICONS);
                self.tables.icons.insert(node, icon);
                self.content_changed(node, delta);
            }
            NodeChange::Canvas(canvas) => {
                self.nodes[node].present.insert(TableMask::CANVASES);
                self.tables.canvases.insert(node, canvas);
                self.paint_changed(node, delta);
            }
            NodeChange::NativeProps(props) => {
                let native = &mut self.tables.natives[node];
                if native.props.as_ref() != Some(&props) {
                    delta.retired_native_props.extend(native.props.replace(props));
                    native.props_rev = native.props_rev.wrapping_add(1);
                    self.content_changed(node, delta);
                }
            }
            NodeChange::Terminal(metadata) => {
                if self.tables.terminal.get(node) != Some(metadata.as_ref()) {
                    self.tables.terminal.insert(node, *metadata);
                    delta.paint_dirty.insert(node);
                }
            }
            NodeChange::Paint(paint) => {
                let has_custom = paint.custom.is_some() || paint.transition.is_some();
                self.nodes[node].flags.set(NodeFlags::HAS_CUSTOM_PAINT, has_custom);
                self.nodes[node].present.set(TableMask::PAINTS, has_custom);
                let old = if has_custom { self.tables.paints.insert(node, *paint) } else { self.tables.paints.remove(node) };
                delta.retired_assets.extend(old);
                self.paint_changed(node, delta);
            }
            NodeChange::Semantics(mut semantics) => {
                let old = self.semantics(node);
                if old.and_then(|slot| slot.focus_group).is_some() != semantics.focus_group.is_some() {
                    let children: Vec<_> = self.subtree(node).skip(1).collect();
                    for child in children {
                        self.semantics_changed(child, delta);
                    }
                }
                semantics.group_current =
                    self.semantics(node).and_then(|old| old.group_current).filter(|_| semantics.focus_group.is_some());
                let state = &mut self.nodes[node].state;
                state.set(State::CHECKED, semantics.checked == Some(crate::model::semantics::Checked::Checked));
                state.set(State::SELECTED, semantics.selected == Some(true));
                state.set(State::EXPANDED, semantics.expanded == Some(true));
                self.nodes[node].present.insert(TableMask::SEMANTICS);
                self.tables.semantics.insert(node, *semantics);
                self.semantics_changed(node, delta);
                style_roots.insert(node);
            }
            NodeChange::Handler { kind, id } => {
                let overscroll_changed = kind == HandlerKind::Overscroll && self.handler(node, kind).is_some() != id.is_some();
                let handlers = self.tables.handlers.entry(node).expect("handler target key").or_default();
                handlers.callbacks.retain(|(old, _)| *old != kind);
                handlers.callbacks.extend(id.map(|id| (kind, id)));
                let empty = handlers.callbacks.is_empty() && handlers.drag_drop.is_none();
                self.nodes[node].present.set(TableMask::HANDLERS, !empty);
                if empty {
                    self.tables.handlers.remove(node);
                }
                if overscroll_changed {
                    self.paint_changed(node, delta);
                }
                self.semantics_changed(node, delta);
            }
            NodeChange::DragDrop(drag_drop) => {
                let handlers = self.tables.handlers.entry(node).expect("drag-and-drop target key").or_default();
                handlers.drag_drop = drag_drop;
                let empty = handlers.callbacks.is_empty() && handlers.drag_drop.is_none();
                self.nodes[node].present.set(TableMask::HANDLERS, !empty);
                if empty {
                    self.tables.handlers.remove(node);
                }
                self.paint_changed(node, delta);
            }
            NodeChange::Commands(commands) => {
                if commands.key_context.is_none() && commands.commands.is_empty() {
                    self.nodes[node].present.remove(TableMask::COMMANDS);
                    self.tables.commands.remove(node);
                } else {
                    self.nodes[node].present.insert(TableMask::COMMANDS);
                    self.tables.commands.insert(node, *commands);
                }
            }
            NodeChange::Overlay(spec) => {
                let target = spec.target.map(|(target, placement)| (target.map_node(resolve), placement));
                let mount = spec.mount.map(|(owner, order)| OverlayMount { owner: resolve(owner), order });
                self.nodes[node].flags.set(NodeFlags::HAS_ANCHOR, target.is_some());
                let has_overlay = target.is_some() || mount.is_some() || spec.layer.is_some() || spec.group.is_some();
                self.nodes[node].present.set(TableMask::OVERLAYS, has_overlay);
                if !has_overlay {
                    self.overlay_index.remove(node);
                    self.tables.overlays.remove(node);
                } else {
                    let placed = self.overlay(node).filter(|old| old.target == target).and_then(|old| old.placed);
                    self.overlay_index.insert(node);
                    self.tables.overlays.insert(node, OverlaySlot { target, placed, mount, layer: spec.layer, group: spec.group });
                }
                if target.is_some() {
                    delta.geometry_demands.insert(GeometryDemand::Anchor(node));
                }
                self.sync_scroll_slot(node, delta);
                delta.overlay_dirty.insert(node);
                self.semantics_changed(node, delta);
            }
            NodeChange::Id(_) | NodeChange::TestId(_) => {
                let attached = self.is_live(node);
                if attached {
                    self.index_names(node, false);
                }
                self.nodes[node].present.insert(TableMask::PROVENANCE);
                let provenance = self.tables.provenance.entry(node).expect("provenance target key").or_default();
                match change {
                    NodeChange::Id(id) => provenance.id = id,
                    NodeChange::TestId(id) => provenance.test_id = id,
                    _ => unreachable!("name change"),
                }
                if attached {
                    self.index_names(node, true);
                }
                self.semantics_changed(node, delta);
            }
            NodeChange::DemandBounds => {
                delta.geometry_demands.insert(GeometryDemand::Bounds(node));
            }
        }
        if sensitivity_changed {
            self.refresh_style_bloom(node);
        }
    }

    pub(super) fn editor_changed(&mut self, node: NodeId, delta: &mut TreeDelta) {
        delta.editor_dirty.insert(node);
        delta.geometry_demands.insert(GeometryDemand::Editor(node));
        self.content_changed(node, delta);
    }

    pub(super) fn reconcile_focus(&mut self, delta: &mut TreeDelta) {
        let mut restore = std::mem::take(&mut self.focus_restore);
        let next = restore.reconcile(self).or_else(|| {
            if self.focus.is_some() {
                return None;
            }
            delta
                .created
                .iter()
                .copied()
                .find(|&node| {
                    self.node(node).is_some_and(|core| core.flags.contains(NodeFlags::AUTOFOCUS))
                        && self.is_focusable(node)
                        && !self.is_in_layer_content(node)
                })
                .map(Some)
        });
        if let Some(focus) = next {
            self.change_focus(focus, self.focus_visible(), delta);
        }
        restore.remember(self, self.focus);
        self.focus_restore = restore;
        self.reconcile_group_stops(delta);
    }

    pub(super) fn selection_projections(&self) -> impl Iterator<Item = (NodeId, SelectionProjection)> + '_ {
        self.doc_selections.iter().map(|(region, &selection)| (region, self.selected_text_ranges(region, selection).unwrap_or_default()))
    }

    pub(super) fn revalidate_selection(&mut self, previous: Vec<(NodeId, SelectionProjection)>, delta: &mut TreeDelta) {
        for (region, old) in previous {
            let current = self.doc_selection(region).and_then(|range| self.selected_text_ranges(region, range));
            if current.as_ref() == Some(&old) {
                continue;
            }
            if current.is_none() {
                self.doc_selections.remove(region);
            }
            if self.node(region).is_some() {
                self.semantics_changed(region, delta);
            }
            let dirty: DirtyBitmap = old.into_iter().chain(current.into_iter().flatten()).map(|(node, _)| node).collect();
            for node in dirty.iter() {
                if self.is_live(node) {
                    self.paint_changed(node, delta);
                }
            }
        }
    }
}
