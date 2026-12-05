//! Placement of native overlays against sampled anchors.

use super::{Geometry, GeometryInputs, LogicalClip};
use octara_core::model::geometry::{Point, Rect, Side, Size};
use octara_core::model::overlay::AnchorTarget;
use octara_core::tree::NodeId;

pub(super) struct SampledAnchor {
    pub(super) position: Point,
    pub(super) target: Rect,
    pub(super) side: Side,
    pub(super) bounds: Option<Rect>,
}

impl Geometry {
    pub(super) fn sample_anchor(&self, input: &GeometryInputs<'_>, node: NodeId, size: Size) -> Option<Option<SampledAnchor>> {
        let Some((target, placement)) = input.tree.overlay(node).and_then(|slot| slot.target) else {
            return Some(None);
        };
        let Some(target) = self.anchor(input, target) else { return Some(None) };
        let viewport = &input.viewport;
        let visible = viewport.visible_bounds();
        let center = Point::new(target.x + target.w * 0.5, target.y + target.h * 0.5);
        let safe = viewport.overlay_bounds_for(Some(center));
        let position;
        let side;
        if safe == visible {
            let placed = placement.place(target, size, visible);
            position = Point::new(placed.x, placed.y);
            side = placed.side;
        } else {
            let inset = placement.viewport_inset.min(safe.w.min(safe.h) * 0.25);
            if safe.is_empty() || size.width > safe.w - 2.0 * inset || size.height > safe.h - 2.0 * inset {
                // A moving anchor can enter a smaller segment between layout passes.
                return None;
            }
            let placement = placement.fit(true).viewport_inset(inset);
            side = placement.place(target, size, safe).side;
            position = placement.position(side, target, size, safe);
        }
        Some(Some(SampledAnchor { position, target, side, bounds: viewport.restricts_overlays().then_some(safe) }))
    }

    pub(super) fn clip_anchor(&mut self, root: NodeId, clip: u32, bounds: Rect) -> u32 {
        // The tree's scene root is the window coordinate space, independent of overlay motion.
        self.add_clip(LogicalClip { parent: clip, transform: root, rect: bounds, radii: [0.0; 4], axes: [true; 2], feather: 0 })
    }

    fn anchor(&self, input: &GeometryInputs<'_>, target: AnchorTarget) -> Option<Rect> {
        match target {
            AnchorTarget::Node(node) => self.nodes.get(node).map(|sample| sample.bounds).or_else(|| input.layout.bounds(node)),
            AnchorTarget::EditorCaret(node) => self.editor_caret(node, input.layout, input.text),
            AnchorTarget::TextSelection(node) => self.selection(node, input.tree, input.layout, input.text),
            AnchorTarget::Point(_) | AnchorTarget::Rect(_) => target.fixed_rect(),
        }
    }
}
