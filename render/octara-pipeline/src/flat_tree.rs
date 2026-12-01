//! Flat, paint-ordered geometry for viewport culling and native hit tests.

mod grid;
mod projected;
mod spatial;
#[cfg(test)]
mod tests;
mod topology;

pub use topology::FlatNode;

use crate::{layout::LayoutKernel, paint::PaintScene, text::TextEngine};
use octara_model::geometry::{Point, Rect, Vec2};
use octara_model::paint::{FrameScene, ScrollPlacements};
use octara_model::style::PlanePolygon;
use octara_tree::{DirtyBitmap, NodeId, Tree, TreeDelta};
use projected::ProjectedLayers;
use spatial::{ScrollGeometry, SpatialIndex, hits_scroll_clips};
use std::sync::{Arc, Mutex, OnceLock};
use topology::Topology;

/// Cumulative work performed by the spatial index.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FlatTreeMetrics {
    /// Full spatial index materializations.
    pub grid_rebuilds: u64,
    /// Flat indices refreshed by incremental patches.
    pub nodes_patched: u64,
    /// Committed frames that left spatial work deferred.
    pub lazy_skips: u64,
}

#[derive(Clone)]
struct ProjectedFrame {
    draw: Arc<FrameScene>,
    scale: f32,
    layers: OnceLock<ProjectedLayers>,
}

#[derive(Default)]
struct FlatFrame {
    topology: Arc<Topology>,
    spatial: Mutex<SpatialIndex>,
    projected: Option<ProjectedFrame>,
}

#[derive(Default)]
pub(crate) struct FlatTree {
    current: FlatFrame,
    staged_topology: Option<Arc<Topology>>,
    // A staged draw can remove all projected layers.
    staged_projected: Option<Option<ProjectedFrame>>,
    sampled: Mutex<Option<SampledProjection>>,
}

impl FlatTree {
    pub(crate) fn project(&mut self, tree: &Tree, delta: &TreeDelta, layout: &LayoutKernel) {
        self.sampled.get_mut().expect("interaction geometry").take();
        let previous = self.staged_topology.as_ref().unwrap_or(&self.current.topology);
        let spatial = self.current.spatial.get_mut().expect("spatial index");
        if previous.changed(tree, delta) {
            self.staged_topology = Some(Arc::new(previous.rebuild(tree, delta)));
            spatial.staged_patch.clear();
        } else {
            spatial.staged_patch.union_with(layout.changed());
        }
    }

    pub(crate) fn project_draw(&mut self, draw: Option<(&Arc<FrameScene>, f32)>) {
        if self.staged_topology.is_none()
            && draw
                .zip(self.current.projected.as_ref())
                .is_some_and(|((draw, scale), current)| scale == current.scale && Arc::ptr_eq(draw, &current.draw))
        {
            self.staged_projected = None;
            return;
        }
        self.staged_projected = Some(draw.map(|(draw, scale)| ProjectedFrame { draw: draw.clone(), scale, layers: OnceLock::new() }));
    }

    pub(crate) fn commit(&mut self) {
        if let Some(topology) = self.staged_topology.take() {
            self.current.topology = topology;
        }
        if let Some(projected) = self.staged_projected.take() {
            self.current.projected = projected;
        }
        let spatial = self.current.spatial.get_mut().expect("spatial index");
        let matches = spatial.matches(&self.current.topology);
        if matches {
            spatial.pending_patch.union_with(&spatial.staged_patch);
        } else {
            spatial.pending_patch.clear();
        }
        spatial.staged_patch.clear();
        spatial.staged_materialized.clear();
        if !matches || !spatial.pending_patch.is_empty() {
            spatial.metrics.lazy_skips += 1;
        }
    }

    pub(crate) fn rollback(&mut self) {
        self.staged_topology = None;
        self.staged_projected = None;
        let spatial = self.current.spatial.get_mut().expect("spatial index");
        if spatial.matches(&self.current.topology) {
            spatial.pending_patch.union_with(&spatial.staged_materialized);
        }
        spatial.staged_patch.clear();
        spatial.staged_materialized.clear();
    }

    pub(crate) fn metrics(&self) -> FlatTreeMetrics {
        self.current.spatial.lock().expect("spatial index").metrics
    }

