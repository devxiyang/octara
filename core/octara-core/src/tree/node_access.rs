//! Node payload access and retained indexes.

use super::*;

impl Tree {
    pub fn style(&self, node: NodeId) -> Option<&StyleSlot> {
        self.has_table(node, TableMask::STYLES).then_some(())?;
        self.tables.styles.get(node)
    }
    pub fn text(&self, node: NodeId) -> Option<&TextSlot> {
        self.has_table(node, TableMask::TEXTS).then_some(())?;
        self.tables.texts.get(node)
    }
    pub fn link(&self, node: NodeId) -> Option<&LinkSlot> {
        self.has_table(node, TableMask::LINKS).then_some(())?;
        self.tables.links.get(node)
    }
    pub fn editor(&self, node: NodeId) -> Option<&EditorSlot> {
        self.has_table(node, TableMask::EDITORS).then_some(())?;
        self.tables.editors.get(node)
    }
    pub fn image(&self, node: NodeId) -> Option<&ImageSlot> {
        self.has_table(node, TableMask::IMAGES).then_some(())?;
        self.tables.images.get(node)
    }
    pub fn media_source(&self, node: NodeId) -> Option<&MediaSourceSlot> {
        self.has_table(node, TableMask::MEDIA_SOURCES).then_some(())?;
        self.tables.media_sources.get(node)
    }

    pub(crate) fn has_media_sources(&self) -> bool {
        !self.tables.media_sources.is_empty() || !self.tables.inline_media.is_empty()
    }

