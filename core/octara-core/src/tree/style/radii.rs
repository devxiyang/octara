//! Derive a nested corner from the closest rounded container's content inset.

use crate::model::{
    geometry::{Edges, LayoutBox},
    style::LayoutLength,
};
use crate::tree::{NodeId, Tree};

pub(super) fn child_radius(radius: [f32; 4], inherited: Option<f32>, padding: Edges<LayoutLength>) -> Option<f32> {
    if radius.contains(&f32::INFINITY) || radius.contains(&f32::NEG_INFINITY) {
        return Some(f32::NEG_INFINITY);
    }
    let outer = radius.into_iter().filter(|&value| value.is_finite() && value > 0.0).reduce(f32::max).or(inherited)?;
    if outer == f32::NEG_INFINITY {
        return Some(outer);
    }
    let inset = [padding.top, padding.right, padding.bottom, padding.left].map(|edge| edge.resolve(0.0)).into_iter().fold(0.0, f32::max);
    Some((outer - inset).max(0.0))
}

impl Tree {
    /// Resolves concentric corners whose ancestor uses a size-dependent capsule.
    pub fn layout_corner_radii(&self, node: NodeId, mut layout: impl FnMut(NodeId) -> Option<LayoutBox>) -> [f32; 4] {
        let mut corners = self.visual(node).radius;
        if !corners.contains(&f32::NEG_INFINITY) {
            return corners;
        }
        let mut inset = 0.0;
        let ancestors = std::iter::successors(self.logical_parent(node), |&parent| self.logical_parent(parent));
        let radius = ancestors
            .filter_map(|ancestor| {
                let bounds = layout(ancestor)?;
                let padding = bounds.padding;
                inset += [padding.top, padding.right, padding.bottom, padding.left].into_iter().fold(0.0, f32::max);
                self.visual(ancestor).radius.contains(&f32::INFINITY).then(|| (bounds.rect.w.min(bounds.rect.h) * 0.5 - inset).max(0.0))
            })
            .next()
            .unwrap_or_else(|| self.theme_at(node).concentric_radius());
        let radius = radius.max(self.theme_at(node).radius_of(crate::model::theme::RadiusToken::Small));
        for corner in &mut corners {
            if *corner == f32::NEG_INFINITY {
                *corner = radius;
            }
        }
        corners
    }
}