    /// Snapshot the index so oracle hits can materialize it independently.
    pub(crate) fn fork_for_layout_check(&self) -> Self {
        Self {
            current: FlatFrame {
                topology: self.current.topology.clone(),
                spatial: Mutex::new(self.current.spatial.lock().expect("spatial index").clone()),
                projected: self.current.projected.clone(),
            },
            staged_topology: self.staged_topology.clone(),
            staged_projected: self.staged_projected.clone(),
            sampled: Mutex::default(),
        }
    }

    fn projected_layers(&self, topology: &Topology) -> Option<&ProjectedLayers> {
        let frame = self.staged_projected.as_ref().unwrap_or(&self.current.projected).as_ref()?;
        let layers = frame.layers.get_or_init(|| ProjectedLayers::collect(topology, &frame.draw, frame.scale, DirtyBitmap::default()));
        (!layers.layers.is_empty()).then_some(layers)
    }

    pub(crate) fn projection<'a>(
        &'a self,
        layout: &'a LayoutKernel,
        scene: Option<&Arc<PaintScene>>,
        now: f64,
        scale: f32,
    ) -> InputProjection<'a> {
        let topology = self.staged_topology.as_ref().unwrap_or(&self.current.topology);
        let layers = if let Some(scene) = scene {
            let mut cache = self.sampled.lock().expect("interaction geometry");
            if !cache.as_ref().is_some_and(|entry| {
                entry.now == now && entry.scale == scale && Arc::ptr_eq(scene, &entry.scene) && Arc::ptr_eq(topology, &entry.topology)
            }) {
                let draw = scene.sample(now);
                let geometry = ScrollGeometry { layout, sampled: Some(&draw.scrolls) };
                let layers = if scene.has_projected_layers() {
                    ProjectedLayers::collect(topology, &draw, scale, scene.flip_clips(now))
                } else {
                    ProjectedLayers { layers: Vec::new() }
                };
                let layers = layers.insert_translations(topology, &geometry, scene.translations_at_time(now));
                *cache = Some(SampledProjection {
                    scene: scene.clone(),
                    topology: topology.clone(),
                    now,
                    scale,
                    layers: Arc::new(layers),
                    scrolls: draw.scrolls.clone(),
                });
            }
            let entry = cache.as_ref().expect("sampled interaction geometry");
            ProjectionLayers::Sampled(entry.layers.clone(), entry.scrolls.clone())
        } else {
            ProjectionLayers::Settled(self.projected_layers(topology))
        };
        InputProjection { flat: self, topology, layout, layers }
    }

    #[cfg(test)]
    fn hit(&self, tree: &Tree, layout: &LayoutKernel, text: &TextEngine, pos: Point) -> Option<NodeId> {
        self.projection(layout, None, 0.0, 1.0).hit(tree, text, pos)
    }
}

enum ProjectionLayers<'a> {
    Settled(Option<&'a ProjectedLayers>),
    Sampled(Arc<ProjectedLayers>, ScrollPlacements),
}

struct SampledProjection {
    scene: Arc<PaintScene>,
    topology: Arc<Topology>,
    now: f64,
    scale: f32,
    layers: Arc<ProjectedLayers>,
    scrolls: ScrollPlacements,
}

pub(crate) struct InputProjection<'a> {
    flat: &'a FlatTree,
    topology: &'a Arc<Topology>,
    layout: &'a LayoutKernel,
    layers: ProjectionLayers<'a>,
}

