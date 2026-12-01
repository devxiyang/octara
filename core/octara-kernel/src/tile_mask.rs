//! Coarse viewport masks and four-lane exact AABB tests.

/// A half-open axis-aligned box specified by its edges.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct Aabb {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Aabb {
    pub const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self { left, top, right, bottom }
    }

    #[inline]
    pub fn is_empty(self) -> bool {
        !(self.left < self.right && self.top < self.bottom)
    }

    #[inline]
    pub fn contains(self, [x, y]: [f32; 2]) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    #[inline]
    pub fn intersects(self, other: Self) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && self.left < other.right
            && self.right > other.left
            && self.top < other.bottom
            && self.bottom > other.top
    }
}

/// An 8 × 8 grid in row-major order, with the top-left tile in the least significant bit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(transparent)]
pub struct TileMask64(u64);

impl TileMask64 {
    pub const EMPTY: Self = Self(0);

    #[inline]
    pub const fn bits(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn overlaps(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Marks the viewport tile containing the point, if the point is inside the viewport.
    #[inline]
    pub fn for_point(viewport: Aabb, point: [f32; 2]) -> Self {
        if !viewport.contains(point) {
            return Self::EMPTY;
        }
        let [x, y] = point;
        Self(1 << (8 * tile(y, viewport.top, viewport.bottom) + tile(x, viewport.left, viewport.right)))
    }

    /// Conservatively marks the tiles containing the box's representable points.
    pub fn for_bounds(viewport: Aabb, bounds: Aabb) -> Self {
        if !viewport.intersects(bounds) {
            return Self::EMPTY;
        }
        let x0 = tile(bounds.left.max(viewport.left), viewport.left, viewport.right);
        let y0 = tile(bounds.top.max(viewport.top), viewport.top, viewport.bottom);
        let x1 = tile(bounds.right.min(viewport.right).next_down(), viewport.left, viewport.right);
        let y1 = tile(bounds.bottom.min(viewport.bottom).next_down(), viewport.top, viewport.bottom);
        let columns = (((1u64 << (x1 - x0 + 1)) - 1) << x0) * 0x0101_0101_0101_0101;
        let rows = (u64::MAX << (8 * y0)) & (u64::MAX >> (8 * (7 - y1)));
        Self(columns & rows)
    }
}

#[inline]
fn tile(coordinate: f32, start: f32, end: f32) -> u32 {
    let (coordinate, start, end) = (f64::from(coordinate), f64::from(start), f64::from(end));
    // Compare with the edges directly to preserve the side of a boundary near zero.
    let edge = |tile| {
        let fraction = f64::from(tile) * 0.125;
        start * (1.0 - fraction) + end * fraction
    };
    let mut index = 4 * u32::from(coordinate >= edge(4));
    index += 2 * u32::from(coordinate >= edge(index + 2));
    index + u32::from(coordinate >= edge(index + 1))
}

/// Four bounding boxes in structure-of-arrays layout for one SIMD comparison.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C, align(16))]
pub struct Aabb4 {
    left: [f32; 4],
    top: [f32; 4],
    right: [f32; 4],
    bottom: [f32; 4],
}

impl Aabb4 {
    #[inline]
    pub fn from_lanes(lanes: [Aabb; 4]) -> Self {
        Self {
            left: lanes.map(|aabb| aabb.left),
            top: lanes.map(|aabb| aabb.top),
            right: lanes.map(|aabb| aabb.right),
            bottom: lanes.map(|aabb| aabb.bottom),
        }
    }

    /// Returns one bit per lane containing the point.
    #[inline]
    pub fn contains_point(&self, [x, y]: [f32; 2]) -> u8 {
        self.compare::<true>(Aabb::new(x, y, x, y))
    }

    /// Returns one bit per lane overlapping the nonempty query.
    #[inline]
    pub fn intersection_mask(&self, query: Aabb) -> u8 {
        if query.is_empty() { 0 } else { self.compare::<false>(query) }
    }

    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    #[inline]
    fn compare<const POINT: bool>(&self, query: Aabb) -> u8 {
        use core::arch::aarch64::*;

        // SAFETY: NEON is enabled, and every load reads a complete four-element array.
        unsafe {
            let left = vld1q_f32(self.left.as_ptr());
            let top = vld1q_f32(self.top.as_ptr());
            let right = vld1q_f32(self.right.as_ptr());
            let bottom = vld1q_f32(self.bottom.as_ptr());
            let x = vandq_u32(
                if POINT { vcleq_f32(left, vdupq_n_f32(query.right)) } else { vcltq_f32(left, vdupq_n_f32(query.right)) },
                vcltq_f32(vdupq_n_f32(query.left), right),
            );
            let y = vandq_u32(
                if POINT { vcleq_f32(top, vdupq_n_f32(query.bottom)) } else { vcltq_f32(top, vdupq_n_f32(query.bottom)) },
                vcltq_f32(vdupq_n_f32(query.top), bottom),
            );
            let mut mask = vandq_u32(x, y);
            if !POINT {
                mask = vandq_u32(mask, vandq_u32(vcltq_f32(left, right), vcltq_f32(top, bottom)));
            }
            let bits = vld1q_u32([1, 2, 4, 8].as_ptr());
            vaddvq_u32(vandq_u32(mask, bits)) as u8
        }
    }

    #[cfg(all(target_arch = "x86_64", target_feature = "sse"))]
    #[inline]
    fn compare<const POINT: bool>(&self, query: Aabb) -> u8 {
        use core::arch::x86_64::*;

        // SAFETY: SSE is enabled, and every load reads a complete four-element array.
        unsafe {
            let left = _mm_loadu_ps(self.left.as_ptr());
            let top = _mm_loadu_ps(self.top.as_ptr());
            let right = _mm_loadu_ps(self.right.as_ptr());
            let bottom = _mm_loadu_ps(self.bottom.as_ptr());
            let x = _mm_and_ps(
                if POINT { _mm_cmple_ps(left, _mm_set1_ps(query.right)) } else { _mm_cmplt_ps(left, _mm_set1_ps(query.right)) },
                _mm_cmplt_ps(_mm_set1_ps(query.left), right),
            );
            let y = _mm_and_ps(
                if POINT { _mm_cmple_ps(top, _mm_set1_ps(query.bottom)) } else { _mm_cmplt_ps(top, _mm_set1_ps(query.bottom)) },
                _mm_cmplt_ps(_mm_set1_ps(query.top), bottom),
            );
            let mut mask = _mm_and_ps(x, y);
            if !POINT {
                mask = _mm_and_ps(mask, _mm_and_ps(_mm_cmplt_ps(left, right), _mm_cmplt_ps(top, bottom)));
            }
            _mm_movemask_ps(mask) as u8
        }
    }

    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    #[inline]
    fn compare<const POINT: bool>(&self, query: Aabb) -> u8 {
        use core::arch::wasm32::*;

        // SAFETY: SIMD128 is enabled, and every load reads a complete four-element array.
        unsafe {
            let left = v128_load(self.left.as_ptr().cast());
            let top = v128_load(self.top.as_ptr().cast());
            let right = v128_load(self.right.as_ptr().cast());
            let bottom = v128_load(self.bottom.as_ptr().cast());
            let x = v128_and(
                if POINT { f32x4_le(left, f32x4_splat(query.right)) } else { f32x4_lt(left, f32x4_splat(query.right)) },
                f32x4_lt(f32x4_splat(query.left), right),
            );
            let y = v128_and(
                if POINT { f32x4_le(top, f32x4_splat(query.bottom)) } else { f32x4_lt(top, f32x4_splat(query.bottom)) },
                f32x4_lt(f32x4_splat(query.top), bottom),
            );
            let mut mask = v128_and(x, y);
            if !POINT {
                mask = v128_and(mask, v128_and(f32x4_lt(left, right), f32x4_lt(top, bottom)));
            }
            i32x4_bitmask(mask)
        }
    }

    #[cfg(not(any(
        all(target_arch = "aarch64", target_feature = "neon"),
        all(target_arch = "x86_64", target_feature = "sse"),
        all(target_arch = "wasm32", target_feature = "simd128"),
    )))]
    #[inline]
    fn compare<const POINT: bool>(&self, query: Aabb) -> u8 {
        let mut mask = 0;
        for lane in 0..4 {
            let bounds = Aabb::new(self.left[lane], self.top[lane], self.right[lane], self.bottom[lane]);
            let hit = if POINT { bounds.contains([query.left, query.top]) } else { bounds.intersects(query) };
            mask |= u8::from(hit) << lane;
        }
        mask
    }
}

/// Interleaves every bit of two signed cell coordinates into one Morton key.
/// Flipping the sign bits puts negative coordinates before positive coordinates on each axis.
#[inline]
pub const fn morton_key(x: i32, y: i32) -> u64 {
    #[inline]
    const fn spread(value: u32) -> u64 {
        let mut bits = value as u64;
        bits = (bits | bits << 16) & 0x0000_ffff_0000_ffff;
        bits = (bits | bits << 8) & 0x00ff_00ff_00ff_00ff;
        bits = (bits | bits << 4) & 0x0f0f_0f0f_0f0f_0f0f;
        bits = (bits | bits << 2) & 0x3333_3333_3333_3333;
        (bits | bits << 1) & 0x5555_5555_5555_5555
    }
    spread((x as u32) ^ 0x8000_0000) | (spread((y as u32) ^ 0x8000_0000) << 1)
}

const _: () = {
    use core::mem::{align_of, size_of};
    assert!(size_of::<Aabb>() == 16 && align_of::<Aabb>() == 4);
    assert!(size_of::<Aabb4>() == 64 && align_of::<Aabb4>() == 16);
    assert!(size_of::<TileMask64>() == 8 && align_of::<TileMask64>() == align_of::<u64>());
};
