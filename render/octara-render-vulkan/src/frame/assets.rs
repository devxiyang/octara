use super::COLOR;
use crate::{
    GpuContext, VulkanError,
    context::Device,
    memory::{self, Buffer, Image},
};
use ash::vk;
use bytemuck::{Pod, Zeroable, cast_slice};
use octara_core::model::image::{ExternalTextureHandle, Sample};
use octara_render::frame::{
    abi::pack_half4,
    assets::{CurveChunk, DeviceAssets, FrameAssets, GlyphAtlasPolicy, GlyphMask, ImageBindingSource},
};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

const ATLAS_FORMAT: vk::Format = vk::Format::R8_UNORM;
const IMAGE_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
const MAX_CURVE_CACHE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct PhysicalAssets {
    images: HashMap<(u64, u64), Weak<Image>>,
    pages: HashMap<(u64, u32), Arc<AtlasPage>>,
}

pub(super) struct AtlasPage {
    pub(super) image: Image,
    pub(super) initialized: AtomicBool,
}

impl PhysicalAssets {
    pub(crate) fn trim(&mut self, policy: Option<&DeviceAssets>) {
        self.images.retain(|_, image| image.strong_count() != 0);
        if let Some(policy) = policy {
            let generation = policy.device_generation();
            let pages = policy.resident_pages();
            self.pages.retain(|&(device, page), _| device == generation && pages.contains(&page));
        }
    }

    fn image(&mut self, device: &Arc<Device>, sample: &Sample, uploads: &mut PendingUploads) -> Result<Arc<Image>, VulkanError> {
        let frame = sample.frame();
        let key = (sample.source().id(), frame.version);
        if let Some(image) = self.images.get(&key).and_then(Weak::upgrade) {
            return Ok(image);
        }
        if let Some((_, image)) = uploads.new_images.iter().find(|(candidate, _)| *candidate == key) {
            return Ok(image.clone());
        }
        let extent = vk::Extent2D { width: frame.width, height: frame.height };
        let levels = mip_levels(device, extent);
        let mut usage = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST;
        if levels > 1 {
            usage |= vk::ImageUsageFlags::TRANSFER_SRC;
        }
        let image = Arc::new(Image::with_levels(device, extent, IMAGE_FORMAT, usage, COLOR, levels)?);
        let decode = |value: u8| {
            let x = f32::from(value) / 255.0;
            if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
        };
        let pixels: Vec<_> = frame
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&[r, g, b, a]| {
                let alpha = f32::from(a) / 255.0;
                pack_half4([decode(r) * alpha, decode(g) * alpha, decode(b) * alpha, alpha])
            })
            .collect();
        uploads.push(cast_slice(&pixels), Destination::Image { image: image.raw, extent, levels })?;
        uploads.new_images.push((key, image.clone()));
        Ok(image)
    }

    fn atlas(&mut self, device: &Arc<Device>, generation: u64, page: u32) -> Result<Arc<AtlasPage>, VulkanError> {
        match self.pages.entry((generation, page)) {
            std::collections::hash_map::Entry::Occupied(entry) => Ok(entry.get().clone()),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let side = octara_render::frame::assets::GlyphAtlasPolicy::page_size();
                let extent = vk::Extent2D { width: side, height: side };
                let usage = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST;
                let image = Image::new(device, extent, ATLAS_FORMAT, usage, COLOR)?;
                Ok(entry.insert(Arc::new(AtlasPage { image, initialized: AtomicBool::new(false) })).clone())
            }
        }
    }
}

enum Destination {
    Buffer { raw: vk::Buffer, offset: u64 },
    Image { image: vk::Image, extent: vk::Extent2D, levels: u32 },
    GlyphMask,
}

struct Transfer {
    offset: usize,
    bytes: Vec<u8>,
    destination: Destination,
}

pub(super) struct PendingUploads {
    used: usize,
    transfers: Vec<Transfer>,
    new_images: Vec<((u64, u64), Arc<Image>)>,
    new_curves: Vec<usize>,
    atlas_uploads: BTreeMap<u32, AtlasUpload>,
}