impl InputProjection<'_> {
    fn scroll_geometry(&self) -> ScrollGeometry<'_> {
        let sampled = match &self.layers {
            ProjectionLayers::Settled(_) => None,
            ProjectionLayers::Sampled(_, scrolls) => Some(scrolls),
        };
        ScrollGeometry { layout: self.layout, sampled }
    }

    fn layers(&self) -> Option<&ProjectedLayers> {
        match &self.layers {
            ProjectionLayers::Settled(layers) => *layers,
            ProjectionLayers::Sampled(layers, _) => Some(layers),
        }
    }

    fn layer_for(&self, node: NodeId) -> Option<(&ProjectedLayers, usize)> {
        let layers = self.layers()?;
        Some((layers, layers.containing(self.topology.rank(node)?)?))
    }

    pub(crate) fn affects_bounds(&self, node: NodeId) -> bool {
        self.layer_for(node).is_some()
    }

    #[cfg(feature = "a11y")]
    pub(crate) fn projected_nodes(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.layers()
            .into_iter()
            .flat_map(|layers| layers.layers.iter().filter(|layer| layer.parent.is_none()))
            .flat_map(|layer| self.topology.range(layer.start..layer.end))
    }

    pub(crate) fn source_point(&self, node: NodeId, pos: Point) -> Option<Point> {
        self.source_point_in(node, pos, false)
    }

    pub(crate) fn visible_source_point(&self, node: NodeId, pos: Point) -> Option<Point> {
        self.source_point_in(node, pos, true)
    }

    fn source_point_in(&self, node: NodeId, pos: Point, clipped: bool) -> Option<Point> {
        let pos = match self.layer_for(node) {
            Some((layers, layer)) => layers.source_point(layer, pos, clipped)?,
            None => pos,
        };
        Some(self.scroll_geometry().source_point(node, pos))
    }

    pub(crate) fn offset(&self, node: NodeId) -> Vec2 {
        self.scroll_geometry().offset(node)
    }

    pub(crate) fn scroll_shift(&self, node: NodeId) -> Vec2 {
        self.scroll_geometry().shift(node)
    }

    pub(crate) fn rect(&self, node: NodeId, mut rect: Rect, clipped: bool) -> Option<Rect> {
        let geometry = self.scroll_geometry();
        let offset = geometry.displacement(node);
        rect.x += offset.x;
        rect.y += offset.y;
        if rect.is_empty() {
            return None;
        }
        let mut region = PlanePolygon::from_rect(rect);
        let mut clip_ancestor = self.layout.clip_ancestor(node);
        if let Some((layers, mut index)) = self.layer_for(node) {
            loop {
                let layer = &layers.layers[index];
                if clipped && layer.translation.is_none() {
                    if let Some(clip) = layer.source_clip {
                        region.intersect(clip.rect, clip.axes);
                    }
                    while let Some(ancestor) = clip_ancestor
                        .filter(|ancestor| self.topology.rank(*ancestor).is_some_and(|index| self.topology.is_within(index, layer.start)))
                    {
                        self.clip_region(&geometry, &mut region, ancestor);
                        clip_ancestor = self.layout.clip_ancestor(ancestor);
                    }
                }
                region.project(&layer.matrix);
                if clipped {
                    for clip in &layer.clips {
                        region.intersect(clip.rect, clip.axes);
                    }
                }
                let Some(parent) = layer.parent else { break };
                index = parent;
            }
        }
        if clipped {
            for ancestor in std::iter::successors(clip_ancestor, |&node| self.layout.clip_ancestor(node)) {
                self.clip_region(&geometry, &mut region, ancestor);
            }
            region.intersect(self.layout.viewport_bounds(), [true; 2]);
        }
        region.bounds()
    }

    fn clip_region(&self, geometry: &ScrollGeometry<'_>, region: &mut PlanePolygon, ancestor: NodeId) {
        let Some(mut clip) = self.layout.world_client(ancestor) else { return };
        let offset = geometry.displacement(ancestor);
        clip.x += offset.x;
        clip.y += offset.y;
        region.intersect(clip, self.layout.clip_axes(ancestor));
    }

    pub(crate) fn scrollbar_point(&self, tree: &Tree, node: NodeId, pos: Point) -> Option<Point> {
        let geometry = self.scroll_geometry();
        let Some((layers, layer)) = self.layer_for(node) else {
            return hits_scroll_clips(&geometry, node, pos, true).then(|| geometry.source_point(node, pos));
        };
        let pos = layers.source_point(layer, pos, true)?;
        (layers.source_clips_contain(self.topology, tree, &geometry, layer, node, pos)
            && ProjectedLayers::source_child_clip_contains(tree, &geometry, node, pos))
        .then(|| geometry.source_point(node, pos))
    }

    pub(crate) fn hit(&self, tree: &Tree, text: &TextEngine, pos: Point) -> Option<NodeId> {
        let topology = self.topology;
        if topology.is_empty() {
            return None;
        }
        let mut spatial = self.flat.current.spatial.lock().expect("spatial index");
        spatial.materialize(topology, self.layout, self.flat.staged_topology.is_some());
        let geometry = self.scroll_geometry();
        let projected = self.layers();
        let top = spatial.hit(topology, tree, &geometry, text, pos, projected);
        let top = projected.map_or(top, |layers| layers.hit(topology, tree, &geometry, text, pos, top));
        top.map(|index| topology.paint_node(index).node)
    }
}
