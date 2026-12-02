//! Flat, paint-ordered geometry for viewport culling and native hit tests.

mod grid;
mod motion;
mod projected;
mod scroll;
mod spatial;
#[cfg(test)]
mod tests;
mod topology;

pub use topology::FlatNode;

use crate::{layout::LayoutKernel, text::TextEngine};
use motion::LayoutMotions;
use octara_model::geometry::{Point, Rect, Vec2};
use octara_model::style::PlanePolygon;
use octara_render::abi::{WORLD_CLIPPED_OUT, WORLD_VISIBLE, WorldSpatial};
use octara_tree::{NodeFlags, NodeId, Tree, TreeDelta};
use projected::{ProjectedLayers, ProjectionSource};
use scroll::{LogicalScroll, Trajectories, trajectories};
use spatial::{SpatialIndex, contains_node, hits_scroll_clips};
use std::sync::{Arc, Mutex};
use std::time::Duration;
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

#[derive(Default)]
struct FlatFrame {
    topology: Arc<Topology>,
    spatial: Mutex<SpatialIndex>,
    sources: Arc<Vec<ProjectionSource>>,
    scrolls: Arc<Trajectories>,
}

#[derive(Default)]
pub(crate) struct FlatTree {
    current: FlatFrame,
    staged_topology: Option<Arc<Topology>>,
    staged_sources: Option<Arc<Vec<ProjectionSource>>>,
    staged_scrolls: Option<Arc<Trajectories>>,
    layout_motion: LayoutMotions,
    sampled: Mutex<Option<(f64, Arc<ProjectedLayers>)>>,
}

impl FlatTree {
    pub(crate) fn project(
        &mut self,
        tree: &Tree,
        delta: &TreeDelta,
        layout: &LayoutKernel,
        semantic_time: Option<f64>,
    ) -> Option<Duration> {
        self.sampled.get_mut().expect("interaction geometry").take();
        let previous = self.staged_topology.as_ref().unwrap_or(&self.current.topology);
        let spatial = self.current.spatial.get_mut().expect("spatial index");
        let topology_changed = previous.changed(tree, delta);
        if topology_changed {
            self.staged_topology = Some(Arc::new(previous.rebuild(tree, delta)));
            spatial.staged_patch.clear();
        } else {
            spatial.staged_patch.union_with(layout.changed());
        }

        if topology_changed || !delta.scroll_dirty.is_empty() {
            let scrolls = self.staged_scrolls.as_ref().unwrap_or(&self.current.scrolls);
            if !trajectories(tree).eq(scrolls.iter().copied()) {
                self.staged_scrolls = Some(Arc::new(trajectories(tree).collect()));
            }
        }

        let (motion_changed, deadline) = self.layout_motion.project(tree, layout, semantic_time);
        let sources = self.staged_sources.as_ref().unwrap_or(&self.current.sources);
        let geometry_changed = !sources.is_empty() && !layout.changed().is_empty();
        let changed_source = || {
            delta.paint_dirty.iter().any(|node| {
                let visual = tree.visual(node);
                visual.transform.is_some() || visual.translation.is_some() || sources.iter().any(|source| source.depends_on(node))
            })
        };
        if topology_changed || geometry_changed || motion_changed || changed_source() {
            let topology = self.staged_topology.as_ref().unwrap_or(&self.current.topology);
            let next = ProjectionSource::collect(topology, tree, layout, &self.layout_motion);
            if next != **sources {
                self.staged_sources = Some(Arc::new(next));
            }
        }
        deadline
    }

