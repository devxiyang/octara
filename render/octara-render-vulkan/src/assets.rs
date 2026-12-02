use crate::{
    GpuContext, VulkanError,
    context::{Commands, Device},
    memory::{self, Buffer, Image},
};
use ash::vk;
use bytemuck::{Pod, Zeroable};
use octara_model::paint::FontFace;
use octara_render::{
    GpuScene,
    abi::{GlyphPayload, NO_TEXTURE, PRIM_LINEAR_GRADIENT, PRIMS_PER_PAGE, PrimKind},
    pages::SceneTexture,
};
use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};
use swash::{
    FontRef,
    scale::{Render, ScaleContext, Source, StrikeWith, image::Content},
    zeno::Format,
};

const GLYPH_SCALE: f32 = 2.0;
const ATLAS_SIZE: u32 = 2048;
const NO_GLYPH: u32 = u32::MAX;
type ImageKey = (u64, u64);
type GlyphKey = (u64, u32, u32, u32);

#[derive(Default)]
pub(crate) struct Assets {
    images: HashMap<ImageKey, Weak<Image>>,
    glyphs: HashMap<GlyphKey, Option<Glyph>>,
    atlases: [Atlas; 2],
    scaler: ScaleContext,
}

#[derive(Clone, Copy)]
struct Glyph {
    bearing: [f32; 2],
    extent: [f32; 2],
    uv: [f32; 4],
    atlas: usize,
}

#[derive(Clone, Default)]
struct Atlas {
    image: Option<Arc<Image>>,
    x: u32,
    y: u32,
    row_height: u32,
}

struct Upload {
    image: Arc<Image>,
    initialized: bool,
    offset: vk::Offset3D,
    extent: vk::Extent3D,
    source: u64,
}

#[derive(Default)]
struct Batch {
    bytes: Vec<u8>,
    uploads: Vec<Upload>,
    glyph_keys: Vec<GlyphKey>,
}

impl Batch {
    fn image(&mut self, image: &Arc<Image>, initialized: bool, offset: [u32; 2], size: [u32; 2], data: &[u8]) {
        self.bytes.resize(self.bytes.len().next_multiple_of(4), 0);
        self.uploads.push(Upload {
            image: image.clone(),
            initialized,
            offset: vk::Offset3D { x: offset[0] as i32, y: offset[1] as i32, z: 0 },
            extent: vk::Extent3D { width: size[0], height: size[1], depth: 1 },
            source: self.bytes.len() as u64,
        });
        self.bytes.extend_from_slice(data);
    }

    fn commit(&self, context: &Arc<GpuContext>) -> Result<(), VulkanError> {
        if self.uploads.is_empty() {
            return Ok(());
        }
        let raw = &context.device.raw;
        let mut staging = Buffer::new(&context.device, self.bytes.len() as u64, vk::BufferUsageFlags::TRANSFER_SRC, true)?;
        staging.write(&self.bytes);
        let mut commands = Commands::new(&context.device)?;
        let command = commands.begin()?;
        let aspect = vk::ImageAspectFlags::COLOR;
        for upload in &self.uploads {
            let source = if upload.initialized {
                (vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL, vk::PipelineStageFlags2::FRAGMENT_SHADER, vk::AccessFlags2::SHADER_SAMPLED_READ)
            } else {
                (vk::ImageLayout::UNDEFINED, vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE)
            };
            let transfer = (vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::PipelineStageFlags2::COPY, vk::AccessFlags2::TRANSFER_WRITE);
            let finish = (
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                vk::PipelineStageFlags2::FRAGMENT_SHADER,
                vk::AccessFlags2::SHADER_SAMPLED_READ,
            );
            let begin_barriers = [memory::image_barrier(upload.image.raw, aspect, source, transfer)];
            let end_barriers = [memory::image_barrier(upload.image.raw, aspect, transfer, finish)];
            // SAFETY: The resources are alive, copy offsets fit, and image transitions surround the copy.
            unsafe {
                raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&begin_barriers));
                raw.cmd_copy_buffer_to_image(
                    command,
                    staging.raw,
                    upload.image.raw,
                    transfer.0,
                    &[vk::BufferImageCopy::default()
                        .buffer_offset(upload.source)
                        .image_subresource(memory::layers(aspect))
                        .image_offset(upload.offset)
                        .image_extent(upload.extent)],
                );
                raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&end_barriers));
            }
        }
        commands.end()?;
        context.submit(command, None)?.wait()
    }
}

