//! Retained atlas arrays backed by the shared BandAtlas planner.

use crate::{
    device::Device,
    ring::Frame,
    texture::{Access, Texture, barrier},
};
use ash::vk;
use octara_model::memory::CacheTrim;
use octara_render::plan::{
    ArrayId, ResourcePlan, TextureIndices,
    atlas::{
        AtlasAllocator, AtlasArray, AtlasFamily, AtlasHandle, AtlasIdentity, AtlasLimits, AtlasSampleScratch, AtlasUpload, SampleBinding,
    },
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

const USAGE: vk::ImageUsageFlags =
    vk::ImageUsageFlags::from_raw(vk::ImageUsageFlags::SAMPLED.as_raw() | vk::ImageUsageFlags::TRANSFER_DST.as_raw());

pub(crate) struct PreparedSamples<'a> {
    pub(crate) samples: &'a [SampleBinding],
    pub(crate) handles: &'a [Option<AtlasHandle>],
    pub(crate) atlas_bytes: u64,
    pub(crate) upload_bytes: u64,
}

struct AtlasTexture {
    texture: Texture,
    initialized: bool,
}

struct EmptyTextures {
    array: Texture,
    layer: Texture,
    initialized: bool,
}

struct Sampler {
    device: Arc<Device>,
    handle: vk::Sampler,
}

impl Drop for Sampler {
    fn drop(&mut self) {
        // SAFETY: Every frame retains its sampler until the commands complete.
        unsafe { self.device.raw().destroy_sampler(self.handle, None) };
    }
}

#[derive(Default)]
pub(crate) struct Atlases {
    allocator: AtlasAllocator,
    samples: AtlasSampleScratch,
    hints: Vec<Option<AtlasHandle>>,
    arrays: HashMap<ArrayId, AtlasTexture>,
    sampled: HashSet<ArrayId>,
    indices: TextureIndices,
    written: HashSet<ArrayId>,
    empty: Option<EmptyTextures>,
    sampler: Option<Arc<Sampler>>,
    recorded: bool,
}

impl Atlases {
    pub(crate) fn with_texture_limit(limit: u32) -> Self {
        Self { indices: TextureIndices::with_limit(limit as usize), ..Self::default() }
    }

    pub(crate) fn indices(&self) -> &TextureIndices {
        &self.indices
    }

    pub(crate) fn sampled_texture(&self, array: ArrayId) -> Option<&Texture> {
        self.sampled.contains(&array).then(|| self.texture(array))
    }

    pub(crate) fn identity(&self) -> AtlasIdentity {
        self.allocator.identity()
    }

    pub(crate) fn validate_handles(&self, handles: &[AtlasHandle]) -> bool {
        handles.iter().all(|&handle| self.allocator.validate_handle(handle).is_some())
    }

