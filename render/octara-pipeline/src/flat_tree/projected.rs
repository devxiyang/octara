//! Hit testing and clipping in projected paint planes.

use super::spatial::{ScrollGeometry, contains_node, radii};
use super::topology::{OVERLAY_ROOT, Topology};
use crate::text::TextEngine;
use octara_model::geometry::{Point, Rect, Vec2};
use octara_model::paint::{FrameScene, Item};
use octara_model::style::{Mat4, PlaneInverse};
use octara_tree::{DirtyBitmap, NodeFlags, NodeId, Tree};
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
    ordinal: usize,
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

impl ProjectedLayers {
    pub(super) fn collect(topology: &Topology, draw: &FrameScene, scale: f32, mut flip_clips: DirtyBitmap) -> Self {
        let mut layers: Vec<ProjectedLayer> = Vec::new();
        let mut clips = SmallVec::<[PlaneClip; 8]>::new();
        let mut scopes = SmallVec::<[Option<(usize, Option<usize>)>; 8]>::new();
        let mut clip_start = 0;
        let mut outer = None;
        for placed in draw.placed_items_unculled_at(scale) {
            let shifted = |rect: Rect| Rect::new(rect.x + placed.offset.x, rect.y + placed.offset.y, rect.w, rect.h);
            match *placed.item {
                Item::PushClip { source, rect, radius } => {
                    let clip = PlaneClip { rect: shifted(rect), axes: [true; 2], radius };
                    if let Some(layer) = outer.and_then(|index: usize| layers.get_mut(index))
                        && topology.paint_node(layer.start).node == source
                        && flip_clips.remove(source)
                    {
                        layer.source_clip = Some(clip);
                    }
                    clips.push(clip);
                }
                Item::PushAxisClip { rect, horizontal, .. } => {
                    clips.push(PlaneClip { rect: shifted(rect), axes: [horizontal, !horizontal], radius: [0.0; 4] });
                }
                Item::PopClip => {
                    clips.pop();
                }
                Item::PushLayer { .. } | Item::PushTransition(_) => scopes.push(None),
                Item::PushTransform { source, rect, transform } => {
                    let parent = outer;
                    if let Some(start) = topology.rank(source) {
                        let matrix = transform.device_matrix(shifted(rect), 1.0);
                        let ordinal = parent
                            .and_then(|index| layers.get(index))
                            .filter(|layer| layer.start == start)
                            .map_or(0, |layer| layer.ordinal + 1);
                        outer = Some(layers.len());
                        layers.push(ProjectedLayer {
                            start,
                            end: topology.subtree_end(start),
                            ordinal,
                            parent: None,
                            matrix,
                            inverse: PlaneInverse::new(&matrix),
                            clips: SmallVec::from_slice(&clips[clip_start..]),
                            source_clip: None,
                            translation: None,
                        });
                    }
                    // The renderer applies inherited clips to the composite in the parent plane.
                    scopes.push(Some((std::mem::replace(&mut clip_start, clips.len()), parent)));
                }
                Item::PopLayer => {
                    if let Some(Some((start, parent))) = scopes.pop() {
                        clip_start = start;
                        outer = parent;
                    }
                }
                _ => {}
            }
        }
        Self::index(layers)
    }

    fn index(mut layers: Vec<ProjectedLayer>) -> Self {
        layers.sort_by_key(|layer| (layer.start, layer.ordinal));
        layers.dedup_by_key(|layer| (layer.start, layer.ordinal));
        let mut parent = None::<usize>;
        for index in 0..layers.len() {
            while let Some(outer) = parent.filter(|&outer| layers[outer].end <= layers[index].start) {
                parent = layers[outer].parent;
            }
            layers[index].parent = parent;
            parent = Some(index);
        }
        Self { layers }
    }

    pub(super) fn insert_translations(
        self,
        topology: &Topology,
        geometry: &ScrollGeometry<'_>,
        translations: impl Iterator<Item = (NodeId, Vec2)>,
    ) -> Self {
        let mut layers = self.layers;
        for (node, mut offset) in translations {
            let Some(start) = topology.rank(node) else { continue };
            let shift = geometry.shift(node);
            let rounded = |y| geometry.layout.scroll_aligned_y(y);
            offset.y = rounded(shift.y + offset.y) - rounded(shift.y);
            let matrix = octara_model::style::Transform3D::default().translate(offset.x, offset.y, 0.0).matrix();
            layers.push(ProjectedLayer {
                start,
                end: topology.subtree_end(start),
                ordinal: 0,
                parent: None,
                matrix,
                inverse: None,
                clips: SmallVec::new(),
                source_clip: None,
                translation: Some(offset),
            });
        }
        Self::index(layers)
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
        geometry: &ScrollGeometry<'_>,
        text: &TextEngine,
        pos: Point,
        top: Option<u32>,
    ) -> Option<u32> {
        if !geometry.layout.viewport_bounds().contains(pos) {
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
                    && contains_node(tree, geometry.layout, text, entry, geometry.source_point(entry.node, pos))
                    && tree.is_shown(entry.node)
                    && !tree.is_inert(entry.node)
                    && self.source_clips_contain(topology, tree, geometry, layer, entry.node, pos)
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
        geometry: &ScrollGeometry<'_>,
        layer: usize,
        node: NodeId,
        pos: Point,
    ) -> bool {
        let layout = geometry.layout;
        let layer = &self.layers[layer];
        let start = layer.start;
        let limit = if layer.translation.is_some() { layer.parent.map(|parent| self.layers[parent].start) } else { Some(start) };
        let pos = layer.translation.map_or(pos, |offset| Point::new(pos.x + offset.x, pos.y + offset.y));
        let inside_layer = |node| limit.is_none_or(|start| topology.rank(node).is_some_and(|index| topology.is_within(index, start)));
        let contains = |node| Self::source_child_clip_contains(tree, geometry, node, pos);
        std::iter::successors(layout.clip_ancestor(node), |&node| layout.clip_ancestor(node))
            .take_while(|&node| inside_layer(node))
            .all(contains)
            // Overlay layout restarts the clip chain, but paint wraps it in the physical root clips.
            && [tree.overlay_root(), tree.root()]
                .into_iter()
                .all(|root| root == node || !inside_layer(root) || !tree.is_within(node, root) || contains(root))
    }

    pub(super) fn source_child_clip_contains(tree: &Tree, geometry: &ScrollGeometry<'_>, node: NodeId, pos: Point) -> bool {
        let layout = geometry.layout;
        let axes = layout.clip_axes(node);
        axes == [false; 2]
            || layout
                .world_client(node)
                .is_none_or(|rect| PlaneClip { rect, axes, radius: radii(tree, node) }.contains(geometry.source_point(node, pos)))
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