impl Assets {
    fn texture(&mut self, context: &GpuContext, texture: &SceneTexture, batch: &mut Batch) -> Result<Arc<Image>, VulkanError> {
        let SceneTexture::Pixels(sample) = texture else {
            if let SceneTexture::External(handle) = texture
                && let Some(image) = handle.downcast_ref::<Arc<Image>>()
                && Arc::ptr_eq(&image.device, &context.device)
            {
                return Ok(image.clone());
            }
            return Err(VulkanError::Invalid("the external texture belongs to another Vulkan device or backend"));
        };
        let frame = sample.frame();
        let key = (sample.source().id(), frame.version);
        if let Some(image) = self.images.get(&key).and_then(Weak::upgrade) {
            return Ok(image);
        }
        if frame.width == 0 || frame.height == 0 || u64::from(frame.width) * u64::from(frame.height) * 4 != frame.rgba.len() as u64 {
            return Err(VulkanError::Invalid("the uploaded RGBA image has an invalid extent or byte count"));
        }
        let image = Arc::new(texture_image(&context.device, [frame.width, frame.height], vk::Format::R8G8B8A8_SRGB)?);
        batch.image(&image, false, [0; 2], [frame.width, frame.height], &frame.rgba);
        self.images.insert(key, Arc::downgrade(&image));
        Ok(image)
    }

    fn glyph(
        &mut self,
        context: &GpuContext,
        font: &FontFace,
        id: u32,
        size: f32,
        batch: &mut Batch,
    ) -> Result<Option<Glyph>, VulkanError> {
        let key = (font.id.0, font.index, id, size.to_bits());
        if let Some(&cached) = self.glyphs.get(&key) {
            return Ok(cached);
        }
        let mut rasterize = || {
            let font = FontRef::from_index(&font.data, font.index as usize)?;
            let mut scaler = self.scaler.builder(font).size(size * GLYPH_SCALE).hint(false).build();
            Render::new(&[Source::ColorOutline(0), Source::ColorBitmap(StrikeWith::BestFit), Source::Outline])
                .format(Format::Alpha)
                .render(&mut scaler, u16::try_from(id).ok()?)
                .filter(|image| image.placement.width > 0 && image.placement.height > 0)
        };
        let Some(glyph) = rasterize() else {
            self.glyphs.insert(key, None);
            return Ok(None);
        };
        let position = glyph.placement;
        let color = glyph.content != Content::Mask;
        let atlas_index = usize::from(color);
        let atlas = &mut self.atlases[atlas_index];
        let initialized = atlas.image.is_some();
        if !initialized {
            let format = if color { vk::Format::R8G8B8A8_SRGB } else { vk::Format::R8_UNORM };
            atlas.image = Some(Arc::new(texture_image(&context.device, [ATLAS_SIZE; 2], format)?));
        }
        let stride = position.width + 2;
        let height = position.height + 2;
        if atlas.x + stride > ATLAS_SIZE {
            atlas.y += atlas.row_height;
            atlas.x = 0;
            atlas.row_height = 0;
        }
        if stride > ATLAS_SIZE || atlas.y + height > ATLAS_SIZE {
            return Err(VulkanError::Invalid("the Vulkan glyph atlas is full"));
        }
        let left = atlas.x + 1;
        let top = atlas.y + 1;
        atlas.x += stride;
        atlas.row_height = atlas.row_height.max(height);
        let image = atlas.image.as_ref().unwrap();
        // Keep neighboring atlas slots out of linear filtering at the glyph boundary.
        let channels = if color { 4 } else { 1 };
        let padded_row = stride as usize * channels;
        let mut padded = vec![0; padded_row * height as usize];
        let row = position.width as usize * channels;
        for (y, source) in glyph.data.chunks_exact(row).enumerate() {
            let start = (y + 1) * padded_row + channels;
            padded[start..start + row].copy_from_slice(source);
        }
        batch.image(image, initialized, [left - 1, top - 1], [stride, height], &padded);
        let entry = Glyph {
            bearing: [position.left as f32 / GLYPH_SCALE, -(position.top as f32) / GLYPH_SCALE],
            extent: [position.width as f32 / GLYPH_SCALE, position.height as f32 / GLYPH_SCALE],
            uv: [left, top, left + position.width, top + position.height].map(|n| n as f32 / ATLAS_SIZE as f32),
            atlas: atlas_index,
        };
        self.glyphs.insert(key, Some(entry));
        batch.glyph_keys.push(key);
        Ok(Some(entry))
    }
}

