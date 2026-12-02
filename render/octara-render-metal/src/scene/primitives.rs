//! Resource remaps and GPU-authored fields separate from the mapped scene.

use super::{buffers::grow_shared, write};
use crate::{
    MetalError,
    target::{self, Buffer, Device},
};
use bytemuck::{Pod, Zeroable};
use objc2_metal::MTLBuffer;
use octara_render::{
    abi::{ANCHOR_WRITE_ARROW_OFFSET, MOTION_TEXT_REVEAL, NO_TEXTURE, PARAGRAPH_REFLOW, PRIMS_PER_PAGE},
    pages::GpuScene,
};

pub(super) const NO_DYNAMIC_PAGE: u32 = u32::MAX;

#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct PrimitiveTables {
    pub(crate) textures: u64,
    pub(crate) glyphs: u64,
    pub(crate) dynamic_pages: u64,
    pub(crate) dynamic: u64,
    pub(crate) page_count: u32,
    pub(crate) texture_count: u32,
    pub(crate) pad: [u32; 6],
}

const _: () = assert!(size_of::<PrimitiveTables>() == 64);

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(super) struct GlyphBinding {
    pub(super) outline: u32,
    pub(super) texture: u32,
}

impl GlyphBinding {
    pub(super) const MISSING: Self = Self { outline: NO_TEXTURE, texture: NO_TEXTURE };
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct DynamicPrimitive {
    pub(crate) rect: [f32; 4],
    pub(crate) overrides: u32,
    pub(crate) kind_and_flags: u32,
    pub(crate) spatial_id: u32,
    pub(crate) color: u32,
}

#[derive(Clone)]
pub(crate) struct PrimitiveBuffers {
    pub(crate) table: Buffer,
    pub(super) textures: Buffer,
    pub(super) glyphs: Buffer,
    pub(super) dynamic_pages: Buffer,
    pub(super) dynamic: Buffer,
}

impl PrimitiveBuffers {
    pub(super) fn new(device: &Device) -> Result<Self, MetalError> {
        let buffers = Self {
            table: target::shared_buffer(device, size_of::<PrimitiveTables>())?,
            textures: target::shared_buffer(device, 0)?,
            glyphs: target::shared_buffer(device, 0)?,
            dynamic_pages: target::shared_buffer(device, 0)?,
            dynamic: target::shared_buffer(device, 0)?,
        };
        write(&buffers.table, 0, &[PrimitiveTables::zeroed()]);
        Ok(buffers)
    }

    pub(super) fn reserve(
        &mut self,
        device: &Device,
        textures: usize,
        glyphs: usize,
        pages: usize,
        dynamic: usize,
    ) -> Result<(), MetalError> {
        for (buffer, bytes) in [
            (&mut self.textures, textures * size_of::<u32>()),
            (&mut self.glyphs, glyphs * size_of::<GlyphBinding>()),
            (&mut self.dynamic_pages, pages * size_of::<u32>()),
            (&mut self.dynamic, dynamic * size_of::<DynamicPrimitive>()),
        ] {
            grow_shared(device, buffer, bytes)?;
        }
        Ok(())
    }

    pub(super) fn publish(&self, textures: usize, glyphs: usize, pages: usize, dynamic: usize) {
        let address = |buffer: &Buffer, count: usize| if count == 0 { 0 } else { buffer.gpuAddress() };
        write(
            &self.table,
            0,
            &[PrimitiveTables {
                textures: address(&self.textures, textures),
                glyphs: address(&self.glyphs, glyphs),
                dynamic_pages: if dynamic == 0 { 0 } else { self.dynamic_pages.gpuAddress() },
                dynamic: address(&self.dynamic, dynamic),
                page_count: pages as u32,
                texture_count: textures as u32,
                pad: [0; 6],
            }],
        );
    }

    pub(super) fn clear_output(&self, offset: usize, len: usize) {
        if len == 0 {
            return;
        }
        let offset = offset * size_of::<DynamicPrimitive>();
        let bytes = len * size_of::<DynamicPrimitive>();
        assert!(offset + bytes <= self.dynamic.length());
        // SAFETY: The window has retired its previous command before updating
        // its GPU-owned expansion storage.
        unsafe { self.dynamic.contents().cast::<u8>().as_ptr().add(offset).write_bytes(0, bytes) };
    }

    pub(super) fn all(&self) -> [&Buffer; 5] {
        [&self.table, &self.textures, &self.glyphs, &self.dynamic_pages, &self.dynamic]
    }
}

/// Maps each page with compute outputs to a contiguous range in the scratch slab.
pub(super) fn dynamic_pages(scene: &GpuScene, pages: &mut Vec<u32>) -> Result<usize, MetalError> {
    pages.clear();
    let mut count = 0u32;
    let mut add = |page: usize| -> Result<(), MetalError> {
        if scene.page_descs().get(page).is_none_or(|desc| desc.primitive_count() == 0) {
            return Err("Dynamic Metal primitive references an inactive page".into());
        }
        if pages.is_empty() {
            pages.resize(scene.page_descs().len(), NO_DYNAMIC_PAGE);
        }
        if pages[page] == NO_DYNAMIC_PAGE {
            pages[page] = count;
            count += PRIMS_PER_PAGE as u32;
        }
        Ok(())
    };

    for reference in
        scene.scrollbars.iter().map(|bar| bar.target_page_prim_ref).chain(
            scene.anchors.iter().filter(|anchor| anchor.flags & ANCHOR_WRITE_ARROW_OFFSET != 0).map(|anchor| anchor.arrow_page_prim_ref),
        )
    {
        if reference != u32::MAX {
            add(reference as usize / PRIMS_PER_PAGE)?;
        }
    }
    for paragraph in &scene.paragraphs {
        if paragraph.flags & PARAGRAPH_REFLOW == 0
            && scene.tracks.get(paragraph.reveal_track_id as usize).is_none_or(|track| track.kind != MOTION_TEXT_REVEAL)
        {
            continue;
        }
        let start = paragraph.word_offset as usize;
        let end = start + paragraph.word_count as usize;
        let words = scene.word_spans.get(start..end).ok_or("Metal paragraph references missing word spans")?;
        for word in words.iter().filter(|word| word.glyph_count != 0) {
            let first = word.glyph_start as usize / PRIMS_PER_PAGE;
            let last = (word.glyph_start as usize + word.glyph_count as usize - 1) / PRIMS_PER_PAGE;
            for page in first..=last {
                add(page)?;
            }
        }
    }

    let grids = scene
        .code_grids
        .iter()
        .filter(|grid| grid.cells_ptr != 0 && grid.palette_ptr != 0)
        .map(|grid| (grid.output_page_order, grid.output_lane, grid.rows.saturating_mul(grid.cols).saturating_mul(2)));
    let selections =
        scene.selections.iter().map(|selection| (selection.output_page_order, selection.output_lane, selection.output_capacity));
    for (order, lane, capacity) in grids.chain(selections).filter(|&(_, _, capacity)| capacity != 0) {
        let first = order as usize + lane as usize / PRIMS_PER_PAGE;
        let last = order as usize + (lane as usize + capacity as usize - 1) / PRIMS_PER_PAGE;
        for page in first..=last.min(scene.page_order().len().saturating_sub(1)) {
            if let Some(id) = scene.page_order().get(page) {
                add(id.index() as usize)?;
            }
        }
    }
    Ok(count as usize)
}
