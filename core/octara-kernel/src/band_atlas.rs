//! Texture tile allocation for one glyph atlas layer.

use alloc::{boxed::Box, vec};
use core::num::NonZeroU64;

const TILE: u32 = 16;
const HEIGHTS: [u32; 6] = [16, 32, 48, 64, 96, 128];
const MAX_EVICTIONS: usize = 16;

#[derive(Clone, Copy, Default)]
#[repr(C)]
struct Cell {
    id: Option<NonZeroU64>,
    tiles: u64,
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
struct Band {
    used: u64,
    starts: u64,
    recent: u64,
    pinned: u64,
    frame: u64,
    hand: u32,
    class: u32,
}

/// A placement that may have replaced up to sixteen cold glyphs in one band.
#[repr(C)]
pub struct BandEviction {
    pub origin: [u32; 2],
    victims: [Option<NonZeroU64>; MAX_EVICTIONS],
}

impl BandEviction {
    pub fn victims(&self) -> impl Iterator<Item = NonZeroU64> + '_ {
        self.victims.iter().copied().map_while(core::convert::identity)
    }
}

const _: () = {
    assert!(size_of::<Cell>() == 16 && align_of::<Cell>() == 8);
    assert!(size_of::<Band>() == 48 && align_of::<Band>() == 8);
    assert!(size_of::<BandEviction>() == 136 && align_of::<BandEviction>() == 8);
};

/// Packs glyphs up to 128 pixels tall into horizontal bands in a power-of-two
/// texture layer. Origins align to 16-pixel GPU tiles when the layer is at
/// least one tile wide. Tall glyphs belong in a separate shelf.
pub struct BandAtlas {
    edge: u32,
    tile_shift: u32,
    columns: u32,
    available_rows: u64,
    class_rows: [u64; HEIGHTS.len()],
    open_rows: [u64; HEIGHTS.len()],
    bands: Box<[Band]>,
    cells: Box<[Cell]>,
}

impl BandAtlas {
    /// Creates a square layer with a power-of-two edge from 1 to 1024 pixels.
    pub fn new(edge: u32) -> Self {
        assert!(edge.is_power_of_two() && edge <= TILE * u64::BITS);
        let tile = edge.min(TILE);
        let columns = edge / tile;
        Self {
            edge,
            tile_shift: tile.ilog2(),
            columns,
            available_rows: low_bits(columns),
            class_rows: [0; HEIGHTS.len()],
            open_rows: [0; HEIGHTS.len()],
            bands: vec![Band::default(); columns as usize].into_boxed_slice(),
            cells: vec![Cell::default(); (columns * columns) as usize].into_boxed_slice(),
        }
    }

    fn class_and_width(&self, [w, h]: [u32; 2]) -> Option<(usize, u32)> {
        if w == 0 || h == 0 || w > self.edge || h > self.edge.min(128) {
            return None;
        }
        let class = if h <= 64 { (h - 1) / 16 } else { 4 + (h - 65) / 32 };
        let tile_mask = (1 << self.tile_shift) - 1;
        Some((class as usize, (w + tile_mask) >> self.tile_shift))
    }

    fn height_in_tiles(&self, class: usize) -> u32 {
        HEIGHTS[class].min(self.edge) >> self.tile_shift
    }

    /// Places a glyph without eviction. The ID must uniquely identify the
    /// live placement in this layer. Use one monotonically increasing frame
    /// number across all operations in each frame.
    pub fn allocate(&mut self, size: [u32; 2], id: NonZeroU64, frame: u64) -> Option<[u32; 2]> {
        let (class, width) = self.class_and_width(size)?;
        let column_mask = low_bits(self.columns);
        for row in ones(self.open_rows[class]) {
            if let Some(column) = find_run(column_mask & !self.bands[row as usize].used, width) {
                return Some(self.place(row, column, width, id, frame));
            }
        }

        let height = self.height_in_tiles(class);
        let row = find_run(self.available_rows, height)?;
        self.available_rows &= !(low_bits(height) << row);
        self.class_rows[class] |= 1 << row;
        self.bands[row as usize].class = class as u32;
        Some(self.place(row, 0, width, id, frame))
    }

    fn place(&mut self, row: u32, column: u32, width: u32, id: NonZeroU64, frame: u64) -> [u32; 2] {
        let tiles = low_bits(width) << column;
        let band = &mut self.bands[row as usize];
        band.for_frame(frame);
        band.used |= tiles;
        band.starts |= 1 << column;
        band.pinned |= tiles;
        band.recent |= tiles;
        let open = &mut self.open_rows[band.class as usize];
        if band.used == low_bits(self.columns) {
            *open &= !(1 << row);
        } else {
            *open |= 1 << row;
        }
        self.cells[(row * self.columns + column) as usize] = Cell { id: Some(id), tiles };
        [column << self.tile_shift, row << self.tile_shift]
    }

