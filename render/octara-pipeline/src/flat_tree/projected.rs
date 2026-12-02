//! Hit testing and clipping in projected paint planes.

use super::motion::{LayoutFlip, LayoutMotions};
use super::scroll::LogicalScroll;
use super::spatial::{contains_node, radii};
use super::topology::{OVERLAY_ROOT, Topology};
use crate::{layout::LayoutKernel, text::TextEngine};
use octara_model::geometry::{Point, Rect, Vec2};
use octara_model::motion::TranslationTrack;
use octara_model::style::{Mat4, PlaneInverse, Transform3D};
use octara_tree::{NodeFlags, NodeId, Tree};
use smallvec::SmallVec;

#[derive(Clone, Copy)]
pub(super) struct PlaneClip {
    pub(super) rect: Rect,
    pub(super) axes: [bool; 2],
    pub(super) radius: [f32; 4],
}

impl PlaneClip {
    pub(super) fn contains(self, pos: Point) -> bool {
        match self.axes {
            [true, true] => self.rect.contains_rounded(pos, self.radius),
            [true, false] => self.rect.x <= pos.x && pos.x < self.rect.right(),
            [false, true] => self.rect.y <= pos.y && pos.y < self.rect.bottom(),
            [false, false] => true,
        }
    }
}

#[derive(Clone)]
pub(super) struct ProjectedLayer {
    pub(super) start: u32,
    pub(super) end: u32,
    pub(super) parent: Option<usize>,
    pub(super) matrix: Mat4,
    inverse: Option<PlaneInverse>,
    pub(super) clips: SmallVec<[PlaneClip; 2]>,
    pub(super) source_clip: Option<PlaneClip>,
    pub(super) translation: Option<Vec2>,
}

#[derive(Clone)]
pub(super) struct ProjectedLayers {
    pub(super) layers: Vec<ProjectedLayer>,
}

/// Authored transforms and clip identities, retained independently of GPU pages.
#[derive(Clone, PartialEq)]
pub(super) struct ProjectionSource {
    pub(super) node: NodeId,
    transform: Option<Transform3D>,
    translation: Option<TranslationTrack>,
    layout_flip: Option<LayoutFlip>,
    radius: [f32; 4],
    clips: SmallVec<[(NodeId, [f32; 4]); 4]>,
}

impl ProjectionSource {
    fn describe(tree: &Tree, layout: &LayoutKernel, node: NodeId, layout_flip: Option<LayoutFlip>) -> Option<Self> {
        let visual = tree.visual(node);
        if visual.transform.is_none() && visual.translation.is_none() && layout_flip.is_none() {
            return None;
        }

        let mut clips = SmallVec::new();
        let ancestors = std::iter::successors(layout.clip_ancestor(node), |&parent| layout.clip_ancestor(parent));
        for ancestor in ancestors {
            clips.push((ancestor, radii(tree, ancestor)));
        }
        if tree.is_within(node, tree.overlay_root()) {
            for outer in [tree.overlay_root(), tree.root()] {
                if outer != node && layout.clip_axes(outer) != [false; 2] && !clips.iter().any(|&(node, _)| node == outer) {
                    clips.push((outer, radii(tree, outer)));
                }
            }
        }
        Some(Self { node, transform: visual.transform, translation: visual.translation, layout_flip, radius: visual.radius, clips })
    }

    pub(super) fn collect(topology: &Topology, tree: &Tree, layout: &LayoutKernel, motion: &LayoutMotions) -> Vec<Self> {
        topology.entries().filter_map(|entry| Self::describe(tree, layout, entry.node, motion.get(entry.node))).collect()
    }

    pub(super) fn depends_on(&self, node: NodeId) -> bool {
        self.node == node || self.clips.iter().any(|&(ancestor, _)| ancestor == node)
    }
}

impl ProjectedLayers {
    pub(super) fn sample(topology: &Topology, scroll: &LogicalScroll<'_>, sources: &[ProjectionSource]) -> Self {
        let layout = scroll.layout;
        let mut layers: Vec<ProjectedLayer> = Vec::new();
        let mut parent: Option<usize> = None;

        for source in sources {
            let Some((start, bounds)) = topology.rank(source.node).zip(layout.bounds(source.node)) else { continue };
            let bounds = scroll.translated(source.node, bounds);
            let end = topology.subtree_end(start);
            while let Some(outer) = parent.filter(|&outer| layers[outer].end <= start) {
                parent = layers[outer].parent;
            }
            let mut translation = source.translation.map(|track| track.offset(scroll.now)).unwrap_or_default();
            let shift = scroll.shift(source.node);
            translation.y = layout.scroll_aligned_y(shift.y + translation.y) - layout.scroll_aligned_y(shift.y);
            let translation = (translation != Vec2::default()).then_some(translation);
            let moves = translation.map(|offset| Transform3D::default().translate(offset.x, offset.y, 0.0));
            let flip = source.layout_flip.and_then(|flip| flip.sample(bounds, scroll.now));
            for (transform, translation, source_clip) in [
                (moves, translation, None),
                (flip.map(|flip| flip.transform), None, flip.and_then(|flip| flip.clip)),
                (source.transform, None, None),
            ] {
                let Some(transform) = transform else { continue };
                let limit = parent.map(|outer| layers[outer].start);
                let clips = source
                    .clips
                    .iter()
                    .filter_map(|&(node, radius)| {
                        let rank = topology.rank(node)?;
                        if limit.is_some_and(|limit| rank < limit) {
                            return None;
                        }
                        let rect = scroll.translated(node, layout.world_client(node)?);
                        Some(PlaneClip { rect, axes: layout.clip_axes(node), radius })
                    })
                    .collect();
                let matrix = transform.device_matrix(bounds, 1.0);
                let index = layers.len();
                let source_clip = source_clip.map(|rect| PlaneClip { rect, axes: [true; 2], radius: rect.corner_radii(source.radius) });
                layers.push(ProjectedLayer {
                    start,
                    end,
                    parent,
                    matrix,
                    inverse: PlaneInverse::new(&matrix),
                    clips,
                    source_clip,
                    translation,
                });
                parent = Some(index);
            }
        }
        Self { layers }
    }

