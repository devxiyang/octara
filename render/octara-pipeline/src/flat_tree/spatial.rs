//! Hit testing against lazily materialized geometry.

use super::FlatTreeMetrics;
use super::grid::{CellFootprint, Cells, Grid, hits_in_cell};
use super::projected::{PlaneClip, ProjectedLayers};
use super::topology::{FlatNode, LINK, OVERLAY_ROOT, PaintNode, Topology};
use crate::{layout::LayoutKernel, text::TextEngine};
use octara_kernel::Aabb;
use octara_model::geometry::{Point, Vec2};
use octara_model::identity::EntityMap;
use octara_model::paint::ScrollPlacements;
use octara_tree::{DirtyBitmap, NodeFlags, NodeId, Tree};
use smallvec::SmallVec;
use std::sync::Arc;

#[derive(Clone, Default)]
pub(super) struct SpatialIndex {
    // A cached index can lag the committed topology or reflect a staged hit.
    indexed_topology: Option<Arc<Topology>>,
    // Committed geometry changes that the cached index has yet to read.
    pub(super) pending_patch: DirtyBitmap,
    pub(super) staged_patch: DirtyBitmap,
    // Changes materialized against staged layout need to be read again after rollback.
    pub(super) staged_materialized: DirtyBitmap,
    bounds: Vec<Aabb>,
    footprints: Vec<CellFootprint>,
    root: Grid,
    scrolled: EntityMap<Grid>,
    pub(super) metrics: FlatTreeMetrics,
}

impl SpatialIndex {
    pub(super) fn matches(&self, topology: &Arc<Topology>) -> bool {
        self.indexed_topology.as_ref().is_some_and(|indexed| Arc::ptr_eq(indexed, topology))
    }

    pub(super) fn materialize(&mut self, topology: &Arc<Topology>, layout: &LayoutKernel, topology_is_staged: bool) {
        let matches = self.matches(topology);
        if matches && self.pending_patch.is_empty() && self.staged_patch.is_empty() {
            return;
        }
        if !topology_is_staged {
            self.staged_materialized.union_with(&self.staged_patch);
        }
        self.pending_patch.union_with(&self.staged_patch);
        self.staged_patch.clear();

        let mut pending = std::mem::take(&mut self.pending_patch);
        {
            let changes = pending.iter().filter_map(|node| topology.rank(node));
            let patch_limit = topology.len().div_ceil(4);
            if matches && changes.clone().take(patch_limit).count() < patch_limit {
                for index in changes {
                    self.update(layout, index, topology.paint_node(index));
                    self.metrics.nodes_patched += 1;
                }
            } else {
                self.rebuild(topology, layout);
            }
        }
        pending.clear();
        self.pending_patch = pending;
    }

    fn rebuild(&mut self, topology: &Arc<Topology>, layout: &LayoutKernel) {
        self.indexed_topology = Some(Arc::clone(topology));
        self.root = Grid::default();
        self.scrolled.clear();
        self.bounds.resize(topology.len(), Aabb::default());
        self.footprints.clear();
        self.footprints.resize(topology.len(), CellFootprint::default());
        for (index, entry) in topology.entries().enumerate() {
            self.update(layout, index as u32, entry);
        }
        self.metrics.grid_rebuilds += 1;
    }

    fn update(&mut self, layout: &LayoutKernel, index: u32, entry: PaintNode) {
        let slot = index as usize;
        let bounds = layout.paint_bounds(entry.node).unwrap_or_default();
        let aabb = Aabb::new(bounds.x, bounds.y, bounds.right(), bounds.bottom());
        let bounds_changed = std::mem::replace(&mut self.bounds[slot], aabb) != aabb;
        let empty = CellFootprint::default();
        let mut after = empty;
        if entry.flags & OVERLAY_ROOT == 0 {
            after.cells = Cells::for_bounds(bounds);
            after.scrollport = layout.scroll_range(entry.node).is_some();
            if after.cells != Cells::Empty || after.scrollport {
                after.parent = layout.scroll_ancestor(entry.node);
            }
        }
        let before = std::mem::replace(&mut self.footprints[slot], after);
        if before.parent == after.parent {
            self.patch_grid(index, before.parent, before, after, bounds_changed);
        } else {
            self.patch_grid(index, before.parent, before, empty, bounds_changed);
            self.patch_grid(index, after.parent, empty, after, bounds_changed);
        }
    }

    fn patch_grid(&mut self, index: u32, parent: Option<NodeId>, before: CellFootprint, after: CellFootprint, bounds_changed: bool) {
        if before.cells == after.cells
            && before.scrollport == after.scrollport
            && !(bounds_changed && matches!(after.cells, Cells::Span { .. }))
        {
            return;
        }
        if let Some(parent) = parent {
            let grid = self.scrolled.entry(parent).expect("scrollport key").or_default();
            grid.patch(index, before, after, bounds_changed, &self.footprints);
            if grid.is_empty() {
                self.scrolled.remove(parent);
            }
        } else {
            self.root.patch(index, before, after, bounds_changed, &self.footprints);
        }
    }

