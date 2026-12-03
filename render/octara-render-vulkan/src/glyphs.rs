mod encode;
pub(crate) use encode::record_atlas;

use crate::{
    GpuContext, VulkanError,
    context::{Commands, Device},
    memory::{self, Buffer, Image},
};
use ash::vk;
use bytemuck::{Pod, Zeroable};
use octara_core::model::{image::Image as PixelImage, memory::MemoryPressure};
use octara_render::{
    GpuScene,
    abi::{CurveTable, GlyphOutline, GlyphPayload, NO_TEXTURE, PRIMS_PER_PAGE, PrimKind, PrimPageDesc},
    curves::{CurveBuf, GlyphBatch, GlyphBatchRequest},
    pages::{SceneFontInstance, SceneTexture},
};
use std::{
    collections::HashMap,
    mem::size_of_val,
    ops::Deref,
    sync::{Arc, atomic::Ordering},
};

pub(crate) const ATLAS_SIDE: u32 = 2048;
pub(crate) const ATLAS_LAYERS: u32 = 4;
const CELL_SIDE: u32 = 50;
const SLOTS_PER_LAYER: u32 = (ATLAS_SIDE / CELL_SIDE) * (ATLAS_SIDE / CELL_SIDE);
const MAX_CACHED_OUTLINES: u32 = 262_144;

#[repr(C, align(16))]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct GlyphFrame {
    outlines: u64,
    curves: u64,
    references: u64,
    mapping: u64,
    entries: u64,
    allocator: u64,
    requests: u64,
    markers: u64,
    draws: u64,
    jobs: u64,
    epoch: u64,
    completed_epoch: u64,
    outline_count: u32,
    layer_count: u32,
    _pad: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GlyphInstance {
    outline: u32,
    size: f32,
    color_image: u32,
    _pad: u32,
}

impl Default for GlyphInstance {
    fn default() -> Self {
        Self { outline: 0, size: 0.0, color_image: NO_TEXTURE, _pad: 0 }
    }
}

#[derive(Default)]
pub(crate) struct GlyphAssets {
    fonts: Vec<SceneFontInstance>,
    ids: HashMap<(u32, u32), u32>,
    curves: CurveBuf,
    records: Vec<GlyphOutline>,
    colors: HashMap<u32, PixelImage>,
    uploaded: Option<Arc<OutlineBuffers>>,
    atlas: Option<Arc<AtlasCache>>,
    layers: Vec<Arc<Image>>,
    pressure: MemoryPressure,
}

struct OutlineBuffers {
    outlines: SharedBuffer,
    table: SharedBuffer,
    _bands: SharedBuffer,
    _curves: SharedBuffer,
    _indices: SharedBuffer,
}

struct AtlasCache {
    mapping: SharedBuffer,
    entries: SharedBuffer,
    allocator: SharedBuffer,
}

struct SharedBuffer(Buffer);

// SAFETY: A shared buffer exposes no mutable host mapping. Only the device's synchronized
// queue changes atlas metadata, and the last reference cannot retire until submission completes.
unsafe impl Send for SharedBuffer {}
unsafe impl Sync for SharedBuffer {}

