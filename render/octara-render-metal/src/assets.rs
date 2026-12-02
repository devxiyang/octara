//! Bindless textures shared by all live windows on this device.

use crate::{
    MetalError,
    external::MetalImage,
    residency::Residency,
    target::{self, Buffer, Device, Queue, Texture},
};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::*;
use octara_model::{image::ExternalTextureHandle, paint::FontFace};
use octara_render::pages::SceneTexture;
use std::{
    collections::HashMap,
    ptr,
    sync::{Arc, Weak},
};
use swash::{
    FontRef,
    scale::{Render, ScaleContext, Source, StrikeWith},
    zeno::Format,
};

const TABLE_SIZE: usize = 16_384;
const GLYPH_RASTER_SCALE: f32 = 2.0;

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
enum AssetKey {
    Pixels { source: u64, revision: u64 },
    External(ExternalTextureHandle),
    Glyph { font: u64, glyph: u16, size: u32 },
}

struct Asset {
    texture: Texture,
    metadata: TextureSlot,
    lease: Weak<TextureSlot>,
}

/// Pins a resource table entry through window updates and command completion.
#[derive(Clone, Copy)]
pub(crate) struct TextureSlot {
    pub(crate) index: u32,
    pub(crate) premultiplied: bool,
    pub(crate) glyph: Option<GlyphMetrics>,
}

#[derive(Clone, Copy)]
pub(crate) struct GlyphMetrics {
    pub(crate) offset: [f32; 2],
    pub(crate) extent: [f32; 2],
    pub(crate) monochrome: bool,
}

pub(crate) struct Assets {
    table: Buffer,
    _outline_buffer: Buffer,
    _glyph_atlas: Texture,
    residency: Residency,
    cache: HashMap<AssetKey, Asset>,
    free: Vec<u32>,
    scaler: ScaleContext,
}

// A single context mutex guards texture writes, scaler state, and residency
// edits. Published Metal resource IDs only reference completed uploads, and a
// slot is kept resident by its lease until all GPU readers retire.
unsafe impl Send for Assets {}