    pub(super) fn hit(
        &self,
        topology: &Topology,
        tree: &Tree,
        geometry: &ScrollGeometry<'_>,
        text: &TextEngine,
        pos: Point,
        projected: Option<&ProjectedLayers>,
    ) -> Option<u32> {
        let mut pending = SmallVec::<[(&Grid, Point); 4]>::new();
        pending.push((&self.root, pos));
        let overlay = topology.rank(tree.overlay_root());
        let mut top = None;
        while let Some((grid, local)) = pending.pop() {
            for entries in grid.at(local, &self.bounds) {
                if let Some(index) = hits_in_cell(entries, &self.bounds, local, top).find(|&index| {
                    projected.is_none_or(|layers| layers.containing(index).is_none())
                        && exact_hit(
                            tree,
                            geometry,
                            text,
                            topology.node(index),
                            pos,
                            overlay.is_some_and(|root| topology.is_within(index, root)),
                        )
                }) {
                    top = Some(index);
                }
            }
            for &index in &grid.scrollports {
                let entry = topology.node(index);
                // The Euler interval covers every descendant in this scroll bucket.
                if top.is_some_and(|top| top >= entry.subtree_end) || !hits_scroll_clips(geometry, entry.node, pos, true) {
                    continue;
                }
                if let Some(children) = self.scrolled.get(entry.node) {
                    let shift = geometry.shift(entry.node);
                    let offset = geometry.offset(entry.node);
                    let y = geometry.layout.scroll_aligned_y(shift.y - offset.y);
                    pending.push((children, Point::new(pos.x - shift.x + offset.x, pos.y - y)));
                }
            }
        }
        top
    }
}

pub(super) struct ScrollGeometry<'a> {
    pub(super) layout: &'a LayoutKernel,
    pub(super) sampled: Option<&'a ScrollPlacements>,
}

impl ScrollGeometry<'_> {
    pub(super) fn offset(&self, node: NodeId) -> Vec2 {
        self.sampled
            .and_then(|scrolls| scrolls.get(node))
            .map_or_else(|| self.layout.visual_scroll_offset(node), |placement| Vec2::new(-placement.offset.x, -placement.offset.y))
    }

    pub(super) fn shift(&self, node: NodeId) -> Vec2 {
        if self.sampled.is_none() {
            return self.layout.scroll_translation(node);
        }
        std::iter::successors(self.layout.scroll_ancestor(node), |&node| self.layout.scroll_ancestor(node)).fold(
            Vec2::default(),
            |shift, parent| {
                let offset = self.offset(parent);
                Vec2::new(shift.x - offset.x, shift.y - offset.y)
            },
        )
    }

    pub(super) fn displacement(&self, node: NodeId) -> Vec2 {
        let sampled = self.shift(node);
        let layout = self.layout.scroll_translation(node);
        Vec2::new(sampled.x - layout.x, self.layout.scroll_aligned_y(sampled.y) - layout.y)
    }

    pub(super) fn source_point(&self, node: NodeId, pos: Point) -> Point {
        let offset = self.displacement(node);
        Point::new(pos.x - offset.x, pos.y - offset.y)
    }
}

fn exact_hit(tree: &Tree, geometry: &ScrollGeometry<'_>, text: &TextEngine, entry: FlatNode, pos: Point, overlay: bool) -> bool {
    let layout = geometry.layout;
    let node = entry.node;
    let Some(core) = tree.node(node) else { return false };
    if core.flags.contains(NodeFlags::POINTER_EVENTS_NONE)
        || !hits_scroll_clips(geometry, node, pos, false)
        || !tree.is_shown(node)
        || tree.is_inert(node)
    {
        return false;
    }
    let rounded_clip = |node| {
        layout.rounded_child_clip(node).is_none_or(|clip| clip.contains_rounded(geometry.source_point(node, pos), radii(tree, node)))
    };
    contains_node(tree, layout, text, entry, geometry.source_point(node, pos))
        && std::iter::successors(layout.nearest_rounded_clip(node), |&node| layout.nearest_rounded_clip(node)).all(rounded_clip)
        // Overlay layout starts a new clip chain. Hit testing also respects the two physical roots.
        && (!overlay
            || [tree.overlay_root(), tree.root()]
                .into_iter()
                .all(|node| hits_scroll_clips(geometry, node, pos, true) && rounded_clip(node)))
}

pub(super) fn hits_scroll_clips(geometry: &ScrollGeometry<'_>, node: NodeId, pos: Point, include_port: bool) -> bool {
    let layout = geometry.layout;
    let parent = if include_port && layout.clip_axes(node) != [false; 2] { Some(node) } else { layout.clip_ancestor(node) };
    layout.viewport_bounds().contains(pos)
        && std::iter::successors(parent, |&node| layout.clip_ancestor(node)).all(|node| {
            layout.world_client(node).is_some_and(|rect| {
                let clip = PlaneClip { rect, axes: layout.clip_axes(node), radius: [0.0; 4] };
                clip.contains(geometry.source_point(node, pos))
            })
        })
}

pub(super) fn radii(tree: &Tree, node: NodeId) -> [f32; 4] {
    tree.visual(node).radius
}

pub(super) fn contains_node(tree: &Tree, layout: &LayoutKernel, text: &TextEngine, entry: FlatNode, pos: Point) -> bool {
    if entry.flags & LINK != 0 {
        text.link_contains(entry.node, layout, pos)
    } else {
        layout.bounds(entry.node).is_some_and(|rect| rect.contains_rounded(pos, radii(tree, entry.node)))
    }
}