struct AtlasUpload {
    page: Arc<AtlasPage>,
    regions: Vec<vk::BufferImageCopy>,
}

impl PendingUploads {
    pub(super) fn new(used: usize) -> Self {
        Self { used, transfers: Vec::new(), new_images: Vec::new(), new_curves: Vec::new(), atlas_uploads: BTreeMap::new() }
    }

    fn push(&mut self, bytes: &[u8], destination: Destination) -> Result<(), VulkanError> {
        let offset = self.used.checked_next_multiple_of(16).ok_or(VulkanError::Invalid("Vulkan asset staging size overflows"))?;
        self.used = offset.checked_add(bytes.len()).ok_or(VulkanError::Invalid("Vulkan asset staging size overflows"))?;
        if !bytes.is_empty() {
            self.transfers.push(Transfer { offset, bytes: bytes.to_vec(), destination });
        }
        Ok(())
    }

    fn glyph(&mut self, mask: &GlyphMask, page: &Arc<AtlasPage>) -> Result<(), VulkanError> {
        let [x, y, width, height] = mask.rect_px;
        if width == 0
            || height == 0
            || x.saturating_add(width) > GlyphAtlasPolicy::page_size()
            || y.saturating_add(height) > GlyphAtlasPolicy::page_size()
            || mask.pixels.len() as u64 != u64::from(width) * u64::from(height)
        {
            return Err(VulkanError::Invalid("Vulkan glyph upload is outside the atlas page"));
        }
        self.push(&mask.pixels, Destination::GlyphMask)?;
        let offset = self.transfers.last().expect("nonempty glyph upload").offset;
        let upload = self.atlas_uploads.entry(mask.atlas_page).or_insert_with(|| AtlasUpload { page: page.clone(), regions: Vec::new() });
        upload.regions.push(
            vk::BufferImageCopy::default()
                .buffer_offset(offset as u64)
                .image_subresource(memory::layers(COLOR))
                .image_offset(vk::Offset3D { x: x as i32, y: y as i32, z: 0 })
                .image_extent(vk::Extent3D { width, height, depth: 1 }),
        );
        Ok(())
    }

    pub(super) fn used(&self) -> usize {
        self.used
    }

    pub(super) fn stage(&self, staging: &mut Buffer) {
        for transfer in &self.transfers {
            staging.write_at(transfer.offset, &transfer.bytes);
        }
    }

    pub(super) fn record(&self, raw: &ash::Device, command: vk::CommandBuffer, staging: &Buffer) {
        for transfer in &self.transfers {
            match transfer.destination {
                Destination::Buffer { raw: destination, offset } => {
                    let copy =
                        [vk::BufferCopy::default().src_offset(transfer.offset as u64).dst_offset(offset).size(transfer.bytes.len() as u64)];
                    // SAFETY: The slot owns both buffers and this exact data range.
                    unsafe { raw.cmd_copy_buffer(command, staging.raw, destination, &copy) };
                }
                Destination::Image { image, extent, levels } => {
                    upload_image(raw, command, staging, transfer.offset as u64, image, extent, levels);
                }
                Destination::GlyphMask => {}
            }
        }
        let sampled = image_sampled();
        let copy = (vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::PipelineStageFlags2::COPY, vk::AccessFlags2::TRANSFER_WRITE);
        for upload in self.atlas_uploads.values() {
            let image = upload.page.image.raw;
            let before = if upload.page.initialized.load(Ordering::Acquire) {
                sampled
            } else {
                (vk::ImageLayout::UNDEFINED, vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE)
            };
            let begin = [memory::image_barrier(image, COLOR, before, copy)];
            let end = [memory::image_barrier(image, COLOR, copy, sampled)];
            // SAFETY: The frame slot owns the staging bytes and binds the page through completion.
            unsafe {
                raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&begin));
                raw.cmd_copy_buffer_to_image(command, staging.raw, image, copy.0, &upload.regions);
                raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&end));
            }
        }
    }

    pub(super) fn committed(self, physical: &mut PhysicalAssets, slot: &mut SlotResources) {
        for upload in self.atlas_uploads.values() {
            upload.page.initialized.store(true, Ordering::Release);
        }
        for (key, image) in self.new_images {
            physical.images.insert(key, Arc::downgrade(&image));
        }
        for key in self.new_curves {
            slot.curves.get_mut(&key).expect("submitted curve allocation").uploaded = true;
        }
    }
}