impl Assets {
    pub(crate) fn new(device: &Device, queue: Retained<Queue>) -> Result<Self, MetalError> {
        let table = target::shared_buffer(device, TABLE_SIZE * size_of::<MTLResourceID>())?;
        let curves = target::shared_buffer(device, 16)?;
        let atlas = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(MTLPixelFormat::R8Unorm, 2048, 2048, false)
        };
        atlas.setTextureType(MTLTextureType::Type2DArray);
        unsafe { atlas.setArrayLength(1) };
        atlas.setStorageMode(MTLStorageMode::Private);
        atlas.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::RenderTarget);
        let glyph_atlas = device.newTextureWithDescriptor(&atlas).ok_or("Could not allocate the Metal glyph atlas")?;
        let mut residency = Residency::new(device, Some(queue), "Octara shared asset residency")?;
        residency.add(ProtocolObject::from_ref(&*table));
        residency.add(ProtocolObject::from_ref(&*curves));
        residency.add(ProtocolObject::from_ref(&*glyph_atlas));
        residency.commit();
        Ok(Self {
            table,
            _outline_buffer: curves,
            _glyph_atlas: glyph_atlas,
            residency,
            cache: HashMap::new(),
            free: (0..TABLE_SIZE as u32).rev().collect(),
            scaler: ScaleContext::new(),
        })
    }

    pub(crate) fn table(&self) -> &Buffer {
        &self.table
    }

    pub(crate) fn reap(&mut self) {
        self.cache.retain(|_, asset| {
            if asset.lease.strong_count() != 0 {
                return true;
            }
            self.free.push(asset.metadata.index);
            self.residency.remove(ProtocolObject::from_ref(&*asset.texture));
            false
        });
    }

    pub(crate) fn resident(&mut self, allocation: &ProtocolObject<dyn MTLAllocation>) {
        self.residency.add(allocation);
    }

    pub(crate) fn commit(&mut self) {
        self.residency.commit();
    }

    pub(crate) fn image(&mut self, device: &Device, source: &SceneTexture) -> Result<Arc<TextureSlot>, MetalError> {
        let key = match source {
            SceneTexture::Pixels(sample) => AssetKey::Pixels { source: sample.source().id(), revision: sample.frame().version },
            SceneTexture::External(handle) => AssetKey::External(handle.clone()),
        };
        if let Some(slot) = self.lookup(&key) {
            return Ok(slot);
        }
        let (texture, premultiplied) = match source {
            SceneTexture::Pixels(sample) => {
                let frame = sample.frame();
                let (width, height, pixels): (_, _, &[u8]) =
                    if frame.width == 0 || frame.height == 0 { (1, 1, &[0; 4]) } else { (frame.width, frame.height, &frame.rgba) };
                let texture = upload(device, MTLPixelFormat::RGBA8Unorm_sRGB, width, height, 4, pixels)?;
                (texture, false)
            }
            SceneTexture::External(handle) => {
                let image = handle.downcast_ref::<MetalImage>().ok_or("This external texture belongs to another GPU backend")?;
                if !ptr::eq(&*image.texture.device(), device) {
                    return Err("A Metal scene may only reference external textures from its device".into());
                }
                (image.texture.clone(), true)
            }
        };
        self.insert(key, texture, premultiplied, None)
    }

    pub(crate) fn glyph(
        &mut self,
        device: &Device,
        font: &FontFace,
        glyph: u32,
        size: f32,
    ) -> Result<Option<Arc<TextureSlot>>, MetalError> {
        let glyph_id = u16::try_from(glyph).map_err(|_| "Glyph identifier is outside the font glyph range")?;
        let key = AssetKey::Glyph { font: font.id.0, glyph: glyph_id, size: size.to_bits() };
        if let Some(slot) = self.lookup(&key) {
            return Ok(Some(slot));
        }
        let font = FontRef::from_index(&font.data, font.index as usize).ok_or("Could not open the font referenced by the scene")?;
        let mut scaler = self.scaler.builder(font).size(size * GLYPH_RASTER_SCALE).hint(false).build();
        let Some(glyph) = Render::new(&[Source::ColorOutline(0), Source::ColorBitmap(StrikeWith::BestFit), Source::Outline])
            .format(Format::Alpha)
            .render(&mut scaler, glyph_id)
            .filter(|image| image.placement.width > 0 && image.placement.height > 0)
        else {
            return Ok(None);
        };
        let placement = glyph.placement;
        let monochrome = glyph.content == swash::scale::image::Content::Mask;
        let (format, channels) = if monochrome { (MTLPixelFormat::R8Unorm, 1) } else { (MTLPixelFormat::RGBA8Unorm_sRGB, 4) };
        let texture = upload(device, format, placement.width, placement.height, channels, &glyph.data)?;
        let metrics = GlyphMetrics {
            offset: [placement.left as f32 / GLYPH_RASTER_SCALE, -placement.top as f32 / GLYPH_RASTER_SCALE],
            extent: [placement.width as f32 / GLYPH_RASTER_SCALE, placement.height as f32 / GLYPH_RASTER_SCALE],
            monochrome,
        };
        self.insert(key, texture, false, Some(metrics)).map(Some)
    }

    fn lookup(&mut self, key: &AssetKey) -> Option<Arc<TextureSlot>> {
        let cached = self.cache.get_mut(key)?;
        if let Some(slot) = cached.lease.upgrade() {
            return Some(slot);
        }
        let slot = Arc::new(cached.metadata);
        cached.lease = Arc::downgrade(&slot);
        Some(slot)
    }

    fn insert(
        &mut self,
        key: AssetKey,
        texture: Texture,
        premultiplied: bool,
        glyph: Option<GlyphMetrics>,
    ) -> Result<Arc<TextureSlot>, MetalError> {
        let index = self.free.pop().ok_or("The Metal bindless texture table is full")?;
        let slot = Arc::new(TextureSlot { index, premultiplied, glyph });
        // Each element is one Metal resource ID. Free slots have no GPU readers.
        unsafe { self.table.contents().cast::<MTLResourceID>().as_ptr().add(index as usize).write(texture.gpuResourceID()) };
        self.residency.add(ProtocolObject::from_ref(&*texture));
        self.cache.insert(key, Asset { texture, metadata: *slot, lease: Arc::downgrade(&slot) });
        Ok(slot)
    }
}

fn upload(device: &Device, format: MTLPixelFormat, width: u32, height: u32, channels: usize, pixels: &[u8]) -> Result<Texture, MetalError> {
    let width = width as usize;
    let height = height as usize;
    let row = width.checked_mul(channels).ok_or("Metal texture row size overflowed")?;
    if row.checked_mul(height) != Some(pixels.len()) {
        return Err("Metal texture data has an invalid byte count".into());
    }
    let texture = target::texture(device, format, width, height, MTLStorageMode::Shared, MTLTextureUsage::ShaderRead)?;
    let region = MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: MTLSize { width, height, depth: 1 } };
    unsafe { texture.replaceRegion_mipmapLevel_withBytes_bytesPerRow(region, 0, ptr::NonNull::from_ref(&pixels[0]).cast(), row) };
    Ok(texture)
}
