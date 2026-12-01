//! Morton-keyed spatial buckets and exact point filters.

use octara_kernel::{Aabb, Aabb4, TileMask64, morton_key};
use octara_model::geometry::{Point, Rect};
use octara_tree::NodeId;
use smallvec::SmallVec;
use std::cell::Cell as CacheCell;

const CELL_SIZE: f32 = 128.0;
const MAX_CELLS: i64 = 16;
const SMALL_GRID_THRESHOLD: usize = 32;

pub(super) type Cell = (i32, i32);

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Cells {
    #[default]
    Empty,
    Span {
        min: Cell,
        max: Cell,
    },
    Large,
}

impl Cells {
    pub(super) fn for_bounds(rect: Rect) -> Self {
        if rect.is_empty() {
            return Self::Empty;
        }
        let min @ (x, y) = cell(Point::new(rect.x, rect.y));
        let max @ (right, bottom) = cell(Point::new(rect.right(), rect.bottom()));
        let columns = i64::from(right) - i64::from(x) + 1;
        let rows = i64::from(bottom) - i64::from(y) + 1;
        if columns <= 0 || rows <= 0 {
            Self::Empty
        } else if columns.saturating_mul(rows) > MAX_CELLS {
            Self::Large
        } else {
            Self::Span { min, max }
        }
    }
}

fn cell(point: Point) -> Cell {
    ((point.x / CELL_SIZE).floor() as i32, (point.y / CELL_SIZE).floor() as i32)
}

fn span_cells((x, y): Cell, (right, bottom): Cell) -> impl Iterator<Item = Cell> {
    (y..=bottom).flat_map(move |row| (x..=right).map(move |column| (column, row)))
}

fn cell_viewport((x, y): Cell) -> Aabb {
    let edge = |coordinate: f64| (coordinate * f64::from(CELL_SIZE)) as f32;
    let (x, y) = (f64::from(x), f64::from(y));
    Aabb::new(edge(x), edge(y), edge(x + 1.0), edge(y + 1.0))
}