impl Deref for SharedBuffer {
    type Target = Buffer;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl AtlasCache {
    fn new(device: &Arc<Device>) -> Result<Self, VulkanError> {
        let mut mapping = mapped(device, MAX_CACHED_OUTLINES as usize * size_of::<u32>())?;
        mapping.write(&vec![NO_TEXTURE; MAX_CACHED_OUTLINES as usize]);
        let entries = device_buffer(device, (ATLAS_LAYERS * SLOTS_PER_LAYER) as usize * 32, vk::BufferUsageFlags::empty())?;
        let mut allocator = mapped(device, 16)?;
        allocator.write(&[0_u32, NO_TEXTURE, NO_TEXTURE, 0]);
        Ok(Self { mapping: SharedBuffer(mapping), entries: SharedBuffer(entries), allocator: SharedBuffer(allocator) })
    }
}

pub(crate) struct WindowGlyphs {
    pub(crate) set: vk::DescriptorSet,
    pub(crate) draws: Buffer,
    pub(crate) layers: Vec<Arc<Image>>,
    pub(crate) has_glyphs: bool,
    pub(crate) frame: Buffer,
    pub(crate) images: Vec<SceneTexture>,
    frame_data: GlyphFrame,
    pool: vk::DescriptorPool,
    device: Arc<Device>,
    references: Buffer,
    instances: Vec<GlyphInstance>,
    revisions: Vec<u64>,
    page_data_revision: u64,
    order_revision: u64,
    scene_id: u64,
    base_images: usize,
    generation: u64,
    requests: Buffer,
    markers: Buffer,
    jobs: Buffer,
    _tables: Option<Arc<OutlineBuffers>>,
    _atlas: Option<Arc<AtlasCache>>,
}

impl WindowGlyphs {
    pub(crate) fn new(context: &GpuContext) -> Result<Self, VulkanError> {
        let device = &context.device;
        let draws = device_buffer(device, ATLAS_LAYERS as usize * 20, vk::BufferUsageFlags::INDIRECT_BUFFER)?;
        let jobs = device_buffer(device, (ATLAS_LAYERS * SLOTS_PER_LAYER) as usize * 4, vk::BufferUsageFlags::empty())?;
        let frame = mapped(device, size_of::<GlyphFrame>())?;
        let references = mapped(device, 4)?;
        let requests = device_buffer(device, 4, vk::BufferUsageFlags::TRANSFER_DST)?;
        let mut markers = mapped(device, 4)?;
        markers.write(&[0_u32; 4]);
        let entries = [vk::DescriptorPoolSize::default().ty(vk::DescriptorType::SAMPLED_IMAGE).descriptor_count(ATLAS_LAYERS)];
        let pool =
            unsafe { device.raw.create_descriptor_pool(&vk::DescriptorPoolCreateInfo::default().max_sets(1).pool_sizes(&entries), None) }?;
        let mut value = Self {
            set: vk::DescriptorSet::null(),
            draws,
            layers: Vec::new(),
            has_glyphs: false,
            frame,
            images: Vec::new(),
            frame_data: GlyphFrame::default(),
            pool,
            device: device.clone(),
            references,
            instances: Vec::new(),
            revisions: Vec::new(),
            page_data_revision: 0,
            order_revision: 0,
            scene_id: 0,
            base_images: 0,
            generation: 0,
            requests,
            markers,
            jobs,
            _tables: None,
            _atlas: None,
        };
        let layouts = [context.paged().pipelines.glyph_atlas];
        let allocate = vk::DescriptorSetAllocateInfo::default().descriptor_pool(pool).set_layouts(&layouts);
        // SAFETY: Both descriptor objects belong to the live device.
        value.set = unsafe { device.raw.allocate_descriptor_sets(&allocate) }?[0];
        value.frame.write(&[value.frame_data]);
        Ok(value)
    }

    fn unchanged(&self, scene: &GpuScene) -> bool {
        self.scene_id == scene.id()
            && self.page_data_revision == scene.page_data_revision()
            && self.order_revision == scene.order_revision()
            && self.base_images == scene.textures.len()
    }

    pub(crate) fn missing_glyphs(&self, context: &GpuContext, scene: &GpuScene) -> Option<GlyphBatchRequest> {
        if self.unchanged(scene) {
            return None;
        }
        let assets = context.glyph_assets.lock().unwrap();
        let mut keys = Vec::new();
        for &id in scene.page_order() {
            let index = id.index() as usize;
            if self.scene_id == scene.id() && self.revisions.get(index) == Some(&scene.page_revision(id)) {
                continue;
            }
            for (_, glyph) in glyph_payloads(scene, scene.page_descs()[index]) {
                if let Some(font) = scene.fonts.get(glyph.font_id as usize)
                    && assets.cached_outline(font, glyph.glyph_id).is_none()
                {
                    keys.push((glyph.font_id, glyph.glyph_id));
                }
            }
        }
        (!keys.is_empty()).then(|| GlyphBatchRequest { fonts: scene.fonts.clone(), keys })
    }

