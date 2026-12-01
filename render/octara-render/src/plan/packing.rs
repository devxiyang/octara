//! Packed texture regions and the shared CPU rectangle allocator.

use std::num::NonZeroU64;

pub(crate) fn glyph_atlas_edge(texture_limit: u32) -> u32 {
    1 << 1024_u32.min(texture_limit).ilog2()
}

/// Identity of the texture array bound for a batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ArrayId(pub NonZeroU64);

/// A sample's pixel rectangle, layer, and texture-array binding.
#[derive(Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Region {
    pub array: ArrayId,
    pub layer: u16,
    pub origin: [u32; 2],
    pub size: [u32; 2],
    pub max_lod: u8,
    pub opaque: bool,
    pub(crate) id: u64,
}

impl Region {
    pub fn new(array: ArrayId, layer: u16, origin: [u32; 2], size: [u32; 2], max_lod: u8, opaque: bool) -> Self {
        Self { array, layer, origin, size, max_lod, opaque, id: 0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Box2 {
    pub(crate) origin: [u32; 2],
    pub(crate) size: [u32; 2],
}

impl Box2 {
    fn end(self) -> [u32; 2] {
        std::array::from_fn(|i| self.origin[i] + self.size[i])
    }

    fn join(self, other: Self) -> Option<Self> {
        for cross in 0..2 {
            let axis = 1 - cross;
            if self.origin[cross] == other.origin[cross]
                && self.size[cross] == other.size[cross]
                && (self.end()[axis] == other.origin[axis] || other.end()[axis] == self.origin[axis])
            {
                let mut output = self;
                output.origin[axis] = self.origin[axis].min(other.origin[axis]);
                output.size[axis] += other.size[axis];
                return Some(output);
            }
        }
        None
    }
}

/// The top of occupied space in a layer, plus reclaimed space below it.
/// Each step starts at its x coordinate and spans to the next step or the layer edge.
pub(crate) struct Skyline {
    size: [u32; 2],
    steps: Vec<[u32; 2]>,
    holes: Vec<Box2>,
    allocated: usize,
}

impl Skyline {
    pub(crate) fn new(size: [u32; 2]) -> Self {
        Self { size, steps: vec![[0, 0]], holes: Vec::new(), allocated: 0 }
    }

    pub(crate) fn allocate(&mut self, size: [u32; 2], alignment: u32) -> Option<Box2> {
        let [width, height] = size;
        let [edge, bottom] = self.size;
        if size.contains(&0) || width > edge || height > bottom {
            return None;
        }

        let rect = if let Some(rect) = self.allocate_hole(size, alignment) {
            rect
        } else {
            let [x, y] = self
                .steps
                .iter()
                .enumerate()
                .filter_map(|(index, &[start, _])| {
                    let x = start.next_multiple_of(alignment);
                    if x >= self.steps.get(index + 1).map_or(edge, |step| step[0]) || x > edge - width {
                        return None;
                    }
                    let y = self.steps[index..]
                        .iter()
                        .take_while(|step| step[0] < x + width)
                        .map(|step| step[1])
                        .max()?
                        .next_multiple_of(alignment);
                    (y <= bottom - height).then_some([x, y])
                })
                .min_by_key(|&[x, y]| (y, x))?;
            let first = self.split(x);
            let last = self.split(x + width);
            // Keep gaps below each new skyline step available to future tiles.
            for index in first..last {
                let [left, top] = self.steps[index];
                let right = self.steps.get(index + 1).map_or(edge, |step| step[0]);
                self.add_hole([left, top], [right, y]);
            }
            self.steps.splice(first..last, [[x, y + height]]);
            self.steps.dedup_by(|next, previous| next[1] == previous[1]);
            Box2 { origin: [x, y], size }
        };
        self.allocated += 1;
        Some(rect)
    }

    fn split(&mut self, x: u32) -> usize {
        match self.steps.binary_search_by_key(&x, |step| step[0]) {
            Ok(index) => index,
            Err(index) => {
                if x < self.size[0] {
                    self.steps.insert(index, [x, self.steps[index - 1][1]]);
                }
                index
            }
        }
    }

    fn allocate_hole(&mut self, size: [u32; 2], alignment: u32) -> Option<Box2> {
        let (index, rect) = self
            .holes
            .iter()
            .enumerate()
            .filter_map(|(index, hole)| {
                let rect = Box2 { origin: hole.origin.map(|axis| axis.next_multiple_of(alignment)), size };
                let fits = (0..2).all(|i| rect.end()[i] <= hole.end()[i]);
                fits.then_some((index, rect))
            })
            .min_by_key(|(index, _)| self.holes[*index].size.into_iter().product::<u32>())?;
        let hole = self.holes.swap_remove(index);
        let [left, top] = hole.origin;
        let [right, bottom] = hole.end();
        let [x, y] = rect.origin;
        let [x1, y1] = rect.end();
        self.add_hole([left, top], [x, bottom]);
        self.add_hole([x, top], [right, y]);
        self.add_hole([x1, y], [right, y1]);
        self.add_hole([x, y1], [right, bottom]);
        Some(rect)
    }

    fn add_hole(&mut self, origin: [u32; 2], end: [u32; 2]) {
        if origin[0] < end[0] && origin[1] < end[1] {
            self.holes.push(Box2 { origin, size: std::array::from_fn(|axis| end[axis] - origin[axis]) });
        }
    }

    pub(crate) fn release(&mut self, mut rect: Box2) {
        self.allocated -= 1;
        if self.allocated == 0 {
            self.steps.clear();
            self.steps.push([0; 2]);
            self.holes.clear();
            return;
        }
        while let Some((index, joined)) = self.holes.iter().enumerate().find_map(|(i, &other)| rect.join(other).map(|joined| (i, joined))) {
            self.holes.swap_remove(index);
            rect = joined;
        }
        self.holes.push(rect);
    }
}

/// Packs oversized glyphs into independent horizontal shelves. The vertical
/// allocator reclaims the space for a shelf when its last glyph leaves.
pub(crate) struct ShelfAtlas {
    rows: Skyline,
    shelves: Vec<(u32, Skyline)>,
}

impl ShelfAtlas {
    pub(crate) fn new(size: [u32; 2]) -> Self {
        Self { rows: Skyline::new(size), shelves: Vec::new() }
    }

    pub(crate) fn allocate(&mut self, [width, height]: [u32; 2]) -> Option<Box2> {
        if width > self.rows.size[0] || width == 0 || height == 0 {
            return None;
        }
        for (y, shelf) in &mut self.shelves {
            let shelf_height = shelf.size[1];
            if height <= shelf_height
                && let Some(mut rect) = shelf.allocate([width, shelf_height], 1)
            {
                rect.origin[1] += *y;
                return Some(rect);
            }
        }

        let row = self.rows.allocate([self.rows.size[0], height], 1)?;
        let mut shelf = Skyline::new(row.size);
        let mut rect = shelf.allocate([width, height], 1).expect("a glyph fits its new shelf");
        rect.origin[1] = row.origin[1];
        self.shelves.push((row.origin[1], shelf));
        Some(rect)
    }

    pub(crate) fn release(&mut self, rect: Box2) {
        let index = self.shelves.iter().position(|(y, _)| *y == rect.origin[1]).expect("a live atlas shelf");
        let shelf = &mut self.shelves[index].1;
        shelf.release(Box2 { origin: [rect.origin[0], 0], ..rect });
        if shelf.allocated == 0 {
            let (y, shelf) = self.shelves.swap_remove(index);
            self.rows.release(Box2 { origin: [0, y], size: shelf.size });
        }
    }
}
