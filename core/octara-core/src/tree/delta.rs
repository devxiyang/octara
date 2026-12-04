//! Incremental changes produced by the authored and runtime write gates.

use crate::model::diagnostics::Diagnostic;
use crate::model::identity::ExitTicket;
use crate::model::native::TypedNativeProps;
use crate::tree::tables::PaintSlot;
use crate::tree::{DirtyBitmap, NodeId};
use rustc_hash::FxHashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetiredNode {
    Exiting { ticket: ExitTicket, visible: bool },
    Destroyed(NodeId),
}

impl RetiredNode {
    pub fn node(self) -> NodeId {
        match self {
            Self::Exiting { ticket, .. } => ticket.node,
            Self::Destroyed(node) => node,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GeometryDemand {
    Bounds(NodeId),
    Scrollport(NodeId),
    Editor(NodeId),
    Anchor(NodeId),
}

#[derive(Debug, Default)]
pub struct TreeDelta {
    pub created: Vec<NodeId>,
    pub exit_reentries: Vec<(NodeId, NodeId)>,
    pub matched_departures: rustc_hash::FxHashMap<NodeId, crate::model::motion::GeometryMatch>,
    pub animations: rustc_hash::FxHashMap<NodeId, crate::model::motion::AnimationTransaction>,
    pub animation_origins: rustc_hash::FxHashMap<NodeId, crate::model::style::Visual>,
    pub retired: Vec<RetiredNode>,
    pub topology_dirty: DirtyBitmap,
    pub layout_dirty: DirtyBitmap,
    pub paint_dirty: DirtyBitmap,
    pub paint_color: DirtyBitmap,
    pub spatial_only: DirtyBitmap,
    pub semantics_dirty: DirtyBitmap,
    pub scroll_dirty: DirtyBitmap,
    pub virtual_extents: DirtyBitmap,
    pub virtual_origins: DirtyBitmap,
    pub editor_dirty: DirtyBitmap,
    /// Platform keyboard and autofill hints changed.
    pub editor_traits_dirty: DirtyBitmap,
    pub overlay_dirty: DirtyBitmap,
    pub geometry_demands: FxHashSet<GeometryDemand>,
    pub diagnostics: Vec<Diagnostic>,
    pub(crate) retired_assets: Vec<PaintSlot>,
    pub(crate) retired_native_props: Vec<TypedNativeProps>,
}

bitflags::bitflags! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct DirtyMask: u8 {
        const STRUCTURE = 1 << 0;
        const LAYOUT = 1 << 1;
        const SPATIAL_ONLY = 1 << 2;
        const PAINT_ONLY = 1 << 3;
    }
}

impl TreeDelta {
    pub fn dirty_mask(&self) -> DirtyMask {
        let mut mask = DirtyMask::empty();
        mask.set(DirtyMask::STRUCTURE, !self.created.is_empty() || !self.retired.is_empty() || !self.topology_dirty.is_empty());
        mask.set(
            DirtyMask::LAYOUT,
            !self.layout_dirty.is_empty()
                || !self.virtual_extents.is_empty()
                || !self.virtual_origins.is_empty()
                || !self.geometry_demands.is_empty(),
        );
        mask.set(DirtyMask::SPATIAL_ONLY, !self.spatial_only.is_empty() || !self.scroll_dirty.is_empty() || !self.overlay_dirty.is_empty());
        mask.set(
            DirtyMask::PAINT_ONLY,
            self.paint_dirty.iter().any(|node| !self.spatial_only.contains(&node)) || !self.editor_dirty.is_empty(),
        );
        mask
    }

    fn merge_paint(&mut self, next: &Self) {
        for node in next.paint_dirty.iter() {
            if !self.paint_dirty.contains(&node) || self.paint_color.contains(&node) {
                if next.paint_color.contains(&node) {
                    self.paint_color.insert(node);
                } else {
                    self.paint_color.remove(node);
                }
            }
            if !self.paint_dirty.contains(&node) || self.spatial_only.contains(&node) {
                if next.spatial_only.contains(&node) {
                    self.spatial_only.insert(node);
                } else {
                    self.spatial_only.remove(node);
                }
            }
        }
        self.paint_dirty.union_with(&next.paint_dirty);
    }

    pub fn is_empty(&self) -> bool {
        self.created.is_empty()
            && self.retired.is_empty()
            && self.topology_dirty.is_empty()
            && self.layout_dirty.is_empty()
            && self.paint_dirty.is_empty()
            && self.semantics_dirty.is_empty()
            && self.scroll_dirty.is_empty()
            && self.virtual_extents.is_empty()
            && self.virtual_origins.is_empty()
            && self.editor_dirty.is_empty()
            && self.editor_traits_dirty.is_empty()
            && self.overlay_dirty.is_empty()
            && self.geometry_demands.is_empty()
            && self.diagnostics.is_empty()
    }

    pub fn clear(&mut self) {
        self.created.clear();
        self.exit_reentries.clear();
        self.matched_departures.clear();
        self.animations.clear();
        self.animation_origins.clear();
        self.retired.clear();
        self.topology_dirty.clear();
        self.paint_dirty.clear();
        self.paint_color.clear();
        self.spatial_only.clear();
        self.scroll_dirty.clear();
        self.editor_dirty.clear();
        self.overlay_dirty.clear();
        self.layout_dirty.clear();
        self.semantics_dirty.clear();
        self.virtual_extents.clear();
        self.virtual_origins.clear();
        self.editor_traits_dirty.clear();
        self.geometry_demands.clear();
        self.diagnostics.clear();
        self.release_retired_values();
    }

    pub fn merge(&mut self, mut next: Self) {
        self.merge_from(&mut next);
    }

    /// Drain a delta while preserving both sets of backing allocations.
    pub fn merge_from(&mut self, next: &mut Self) {
        self.merge_paint(next);
        self.created.append(&mut next.created);
        self.exit_reentries.append(&mut next.exit_reentries);
        self.matched_departures.extend(next.matched_departures.drain());
        self.animations.extend(next.animations.drain());
        for (node, visual) in next.animation_origins.drain() {
            self.animation_origins.entry(node).or_insert(visual);
        }
        self.retired.append(&mut next.retired);
        self.topology_dirty.union_with(&next.topology_dirty);
        self.layout_dirty.union_with(&next.layout_dirty);
        self.semantics_dirty.union_with(&next.semantics_dirty);
        self.scroll_dirty.union_with(&next.scroll_dirty);
        self.virtual_extents.union_with(&next.virtual_extents);
        self.virtual_origins.union_with(&next.virtual_origins);
        self.editor_dirty.union_with(&next.editor_dirty);
        self.editor_traits_dirty.union_with(&next.editor_traits_dirty);
        self.overlay_dirty.union_with(&next.overlay_dirty);
        self.geometry_demands.extend(next.geometry_demands.drain());
        self.diagnostics.append(&mut next.diagnostics);
        self.retired_assets.append(&mut next.retired_assets);
        self.retired_native_props.append(&mut next.retired_native_props);
        next.clear();
    }

    /// Drop replaced assets and native props after leaving the tree write gate.
    pub fn release_retired_values(&mut self) {
        self.retired_assets.clear();
        self.retired_native_props.clear();
    }

    /// Release these assets outside the tree borrow, before entering user code again.
    pub fn take_retired_assets(&mut self) -> Vec<PaintSlot> {
        std::mem::take(&mut self.retired_assets)
    }

    /// Release replaced native props outside the tree borrow.
    pub fn take_retired_native_props(&mut self) -> Vec<TypedNativeProps> {
        std::mem::take(&mut self.retired_native_props)
    }
}