fn texture_image(device: &Arc<Device>, size: [u32; 2], format: vk::Format) -> Result<Image, VulkanError> {
    Image::new(
        device,
        vk::Extent2D { width: size[0], height: size[1] },
        format,
        vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
        vk::ImageAspectFlags::COLOR,
    )
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct GlyphRecord {
    uv: [f32; 4],
    bearing: [f32; 2],
    extent: [f32; 2],
    image: u32,
    monochrome: u32,
    pad: [u32; 2],
}

pub(crate) struct SceneImages {
    pub(crate) glyphs: Vec<GlyphRecord>,
    pub(crate) premultiplied: Vec<u32>,
}

pub(crate) struct DescriptorImages {
    pub(crate) set: vk::DescriptorSet,
    pool: vk::DescriptorPool,
    sampler: vk::Sampler,
    device: Arc<Device>,
    textures: Vec<Arc<Image>>,
}

impl DescriptorImages {
    pub(crate) fn new(context: &GpuContext) -> Result<Self, VulkanError> {
        let raw = &context.device.raw;
        let sizes = [
            vk::DescriptorPoolSize::default().ty(vk::DescriptorType::SAMPLED_IMAGE).descriptor_count(context.pipelines.texture_limit),
            vk::DescriptorPoolSize::default().ty(vk::DescriptorType::SAMPLER).descriptor_count(1),
        ];
        let create = vk::DescriptorPoolCreateInfo::default().max_sets(1).pool_sizes(&sizes);
        // SAFETY: Limits are bounded by the pipeline's sampled image layout.
        let pool = unsafe { raw.create_descriptor_pool(&create, None) }?;
        let mut result = Self {
            set: vk::DescriptorSet::null(),
            pool,
            sampler: vk::Sampler::null(),
            device: context.device.clone(),
            textures: Vec::new(),
        };
        let layouts = [context.pipelines.textures];
        let allocate = vk::DescriptorSetAllocateInfo::default().descriptor_pool(pool).set_layouts(&layouts);
        // SAFETY: Pool and layout belong to this device.
        result.set = unsafe { raw.allocate_descriptor_sets(&allocate) }?[0];
        let sampler = vk::SamplerCreateInfo::default()
            .mag_filter(vk::Filter::LINEAR)
            .min_filter(vk::Filter::LINEAR)
            .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .mipmap_mode(vk::SamplerMipmapMode::NEAREST);
        // SAFETY: The sampler uses supported core options.
        result.sampler = unsafe { raw.create_sampler(&sampler, None) }?;
        let images = [vk::DescriptorImageInfo::default().sampler(result.sampler)];
        let write = vk::WriteDescriptorSet::default()
            .dst_set(result.set)
            .dst_binding(1)
            .descriptor_type(vk::DescriptorType::SAMPLER)
            .image_info(&images);
        // SAFETY: The new descriptor set has never been submitted.
        unsafe { raw.update_descriptor_sets(&[write], &[]) };
        Ok(result)
    }

    pub(crate) fn prepare(&mut self, context: &Arc<GpuContext>, scene: &GpuScene) -> Result<SceneImages, VulkanError> {
        let mut assets = context.assets.lock().unwrap();
        assets.images.retain(|_, image| image.strong_count() != 0);
        let atlas_cursor = assets.atlases.clone();
        let mut batch = Batch::default();
        match self.prepare_batch(context, scene, &mut assets, &mut batch) {
            Ok(scene_images) => Ok(scene_images),
            Err(error) => {
                assets.atlases = atlas_cursor;
                for key in batch.glyph_keys {
                    assets.glyphs.remove(&key);
                }
                Err(error)
            }
        }
    }

    fn prepare_batch(
        &mut self,
        context: &Arc<GpuContext>,
        scene: &GpuScene,
        assets: &mut Assets,
        batch: &mut Batch,
    ) -> Result<SceneImages, VulkanError> {
        if scene.textures.len() > context.pipelines.texture_limit as usize {
            return Err(VulkanError::Invalid("the scene exceeds the physical device's bindless image capacity"));
        }
        let mut textures = Vec::with_capacity(scene.textures.len() + 2);
        let mut premultiplied = Vec::with_capacity(scene.textures.len());
        for texture in &scene.textures {
            textures.push(assets.texture(context, texture, batch)?);
            premultiplied.push(u32::from(matches!(texture, SceneTexture::External(_))));
        }
        let empty = GlyphRecord { image: NO_GLYPH, ..GlyphRecord::zeroed() };
        let mut records = vec![empty; scene.page_descs().len() * PRIMS_PER_PAGE];
        let mut atlas_slots = [None; 2];
        for &id in scene.page_order() {
            let index = id.index() as usize;
            let desc = scene.page_descs()[index];
            let segment = scene.segment(desc.segment_index()).ok_or(VulkanError::Invalid("the glyph page has no segment"))?;
            for lane in 0..desc.primitive_count() {
                let header = segment.headers()[desc.page_in_segment as usize * PRIMS_PER_PAGE + lane];
                let payload = segment.payloads()[desc.payload_page_slot as usize * PRIMS_PER_PAGE + header.payload_slot as usize];
                match header.kind() {
                    Some(PrimKind::SolidOpaque | PrimKind::RoundedQuad) => {
                        let texture = payload.words[5];
                        if header.kind_and_flags & PRIM_LINEAR_GRADIENT == 0
                            && texture != NO_TEXTURE
                            && texture as usize >= scene.textures.len()
                        {
                            return Err(VulkanError::Invalid("a Vulkan primitive references a missing texture"));
                        }
                        continue;
                    }
                    Some(PrimKind::GlyphPrim) => {}
                    _ => continue,
                }
                let payload = GlyphPayload::from(payload);
                let Some(font) = scene.fonts.get(payload.font_id as usize) else { continue };
                if let Some(glyph) = assets.glyph(context, font, payload.glyph_id, payload.font_size, batch)? {
                    let slot = atlas_slots[glyph.atlas].get_or_insert_with(|| {
                        textures.push(assets.atlases[glyph.atlas].image.as_ref().unwrap().clone());
                        (textures.len() - 1) as u32
                    });
                    records[index * PRIMS_PER_PAGE + lane] = GlyphRecord {
                        uv: glyph.uv,
                        bearing: glyph.bearing,
                        extent: glyph.extent,
                        image: *slot,
                        monochrome: u32::from(glyph.atlas == 0),
                        pad: [0; 2],
                    };
                }
            }
        }
        if textures.len() > context.pipelines.texture_limit as usize {
            return Err(VulkanError::Invalid("the scene exceeds the physical device's bindless image capacity"));
        }
        // Complete uploads before descriptor publication, including the atlas pages shared by other windows.
        batch.commit(context)?;
        if !textures.is_empty() {
            let infos: Vec<_> = textures
                .iter()
                .map(|texture| {
                    vk::DescriptorImageInfo::default().image_view(texture.view).image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                })
                .collect();
            let write = vk::WriteDescriptorSet::default()
                .dst_set(self.set)
                .dst_binding(0)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .image_info(&infos);
            // SAFETY: The window waited for the descriptor's previous timeline before this scene edit.
            unsafe { self.device.raw.update_descriptor_sets(&[write], &[]) };
        }
        self.textures = textures;
        Ok(SceneImages { glyphs: records, premultiplied })
    }
}

impl Drop for DescriptorImages {
    fn drop(&mut self) {
        // SAFETY: The window retires the previous rendering before descriptor teardown.
        unsafe {
            self.device.raw.destroy_descriptor_pool(self.pool, None);
            self.device.raw.destroy_sampler(self.sampler, None);
        }
    }
}