    pub(crate) fn bindings(&self) -> PreparedSamples<'_> {
        PreparedSamples {
            samples: self.samples.bindings(),
            handles: self.samples.handles(),
            atlas_bytes: self.allocator.frame_bytes(),
            upload_bytes: self.allocator.upload_bytes(),
        }
    }

    /// Plan uploads and pin resident packets before reserving a mapped frame slice.
    pub(crate) fn prepare(
        &mut self,
        device: &Arc<Device>,
        resources: &ResourcePlan,
        cached: &[AtlasHandle],
    ) -> Result<PreparedSamples<'_>, String> {
        self.allocator.begin_frame();
        self.sampled.clear();
        self.written.clear();
        self.recorded = false;
        if let Err(error) = self.prepare_frame(device, resources, cached) {
            self.finish_frame(false);
            return Err(error);
        }
        Ok(self.bindings())
    }

    fn prepare_frame(&mut self, device: &Arc<Device>, resources: &ResourcePlan, cached: &[AtlasHandle]) -> Result<(), String> {
        for &handle in cached {
            let binding =
                self.allocator.pin_handle(handle).map_err(|err| err.to_string())?.ok_or("Vulkan atlas handle is no longer resident")?;
            collect_arrays(&mut self.sampled, binding);
        }
        let identity = self.allocator.identity();
        resources.atlas_hints_into(identity, &mut self.hints);
        self.allocator
            .prepare_samples_into(limits(device), &resources.samples, &self.hints, &mut self.samples)
            .map_err(|error| error.to_string())?;

        for &array in self.allocator.new_arrays() {
            let texture = make_atlas(device, array)?;
            self.arrays.insert(array.id, AtlasTexture { texture, initialized: false });
            self.indices.insert(array.id);
        }
        for binding in self.samples.bindings() {
            collect_arrays(&mut self.sampled, binding);
        }
        self.sampled.extend(self.allocator.uploads().iter().map(|upload| upload.array));
        resources.retain_atlas_handles(identity, self.samples.handles());
        Ok(())
    }

    pub(crate) fn upload_reservation(&self, device: &Device) -> Result<usize, String> {
        let align = copy_alignment(device);
        self.allocator.uploads().iter().try_fold(0usize, |total, upload| {
            total
                .checked_add(align - 1)
                .and_then(|total| total.checked_add(copy_pixels(upload).len()))
                .ok_or_else(|| "Vulkan atlas staging size overflow".into())
        })
    }

    /// Retains this frame's sampled images and records only dirty rectangle uploads.
    pub(crate) fn record_uploads(&mut self, device: &Arc<Device>, frame: &mut Frame<'_>) -> Result<(), String> {
        debug_assert!(!self.recorded);
        self.prepare_empty(device, frame)?;
        self.sampler(device)?;
        frame.retain(self.sampler.as_ref().expect("prepared Vulkan sampler").clone());
        for array in &self.sampled {
            frame.retain(self.arrays[array].texture.retain());
        }
        let command = frame.command();
        for upload in self.allocator.uploads() {
            let array = &self.arrays[&upload.array];
            let texture = &array.texture;
            let stage = frame.write(copy_pixels(upload), copy_alignment(device))?;
            // SAFETY: The arena retains staging and the frame holds every used image.
            // Every copy describes the initialized bytes for a dirty atlas subresource.
            unsafe {
                if self.written.insert(upload.array) {
                    let before = if array.initialized { Access::FRAGMENT_READ } else { Access::UNDEFINED };
                    barrier(device, command, texture.image(), texture.range(), before, Access::TRANSFER_DST);
                }
                let region = copy_region(upload).buffer_offset(stage.offset);
                let copy = vk::CopyBufferToImageInfo2::default()
                    .src_buffer(stage.buffer)
                    .dst_image(texture.image())
                    .dst_image_layout(Access::TRANSFER_DST.layout)
                    .regions(std::slice::from_ref(&region));
                device.raw().cmd_copy_buffer_to_image2(command, &copy);
            }
        }
        for array in &self.written {
            let texture = &self.arrays[array].texture;
            // SAFETY: All writes to the image in this recording have been encoded.
            unsafe { barrier(device, command, texture.image(), texture.range(), Access::TRANSFER_DST, Access::FRAGMENT_READ) };
        }
        self.recorded = true;
        Ok(())
    }

    /// The owner calls this after a successful submission or an abandoned recording.
    pub(crate) fn finish_frame(&mut self, submitted: bool) {
        if submitted && self.recorded {
            self.allocator.commit_uploads();
            for array in &self.written {
                self.arrays.get_mut(array).expect("written atlas").initialized = true;
            }
            if let Some(empty) = &mut self.empty {
                empty.initialized = true;
            }
        }
        self.allocator.finish_frame_realtime();
        self.retire_arrays();
    }

    pub(crate) fn trim_memory(&mut self, trim: &mut CacheTrim<'_>) {
        self.allocator.trim_memory(trim);
        self.retire_arrays();
    }

    fn retire_arrays(&mut self) {
        for array in self.allocator.retired_arrays() {
            // Any in-flight frame that reads this array owns a strong reference.
            self.arrays.remove(&array);
            self.indices.remove(array);
        }
    }

    pub(crate) fn texture(&self, array: ArrayId) -> &Texture {
        &self.arrays[&array].texture
    }

    pub(crate) fn resident_bytes(&self) -> u64 {
        self.allocator.retained_bytes()
    }

    pub(crate) fn empty_array(&self) -> &Texture {
        &self.empty.as_ref().expect("prepared Vulkan placeholders").array
    }

    pub(crate) fn empty_layer(&self) -> &Texture {
        &self.empty.as_ref().expect("prepared Vulkan placeholders").layer
    }

    pub(crate) fn sampler(&mut self, device: &Arc<Device>) -> Result<vk::Sampler, String> {
        if let Some(sampler) = &self.sampler {
            return Ok(sampler.handle);
        }
        let info = vk::SamplerCreateInfo::default()
            .mag_filter(vk::Filter::LINEAR)
            .min_filter(vk::Filter::LINEAR)
            .mipmap_mode(vk::SamplerMipmapMode::LINEAR)
            .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .max_lod(vk::LOD_CLAMP_NONE);
        // SAFETY: The sampler uses core filtering and address modes.
        let handle =
            unsafe { device.raw().create_sampler(&info, None) }.map_err(|err| format!("Could not create Vulkan atlas sampler: {err}"))?;
        self.sampler = Some(Arc::new(Sampler { device: device.clone(), handle }));
        Ok(handle)
    }

    fn prepare_empty(&mut self, device: &Arc<Device>, frame: &mut Frame<'_>) -> Result<(), String> {
        let format = vk::Format::R8G8B8A8_SRGB;
        if self.empty.is_none() {
            let array = Texture::array(device, [1, 1], format, USAGE, 1, 1)?;
            let layer = Texture::new(device, [1, 1], format, USAGE, vk::ImageAspectFlags::COLOR)?;
            self.empty = Some(EmptyTextures { array, layer, initialized: false });
        }
        let empty = self.empty.as_ref().expect("allocated missing texture placeholders");
        for texture in [&empty.array, &empty.layer] {
            frame.retain(texture.retain());
            if !empty.initialized {
                let image = texture.image();
                let range = texture.range();
                let command = frame.command();
                let color = vk::ClearColorValue { float32: [0.0; 4] };
                // SAFETY: These placeholders are initialized on their first submission,
                // and the frame retains them for all recorded references.
                unsafe {
                    barrier(device, command, image, range, Access::UNDEFINED, Access::TRANSFER_DST);
                    device.raw().cmd_clear_color_image(command, image, Access::TRANSFER_DST.layout, &color, std::slice::from_ref(&range));
                    barrier(device, command, image, range, Access::TRANSFER_DST, Access::FRAGMENT_READ);
                }
            }
        }
        Ok(())
    }
}

