//! Derive a nested corner from the closest rounded container's content inset.

use crate::model::{
    geometry::{Edges, LayoutBox},
    style::{LayoutLength, Radius},
    theme::{ControlShape, RadiusToken, Theme},
};
use crate::tree::{NodeId, Tree};

// A negative infinity delegates concentric radius resolution to the laid-out ancestor chain.
const LAYOUT_RADIUS: f32 = f32::NEG_INFINITY;

pub(super) fn radius(radius: Radius, theme: &Theme, parent: Option<f32>) -> f32 {
    match radius {
        Radius::Px(pixels) => pixels.max(0.0),
        Radius::Token(token) => theme.radius_of(token).max(0.0),
        Radius::Full => f32::INFINITY,
        Radius::Concentric => match theme.metrics.control_shape {
            ControlShape::Pill => f32::INFINITY,
            ControlShape::Sharp => theme.radius_of(RadiusToken::Small).max(0.0),
            ControlShape::Rounded => match parent {
                Some(LAYOUT_RADIUS) => LAYOUT_RADIUS,
                Some(radius) => radius.max(theme.min_control_radius()),
                None => theme.concentric_radius(),
            },
        },
    }
}

pub(super) fn child_radius(radius: [f32; 4], inherited: Option<f32>, padding: Edges<LayoutLength>, minimum: f32) -> Option<f32> {
    if radius.contains(&f32::INFINITY) || radius.contains(&f32::NEG_INFINITY) {
        return Some(LAYOUT_RADIUS);
    }
    let outer = fixed_radius(radius).or(inherited)?;
    let padding = [padding.top, padding.right, padding.bottom, padding.left];
    if outer == LAYOUT_RADIUS || padding.iter().any(|edge| !matches!(edge, LayoutLength::Px(_))) {
        return Some(LAYOUT_RADIUS);
    }
    let inset = padding.map(|edge| edge.resolve(0.0)).into_iter().fold(0.0, f32::max);
    Some((outer - inset).max(minimum))
}

fn fixed_radius(radius: [f32; 4]) -> Option<f32> {
    radius.into_iter().filter(|&value| value.is_finite() && value > 0.0).reduce(f32::max)
}

impl Tree {
    /// Resolves concentric corners whose ancestor uses a capsule or size-dependent padding.
    pub fn layout_corner_radii(&self, node: NodeId, mut layout: impl FnMut(NodeId) -> Option<LayoutBox>) -> [f32; 4] {
        let mut corners = self.visual(node).radius;
        if !corners.contains(&LAYOUT_RADIUS) {
            return corners;
        }
        let mut inset = 0.0_f32;
        let mut ancestor_floor = 0.0_f32;
        let mut ancestors = std::iter::successors(self.logical_parent(node), |&parent| self.logical_parent(parent));
        let outer = ancestors.find_map(|ancestor| {
            let bounds = layout(ancestor)?;
            ancestor_floor = ancestor_floor.max(self.theme_at(ancestor).min_control_radius() - inset);
            let padding = bounds.padding;
            inset += [padding.top, padding.right, padding.bottom, padding.left].into_iter().fold(0.0, f32::max);
            let radius = self.visual(ancestor).radius;
            if radius.contains(&f32::INFINITY) {
                let outer = bounds.rect.corner_radii(radius).into_iter().fold(0.0, f32::max);
                return Some(outer - inset);
            }
            let fixed = fixed_radius(radius);
            if radius.contains(&LAYOUT_RADIUS) {
                ancestor_floor = ancestor_floor.max(fixed.unwrap_or_default() - inset);
                return None;
            }
            fixed.map(|radius| radius - inset)
        });
        let theme = self.theme_at(node);
        let radius = outer.unwrap_or_else(|| theme.concentric_radius()).max(ancestor_floor).max(theme.min_control_radius());
        for corner in &mut corners {
            if *corner == LAYOUT_RADIUS {
                *corner = radius;
            }
        }
        corners
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::theme::ColorScheme;

    #[test]
    fn control_shapes_use_the_theme_policy_only_for_concentric_corners() {
        let theme = Theme::default().override_with(|theme| theme.metrics.min_control_radius = 7.0);
        assert_eq!(radius(Radius::Concentric, &theme, None), 8.0);
        assert_eq!(radius(Radius::Concentric, &theme, Some(15.0)), 15.0);
        assert_eq!(radius(Radius::Concentric, &theme, Some(3.0)), 7.0);

        let pill = theme.clone().with_control_shape(ControlShape::Pill);
        assert_eq!(radius(Radius::Concentric, &pill, Some(7.0)), f32::INFINITY);
        assert_eq!(radius(Radius::Px(12.0), &pill, Some(7.0)), 12.0);

        let sharp = theme.with_control_shape(ControlShape::Sharp);
        assert_eq!(radius(Radius::Concentric, &sharp, Some(LAYOUT_RADIUS)), sharp.radius_of(RadiusToken::Small));
        assert_eq!(radius(Radius::Full, &sharp, Some(7.0)), f32::INFINITY);
    }

    #[test]
    fn nested_padding_floors_corner_radius_in_theme_layout_units() {
        let padding = [LayoutLength::Px(5.0); 4].into();
        let gui = Theme::default();
        let terminal = Theme::terminal(ColorScheme::Dark);
        assert_eq!(child_radius([14.0; 4], None, padding, gui.min_control_radius()), Some(9.0));
        assert_eq!(child_radius([0.0; 4], Some(9.0), padding, gui.min_control_radius()), Some(6.0));
        assert_eq!(child_radius([1.0; 4], None, padding, terminal.min_control_radius()), Some(1.0));
        assert_eq!(radius(Radius::Concentric, &terminal, None), 1.0);
        assert_eq!(Theme::terminal_logical_pixels(ColorScheme::Dark).min_control_radius(), 6.0);
    }
}
