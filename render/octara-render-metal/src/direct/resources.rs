//! Physical frame assets and their slot-scoped GPU bindings.

use super::{Drawing, FrameSlot, pipeline::Pass, write};
use crate::{
    MetalError,
    assets::{Assets as TextureCache, TextureSlot},
    external,
    media::ImageReadiness,
    residency::{Residency, SharedResidency},
    submit::{FrameEncoder, Queue, RenderEncoder, RenderProfile},
    target::{self, Buffer, Device, Library, Texture},
};
use bytemuck::{Pod, Zeroable, bytes_of, cast_slice};
use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use octara_core::model::image::ExternalTextureHandle;
use octara_render::frame::{
    CLIP_ROOT, DrawItem, DrawPayload, FrameView, GlyphRasterJob,
    assets::{CurveChunk, DeviceAssets, FrameAssets, GlyphAtlasPolicy, ImageBindingSource},
};
use std::{
    collections::{HashMap, hash_map::Entry},
    sync::{Arc, Mutex, Weak},
};

pub(super) const ATLAS_PAGES: u32 = 16;
const MAX_CURVE_BYTES: usize = 64 * 1024 * 1024;

pub(super) struct Assets {
    cache: Mutex<Cache>,
    images: SharedResidency,
    readiness: Option<Arc<ImageReadiness>>,
}

struct Cache {
    images: TextureCache,
    curves: HashMap<usize, (Weak<CurveChunk>, Arc<CurveBuffers>)>,
    pages: HashMap<(u64, u32), Texture>,
}

// SAFETY: The cache owns its allocations and serializes cache edits. Retired
// frame slots release their retained textures only after their GPU readers.
unsafe impl Send for Cache {}

impl Assets {
    pub(super) fn new(device: &Device, queue: Queue, library: &Library) -> Result<Self, MetalError> {
        let images = TextureCache::new(device, queue, library)?;
        let residency = SharedResidency::new(images.residency_set());
        let readiness = images.image_readiness();
        Ok(Self { cache: Mutex::new(Cache { images, curves: HashMap::new(), pages: HashMap::new() }), images: residency, readiness })
    }

    pub(super) fn atlas_bytes(&self) -> usize {
        let cache = self.cache.lock().expect("Metal direct frame assets");
        cache.pages.values().map(|page| MTLResource::allocatedSize(&**page)).sum()
    }

    pub(super) fn trim(&self, policy: Option<&DeviceAssets>) {
        let mut cache = self.cache.lock().expect("Metal direct frame assets");
        cache.images.trim();
        cache.curves.retain(|_, (_, curves)| Arc::strong_count(curves) != 1);
        if let Some(policy) = policy {
            let current_generation = policy.device_generation();
            let pages = policy.resident_pages();
            cache.pages.retain(|&(generation, id), _| generation == current_generation && pages.contains(&id));
        }
    }