    pub(crate) fn update(&mut self, context: &Arc<GpuContext>, scene: &GpuScene) -> Result<(), VulkanError> {
        let same_scene = self.scene_id == scene.id();
        if self.unchanged(scene) {
            return Ok(());
        }
        let mut assets = context.glyph_assets.lock().unwrap();
        if !same_scene {
            self.revisions.clear();
            self.instances.clear();
        }
        self.revisions.resize(scene.page_descs().len(), 0);
        self.instances.resize(scene.page_descs().len() * PRIMS_PER_PAGE, GlyphInstance::default());
        let new_buffer = self.references.size < size_of_val(self.instances.as_slice()) as u64;
        if new_buffer {
            self.references = mapped(&context.device, size_of_val(self.instances.as_slice()).next_power_of_two())?;
        }
        for &id in scene.page_order() {
            let index = id.index() as usize;
            let revision = scene.page_revision(id);
            if self.revisions[index] == revision {
                continue;
            }
            let start = index * PRIMS_PER_PAGE;
            let references = &mut self.instances[start..start + PRIMS_PER_PAGE];
            references.fill(GlyphInstance::default());
            for (lane, glyph) in glyph_payloads(scene, scene.page_descs()[index]) {
                if let Some(font) = scene.fonts.get(glyph.font_id as usize) {
                    references[lane] = GlyphInstance {
                        outline: assets.cached_outline(font, glyph.glyph_id).ok_or(VulkanError::Busy)?,
                        size: glyph.font_size,
                        ..Default::default()
                    };
                }
            }
            if !new_buffer {
                self.references.write_at(start * size_of::<GlyphInstance>(), references);
            }
            self.revisions[index] = revision;
        }
        let color_changed = self.update_color_images(scene, &assets);
        if new_buffer || color_changed {
            self.references.write(&self.instances);
        }
        let has_glyphs = scene.page_order().iter().any(|id| {
            let start = id.index() as usize * PRIMS_PER_PAGE;
            self.instances[start..start + PRIMS_PER_PAGE].iter().any(|instance| instance.outline != 0)
        });
        if has_glyphs {
            self.update_assets(context, &mut assets)?;
        }
        self.has_glyphs = has_glyphs;
        self.scene_id = scene.id();
        self.base_images = scene.textures.len();
        self.page_data_revision = scene.page_data_revision();
        self.order_revision = scene.order_revision();
        Ok(())
    }

    fn update_color_images(&mut self, scene: &GpuScene, assets: &GlyphAssets) -> bool {
        self.images.clear();
        let mut bindings = HashMap::new();
        let mut changed = false;
        for &page in scene.page_order() {
            let start = page.index() as usize * PRIMS_PER_PAGE;
            let count = scene.page_descs()[page.index() as usize].primitive_count();
            for instance in &mut self.instances[start..start + count] {
                let slot = assets.colors.get(&instance.outline).map_or(NO_TEXTURE, |image| {
                    *bindings.entry(instance.outline).or_insert_with(|| {
                        let slot = (scene.textures.len() + self.images.len()) as u32;
                        self.images.push(SceneTexture::Pixels(image.sample()));
                        slot
                    })
                });
                changed |= instance.color_image != slot;
                instance.color_image = slot;
            }
        }
        changed
    }

    fn update_assets(&mut self, context: &Arc<GpuContext>, assets: &mut GlyphAssets) -> Result<(), VulkanError> {
        if assets.atlas.is_none() {
            assets.atlas = Some(Arc::new(AtlasCache::new(&context.device)?));
        }
        let layer_capacity = SLOTS_PER_LAYER * 9 / 10;
        let layer_limit = match assets.pressure {
            MemoryPressure::Normal => ATLAS_LAYERS,
            MemoryPressure::Warning => 2,
            MemoryPressure::Critical => 1,
        };
        let target_layers = (assets.records.len() as u32).div_ceil(layer_capacity).clamp(1, layer_limit) as usize;
        while assets.layers.len() < target_layers {
            assets.layers.push(Arc::new(new_layer(context)?));
        }
        if self.layers.len() != assets.layers.len() || self.layers.iter().zip(&assets.layers).any(|(old, next)| !Arc::ptr_eq(old, next)) {
            self.layers.clone_from(&assets.layers);
            let entries: Vec<_> = self
                .layers
                .iter()
                .map(|layer| vk::DescriptorImageInfo::default().image_view(layer.view).image_layout(vk::ImageLayout::GENERAL))
                .collect();
            let write = vk::WriteDescriptorSet::default()
                .dst_set(self.set)
                .dst_binding(0)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .image_info(&entries);
            // SAFETY: The window verifies its previous submission has retired before changing glyph inputs.
            unsafe { self.device.raw.update_descriptor_sets(&[write], &[]) };
        }
        let tables = assets.tables(&context.device)?;
        let atlas = assets.atlas.as_ref().unwrap().clone();
        let count = assets.records.len().min(MAX_CACHED_OUTLINES as usize);
        if self.markers.size < (count * 4) as u64 || self.requests.size < (4 + count * 4) as u64 {
            let capacity = count.next_power_of_two();
            self.markers = mapped(&context.device, capacity * 4)?;
            self.markers.write(&vec![0_u32; capacity]);
            self.requests = device_buffer(&context.device, (capacity + 1) * 4, vk::BufferUsageFlags::TRANSFER_DST)?;
        }
        self.frame_data = GlyphFrame {
            outlines: tables.outlines.address,
            curves: tables.table.address,
            references: self.references.address,
            mapping: atlas.mapping.address,
            entries: atlas.entries.address,
            allocator: atlas.allocator.address,
            requests: self.requests.address,
            markers: self.markers.address,
            draws: self.draws.address,
            jobs: self.jobs.address,
            outline_count: assets.records.len() as u32,
            layer_count: self.layers.len() as u32,
            ..Default::default()
        };
        self._tables = Some(tables);
        self._atlas = Some(atlas);
        self.generation = context.glyph_generation.load(Ordering::Acquire);
        Ok(())
    }