fn limits(device: &Device) -> AtlasLimits {
    let hardware = &device.properties().limits;
    AtlasLimits { max_dimension: hardware.max_image_dimension2_d.min(16_384), max_layers: hardware.max_image_array_layers.min(2) }
}

fn collect_arrays(arrays: &mut HashSet<ArrayId>, binding: &SampleBinding) {
    match binding {
        SampleBinding::Missing => (),
        SampleBinding::Glyph(region) | SampleBinding::Image(region) => {
            arrays.insert(region.array);
        }
        SampleBinding::Path(tiles) => arrays.extend(tiles.iter().map(|tile| tile.region.array)),
    }
}

fn make_atlas(device: &Arc<Device>, array: AtlasArray) -> Result<Texture, String> {
    let format = match array.family {
        AtlasFamily::Mask => vk::Format::R8_UNORM,
        AtlasFamily::GlyphOutline => vk::Format::R8G8B8A8_UNORM,
        AtlasFamily::Glyph | AtlasFamily::Image => vk::Format::R8G8B8A8_SRGB,
    };
    Texture::array(device, array.size, format, USAGE, array.layers, u32::from(array.max_lod) + 1)
}

fn copy_alignment(device: &Device) -> usize {
    usize::try_from(device.properties().limits.optimal_buffer_copy_offset_alignment).unwrap_or(4).max(4)
}

fn copy_pixels(upload: &AtlasUpload) -> &[u8] {
    let span = (upload.size[1] as usize - 1) * upload.stride as usize + upload.row_bytes as usize;
    &upload.pixels[upload.offset..upload.offset + span]
}