    fn bind(&self, device: &Device, assets: &FrameAssets, policy: Option<&DeviceAssets>) -> Result<Bindings, MetalError> {
        let mut cache = self.cache.lock().expect("Metal direct frame assets");
        if let Some(policy) = policy {
            let device = policy.device_generation();
            let pages = policy.resident_pages();
            cache.pages.retain(|&(generation, id), _| generation == device && pages.contains(&id));
        }

        cache.images.reap();
        cache.curves.retain(|_, (chunk, _)| chunk.strong_count() != 0);
        let mut curves = Vec::new();
        let mut curve_bytes = cache.curves.values().map(|(_, curve)| curve.bytes()).sum::<usize>();
        for (space, chunk) in assets.curves() {
            let key = Arc::as_ptr(chunk) as usize;
            let buffer = match cache.curves.entry(key) {
                Entry::Occupied(entry) => entry.get().1.clone(),
                Entry::Vacant(entry) => {
                    let bytes = chunk.curves.bands.len() * size_of::<octara_render::frame::CurveBand>()
                        + chunk.curves.curves.len() * size_of::<octara_render::frame::QuadraticBezier>()
                        + chunk.curves.indices.len() * size_of::<u32>();
                    if curve_bytes.saturating_add(bytes) > MAX_CURVE_BYTES {
                        return Err("Metal persistent curve storage budget exceeded".into());
                    }
                    curve_bytes += bytes;
                    let buffer = Arc::new(CurveBuffers::new(device, chunk)?);
                    entry.insert((Arc::downgrade(chunk), buffer.clone()));
                    buffer
                }
            };
            curves.push((space.0, buffer));
        }
        curves.sort_unstable_by_key(|(id, _)| *id);

        let mut externals = Vec::new();
        let images = cache.images.load(|cache| {
            assets
                .images()
                .map(|(_, image)| {
                    if let ImageBindingSource::External(handle) = image {
                        externals.push(handle.clone());
                    }
                    cache.frame_image(device, image)
                })
                .collect::<Result<Vec<_>, _>>()
        })?;
        let image_table = cache.images.table().clone();

        let mut pages = Vec::new();
        if assets.atlas_pages().len() != 0 {
            let generation = assets.device_generation().ok_or("Metal glyph pages have no device generation")?;
            let size = GlyphAtlasPolicy::page_size() as usize;
            for page in assets.atlas_pages() {
                if page >= ATLAS_PAGES {
                    return Err("Metal glyph page ID exceeds device capacity".into());
                }
                let texture = match cache.pages.entry((generation, page)) {
                    Entry::Occupied(entry) => entry.get().clone(),
                    Entry::Vacant(entry) => entry
                        .insert(target::texture(
                            device,
                            MTLPixelFormat::R8Unorm,
                            size,
                            size,
                            MTLStorageMode::Private,
                            MTLTextureUsage::ShaderRead | MTLTextureUsage::RenderTarget,
                        )?)
                        .clone(),
                };
                pages.push((page, texture));
            }
        }
        Ok(Bindings { _assets: assets.clone(), curves, images, image_table, externals, pages })
    }
}

struct CurveBuffers {
    bands: Buffer,
    curves: Buffer,
    indices: Buffer,
}

// SAFETY: These buffers are fully initialized before publication and are never
// mutated thereafter. Their retained Metal resources can be released on any thread.
unsafe impl Send for CurveBuffers {}
unsafe impl Sync for CurveBuffers {}

impl CurveBuffers {
    fn new(device: &Device, chunk: &CurveChunk) -> Result<Self, MetalError> {
        if chunk
            .curves
            .bands
            .iter()
            .any(|band| band.first_index.checked_add(band.index_count).is_none_or(|end| end as usize > chunk.curves.indices.len()))
            || chunk.curves.indices.iter().any(|&index| index as usize >= chunk.curves.curves.len())
        {
            return Err("Metal curve chunk has invalid band or quadratic indices".into());
        }
        let buffer = |bytes: &[u8]| {
            let buffer = target::shared_buffer(device, bytes.len())?;
            write(&buffer, 0, bytes);
            Ok::<_, MetalError>(buffer)
        };
        let bands = buffer(cast_slice(&chunk.curves.bands))?;
        let curves = buffer(cast_slice(&chunk.curves.curves))?;
        let indices = buffer(cast_slice(&chunk.curves.indices))?;
        Ok(Self { bands, curves, indices })
    }

    fn bytes(&self) -> usize {
        self.bands.length() + self.curves.length() + self.indices.length()
    }

    fn descriptor(&self, space: u32) -> CurveEntry {
        CurveEntry { space, _pad: 0, bands: self.bands.gpuAddress(), curves: self.curves.gpuAddress(), indices: self.indices.gpuAddress() }
    }
}