fn mip_levels(device: &Device, extent: vk::Extent2D) -> u32 {
    let formats = vk::FormatFeatureFlags::BLIT_SRC | vk::FormatFeatureFlags::BLIT_DST | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR;
    // SAFETY: The instance and physical device own this format query.
    let properties = unsafe { device.probe.instance().get_physical_device_format_properties(device.adapter.physical_device, IMAGE_FORMAT) };
    if properties.optimal_tiling_features.contains(formats) {
        u32::BITS - extent.width.max(extent.height).max(1).leading_zeros()
    } else {
        1
    }
}

fn upload_image(
    raw: &ash::Device,
    command: vk::CommandBuffer,
    staging: &Buffer,
    offset: u64,
    image: vk::Image,
    extent: vk::Extent2D,
    levels: u32,
) {
    let undefined = (vk::ImageLayout::UNDEFINED, vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE);
    let dst = (vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::PipelineStageFlags2::TRANSFER, vk::AccessFlags2::TRANSFER_WRITE);
    let src = (vk::ImageLayout::TRANSFER_SRC_OPTIMAL, vk::PipelineStageFlags2::BLIT, vk::AccessFlags2::TRANSFER_READ);
    let transition = |mip, from, to| {
        let range = memory::range(COLOR).base_mip_level(mip);
        let barriers = [memory::image_barrier(image, COLOR, from, to).subresource_range(range)];
        // SAFETY: This transfer owns the image until the graphics pass samples it.
        unsafe { raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&barriers)) };
    };
    transition(0, undefined, dst);
    let region = [vk::BufferImageCopy::default()
        .buffer_offset(offset)
        .image_subresource(memory::layers(COLOR))
        .image_extent(vk::Extent3D { width: extent.width, height: extent.height, depth: 1 })];
    // SAFETY: The staged range contains exactly one image's linear premultiplied pixels.
    unsafe { raw.cmd_copy_buffer_to_image(command, staging.raw, image, dst.0, &region) };
    let mut size = vk::Offset3D { x: extent.width as i32, y: extent.height as i32, z: 1 };
    for level in 1..levels {
        let smaller = vk::Offset3D { x: (size.x / 2).max(1), y: (size.y / 2).max(1), z: 1 };
        transition(level - 1, dst, src);
        transition(level, undefined, dst);
        let blits = [vk::ImageBlit2::default()
            .src_subresource(memory::layers(COLOR).mip_level(level - 1))
            .src_offsets([vk::Offset3D::default(), size])
            .dst_subresource(memory::layers(COLOR).mip_level(level))
            .dst_offsets([vk::Offset3D::default(), smaller])];
        let blit = vk::BlitImageInfo2::default()
            .src_image(image)
            .src_image_layout(src.0)
            .dst_image(image)
            .dst_image_layout(dst.0)
            .regions(&blits)
            .filter(vk::Filter::LINEAR);
        // SAFETY: The format supports linear blits and source/destination levels are disjoint.
        unsafe { raw.cmd_blit_image2(command, &blit) };
        transition(level - 1, src, image_sampled());
        size = smaller;
    }
    transition(levels - 1, dst, image_sampled());
}