    /// Pins a resident placement against eviction for this frame and gives
    /// it a second chance when its band's clock next considers it.
    pub fn pin(&mut self, origin: [u32; 2], id: NonZeroU64, frame: u64) -> bool {
        let Some((row, column)) = self.address(origin, id) else { return false };
        let tiles = self.cells[(row * self.columns + column) as usize].tiles;
        let band = &mut self.bands[row as usize];
        band.for_frame(frame);
        band.pinned |= tiles;
        band.recent |= tiles;
        true
    }

    /// Releases a placement if the ID still occupies that location.
    pub fn release(&mut self, origin: [u32; 2], id: NonZeroU64) -> bool {
        let Some((row, column)) = self.address(origin, id) else { return false };
        let band = &mut self.bands[row as usize];
        band.take(column, &mut self.cells[(row * self.columns + column) as usize]);
        let class = band.class as usize;
        if band.used == 0 {
            *band = Band::default();
            self.class_rows[class] &= !(1 << row);
            self.open_rows[class] &= !(1 << row);
            self.available_rows |= low_bits(self.height_in_tiles(class)) << row;
        } else {
            self.open_rows[class] |= 1 << row;
        }
        true
    }

    fn address(&self, [x, y]: [u32; 2], id: NonZeroU64) -> Option<(u32, u32)> {
        let tile_mask = (1 << self.tile_shift) - 1;
        if x >= self.edge || y >= self.edge || (x | y) & tile_mask != 0 {
            return None;
        }
        let (row, column) = (y >> self.tile_shift, x >> self.tile_shift);
        (self.cells[(row * self.columns + column) as usize].id == Some(id)).then_some((row, column))
    }

    /// Reclaims enough adjacent tiles in one matching band for a glyph.
    /// Pinned glyphs are skipped. Returns the IDs the caller must invalidate.
    pub fn allocate_evicting(&mut self, size: [u32; 2], id: NonZeroU64, frame: u64) -> Option<BandEviction> {
        let (class, width) = self.class_and_width(size)?;
        let columns = self.columns;
        let column_mask = low_bits(columns);
        for row in ones(self.class_rows[class]) {
            let band = &mut self.bands[row as usize];
            band.for_frame(frame);
            let cells = &mut self.cells[(row * columns) as usize..((row + 1) * columns) as usize];
            let Some((column, victims)) = band.reclaim(cells, column_mask, width) else { continue };
            band.hand = (column + width) & (columns - 1);
            let origin = self.place(row, column, width, id, frame);
            return Some(BandEviction { origin, victims });
        }
        None
    }
}

impl Band {
    fn for_frame(&mut self, frame: u64) {
        if self.frame != frame {
            self.frame = frame;
            self.pinned = 0;
        }
    }

    fn take(&mut self, column: u32, cell: &mut Cell) -> Option<NonZeroU64> {
        let cell = core::mem::take(cell);
        self.used &= !cell.tiles;
        self.starts &= !(1 << column);
        self.pinned &= !cell.tiles;
        self.recent &= !cell.tiles;
        cell.id
    }

    fn reclaim(&mut self, cells: &mut [Cell], columns: u64, width: u32) -> Option<(u32, [Option<NonZeroU64>; MAX_EVICTIONS])> {
        for protected in [self.pinned | self.recent, self.pinned] {
            let available = columns & !protected;
            let after_hand = available & !low_bits(self.hand);
            let column = find_run(after_hand, width).or_else(|| find_run(available, width));
            if let Some(column) = column {
                let end = column + width;
                let overlap = low_bits(width) << column;
                // A glyph straddling the left edge can start before the request.
                let before = self.starts & low_bits(column);
                let victim_bits = self.starts & low_bits(end) & !low_bits(column);
                let leading = before.checked_ilog2().filter(|&start| cells[start as usize].tiles & overlap != 0);
                let victim_bits = victim_bits | leading.map_or(0, |start| 1 << start);
                if victim_bits.count_ones() as usize <= MAX_EVICTIONS {
                    let mut victims = [None; MAX_EVICTIONS];
                    for (index, start) in ones(victim_bits).enumerate() {
                        victims[index] = self.take(start, &mut cells[start as usize]);
                    }
                    return Some((column, victims));
                }
            }
            self.recent &= self.pinned;
        }
        None
    }
}

fn low_bits(count: u32) -> u64 {
    u64::MAX.checked_shr(u64::BITS - count).unwrap_or(0)
}

fn ones(mut word: u64) -> impl Iterator<Item = u32> {
    core::iter::from_fn(move || {
        let bit = word.trailing_zeros();
        word &= word.wrapping_sub(1);
        (bit < u64::BITS).then_some(bit)
    })
}

fn find_run(mut free: u64, length: u32) -> Option<u32> {
    let mut offset = 0;
    while free != 0 {
        let gap = free.trailing_zeros();
        free >>= gap;
        let run = free.trailing_ones();
        if run >= length {
            return Some(offset + gap);
        }
        // A short run is followed by a zero. The next iteration skips it.
        free >>= run;
        offset += gap + run;
    }
    None
}

#[cfg(test)]
mod tests;