    pub(crate) fn refresh_after_pressure(&mut self, context: &Arc<GpuContext>) -> Result<(), VulkanError> {
        if self.has_glyphs && self.generation != context.glyph_generation.load(Ordering::Acquire) {
            self.update_assets(context, &mut context.glyph_assets.lock().unwrap())?;
        }
        Ok(())
    }

    pub(crate) fn release_atlas(&mut self) {
        self.generation = 0;
        self.layers.clear();
        self._atlas = None;
    }

    pub(crate) fn submit_epochs(&mut self, epoch: u64, completed_epoch: u64) {
        self.frame_data.epoch = epoch;
        self.frame_data.completed_epoch = completed_epoch;
        self.frame.write(&[if self.has_glyphs { self.frame_data } else { GlyphFrame::default() }]);
    }

    pub(crate) fn request_count_buffer(&self) -> vk::Buffer {
        self.requests.raw
    }
}

impl Drop for WindowGlyphs {
    fn drop(&mut self) {
        // SAFETY: The window retires its last submission before glyph descriptor teardown.
        unsafe { self.device.raw.destroy_descriptor_pool(self.pool, None) };
    }
}

impl GlyphAssets {
    fn cached_outline(&self, font: &SceneFontInstance, glyph: u32) -> Option<u32> {
        let id = self.fonts.iter().position(|existing| existing == font)? as u32;
        self.ids.get(&(id, glyph)).copied()
    }

    fn font(&mut self, font: &SceneFontInstance) -> u32 {
        if let Some(position) = self.fonts.iter().position(|existing| existing == font) {
            position as u32
        } else {
            let position = self.fonts.len() as u32;
            self.fonts.push(font.clone());
            position
        }
    }

    fn install(&mut self, batch: GlyphBatch) -> Result<(), VulkanError> {
        let GlyphBatch { fonts, curves, entries, color_glyphs } = batch;
        if entries.iter().any(|&(font_id, _, outline)| {
            font_id as usize >= fonts.len()
                || outline.is_some_and(|outline| {
                    u64::from(outline.first_band) + 2 * u64::from(outline.band_count) > curves.bands.len() as u64
                        || !outline.bounds.into_iter().all(f32::is_finite)
                })
        }) {
            return Err(VulkanError::Invalid("the prepared Vulkan glyph batch has invalid outline ranges"));
        }
        let font_ids: Vec<_> = fonts.iter().map(|font| self.font(font)).collect();
        if entries.iter().all(|&(font_id, glyph, _)| self.ids.contains_key(&(font_ids[font_id as usize], glyph))) {
            return Ok(());
        }
        let first_band =
            self.curves.append_batch(curves).ok_or(VulkanError::Invalid("the Vulkan glyph curve address space is exhausted"))?;
        if self.records.is_empty() {
            self.records.push(GlyphOutline::default());
        }
        let mut embedded: HashMap<_, _> = color_glyphs.into_iter().map(|(font, glyph, image)| ((font, glyph), image)).collect();
        for (font, glyph, outline) in entries {
            let font_id = font_ids[font as usize];
            self.ids.entry((font_id, glyph)).or_insert_with(|| {
                if let Some(mut outline) = outline {
                    let id = self.records.len() as u32;
                    outline.first_band += first_band;
                    self.records.push(outline);
                    self.uploaded = None;
                    id
                } else if let Some(bitmap) = embedded.remove(&(font, glyph)) {
                    let id = self.records.len() as u32;
                    self.records.push(GlyphOutline { bounds: bitmap.bounds, ..Default::default() });
                    self.colors.insert(id, bitmap.image);
                    self.uploaded = None;
                    id
                } else {
                    0
                }
            });
        }
        Ok(())
    }