fn sorted_slot(indices: &[u32], index: u32) -> usize {
    if indices.last().is_none_or(|&last| last < index) { indices.len() } else { indices.partition_point(|&entry| entry < index) }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct CellFootprint {
    pub(super) parent: Option<NodeId>,
    pub(super) cells: Cells,
    pub(super) scrollport: bool,
}

#[derive(Clone, Default)]
struct MortonCell {
    key: u64,
    // Paint order permits an early exit at the first exact hit.
    indices: SmallVec<[u32; 4]>,
    occupied: CacheCell<Option<TileMask64>>,
}

impl MortonCell {
    #[inline]
    fn at(&self, position: Point, cell_position: Cell, bounds: &[Aabb]) -> &[u32] {
        if self.indices.len() < 4 {
            return &self.indices;
        }
        let viewport = cell_viewport(cell_position);
        let occupied = self.occupied.get().unwrap_or_else(|| {
            let occupied = self
                .indices
                .iter()
                .fold(TileMask64::EMPTY, |occupied, &index| occupied.union(TileMask64::for_bounds(viewport, bounds[index as usize])));
            self.occupied.set(Some(occupied));
            occupied
        });
        if occupied.bits() == u64::MAX {
            return &self.indices;
        }
        let point = TileMask64::for_point(viewport, [position.x, position.y]);
        // At saturating cell coordinates, the point may be outside the representable cell.
        if point == TileMask64::EMPTY || occupied.overlaps(point) { &self.indices } else { &[] }
    }
}

#[derive(Clone, Default)]
struct MortonCells {
    slots: Vec<MortonCell>,
    len: usize,
}

impl MortonCells {
    fn home(&self, key: u64) -> usize {
        // Fibonacci mixing spreads both clustered coordinates and long, narrow rows of cells.
        let mixed = (key ^ (key >> 32)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        (mixed >> (u64::BITS - self.slots.len().ilog2())) as usize
    }

    fn locate(&self, key: u64) -> usize {
        let mask = self.slots.len() - 1;
        let mut slot = self.home(key);
        while !self.slots[slot].indices.is_empty() && self.slots[slot].key != key {
            slot = (slot + 1) & mask;
        }
        slot
    }

    fn grow(&mut self) {
        let capacity = self.slots.len().checked_mul(2).expect("spatial cell table capacity").max(16);
        let previous = std::mem::replace(&mut self.slots, vec![MortonCell::default(); capacity]);
        for entry in previous.into_iter().filter(|entry| !entry.indices.is_empty()) {
            let slot = self.locate(entry.key);
            self.slots[slot] = entry;
        }
    }

    #[inline]
    fn get(&self, (x, y): Cell) -> Option<&MortonCell> {
        if self.slots.is_empty() {
            return None;
        }
        let entry = &self.slots[self.locate(morton_key(x, y))];
        (!entry.indices.is_empty()).then_some(entry)
    }

    fn insert(&mut self, (x, y): Cell, index: u32) {
        if self.slots.is_empty() {
            self.grow();
        }
        let key = morton_key(x, y);
        let mut slot = self.locate(key);
        if self.slots[slot].indices.is_empty() {
            if self.len == self.slots.len() / 4 * 3 {
                self.grow();
                slot = self.locate(key);
            }
            self.len += 1;
        }
        let entry = &mut self.slots[slot];
        entry.key = key;
        entry.indices.insert(sorted_slot(&entry.indices, index), index);
        entry.occupied.set(None);
    }

    fn remove(&mut self, (x, y): Cell, index: u32) {
        let mut hole = self.locate(morton_key(x, y));
        let entry = &mut self.slots[hole];
        entry.indices.remove(entry.indices.binary_search(&index).expect("indexed spatial entry"));
        entry.occupied.set(None);
        if !entry.indices.is_empty() {
            return;
        }
        self.len -= 1;
        // Shift only entries whose probe sequence crossed the hole. This also handles wraparound.
        let mask = self.slots.len() - 1;
        let mut slot = (hole + 1) & mask;
        while !self.slots[slot].indices.is_empty() {
            let home = self.home(self.slots[slot].key);
            if (hole.wrapping_sub(home) & mask) < (slot.wrapping_sub(home) & mask) {
                self.slots.swap(slot, hole);
                hole = slot;
            }
            slot = (slot + 1) & mask;
        }
    }
}

#[derive(Clone, Default)]
struct MortonGrid {
    cells: MortonCells,
    large: Vec<u32>,
    len: usize,
}

impl MortonGrid {
    fn insert(&mut self, index: u32, footprint: Cells) {
        match footprint {
            Cells::Empty => return,
            Cells::Span { min, max } => {
                for cell in span_cells(min, max) {
                    self.cells.insert(cell, index);
                }
            }
            Cells::Large => self.large.insert(sorted_slot(&self.large, index), index),
        }
        self.len += 1;
    }

    fn remove(&mut self, index: u32, footprint: Cells) {
        match footprint {
            Cells::Empty => return,
            Cells::Span { min, max } => {
                for cell in span_cells(min, max) {
                    self.cells.remove(cell, index);
                }
            }
            Cells::Large => {
                self.large.remove(self.large.binary_search(&index).expect("indexed spatial entry"));
            }
        }
        self.len -= 1;
    }

    fn take_indices(&mut self, footprints: &[CellFootprint]) -> Vec<u32> {
        let mut indices = std::mem::take(&mut self.large);
        for cell in &self.cells.slots {
            // A span contributes one entry, at the first cell in its footprint.
            indices.extend(cell.indices.iter().copied().filter(
                |&index| matches!(footprints[index as usize].cells, Cells::Span { min: (x, y), .. } if morton_key(x, y) == cell.key),
            ));
        }
        indices.sort_unstable();
        indices
    }
}

#[derive(Clone)]
enum Bucket {
    Linear(Vec<u32>),
    Morton(MortonGrid),
}

impl Default for Bucket {
    fn default() -> Self {
        Self::Linear(Vec::new())
    }
}

#[derive(Clone, Default)]
pub(super) struct Grid {
    candidates: Bucket,
    pub(super) scrollports: Vec<u32>,
}

impl Grid {
    pub(super) fn patch(
        &mut self,
        index: u32,
        before: CellFootprint,
        after: CellFootprint,
        bounds_changed: bool,
        footprints: &[CellFootprint],
    ) {
        // The child clip can extend beyond the box on its non-clipping axis.
        match (before.scrollport, after.scrollport) {
            (false, true) => self.scrollports.push(index),
            (true, false) => {
                let slot = self.scrollports.iter().position(|&port| port == index).expect("indexed scrollport");
                self.scrollports.swap_remove(slot);
            }
            _ => {}
        }
        if before.cells == after.cells {
            if bounds_changed
                && let Bucket::Morton(grid) = &self.candidates
                && let Cells::Span { min, max } = after.cells
            {
                for cell in span_cells(min, max) {
                    grid.cells.get(cell).expect("indexed spatial cell").occupied.set(None);
                }
            }
            return;
        }
        match &mut self.candidates {
            Bucket::Linear(entries) => {
                match (before.cells, after.cells) {
                    (Cells::Empty, _) => entries.insert(sorted_slot(entries, index), index),
                    (_, Cells::Empty) => {
                        entries.remove(entries.binary_search(&index).expect("indexed spatial entry"));
                    }
                    _ => {}
                }
                if entries.len() > SMALL_GRID_THRESHOLD {
                    let mut grid = MortonGrid::default();
                    for &entry in entries.iter() {
                        grid.insert(entry, footprints[entry as usize].cells);
                    }
                    self.candidates = Bucket::Morton(grid);
                }
            }
            Bucket::Morton(grid) => {
                grid.remove(index, before.cells);
                grid.insert(index, after.cells);
                if grid.len <= SMALL_GRID_THRESHOLD {
                    self.candidates = Bucket::Linear(grid.take_indices(footprints));
                }
            }
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.scrollports.is_empty() && matches!(&self.candidates, Bucket::Linear(entries) if entries.is_empty())
    }

    #[inline]
    pub(super) fn at(&self, pos: Point, bounds: &[Aabb]) -> [&[u32]; 2] {
        match &self.candidates {
            Bucket::Linear(entries) => [entries, &[]],
            Bucket::Morton(grid) => {
                let position = cell(pos);
                let local = grid.cells.get(position).map_or(&[][..], |entry| entry.at(pos, position, bounds));
                [local, &grid.large]
            }
        }
    }
}

#[inline]
pub(super) fn hits_in_cell<'a>(entries: &'a [u32], bounds: &'a [Aabb], point: Point, top: Option<u32>) -> impl Iterator<Item = u32> + 'a {
    let point = [point.x, point.y];
    let (remainder, groups) = entries.as_rchunks::<4>();
    let above_top = move |index| top.is_none_or(|top| top < index);
    groups
        .iter()
        .rev()
        .take_while(move |group| above_top(group[3]))
        .flat_map(move |&group| {
            let hits = Aabb4::from_lanes(group.map(|index| bounds[index as usize])).contains_point(point);
            (0..4).rev().filter(move |&lane| hits & (1 << lane) != 0).map(move |lane| group[lane])
        })
        .chain(remainder.iter().rev().copied().filter(move |&index| bounds[index as usize].contains(point)))
        .take_while(move |&index| above_top(index))
}

#[cfg(test)]
mod tests;