    pub(super) fn containing(&self, index: u32) -> Option<usize> {
        let mut at = self.layers.partition_point(|layer| layer.start <= index).checked_sub(1);
        while let Some(layer) = at {
            if index < self.layers[layer].end {
                return at;
            }
            at = self.layers[layer].parent;
        }
        None
    }

    pub(super) fn source_point(&self, layer: usize, pos: Point, clipped: bool) -> Option<Point> {
        let layer = &self.layers[layer];
        // Each layer flattens onto its parent. Invert one source plane at a time.
        let pos = if let Some(parent) = layer.parent { self.source_point(parent, pos, clipped)? } else { pos };
        if clipped && !layer.clips.iter().all(|clip| clip.contains(pos)) {
            return None;
        }
        layer.source_point(pos, clipped)
    }

    pub(super) fn hit(
        &self,
        topology: &Topology,
        tree: &Tree,
        scroll: &LogicalScroll<'_>,
        text: &TextEngine,
        pos: Point,
        top: Option<u32>,
    ) -> Option<u32> {
        let layout = scroll.layout;
        if !layout.viewport_bounds().contains(pos) {
            return top;
        }
        let mut points = SmallVec::<[Option<Point>; 8]>::new();
        for layer in &self.layers {
            let point =
                layer.parent.map_or(Some(pos), |parent| points[parent]).filter(|&pos| layer.clips.iter().all(|clip| clip.contains(pos)));
            points.push(point.and_then(|pos| layer.source_point(pos, true)));
        }
        let first = top.map_or(0, |top| top + 1);
        for (root_index, root) in self.layers.iter().enumerate().rev().filter(|(_, layer)| layer.parent.is_none()) {
            if points[root_index].is_none() {
                continue;
            }
            let mut end = root.end;
            while end > root.start.max(first) {
                end -= 1;
                let index = end;
                let layer = self.containing(index).expect("projected subtree");
                let Some(pos) = points[layer] else {
                    end = self.layers[layer].start;
                    continue;
                };
                let entry = topology.node(index);
                if entry.flags & OVERLAY_ROOT == 0
                    && tree.node(entry.node).is_some_and(|core| !core.flags.contains(NodeFlags::POINTER_EVENTS_NONE))
                    && contains_node(tree, layout, text, entry, scroll.source_point(entry.node, pos))
                    && tree.is_shown(entry.node)
                    && !tree.is_inert(entry.node)
                    && self.source_clips_contain(topology, tree, scroll, layer, entry.node, pos)
                {
                    return Some(index);
                }
            }
        }
        top
    }

    pub(super) fn source_clips_contain(
        &self,
        topology: &Topology,
        tree: &Tree,
        scroll: &LogicalScroll<'_>,
        layer: usize,
        node: NodeId,
        pos: Point,
    ) -> bool {
        let layout = scroll.layout;
        let layer = &self.layers[layer];
        let start = layer.start;
        let limit = if layer.translation.is_some() { layer.parent.map(|parent| self.layers[parent].start) } else { Some(start) };
        let pos = layer.translation.map_or(pos, |offset| Point::new(pos.x + offset.x, pos.y + offset.y));
        let inside_layer = |node| limit.is_none_or(|start| topology.rank(node).is_some_and(|index| topology.is_within(index, start)));
        let contains = |node| Self::source_child_clip_contains(tree, scroll, node, pos);
        std::iter::successors(layout.clip_ancestor(node), |&node| layout.clip_ancestor(node))
            .take_while(|&node| inside_layer(node))
            .all(contains)
            // Overlay layout restarts the clip chain, but paint wraps it in the physical root clips.
            && [tree.overlay_root(), tree.root()]
                .into_iter()
                .all(|root| root == node || !inside_layer(root) || !tree.is_within(node, root) || contains(root))
    }

    pub(super) fn source_child_clip_contains(tree: &Tree, scroll: &LogicalScroll<'_>, node: NodeId, pos: Point) -> bool {
        let layout = scroll.layout;
        let axes = layout.clip_axes(node);
        axes == [false; 2]
            || layout
                .world_client(node)
                .is_none_or(|rect| PlaneClip { rect, axes, radius: radii(tree, node) }.contains(scroll.source_point(node, pos)))
    }
}

impl ProjectedLayer {
    fn source_point(&self, pos: Point, clipped: bool) -> Option<Point> {
        let pos = if let Some(offset) = self.translation {
            Point::new(pos.x - offset.x, pos.y - offset.y)
        } else {
            self.inverse?.source_point(pos)?
        };
        (!clipped || self.source_clip.is_none_or(|clip| clip.contains(pos))).then_some(pos)
    }
}