struct Bindings {
    _assets: FrameAssets,
    curves: Vec<(u32, Arc<CurveBuffers>)>,
    images: Vec<Arc<TextureSlot>>,
    image_table: Buffer,
    externals: Vec<ExternalTextureHandle>,
    pages: Vec<(u32, Texture)>,
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CurveEntry {
    space: u32,
    _pad: u32,
    bands: u64,
    curves: u64,
    indices: u64,
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Resources {
    curves: u64,
    image_table: u64,
    image_ids: u64,
    page_table: u64,
    curve_count: u32,
    _pad: [u32; 3],
}

pub(super) struct ResourceSlot {
    live: Option<Bindings>,
    recent_images: Vec<Arc<TextureSlot>>,
    curves: Buffer,
    image_ids: Buffer,
    page_table: Buffer,
    pub(super) root: Buffer,
}

impl ResourceSlot {
    pub(super) fn new(device: &Device, residency: &mut Residency) -> Result<Self, MetalError> {
        let curves = target::shared_buffer(device, 0)?;
        let image_ids = target::shared_buffer(device, 0)?;
        let page_table = target::shared_buffer(device, ATLAS_PAGES as usize * size_of::<MTLResourceID>())?;
        let root = target::shared_buffer(device, size_of::<Resources>())?;
        for buffer in [&curves, &image_ids, &page_table, &root] {
            residency.add(ProtocolObject::from_ref(&**buffer));
        }
        Ok(Self { live: None, recent_images: Vec::new(), curves, image_ids, page_table, root })
    }

    pub(super) fn prepare(
        &mut self,
        device: &Device,
        residency: &mut Residency,
        cache: &Assets,
        assets: &FrameAssets,
        policy: Option<&DeviceAssets>,
    ) -> Result<(), MetalError> {
        let live = cache.bind(device, assets, policy)?;
        self.clear(residency);
        let curves: Vec<_> = live.curves.iter().map(|(id, curve)| curve.descriptor(*id)).collect();
        let image_ids: Vec<_> = live.images.iter().map(|image| image.index).collect();
        grow(device, residency, &mut self.curves, cast_slice(&curves))?;
        grow(device, residency, &mut self.image_ids, cast_slice(&image_ids))?;
        // SAFETY: A zero resource ID means an unbound table entry. Every sampled page is validated.
        let mut pages = [unsafe { std::mem::zeroed::<MTLResourceID>() }; ATLAS_PAGES as usize];
        for (id, texture) in &live.pages {
            pages[*id as usize] = texture.gpuResourceID();
        }
        // SAFETY: The slot has retired and the table was sized for exactly these resource IDs.
        unsafe { std::ptr::copy_nonoverlapping(pages.as_ptr(), self.page_table.contents().cast::<MTLResourceID>().as_ptr(), pages.len()) };

        for (_, curve) in &live.curves {
            for buffer in [&curve.bands, &curve.curves, &curve.indices] {
                residency.add(ProtocolObject::from_ref(&**buffer));
            }
        }
        for (_, page) in &live.pages {
            residency.add(ProtocolObject::from_ref(&**page));
        }
        write(
            &self.root,
            0,
            bytes_of(&Resources {
                curves: self.curves.gpuAddress(),
                image_table: live.image_table.gpuAddress(),
                image_ids: self.image_ids.gpuAddress(),
                page_table: self.page_table.gpuAddress(),
                curve_count: curves.len() as u32,
                _pad: [0; 3],
            }),
        );
        self.live = Some(live);
        residency.commit();
        Ok(())
    }

    pub(super) fn clear(&mut self, residency: &mut Residency) {
        self.retire(residency, false);
        self.recent_images.clear();
    }

    pub(super) fn retire(&mut self, residency: &mut Residency, keep_images: bool) {
        if let Some(old) = self.live.take() {
            for (_, curve) in &old.curves {
                for buffer in [&curve.bands, &curve.curves, &curve.indices] {
                    residency.remove(ProtocolObject::from_ref(&**buffer));
                }
            }
            for (_, page) in &old.pages {
                residency.remove(ProtocolObject::from_ref(&**page));
            }
            if keep_images {
                self.recent_images = old.images;
            }
        }
    }

    pub(super) fn assets(&self) -> Option<&FrameAssets> {
        self.live.as_ref().map(|bindings| &bindings._assets)
    }

    pub(super) fn sample_atlas(&self, encoder: &impl RenderEncoder) {
        if let Some(live) = &self.live {
            for (_, page) in &live.pages {
                encoder.sample_texture(page);
            }
        }
    }

    fn page(&self, id: u32) -> Option<&Texture> {
        self.live.as_ref()?.pages.iter().find_map(|(page, texture)| (*page == id).then_some(texture))
    }
}

fn grow(device: &Device, residency: &mut Residency, buffer: &mut Buffer, bytes: &[u8]) -> Result<(), MetalError> {
    if bytes.len() > buffer.length() {
        let replacement =
            target::shared_buffer(device, bytes.len().checked_next_power_of_two().ok_or("Metal asset buffer size overflow")?)?;
        residency.remove(ProtocolObject::from_ref(&**buffer));
        residency.add(ProtocolObject::from_ref(&*replacement));
        *buffer = replacement;
    }
    write(buffer, 0, bytes);
    Ok(())
}

impl FrameSlot {
    pub(super) fn acquire_externals(&self, drawing: &Drawing<'_>, frame: &impl FrameEncoder) -> Result<external::Frame, MetalError> {
        let assets = &drawing.pipelines.assets;
        frame.use_residency(assets.images.set());
        if let Some(readiness) = &assets.readiness {
            readiness.encode_wait(frame);
        }
        let live = self.resources.live.as_ref().expect("Metal frame asset bindings");
        external::Frame::begin(&drawing.target.device(), frame, &live.externals).map_err(Into::into)
    }
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
struct RasterUniforms {
    outline: DrawItem,
    area: [u32; 4],
}

impl Drawing<'_> {
    pub(super) fn rasterize_glyphs(&self, frame: &impl FrameEncoder) -> Result<u32, MetalError> {
        let jobs = self.view.streams.raster_jobs;
        if jobs.is_empty() {
            return Ok(0);
        }
        let mut jobs = jobs.iter().collect::<Vec<_>>();
        jobs.sort_unstable_by_key(|job| job.atlas_page);
        let pipeline = self.pipelines.get(MTLPixelFormat::R8Unorm, Pass::Atlas, false)?;
        let mut passes = 0;
        for group in jobs.chunk_by(|left, right| left.atlas_page == right.atlas_page) {
            let page = self.slot.resources.page(group[0].atlas_page).ok_or("Metal glyph job references an unbound atlas page")?;
            let descriptor = target::pass_descriptor(page, None, MTLLoadAction::Load, [0.0; 4]);
            let encoder = frame.render(&descriptor, None, RenderProfile::Glyphs)?;
            encoder.wait_for_queue_texture_reads();
            if passes != 0 {
                encoder.wait_fence(&self.slot.fence, MTLRenderStages::Fragment);
            }
            encoder.set_pipeline(&pipeline);
            encoder.set_fragment_buffer(0, &self.slot.bindings, 0);
            encoder.set_fragment_buffer(2, &self.slot.resources.root, 0);
            for job in group {
                let &GlyphRasterJob { rect_px, outline, .. } = *job;
                let uniforms = RasterUniforms {
                    outline: DrawItem::new(outline.curve_bounds, CLIP_ROOT, 0, 0, DrawPayload::Curve(outline)),
                    area: rect_px,
                };
                encoder.set_vertex_bytes(1, bytes_of(&uniforms));
                encoder.set_fragment_bytes(1, bytes_of(&uniforms));
                encoder.draw_triangles(6);
            }
            encoder.update_fence(&self.slot.fence, MTLRenderStages::Fragment);
            encoder.finish();
            passes += 1;
        }
        Ok(passes)
    }
}

/// Verify view references before creating GPU commands from external frame data.
pub(super) fn validate(view: &FrameView<'_>, assets: &FrameAssets) -> Result<(), MetalError> {
    let check_curve = |outline: octara_render::frame::CurveDraw| {
        if outline.curve_space_id != octara_render::frame::CurveSpaceId::TRANSIENT {
            let chunk = assets.curve(outline.curve_space_id).ok_or("Metal frame has an unbound curve space")?;
            let end = outline.band_count.checked_mul(2).and_then(|count| outline.first_band.checked_add(count));
            if end.is_none_or(|end| end as usize > chunk.curves.bands.len()) {
                return Err(MetalError::from("Metal frame curve bands exceed the immutable curve chunk"));
            }
        }
        Ok(())
    };
    for draw in view.streams.draws {
        match draw.decoded_payload() {
            Some(DrawPayload::Image(image)) if assets.image(image.texture_slot).is_none() => {
                return Err("Metal frame has an unbound image".into());
            }
            Some(DrawPayload::Curve(curve)) => check_curve(curve)?,
            Some(DrawPayload::Glyph(glyph)) if !assets.atlas_pages().any(|page| page == glyph.atlas_page) => {
                return Err("Metal frame has an unbound glyph page".into());
            }
            _ => {}
        }
    }
    for job in view.streams.raster_jobs {
        check_curve(job.outline)?;
        if !assets.atlas_pages().any(|page| page == job.atlas_page) {
            return Err("Metal frame glyph job has an unbound atlas page".into());
        }
        let [x, y, width, height] = job.rect_px;
        let extent = GlyphAtlasPolicy::page_size();
        if width <= 2 || height <= 2 || x.saturating_add(width) > extent || y.saturating_add(height) > extent {
            return Err("Metal frame glyph job is outside its atlas page".into());
        }
    }
    Ok(())
}