    pub(crate) fn commit(&mut self) {
        self.layout_motion.commit();
        if let Some(topology) = self.staged_topology.take() {
            self.current.topology = topology;
        }
        if let Some(sources) = self.staged_sources.take() {
            self.current.sources = sources;
        }
        if let Some(scrolls) = self.staged_scrolls.take() {
            self.current.scrolls = scrolls;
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
        self.layout_motion.rollback();
        self.staged_topology = None;
        self.staged_sources = None;
        self.staged_scrolls = None;
        self.sampled.get_mut().expect("interaction geometry").take();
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
                sources: self.current.sources.clone(),
                scrolls: self.current.scrolls.clone(),
            },
            staged_topology: self.staged_topology.clone(),
            staged_sources: self.staged_sources.clone(),
            staged_scrolls: self.staged_scrolls.clone(),
            layout_motion: LayoutMotions::default(),
            sampled: Mutex::default(),
        }
    }

    pub(crate) fn projection<'a>(&'a self, layout: &'a LayoutKernel, now: f64) -> InputProjection<'a> {
        let topology = self.staged_topology.as_ref().unwrap_or(&self.current.topology);
        let sources = self.staged_sources.as_ref().unwrap_or(&self.current.sources);
        let tracks = self.staged_scrolls.as_ref().unwrap_or(&self.current.scrolls);
        let scroll = LogicalScroll { layout, tracks, now };
        let layers = if sources.is_empty() {
            None
        } else {
            let mut cache = self.sampled.lock().expect("interaction geometry");
            let (_, layers) = match &*cache {
                Some((at, _)) if *at == now => cache.as_ref().expect("cached interaction geometry"),
                _ => cache.insert((now, Arc::new(ProjectedLayers::sample(topology, &scroll, sources)))),
            };
            (!layers.layers.is_empty()).then(|| layers.clone())
        };
        InputProjection { flat: self, topology, layout, layers, scroll }
    }

    /// Resolves the last completed frame's geometry in front-to-back painter order.
    pub(crate) fn hit_in_world(
        &self,
        layout: &LayoutKernel,
        tree: &Tree,
        text: &TextEngine,
        pos: Point,
        world: &[WorldSpatial],
    ) -> Option<NodeId> {
        let topology = &self.current.topology;
        (0..topology.len() as u32).rev().find_map(|rank| {
            let entry = topology.node(rank);
            let node = entry.node;
            let state = world.get(node.index() as usize)?;
            if state.flags & (WORLD_VISIBLE | WORLD_CLIPPED_OUT) != WORLD_VISIBLE || entry.flags & topology::OVERLAY_ROOT != 0 {
                return None;
            }
            let [left, top, right, bottom] = state.world_clip;
            if !Rect::new(left, top, right - left, bottom - top).contains_rounded(pos, state.clip_radii)
                || tree.node(node)?.flags.contains(NodeFlags::POINTER_EVENTS_NONE)
                || !tree.is_shown(node)
                || tree.is_inert(node)
            {
                return None;
            }
            let [sx, sy] = state.world_scale;
            if sx == 0.0 || sy == 0.0 {
                return None;
            }
            let [x, y] = state.world_origin;
            let bounds = layout.bounds(node)?;
            let source = Point::new(bounds.x + (pos.x - x) / sx, bounds.y + (pos.y - y) / sy);
            contains_node(tree, layout, text, entry, source).then_some(node)
        })
    }

    #[cfg(test)]
    fn hit(&self, tree: &Tree, layout: &LayoutKernel, text: &TextEngine, pos: Point) -> Option<NodeId> {
        self.projection(layout, 0.0).hit(tree, text, pos)
    }
}

pub(crate) struct InputProjection<'a> {
    flat: &'a FlatTree,
    topology: &'a Arc<Topology>,
    layout: &'a LayoutKernel,
    layers: Option<Arc<ProjectedLayers>>,
    scroll: LogicalScroll<'a>,
}

impl InputProjection<'_> {
    fn layers(&self) -> Option<&ProjectedLayers> {
        self.layers.as_deref()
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
        Some(self.scroll.source_point(node, pos))
    }

    pub(crate) fn offset(&self, node: NodeId) -> Vec2 {
        self.scroll.offset(node)
    }

    pub(crate) fn scroll_shift(&self, node: NodeId) -> Vec2 {
        self.scroll.shift(node)
    }

    pub(crate) fn rect(&self, node: NodeId, rect: Rect, clipped: bool) -> Option<Rect> {
        let rect = self.scroll.translated(node, rect);
        if rect.is_empty() {
            return None;
        }
        let mut region = PlanePolygon::from_rect(rect);
        let mut clip_ancestor = self.layout.clip_ancestor(node);
        if let Some((layers, mut index)) = self.layer_for(node) {
            loop {
                let layer = &layers.layers[index];
                if clipped && let Some(clip) = layer.source_clip {
                    region.intersect(clip.rect, clip.axes);
                }
                if clipped && layer.translation.is_none() {
                    while let Some(ancestor) = clip_ancestor
                        .filter(|ancestor| self.topology.rank(*ancestor).is_some_and(|index| self.topology.is_within(index, layer.start)))
                    {
                        self.clip_region(&mut region, ancestor);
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
                self.clip_region(&mut region, ancestor);
            }
            region.intersect(self.layout.viewport_bounds(), [true; 2]);
        }
        region.bounds()
    }

    fn clip_region(&self, region: &mut PlanePolygon, ancestor: NodeId) {
        let Some(clip) = self.layout.world_client(ancestor) else { return };
        region.intersect(self.scroll.translated(ancestor, clip), self.layout.clip_axes(ancestor));
    }

    pub(crate) fn scrollbar_point(&self, tree: &Tree, node: NodeId, pos: Point) -> Option<Point> {
        let Some((layers, layer)) = self.layer_for(node) else {
            return hits_scroll_clips(&self.scroll, node, pos, true).then(|| self.scroll.source_point(node, pos));
        };
        let pos = layers.source_point(layer, pos, true)?;
        (layers.source_clips_contain(self.topology, tree, &self.scroll, layer, node, pos)
            && ProjectedLayers::source_child_clip_contains(tree, &self.scroll, node, pos))
        .then(|| self.scroll.source_point(node, pos))
    }

    pub(crate) fn hit(&self, tree: &Tree, text: &TextEngine, pos: Point) -> Option<NodeId> {
        let topology = self.topology;
        if topology.is_empty() {
            return None;
        }
        let mut spatial = self.flat.current.spatial.lock().expect("spatial index");
        spatial.materialize(topology, self.layout, self.flat.staged_topology.is_some());
        let projected = self.layers();
        let top = spatial.hit(topology, tree, &self.scroll, text, pos, projected);
        let top = projected.map_or(top, |layers| layers.hit(topology, tree, &self.scroll, text, pos, top));
        top.map(|index| topology.ranked(index).node)
    }
}
