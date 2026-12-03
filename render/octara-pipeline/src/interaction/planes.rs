//! Samples only the transformed ancestors of the queried node.

use super::InputProjection;
use octara_core::model::geometry::{Point, Rect, Vec2};
use octara_core::model::style::{Mat4, PlaneInverse, PlanePolygon, Transform3D};
use octara_core::tree::NodeId;
use smallvec::SmallVec;

#[derive(Clone, Copy)]
struct Clip {
    rect: Rect,
    axes: [bool; 2],
    radius: [f32; 4],
}

impl Clip {
    fn contains(self, point: Point) -> bool {
        match self.axes {
            [true, true] => self.rect.contains_rounded(point, self.radius),
            [true, false] => self.rect.x <= point.x && point.x < self.rect.right(),
            [false, true] => self.rect.y <= point.y && point.y < self.rect.bottom(),
            [false, false] => true,
        }
    }
}

pub(super) struct Layer {
    node: NodeId,
    matrix: Mat4,
    translation: Option<Vec2>,
    after: SmallVec<[Clip; 2]>,
    before: Option<Clip>,
}

impl InputProjection<'_> {
    pub(super) fn has_layers(&self, node: NodeId) -> bool {
        (self.tree.has_plane_transform(node) && {
            let visual = self.tree.visual(node);
            visual.transform.is_some() || visual.translation.is_some_and(|track| track.offset(self.now) != Vec2::default())
        }) || self.motion.get(node).is_some_and(|flip| self.bounds(node).and_then(|bounds| flip.sample(bounds, self.now)).is_some())
    }

    pub(super) fn layers(&self, node: NodeId) -> SmallVec<[Layer; 4]> {
        if !self.has_transforms() {
            return SmallVec::new();
        }
        let mut owners = SmallVec::<[NodeId; 4]>::new();
        owners.extend(std::iter::successors(Some(node), |&node| self.tree.physical_parent(node)).filter(|&node| self.has_layers(node)));
        let mut layers = SmallVec::<[Layer; 4]>::new();
        for node in owners.into_iter().rev() {
            let Some(bounds) = self.bounds(node).map(|bounds| self.scroll_rect(node, bounds)) else { continue };
            let visual = self.tree.visual(node);
            let mut offset = visual.translation.map_or_else(Vec2::default, |track| track.offset(self.now));
            let shift = self.scroll_shift(node).y;
            offset.y = self.layout.scroll_aligned_y(shift + offset.y) - self.layout.scroll_aligned_y(shift);
            let translation = (offset != Vec2::default()).then_some(offset);
            let moved = translation.map(|offset| Transform3D::default().translate(offset.x, offset.y, 0.0));
            let flip = self.motion.get(node).and_then(|flip| flip.sample(bounds, self.now));
            for (transform, translation, before) in [
                (moved, translation, None),
                (flip.map(|flip| flip.transform), None, flip.and_then(|flip| flip.clip)),
                (visual.transform, None, None),
            ] {
                let Some(transform) = transform else { continue };
                let after = self.clips(node, layers.last().map(|layer| layer.node)).collect();
                let before = before.map(|rect| Clip { rect, axes: [true; 2], radius: rect.corner_radii(visual.radius) });
                layers.push(Layer { node, matrix: transform.device_matrix(bounds, 1.0), translation, after, before });
            }
        }
        layers
    }

    pub(super) fn unproject(&self, layers: &[Layer], mut point: Point, clipped: bool) -> Option<Point> {
        for layer in layers {
            if clipped && !layer.after.iter().all(|clip| clip.contains(point)) {
                return None;
            }
            point = if let Some(offset) = layer.translation {
                Point::new(point.x - offset.x, point.y - offset.y)
            } else {
                PlaneInverse::new(&layer.matrix)?.source_point(point)?
            };
            if clipped && layer.before.is_some_and(|clip| !clip.contains(point)) {
                return None;
            }
        }
        Some(point)
    }

    pub(crate) fn rect(&self, node: NodeId, rect: Rect, clipped: bool) -> Option<Rect> {
        let rect = self.scroll_rect(node, rect);
        if rect.is_empty() {
            return None;
        }
        let mut region = PlanePolygon::from_rect(rect);
        let mut clip_ancestor = self.layout.clip_ancestor(node);
        for layer in self.layers(node).iter().rev() {
            if clipped && let Some(clip) = layer.before {
                region.intersect(clip.rect, clip.axes);
            }
            if clipped && layer.translation.is_none() {
                while let Some(ancestor) = clip_ancestor.filter(|&node| self.tree.is_within(node, layer.node)) {
                    self.clip_region(&mut region, ancestor);
                    clip_ancestor = self.layout.clip_ancestor(ancestor);
                }
            }
            region.project(&layer.matrix);
            if clipped {
                for clip in &layer.after {
                    region.intersect(clip.rect, clip.axes);
                }
            }
        }
        if clipped {
            for ancestor in std::iter::successors(clip_ancestor, |&node| self.layout.clip_ancestor(node)) {
                self.clip_region(&mut region, ancestor);
            }
            region.intersect(self.layout.viewport_bounds(), [true; 2]);
        }
        region.bounds()
    }

    fn clip_region(&self, region: &mut PlanePolygon, ancestor: NodeId) {
        if let Some(clip) = self.clip(ancestor) {
            region.intersect(clip.rect, clip.axes);
        }
    }

    pub(super) fn child_clip_contains(&self, node: NodeId, point: Point) -> bool {
        self.clip(node).is_none_or(|clip| clip.contains(point))
    }

    pub(super) fn source_clips_contain(&self, layer: Option<&Layer>, layers: &[Layer], node: NodeId, point: Point) -> bool {
        let limit = layer.and_then(|layer| {
            if layer.translation.is_some() { layers.iter().rev().nth(1).map(|parent| parent.node) } else { Some(layer.node) }
        });
        let point = layer.and_then(|layer| layer.translation).map_or(point, |offset| Point::new(point.x + offset.x, point.y + offset.y));
        self.clips(node, limit).all(|clip| clip.contains(point))
    }

    fn clip(&self, node: NodeId) -> Option<Clip> {
        let axes = self.layout.clip_axes(node);
        (axes != [false; 2])
            .then(|| {
                let rect = self.scroll_rect(node, self.layout.world_client(node)?);
                let radius = self.tree.visual(node).radius;
                Some(Clip { rect, axes, radius })
            })
            .flatten()
    }

    fn clips(&self, node: NodeId, limit: Option<NodeId>) -> impl Iterator<Item = Clip> + '_ {
        let ancestors = std::iter::successors(self.layout.clip_ancestor(node), |&node| self.layout.clip_ancestor(node));
        let overlay = self.tree.is_within(node, self.tree.overlay_root());
        ancestors
            .chain(overlay.then_some([self.tree.overlay_root(), self.tree.root()]).into_iter().flatten().filter(move |&root| root != node))
            .filter(move |&ancestor| limit.is_none_or(|limit| self.tree.is_within(ancestor, limit)))
            .filter_map(|ancestor| self.clip(ancestor))
    }
}