    pub fn media_sources(&self) -> impl Iterator<Item = (NodeId, &MediaSourceSlot)> + '_ {
        self.tables.media_sources.iter().filter(|(node, _)| self.is_live(*node))
    }

    pub fn inline_media_source(&self, node: NodeId, index: usize) -> Option<&MediaSourceSlot> {
        self.tables.inline_media.get(node)?.get(&index)
    }

    pub fn inline_media_on(&self, node: NodeId) -> impl Iterator<Item = (usize, &MediaSourceSlot)> + '_ {
        self.tables.inline_media.get(node).into_iter().flatten().map(|(&index, slot)| (index, slot))
    }

    pub fn inline_media_sources(&self) -> impl Iterator<Item = (NodeId, usize, &MediaSourceSlot)> + '_ {
        self.tables
            .inline_media
            .iter()
            .filter(|(node, _)| self.is_live(*node))
            .flat_map(|(node, slots)| slots.iter().map(move |(&index, slot)| (node, index, slot)))
    }

    pub fn text_reveal(&self, node: NodeId) -> Option<&crate::model::motion::TextReveal> {
        self.has_table(node, TableMask::TEXT_REVEALS).then_some(())?;
        self.tables.text_reveals.get(node)
    }

    pub fn text_reveals(&self) -> impl Iterator<Item = (NodeId, &crate::model::motion::TextReveal)> + '_ {
        self.tables.text_reveals.iter().filter(|(node, _)| self.is_live(*node))
    }

    pub fn icon(&self, node: NodeId) -> Option<&Arc<crate::model::paint::NodeIcon>> {
        self.has_table(node, TableMask::ICONS).then_some(())?;
        self.tables.icons.get(node)
    }
    /// Paint inputs that can embed images whose decoded pixels change asynchronously.
    pub fn image_pixel_nodes(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.tables
            .images
            .keys()
            .chain(self.tables.canvases.keys())
            .chain(self.tables.texts.iter().filter_map(|(node, text)| (!text.attachments.is_empty()).then_some(node)))
            .chain(self.tables.editors.keys())
            .filter(|&node| self.is_live(node))
    }

    pub fn canvas(&self, node: NodeId) -> Option<&[crate::model::paint::CanvasOp]> {
        self.has_table(node, TableMask::CANVASES).then_some(())?;
        self.tables.canvases.get(node).map(AsRef::as_ref)
    }
    pub fn native(&self, node: NodeId) -> Option<&NativeSlot> {
        self.has_table(node, TableMask::NATIVES).then_some(())?;
        self.tables.natives.get(node)
    }
    pub fn native_frame(&self, node: NodeId) -> Option<&crate::model::image::ExternalTextureHandle> {
        self.native(node)?.frame.as_ref()
    }

    pub fn cell_effects(&self) -> impl Iterator<Item = (NodeId, crate::model::terminal::CellEffectHint)> + '_ {
        self.tables.terminal.iter().filter_map(|(node, metadata)| Some((node, metadata.effect?)))
    }

    pub fn cell_metadata(&self, node: NodeId) -> Option<&crate::model::terminal::CellMetadata> {
        self.tables.terminal.get(node)
    }

    pub fn paint(&self, node: NodeId) -> Option<&PaintSlot> {
        self.has_table(node, TableMask::PAINTS).then_some(())?;
        self.tables.paints.get(node)
    }
    pub fn semantics(&self, node: NodeId) -> Option<&SemanticsSlot> {
        self.has_table(node, TableMask::SEMANTICS).then_some(())?;
        self.tables.semantics.get(node)
    }
    pub fn commands(&self, node: NodeId) -> Option<&CommandSlot> {
        self.has_table(node, TableMask::COMMANDS).then_some(())?;
        self.tables.commands.get(node)
    }
    pub fn overlay(&self, node: NodeId) -> Option<&OverlaySlot> {
        self.has_table(node, TableMask::OVERLAYS).then_some(())?;
        self.tables.overlays.get(node)
    }
    pub fn scroll(&self, node: NodeId) -> Option<&ScrollSlot> {
        self.has_table(node, TableMask::SCROLLS).then_some(())?;
        self.tables.scrolls.get(node)
    }

    pub fn virtual_extent(&self, node: NodeId) -> Option<VirtualExtent> {
        self.has_table(node, TableMask::VIRTUAL_EXTENT).then_some(())?;
        self.tables.virtual_extents.get(node).copied()
    }

    pub fn slot_origin(&self, node: NodeId) -> Option<SlotOrigin> {
        self.has_table(node, TableMask::SLOT_ORIGIN).then_some(())?;
        self.tables.slot_origins.get(node).copied()
    }

    /// Nodes with retained scroll state.
    pub fn scroll_nodes(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.tables.scrolls.keys()
    }

    /// Whether this port preserves the position of its visible content.
    pub fn maintains_scroll_anchor(&self, node: NodeId) -> bool {
        self.virtual_extent(node).is_none() && self.scroll(node).is_some_and(ScrollSlot::maintains_anchor)
    }

    pub fn provenance(&self, node: NodeId) -> Option<&Provenance> {
        self.has_table(node, TableMask::PROVENANCE).then_some(())?;
        self.tables.provenance.get(node)
    }
    pub fn document_selections(&self) -> impl Iterator<Item = (NodeId, crate::tree::selection::DocSelection)> + '_ {
        self.doc_selections.iter().map(|(node, &selection)| (node, selection))
    }

    pub fn doc_selection(&self, region: NodeId) -> Option<DocSelection> {
        self.doc_selections.get(region).copied()
    }

    pub(super) fn handler_slot(&self, node: NodeId) -> Option<&HandlerSlot> {
        self.has_table(node, TableMask::HANDLERS).then_some(())?;
        self.tables.handlers.get(node)
    }

    /// Find the live authoring callback for an outbound drag from this hit.
    pub fn drag_out_source(&self, hit: NodeId) -> Option<NodeId> {
        let modal = self.front_modal();
        for node in self.logical_ancestors(hit) {
            if !self.interactive_in(node, modal) || self.editor(node).is_some() {
                return None;
            }
            if self.handler(node, HandlerKind::Drag).is_some() || self.drag_drop(node).is_some_and(|slot| slot.source.is_some()) {
                return None;
            }
            if self.handler(node, HandlerKind::DragStart).is_some() {
                return Some(node);
            }
        }
        None
    }

    pub fn handler(&self, node: NodeId, kind: HandlerKind) -> Option<HandlerId> {
        self.handler_slot(node)?.callbacks.iter().find_map(|(candidate, handler)| (*candidate == kind).then_some(*handler))
    }

    pub fn drag_drop(&self, node: NodeId) -> Option<&DragDrop> {
        self.handler_slot(node)?.drag_drop.as_deref()
    }

    /// Mounted authoring IDs take precedence over diagnostic test IDs.
    pub fn named_nodes(&self, name: &str) -> &[NodeId] {
        self.id_index.get(name).map_or_else(|| self.test_ids(name), SmallVec::as_slice)
    }

    pub fn test_ids(&self, name: &str) -> &[NodeId] {
        self.test_id_index.get(name).map_or(&[], SmallVec::as_slice)
    }

    pub fn row_child(&self, parent: NodeId, key: &RowKey) -> Option<NodeId> {
        self.row_children.get(&(parent, key.clone())).copied()
    }

    pub fn overlay_nodes(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.overlay_index.iter().filter(|&node| self.is_live(node))
    }

    /// Anchors whose references remain visible, with dependencies before nested overlays.
    pub fn anchored_nodes(&self) -> impl Iterator<Item = NodeId> + '_ {
        let mut anchors: Vec<_> = self
            .overlay_nodes()
            .filter_map(|node| {
                self.overlay(node)?.target?;
                if !self.is_shown(node) {
                    return None;
                }
                let depth = std::iter::successors(Some(node), |&node| self.anchor_or_parent(node)).count();
                Some((depth, node))
            })
            .collect();
        anchors.sort_unstable();
        anchors.into_iter().map(|(_, node)| node)
    }

    pub(super) fn anchor_or_parent(&self, node: NodeId) -> Option<NodeId> {
        self.overlay(node).and_then(|slot| slot.target.and_then(|(target, _)| target.node())).or_else(|| self.physical_parent(node))
    }

    pub fn native_nodes(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.native_index.iter().filter(|&node| self.is_live(node))
    }

    /// The local text selection policy, if explicitly set.
    pub fn user_select(&self, node: NodeId) -> Option<UserSelect> {
        self.visual(node).user_select.or_else(|| {
            let flags = self.node(node)?.flags;
            if flags.contains(NodeFlags::SELECT_NONE) {
                Some(UserSelect::None)
            } else {
                flags.contains(NodeFlags::SELECT_REGION).then_some(UserSelect::Text)
            }
        })
    }

    /// The first project sees both built-in roots, which precede authored transactions.
    pub fn initial_delta(&self) -> TreeDelta {
        let mut delta = TreeDelta::default();
        delta.created.extend([self.root, self.overlay_root]);
        delta.topology_dirty.insert(self.root);
        delta
    }
}