pub(super) fn image_sampled() -> (vk::ImageLayout, vk::PipelineStageFlags2, vk::AccessFlags2) {
    (vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL, vk::PipelineStageFlags2::FRAGMENT_SHADER, vk::AccessFlags2::SHADER_SAMPLED_READ)
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CurveTableEntry {
    id: u32,
    _pad: u32,
    curves: u64,
    bands: u64,
    indices: u64,
}

struct CurveAllocation {
    source: Weak<CurveChunk>,
    offsets: [u64; 3],
    uploaded: bool,
}

fn curve_layout(chunk: &CurveChunk) -> ([u64; 3], u64) {
    let bands = size_of_val(chunk.curves.curves.as_slice()) as u64;
    let indices = bands + size_of_val(chunk.curves.bands.as_slice()) as u64;
    let end = indices + size_of_val(chunk.curves.indices.as_slice()) as u64;
    ([0, bands, indices], end)
}

pub(super) struct Bindings {
    pub(super) curves: u64,
    pub(super) curve_count: u32,
    pub(super) media: u64,
    pub(super) atlas_base: u32,
}

#[derive(Default)]
pub(super) struct SlotResources {
    curves: HashMap<usize, CurveAllocation>,
    curve_storage: Option<Buffer>,
    curve_used: u64,
    curve_table: Option<Buffer>,
    media: Option<Buffer>,
    pub(super) sampled: Vec<(u32, vk::ImageView)>,
    pub(super) pages: BTreeMap<u32, Arc<AtlasPage>>,
    textures: Vec<Arc<Image>>,
    externals: Vec<ExternalTextureHandle>,
}

impl SlotResources {
    fn prepare_curves(
        &mut self,
        device: &Arc<Device>,
        assets: &FrameAssets,
        uploads: &mut PendingUploads,
    ) -> Result<(u64, u32), VulkanError> {
        self.curves.retain(|_, curve| curve.source.strong_count() != 0);
        let additional: u64 = assets
            .curves()
            .filter(|(_, chunk)| !self.curves.contains_key(&(Arc::as_ptr(chunk) as usize)))
            .map(|(_, chunk)| curve_layout(chunk).1.next_multiple_of(16).max(16))
            .sum();
        let needed = self.curve_used + additional;
        if self.curve_storage.as_ref().is_none_or(|storage| storage.size < needed) && needed != 0 {
            let required: u64 = assets.curves().map(|(_, chunk)| curve_layout(chunk).1.next_multiple_of(16).max(16)).sum();
            if required > MAX_CURVE_CACHE_BYTES {
                return Err(VulkanError::Invalid("Vulkan frame curves exceed the physical curve budget"));
            }
            self.curves.clear();
            self.curve_used = 0;
            if self.curve_storage.as_ref().is_none_or(|storage| storage.size < required) {
                let capacity = required.next_power_of_two().max(64 * 1024);
                self.curve_storage =
                    Some(Buffer::new(device, capacity, vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_DST)?);
            }
        }
        let mut table = Vec::new();
        for (id, chunk) in assets.curves() {
            let storage = self.curve_storage.as_ref().expect("Vulkan curve arena is allocated");
            let key = Arc::as_ptr(chunk) as usize;
            let (offsets, size) = curve_layout(chunk);
            let curve = self.curves.entry(key).or_insert_with(|| {
                let offsets = offsets.map(|offset| offset + self.curve_used);
                self.curve_used += size.next_multiple_of(16).max(16);
                CurveAllocation { source: Arc::downgrade(chunk), offsets, uploaded: false }
            });
            if !curve.uploaded {
                let mut bytes = Vec::with_capacity(size as usize);
                bytes.extend_from_slice(cast_slice(&chunk.curves.curves));
                bytes.extend_from_slice(cast_slice(&chunk.curves.bands));
                bytes.extend_from_slice(cast_slice(&chunk.curves.indices));
                uploads.push(&bytes, Destination::Buffer { raw: storage.raw, offset: curve.offsets[0] })?;
                uploads.new_curves.push(key);
            }
            let [curves, bands, indices] = curve.offsets.map(|offset| storage.address + offset);
            table.push(CurveTableEntry { id: id.0, _pad: 0, curves, bands, indices });
        }
        table.sort_unstable_by_key(|entry| entry.id);
        let curves = upload_table(device, &mut self.curve_table, &table, uploads)?;
        Ok((curves, table.len() as u32))
    }

    pub(super) fn retire(&mut self) {
        self.externals.clear();
        self.pages.clear();
    }

    pub(super) fn prepare(
        &mut self,
        context: &GpuContext,
        physical: &mut PhysicalAssets,
        assets: &FrameAssets,
        uploads: &mut PendingUploads,
    ) -> Result<Bindings, VulkanError> {
        let device = &context.device;
        let (curves, curve_count) = self.prepare_curves(device, assets, uploads)?;

        let old_textures = std::mem::take(&mut self.textures);
        self.sampled.clear();
        self.externals.clear();
        self.pages.clear();
        let image_count = assets.images().len() as u32;
        let mut chroma_slot = image_count;
        let mut media = Vec::with_capacity(image_count as usize);
        for (slot, image) in assets.images() {
            let view = match image {
                ImageBindingSource::Pixels(sample) => {
                    let texture = physical.image(device, sample, uploads)?;
                    let view = texture.view;
                    self.textures.push(texture);
                    view
                }
                ImageBindingSource::External(handle) => {
                    self.externals.push(handle.clone());
                    if let Some(texture) = handle.downcast_ref::<Arc<Image>>()
                        && Arc::ptr_eq(&texture.device, device)
                    {
                        texture.view
                    } else {
                        #[cfg(target_os = "linux")]
                        if let Some(video) = handle.downcast_ref::<Arc<crate::dma_buf::PlanarImage>>()
                            && Arc::ptr_eq(video.device(), device)
                        {
                            let info = octara_render::video::MediaSampling::planar(chroma_slot, video.color, video.ten_bit);
                            self.sampled.push((chroma_slot, video.views[1]));
                            chroma_slot += 1;
                            self.sampled.push((slot, video.views[0]));
                            media.push([info.chroma, info.flags]);
                            continue;
                        }
                        let sample = image
                            .pixel_fallback()
                            .ok_or(VulkanError::Invalid("the external frame texture does not belong to this Vulkan device"))?;
                        let texture = physical.image(device, sample, uploads)?;
                        let view = texture.view;
                        self.textures.push(texture);
                        view
                    }
                }
            };
            self.sampled.push((slot, view));
            let info = octara_render::video::MediaSampling::RGBA;
            media.push([info.chroma, info.flags]);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = &mut chroma_slot;
        drop(old_textures);
        if let Some(generation) = assets.atlas_storage_generation() {
            for page in assets.atlas_pages() {
                let atlas = physical.atlas(device, generation, page)?;
                self.sampled.push((chroma_slot + page, atlas.image.view));
                self.pages.insert(page, atlas);
            }
        }
        for mask in assets.glyph_uploads() {
            let page = self.pages.get(&mask.atlas_page).ok_or(VulkanError::Invalid("Vulkan glyph upload has no bound atlas page"))?;
            uploads.glyph(mask, page)?;
        }
        let media = upload_table(device, &mut self.media, &media, uploads)?;
        if self.sampled.iter().any(|&(slot, _)| slot >= context.frame_capabilities().sampled_images) {
            return Err(VulkanError::Invalid("Vulkan sampled-image frame capacity was exceeded"));
        }
        Ok(Bindings { curves, curve_count, media, atlas_base: chroma_slot })
    }
}

fn upload_table<T: Pod>(
    device: &Arc<Device>,
    table: &mut Option<Buffer>,
    data: &[T],
    uploads: &mut PendingUploads,
) -> Result<u64, VulkanError> {
    if data.is_empty() {
        return Ok(0);
    }
    let used = size_of_val(data) as u64;
    if table.as_ref().is_none_or(|buffer| buffer.size < used) {
        *table =
            Some(Buffer::new(device, used.next_power_of_two(), vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_DST)?);
    }
    let buffer = table.as_ref().expect("Vulkan binding table was allocated");
    uploads.push(cast_slice(data), Destination::Buffer { raw: buffer.raw, offset: 0 })?;
    Ok(buffer.address)
}