fn copy_region(upload: &AtlasUpload) -> vk::BufferImageCopy2<'static> {
    let [width, height] = upload.size;
    let texel_size = upload.row_bytes / width;
    debug_assert!(upload.stride.is_multiple_of(texel_size));
    vk::BufferImageCopy2::default()
        .buffer_row_length(upload.stride / texel_size)
        .image_subresource(
            vk::ImageSubresourceLayers::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .mip_level(u32::from(upload.level))
                .base_array_layer(u32::from(upload.layer))
                .layer_count(1),
        )
        .image_offset(vk::Offset3D { x: upload.origin[0] as i32, y: upload.origin[1] as i32, z: 0 })
        .image_extent(vk::Extent3D { width, height, depth: 1 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Instance, ring::FrameRing};
    use octara_model::{geometry::Rect, identity::NodeId, image::Image, memory::MemoryPressure, paint::ImagePaint};
    use octara_render::plan::DrawSample;
    use std::num::NonZeroU64;

    #[test]
    fn strided_mip_uploads_reserve_only_the_referenced_bytes() {
        let upload = AtlasUpload {
            array: ArrayId(NonZeroU64::MIN),
            layer: 1,
            level: 2,
            origin: [5, 6],
            size: [2, 2],
            pixels: (0..64).collect(),
            stride: 16,
            offset: 4,
            row_bytes: 8,
        };
        assert_eq!(copy_pixels(&upload), (4..28).collect::<Vec<_>>());
        let region = copy_region(&upload);
        assert_eq!(region.buffer_row_length, 4);
        assert_eq!(region.image_subresource.mip_level, 2);
        assert_eq!(region.image_subresource.base_array_layer, 1);
        assert_eq!(region.image_offset.x, 5);
        assert_eq!(region.image_extent.height, 2);
    }

    #[test]
    fn atlas_uploads_survive_submission_retry_and_reclaim_cold_images() {
        let device = match Instance::new().and_then(|instance| Device::new(instance, None)) {
            Ok(device) => device,
            Err(error) => {
                assert!(std::env::var_os("OCTARA_REQUIRE_GPU").is_none(), "{error}");
                return;
            }
        };
        let mut ring = FrameRing::new(device.clone()).unwrap();
        let mut atlas = Atlases::default();
        let bounds = Rect::new(0.0, 0.0, 2.0, 1.0);
        let image = ImagePaint {
            source: NodeId::default(),
            image: Image::rgba(2, 1, [255, 0, 0, 255, 0, 255, 0, 255]).sample(),
            rect: bounds,
            bounds,
            radius: [0.0; 4],
            opacity: 1.0,
        };
        let resources = ResourcePlan { samples: vec![DrawSample::Image(image.clone()), DrawSample::Image(image)], ..Default::default() };

        let staged_upload_bytes = atlas.prepare(&device, &resources, &[]).unwrap().upload_bytes;
        assert!(staged_upload_bytes >= 8);
        let reservation = atlas.upload_reservation(&device).unwrap();
        ring.ensure_capacity(reservation).unwrap();
        let mut frame = ring.begin().unwrap();
        atlas.record_uploads(&device, &mut frame).unwrap();
        drop(frame);
        atlas.finish_frame(false);
        assert_eq!(atlas.resident_bytes(), 0);

        let retry = atlas.prepare(&device, &resources, &[]).unwrap();
        assert_eq!(retry.upload_bytes, staged_upload_bytes);
        let [SampleBinding::Image(first), SampleBinding::Image(second)] = retry.samples else { panic!("expected two image bindings") };
        assert!(first == second);
        let first_array = first.array;
        let mut frame = ring.begin().unwrap();
        atlas.record_uploads(&device, &mut frame).unwrap();
        // SAFETY: The frame retains all upload and atlas resources and needs no external waits.
        let first_submission = unsafe { frame.submit(&[], &[]) }.unwrap();
        atlas.finish_frame(true);

        let warm = atlas.prepare(&device, &resources, &[]).unwrap();
        assert_eq!(warm.upload_bytes, 0);
        let [SampleBinding::Image(region), ..] = warm.samples else { panic!("expected a retained image binding") };
        assert_eq!(region.array, first_array);
        let mut frame = ring.begin().unwrap();
        atlas.record_uploads(&device, &mut frame).unwrap();
        // SAFETY: The warm recording has retained the textures and sampler as well.
        let warm_submission = unsafe { frame.submit(&[], &[]) }.unwrap();
        atlas.finish_frame(true);
        assert!(warm_submission.value() > first_submission.value());

        atlas.prepare(&device, &ResourcePlan::default(), &[]).unwrap();
        atlas.finish_frame(false);
        atlas.trim_memory(&mut CacheTrim::new(MemoryPressure::Critical, false));
        assert_eq!(atlas.resident_bytes(), 0);
        warm_submission.wait().unwrap();
    }
}
