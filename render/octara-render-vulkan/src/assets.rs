use crate::{
    GpuContext, VulkanError,
    context::Device,
    image_heap::ImageHeap,
    media::{ImagePrepare, Upload},
    memory::Image,
};
use ash::vk;
use octara_core::model::image::ExternalTextureHandle;
use octara_render::{
    GpuScene,
    abi::{NO_TEXTURE, PRIM_LINEAR_GRADIENT, PRIMS_PER_PAGE, PrimKind},
    pages::SceneTexture,
};
use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};

type ImageKey = (u64, u64);
const SMALL_IMAGE_LIMIT: u32 = 128;

#[derive(Default)]
pub(crate) struct Assets {
    images: HashMap<ImageKey, Weak<Image>>,
    placeholder: Weak<Image>,
    heap: ImageHeap,
    prepare: Option<ImagePrepare>,
}

#[derive(Default)]
struct Batch {
    bytes: Vec<u8>,
    uploads: Vec<Upload>,
}

impl Assets {
    pub(crate) fn allocated_bytes(&self) -> u64 {
        self.images
            .values()
            .filter_map(Weak::upgrade)
            .map(|image| {
                // The retained image is live on this device during the profiling query.
                unsafe { image.device.raw.get_image_memory_requirements(image.raw) }.size
            })
            .sum()
    }

    pub(crate) fn trim_unused_images(&mut self) {
        self.images.retain(|_, image| image.strong_count() != 0);
        self.heap.trim();
    }

    fn upload(&mut self, device: &Arc<Device>, dimensions: [u32; 2], rgba: &[u8], batch: &mut Batch) -> Result<Arc<Image>, VulkanError> {
        let [width, height] = dimensions;
        if width == 0 || height == 0 || u64::from(width) * u64::from(height) * 4 != rgba.len() as u64 {
            return Err(VulkanError::Invalid("the uploaded RGBA image has an invalid extent or byte count"));
        }
        let levels = u32::BITS - width.max(height).leading_zeros();
        let heap = (width.max(height) <= SMALL_IMAGE_LIMIT).then_some(&mut self.heap);
        let usage = vk::ImageUsageFlags::SAMPLED
            | vk::ImageUsageFlags::STORAGE
            | vk::ImageUsageFlags::TRANSFER_DST
            | vk::ImageUsageFlags::TRANSFER_SRC;
        let image = Arc::new(Image::with_levels(
            device,
            vk::Extent2D { width, height },
            vk::Format::R16G16B16A16_SFLOAT,
            usage,
            vk::ImageAspectFlags::COLOR,
            levels,
            heap,
        )?);
        batch.bytes.resize(batch.bytes.len().next_multiple_of(4), 0);
        batch.uploads.push(Upload {
            destination: image.clone(),
            extent: vk::Extent3D { width, height, depth: 1 },
            offset: batch.bytes.len() as u64,
        });
        batch.bytes.extend_from_slice(rgba);
        Ok(image)
    }

    fn texture(&mut self, context: &GpuContext, texture: &SceneTexture, batch: &mut Batch) -> Result<ImageSource, VulkanError> {
        match texture {
            SceneTexture::External(handle) | SceneTexture::Stream(Some(handle)) => external(&context.device, handle),
            SceneTexture::Stream(None) => {
                if let Some(image) = self.placeholder.upgrade() {
                    return Ok(ImageSource::Packed(image));
                }
                let image = self.upload(&context.device, [1, 1], &[0; 4], batch)?;
                self.placeholder = Arc::downgrade(&image);
                Ok(ImageSource::Packed(image))
            }
            SceneTexture::Pixels(sample) => {
                let frame = sample.frame();
                let key = (sample.source().id(), frame.version);
                if let Some(image) = self.images.get(&key).and_then(Weak::upgrade) {
                    return Ok(ImageSource::Packed(image));
                }
                let image = self.upload(&context.device, [frame.width, frame.height], &frame.rgba, batch)?;
                self.images.insert(key, Arc::downgrade(&image));
                Ok(ImageSource::Packed(image))
            }
        }
    }
}

enum ImageSource {
    Packed(Arc<Image>),
    #[cfg(target_os = "linux")]
    Video(Arc<crate::dma_buf::PlanarImage>, usize),
}

impl ImageSource {
    fn view(&self) -> vk::ImageView {
        match self {
            Self::Packed(image) => image.view,
            #[cfg(target_os = "linux")]
            Self::Video(video, plane) => video.views[*plane],
        }
    }
}

fn external(device: &Arc<Device>, handle: &ExternalTextureHandle) -> Result<ImageSource, VulkanError> {
    if let Some(image) = handle.downcast_ref::<Arc<Image>>()
        && Arc::ptr_eq(&image.device, device)
    {
        return Ok(ImageSource::Packed(image.clone()));
    }
    #[cfg(target_os = "linux")]
    if let Some(video) = handle.downcast_ref::<Arc<crate::dma_buf::PlanarImage>>()
        && Arc::ptr_eq(video.device(), device)
    {
        return Ok(ImageSource::Video(video.clone(), 0));
    }
    Err(VulkanError::Invalid("the external texture belongs to another Vulkan device or backend"))
}