    fn tables(&mut self, device: &Arc<Device>) -> Result<Arc<OutlineBuffers>, VulkanError> {
        if let Some(tables) = &self.uploaded {
            return Ok(tables.clone());
        }
        let outlines = SharedBuffer(upload(device, &self.records)?);
        let bands = SharedBuffer(upload(device, &self.curves.bands)?);
        let curves = SharedBuffer(upload(device, &self.curves.curves)?);
        let indices = SharedBuffer(upload(device, &self.curves.indices)?);
        let table = SharedBuffer(upload(
            device,
            &[CurveTable { bands_ptr: bands.address, curves_ptr: curves.address, indices_ptr: indices.address, _pad: 0 }],
        )?);
        let tables = Arc::new(OutlineBuffers { outlines, table, _bands: bands, _curves: curves, _indices: indices });
        self.uploaded = Some(tables.clone());
        Ok(tables)
    }
}

impl GpuContext {
    /// Installs offline curve data prepared by a caller's utility worker.
    pub fn install_glyph_batch(&self, batch: GlyphBatch) -> Result<(), VulkanError> {
        self.glyph_assets.lock().unwrap().install(batch)
    }

    /// Retires the current atlas generation while keeping immutable font contours alive.
    pub fn set_glyph_memory_pressure(&self, pressure: MemoryPressure) {
        let mut assets = self.glyph_assets.lock().unwrap();
        if pressure != assets.pressure {
            assets.pressure = pressure;
            if pressure != MemoryPressure::Normal {
                assets.layers.clear();
                assets.atlas = None;
            }
            self.glyph_generation.fetch_add(1, Ordering::Release);
        }
    }

    /// Byte size of the currently shared R8 atlas layers.
    pub fn glyph_atlas_bytes(&self) -> usize {
        self.glyph_assets.lock().unwrap().layers.len() * (ATLAS_SIDE * ATLAS_SIDE) as usize
    }
}

fn glyph_payloads(scene: &GpuScene, page: PrimPageDesc) -> impl Iterator<Item = (usize, GlyphPayload)> + '_ {
    let header_start = page.page_in_segment as usize * PRIMS_PER_PAGE;
    let data_start = page.payload_page_slot as usize * PRIMS_PER_PAGE;
    scene.segment(page.segment_index()).into_iter().flat_map(move |segment| {
        segment.headers()[header_start..header_start + page.primitive_count()].iter().enumerate().filter_map(move |(lane, header)| {
            if header.kind() != Some(PrimKind::GlyphPrim) {
                return None;
            }
            let payload = segment.payloads()[data_start + header.payload_slot as usize];
            Some((lane, GlyphPayload::from(payload)))
        })
    })
}

fn mapped(device: &Arc<Device>, size: usize) -> Result<Buffer, VulkanError> {
    Buffer::new(device, size as u64, vk::BufferUsageFlags::STORAGE_BUFFER, true)
}

fn device_buffer(device: &Arc<Device>, size: usize, flags: vk::BufferUsageFlags) -> Result<Buffer, VulkanError> {
    Buffer::new(device, size as u64, vk::BufferUsageFlags::STORAGE_BUFFER | flags, false)
}

fn upload<T: Pod>(device: &Arc<Device>, values: &[T]) -> Result<Buffer, VulkanError> {
    let mut output = mapped(device, size_of_val(values))?;
    output.write(values);
    Ok(output)
}

fn new_layer(context: &Arc<GpuContext>) -> Result<Image, VulkanError> {
    let image = Image::new(
        &context.device,
        vk::Extent2D { width: ATLAS_SIDE, height: ATLAS_SIDE },
        vk::Format::R8_UNORM,
        vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
        vk::ImageAspectFlags::COLOR,
    )?;
    let mut commands = Commands::new(&context.device)?;
    let command = commands.begin()?;
    let color = vk::ImageAspectFlags::COLOR;
    let barrier = [memory::image_barrier(
        image.raw,
        color,
        (vk::ImageLayout::UNDEFINED, vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE),
        (vk::ImageLayout::GENERAL, vk::PipelineStageFlags2::CLEAR, vk::AccessFlags2::TRANSFER_WRITE),
    )];
    // SAFETY: No submission uses this newly allocated image, and no CPU glyph pixels are uploaded.
    unsafe {
        let raw = &context.device.raw;
        raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&barrier));
        raw.cmd_clear_color_image(
            command,
            image.raw,
            vk::ImageLayout::GENERAL,
            &vk::ClearColorValue { float32: [0.; 4] },
            &[vk::ImageSubresourceRange::default().aspect_mask(color).level_count(1).layer_count(1)],
        );
    }
    commands.end()?;
    context.submit(command, None)?.wait()?;
    Ok(image)
}
