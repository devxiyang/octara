//! Compact packed glyph payload used by the array-backed glyph pipeline.

use super::packing::Region;
use bytemuck::{Pod, Zeroable};
use half::f16;

const COLOR_GLYPH: u32 = 1 << 31;
const OUTLINE_GLYPH: u32 = 1 << 31;

/// Glyph payload with unsigned 16-bit packed extent and atlas origin.
#[repr(C, align(32))]
#[derive(Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct GlyphInst {
    pos: [f32; 2],
    size: u32,
    atlas_origin: u32,
    color_rgba8: u32,
    layer_flags: u32,
    byte_end: u32,
    reveal_slot: u32,
}

const _: () = assert!(size_of::<GlyphInst>() == 32 && align_of::<GlyphInst>() == 32);

impl GlyphInst {
    pub(crate) fn with_reveal(mut self, byte_end: u32, reveal_slot: u32) -> Self {
        self.byte_end = byte_end;
        self.reveal_slot = reveal_slot;
        self
    }

    pub(crate) fn with_texture_index(mut self, index: u32) -> Self {
        debug_assert!(self.layer_flags & 0xffff <= 1);
        self.layer_flags = (self.layer_flags & 0xffff_0001) | (index << super::bindless::TEXTURE_SHIFT);
        self
    }

    pub(crate) fn with_vector(mut self, outline_size: Option<[u16; 2]>, scale: f32) -> Self {
        // A positive binary16 scale occupies the 15 bits between the layer/texture
        // index and the color flag. Zero keeps integer bitmap geometry.
        self.layer_flags |= u32::from(f16::from_f32(scale).to_bits()) << 16;
        if let Some([width, height]) = outline_size {
            debug_assert!(self.atlas_origin & OUTLINE_GLYPH == 0);
            self.atlas_origin |= OUTLINE_GLYPH;
            self.size = u32::from(width) | (u32::from(height) << 16);
        }
        self
    }

    pub fn new(pos: [f32; 2], region: Region, color_rgba8: u32, color_glyph: bool) -> Self {
        let pack = |[x, y]: [u32; 2]| {
            debug_assert!(x <= u16::MAX.into() && y <= u16::MAX.into());
            x | (y << 16)
        };
        Self {
            pos,
            byte_end: 0,
            reveal_slot: 0,
            size: pack(region.size),
            atlas_origin: pack(region.origin),
            color_rgba8,
            layer_flags: u32::from(region.layer) | if color_glyph { COLOR_GLYPH } else { 0 },
        }
    }
}