pub(crate) struct SceneImages {
    /// Packed per-texture sampling metadata passed to the vertex shader.
    pub(crate) premultiplied: Vec<u32>,
}

pub(crate) struct DescriptorImages {
    pub(crate) set: vk::DescriptorSet,
    pool: vk::DescriptorPool,
    sampler: vk::Sampler,
    device: Arc<Device>,
    textures: Vec<ImageSource>,
}

impl DescriptorImages {
    pub(crate) fn texture_slots(&self) -> u32 {
        self.textures.len() as u32
    }

    pub(crate) fn new(context: &GpuContext) -> Result<Self, VulkanError> {
        let raw = &context.device.raw;
        let sizes = [
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(context.paged().pipelines.texture_limit),
            vk::DescriptorPoolSize::default().ty(vk::DescriptorType::SAMPLER).descriptor_count(1),
        ];
        let create =
            vk::DescriptorPoolCreateInfo::default().flags(vk::DescriptorPoolCreateFlags::UPDATE_AFTER_BIND).max_sets(1).pool_sizes(&sizes);
        // SAFETY: Limits are bounded by the pipeline's sampled image layout.
        let pool = unsafe { raw.create_descriptor_pool(&create, None) }?;
        let mut result = Self {
            set: vk::DescriptorSet::null(),
            pool,
            sampler: vk::Sampler::null(),
            device: context.device.clone(),
            textures: Vec::new(),
        };
        let layouts = [context.paged().pipelines.textures];
        let allocate = vk::DescriptorSetAllocateInfo::default().descriptor_pool(pool).set_layouts(&layouts);
        // SAFETY: Pool and layout belong to this device.
        result.set = unsafe { raw.allocate_descriptor_sets(&allocate) }?[0];
        let sampler = vk::SamplerCreateInfo::default()
            .mag_filter(vk::Filter::LINEAR)
            .min_filter(vk::Filter::LINEAR)
            .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .mipmap_mode(vk::SamplerMipmapMode::LINEAR)
            .max_lod(vk::LOD_CLAMP_NONE);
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

    pub(crate) fn prepare(
        &mut self,
        context: &Arc<GpuContext>,
        scene: &GpuScene,
        extra_images: &[SceneTexture],
    ) -> Result<SceneImages, VulkanError> {
        let input_images = scene.textures.len().saturating_add(extra_images.len());
        let mut assets = context.assets.lock().unwrap();
        assets.images.retain(|_, image| image.strong_count() != 0);
        let limit = context.paged().pipelines.texture_limit as usize;
        if input_images > limit {
            return Err(VulkanError::Invalid("the scene exceeds the physical device's bindless image capacity"));
        }
        validate_texture_references(scene)?;
        let mut batch = Batch::default();
        let mut textures = Vec::with_capacity(input_images);
        let mut premultiplied = vec![0; input_images];
        for texture in scene.textures.iter().chain(extra_images) {
            textures.push(assets.texture(context, texture, &mut batch)?);
        }
        #[cfg(target_os = "linux")]
        for index in 0..input_images {
            if let ImageSource::Video(video, _) = &textures[index] {
                let chroma = textures.len() as u32;
                let info = octara_render::video::MediaSampling::planar(chroma, video.color, video.ten_bit);
                premultiplied[index] = ((chroma + 1) << 10) | info.flags;
                let video = video.clone();
                textures.push(ImageSource::Video(video, 1));
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = &mut premultiplied;
        if textures.len() > limit {
            return Err(VulkanError::Invalid("the video planes exceed the physical device's bindless image capacity"));
        }
        if !batch.uploads.is_empty() {
            if assets.prepare.is_none() {
                assets.prepare = Some(ImagePrepare::new(context.device.clone())?);
            }
            assets.prepare.as_ref().expect("image preparation pipeline").upload(context, &batch.uploads, &batch.bytes)?;
        }
        if !textures.is_empty() {
            let infos: Vec<_> = textures
                .iter()
                .map(|texture| {
                    vk::DescriptorImageInfo::default().image_view(texture.view()).image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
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
        Ok(SceneImages { premultiplied })
    }
}

fn validate_texture_references(scene: &GpuScene) -> Result<(), VulkanError> {
    for &id in scene.page_order() {
        let desc = scene.page_descs()[id.index() as usize];
        let segment = scene.segment(desc.segment_index()).ok_or(VulkanError::Invalid("the page has no segment"))?;
        for lane in 0..desc.primitive_count() {
            let header = segment.headers()[desc.page_in_segment as usize * PRIMS_PER_PAGE + lane];
            if !matches!(header.kind(), Some(PrimKind::SolidOpaque | PrimKind::RoundedQuad))
                || header.kind_and_flags & PRIM_LINEAR_GRADIENT != 0
            {
                continue;
            }
            let payload = segment.payloads()[desc.payload_page_slot as usize * PRIMS_PER_PAGE + header.payload_slot as usize];
            if payload.words[5] != NO_TEXTURE && payload.words[5] as usize >= scene.textures.len() {
                return Err(VulkanError::Invalid("a Vulkan primitive references a missing texture"));
            }
        }
    }
    Ok(())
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
