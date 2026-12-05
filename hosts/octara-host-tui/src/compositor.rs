//! Cell scissoring, opacity, and retained pointer coverage.

use crate::cell::Grid;
use crate::raster::{Area, Mapping};
use octara_core::model::geometry::Point;
use octara_core::tree::NodeId;

#[derive(Clone, Copy)]
pub(crate) struct ScissorStack(Area);

impl ScissorStack {
    pub(crate) fn new(area: Area) -> Self {
        Self(area)
    }

    pub(crate) fn push(self, area: Area) -> Self {
        Self(self.0.intersect(area))
    }

    pub(crate) fn current(self) -> Area {
        self.0
    }
}

#[derive(Clone, Copy)]
pub(crate) struct OpacityStack(f32);

impl OpacityStack {
    pub(crate) const OPAQUE: Self = Self(1.0);

    pub(crate) fn push(self, opacity: f32) -> Self {
        Self(self.0 * opacity)
    }

    pub(crate) fn current(self) -> f32 {
        self.0
    }
}

#[derive(Default)]
pub(crate) struct HitGrid {
    nodes: Vec<Option<NodeId>>,
    columns: usize,
    rows: usize,
}

impl HitGrid {
    pub(crate) fn begin(&mut self, grid: &Grid) {
        self.columns = grid.cols;
        self.rows = grid.rows;
        self.nodes.resize(grid.cols * grid.rows, None);
        for (y, row) in self.nodes.chunks_exact_mut(grid.cols).enumerate() {
            if grid.touched(y) {
                row.fill(None);
            }
        }
    }

    pub(crate) fn cover(&mut self, grid: &Grid, area: Area, node: NodeId) {
        if !area.nonempty() {
            return;
        }
        for y in area.y as usize..area.bottom as usize {
            if grid.touched(y) {
                let offset = y * self.columns;
                self.nodes[offset + area.x as usize..offset + area.right as usize].fill(Some(node));
            }
        }
    }

    pub(crate) fn hit(&self, pos: Point, mapping: Mapping) -> Option<NodeId> {
        let x = (pos.x / mapping.scale.x()).floor() as usize;
        let y = ((pos.y / mapping.scale.y()).floor() as usize).checked_sub(mapping.top)?;
        if x >= self.columns || y >= self.rows || pos.x < 0.0 || pos.y < 0.0 {
            return None;
        }
        self.nodes[y * self.columns + x]
    }
}

#[cfg(all(unix, feature = "inspect"))]
impl HitGrid {
    pub(crate) fn inspect_runs(&self, limit: usize, visible: impl Fn(NodeId) -> bool) -> Vec<(usize, usize, usize, String)> {
        if self.columns == 0 {
            return Vec::new();
        }
        let visible = &visible;
        self.nodes
            .chunks(self.columns)
            .enumerate()
            .flat_map(move |(row, cells)| {
                let mut column = 0;
                cells.chunk_by(|a, b| a == b).filter_map(move |run| {
                    let start = column;
                    column += run.len();
                    run[0].filter(|&id| visible(id)).map(|id| (row, start, run.len(), format!("{id:?}")))
                })
            })
            .take(limit)
            .collect()
    }
}
