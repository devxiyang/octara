//! Native bindless sampling metadata for video planes.

use bytemuck::{Pod, Zeroable};
use octara_core::model::image::VideoColor;

/// Indexed by the luma texture slot in a bindless table.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct MediaSampling {
    pub chroma: u32,
    pub flags: u32,
}

impl MediaSampling {
    pub const RGBA: Self = Self { chroma: u32::MAX, flags: 0 };

    pub const fn planar(chroma: u32, color: VideoColor, ten_bit: bool) -> Self {
        let flags = color.matrix as u32
            | ((color.full_range as u32) << 2)
            | ((ten_bit as u32) << 3)
            | ((color.transfer as u32) << 4)
            | ((color.primaries as u32) << 7);
        Self { chroma, flags }
    }
}
