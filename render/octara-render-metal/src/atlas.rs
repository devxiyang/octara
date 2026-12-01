//! Metal texture resources and submission lifetime for the shared atlas.

#[cfg(all(test, target_os = "macos"))]
mod tests;
mod upload;

use super::residency::Allocation;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::{
    MTLCommandBuffer, MTLCommandBufferStatus, MTLDevice, MTLPixelFormat, MTLStorageMode, MTLTexture, MTLTextureDescriptor, MTLTextureType,
    MTLTextureUsage,
};
use octara_model::memory::CacheTrim;
use octara_render::plan::atlas::{AtlasAllocator, AtlasArray, AtlasFamily, AtlasHandle, AtlasLimits, AtlasSampleScratch};
use octara_render::plan::{ArrayId, BINDLESS_ARRAY, MAX_TEXTURE_INDICES, ResourcePlan, TextureIndices};
use std::collections::HashMap;

pub(crate) use octara_render::plan::atlas::SampleBinding;

const LIMITS: AtlasLimits = AtlasLimits { max_dimension: 16_384, max_layers: 2 };

#[cfg(all(test, target_os = "macos"))]
pub(crate) struct PreparedSamples {
    pub(crate) samples: Vec<SampleBinding>,
    pub(crate) handles: Vec<Option<AtlasHandle>>,
    pub(crate) atlas_bytes: u64,
    pub(crate) upload_bytes: u64,
}

#[derive(Default)]
pub(crate) struct Atlases {
    allocator: AtlasAllocator,
    arrays: HashMap<ArrayId, Retained<ProtocolObject<dyn MTLTexture>>>,
    writers: Vec<Retained<ProtocolObject<dyn MTLCommandBuffer>>>,
    indices: TextureIndices,
    table: Option<crate::ring::Buffer>,
    table_dirty: bool,
    allocations_changed: bool,
}

impl Atlases {
    pub(crate) fn take_allocations_changed(&mut self) -> bool {
        std::mem::take(&mut self.allocations_changed)
    }

    pub(crate) fn allocations(&self) -> impl Iterator<Item = &Allocation> {
        self.arrays
            .values()
            .map(|texture| ProtocolObject::from_ref(&**texture))
            .chain(self.table.iter().map(|buffer| ProtocolObject::from_ref(&**buffer)))
    }

    /// Checks residency without pinning. Handles must belong to this atlas identity.
    pub(crate) fn validate_handles(&self, handles: &[AtlasHandle]) -> bool {
        handles.iter().all(|&handle| self.allocator.validate_handle(handle).is_some())
    }

    #[cfg(all(test, target_os = "macos"))]
    fn prepare(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
        resources: &ResourcePlan,
    ) -> Result<PreparedSamples, String> {
        self.prepare_with_handles(device, command_buffer, resources, &[])
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn prepare_with_handles(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
        resources: &ResourcePlan,
        hints: &[Option<AtlasHandle>],
    ) -> Result<PreparedSamples, String> {
        self.prepare_with_cached_handles(device, command_buffer, resources, hints, &[])
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn prepare_with_cached_handles(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        command: &ProtocolObject<dyn MTLCommandBuffer>,
        resources: &ResourcePlan,
        hints: &[Option<AtlasHandle>],
        cached: &[AtlasHandle],
    ) -> Result<PreparedSamples, String> {
        let mut scratch = AtlasSampleScratch::default();
        let (atlas_bytes, upload_bytes) = self.prepare_into(device, command, resources, (hints, cached), &mut scratch)?;
        Ok(PreparedSamples { samples: scratch.bindings().to_vec(), handles: scratch.handles().to_vec(), atlas_bytes, upload_bytes })
    }

    /// Pins retained samples, then resolves current samples into worker-owned storage.
    pub(crate) fn prepare_into(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        command: &ProtocolObject<dyn MTLCommandBuffer>,
        resources: &ResourcePlan,
        handles: (&[Option<AtlasHandle>], &[AtlasHandle]),
        scratch: &mut AtlasSampleScratch,
    ) -> Result<(u64, u64), String> {
        if !command.retainedReferences() {
            return Err("Metal atlas uploads require a command buffer with retained references".into());
        }
        self.allocator.begin_frame();
        let result = self.prepare_frame(device, command, resources, handles, LIMITS, scratch);
        self.finish_frame();
        let metrics = result?;
        self.refresh_table(device)?;
        Ok(metrics)
    }

    pub(crate) fn texture(&self, array: ArrayId) -> &ProtocolObject<dyn MTLTexture> {
        &self.arrays[&array]
    }

    pub(crate) fn indices(&self) -> &TextureIndices {
        &self.indices
    }

    pub(crate) fn declare_reads(&self, encoder: &crate::target::Encoder) {
        use objc2_metal::{MTLRenderCommandEncoder, MTLRenderStages, MTLResourceUsage};
        for texture in self.arrays.values() {
            encoder.useResource_usage_stages(ProtocolObject::from_ref(&**texture), MTLResourceUsage::Read, MTLRenderStages::Fragment);
        }
    }

    pub(crate) fn bind(&self, encoder: &crate::target::Encoder, array: ArrayId) {
        use objc2_metal::MTLRenderCommandEncoder;
        let indexed = array == BINDLESS_ARRAY;
        let texture = if indexed { self.arrays.values().next().map(|texture| &**texture) } else { Some(self.texture(array)) };
        // SAFETY: The table is immutable for the lifetime of this encoding. The
        // queue residency set retains its referenced textures through GPU completion.
        unsafe {
            encoder.setFragmentBuffer_offset_atIndex(self.table.as_deref(), 0, 14);
            encoder.setFragmentTexture_atIndex(texture, 1);
        }
        crate::target::fragment_bytes(encoder, &u32::from(indexed), 15);
    }

    fn refresh_table(&mut self, device: &crate::target::Device) -> Result<(), String> {
        use objc2_metal::{MTLBuffer, MTLResourceID, MTLResourceOptions};
        if !self.table_dirty && self.table.is_some() {
            return Ok(());
        }
        let slots = self.indices.slots();
        let len = MAX_TEXTURE_INDICES;
        let bytes = len * size_of::<MTLResourceID>();
        let buffer = device
            .newBufferWithLength_options(bytes, MTLResourceOptions::StorageModeShared)
            .ok_or("Could not allocate Metal texture argument buffer")?;
        // SAFETY: These are the GPU resource IDs defined for the Metal Tier 2
        // argument buffer layout. This new shared buffer has no GPU readers.
        unsafe {
            let entries = buffer.contents().cast::<MTLResourceID>().as_ptr();
            std::ptr::write_bytes(entries, 0, len);
            for (index, array) in slots.iter().take(len).enumerate() {
                if let Some(array) = array {
                    entries.add(index).write(self.texture(*array).gpuResourceID());
                }
            }
        }
        self.table = Some(buffer);
        self.table_dirty = false;
        self.allocations_changed = true;
        Ok(())
    }

    pub(crate) fn resident_bytes(&self) -> u64 {
        self.allocator.retained_bytes()
    }

    fn prepare_frame(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
        resources: &ResourcePlan,
        handles: (&[Option<AtlasHandle>], &[AtlasHandle]),
        limits: AtlasLimits,
        scratch: &mut AtlasSampleScratch,
    ) -> Result<(u64, u64), String> {
        let (hints, cached) = handles;
        for &handle in cached {
            self.allocator
                .pin_handle(handle)
                .map_err(|error| error.to_string())?
                .ok_or("Metal atlas cached handle is no longer resident")?;
        }
        self.allocator.prepare_samples_into(limits, &resources.samples, hints, scratch).map_err(|error| error.to_string())?;
        for &array in self.allocator.new_arrays() {
            self.arrays.insert(array.id, create_array(device, array)?);
            self.allocations_changed = true;
            self.indices.insert(array.id);
            self.table_dirty = true;
        }
        let atlas_bytes = self.allocator.frame_bytes();
        let upload_bytes = self.allocator.upload_bytes();
        if upload_bytes != 0 {
            upload::encode(device, command_buffer, self, self.allocator.uploads())?;
            if !self.writers.iter().any(|writer| std::ptr::eq(&**writer, command_buffer)) {
                // SAFETY: the borrowed command buffer is a live, retainable Objective-C object.
                let writer = unsafe { Retained::retain(std::ptr::from_ref(command_buffer).cast_mut()) }.expect("live Metal command buffer");
                self.writers.push(writer);
            }
        }
        self.allocator.commit_uploads();
        Ok((atlas_bytes, upload_bytes))
    }

    fn finish_frame(&mut self) {
        // An unsuccessful preparation discards its provisional placements. Committed
        // neighbors remain usable, including when the frame exceeds its atlas budget.
        self.allocator.finish_frame_realtime();
        self.retire_arrays();
    }

    pub(crate) fn trim_memory(&mut self, trim: &mut CacheTrim<'_>) {
        self.allocator.trim_memory(trim);
        self.retire_arrays();
    }

    fn retire_arrays(&mut self) {
        for array in self.allocator.retired_arrays() {
            self.allocations_changed |= self.arrays.remove(&array).is_some();
            self.indices.remove(array);
            self.table_dirty = true;
        }
    }

    /// Invalidates cached samples when a recorded upload never became usable.
    pub(crate) fn retire_invalid_writes(&mut self, current: &ProtocolObject<dyn MTLCommandBuffer>) -> bool {
        let mut invalid = false;
        self.writers.retain(|writer| {
            if std::ptr::eq(&**writer, current) {
                return true;
            }
            match writer.status() {
                MTLCommandBufferStatus::Committed | MTLCommandBufferStatus::Scheduled => true,
                MTLCommandBufferStatus::Completed => false,
                _ => {
                    invalid = true;
                    false
                }
            }
        });
        if invalid {
            self.clear();
        }
        invalid
    }

    pub(crate) fn identity(&self) -> octara_render::plan::atlas::AtlasIdentity {
        self.allocator.identity()
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.allocator.epoch()
    }

    pub(crate) fn clear(&mut self) {
        self.allocator.clear();
        self.allocations_changed |= !self.arrays.is_empty() || self.table.is_some();
        self.arrays.clear();
        self.indices.clear();
        self.table = None;
        self.table_dirty = true;
        self.writers.clear();
    }
}

fn create_array(device: &ProtocolObject<dyn MTLDevice>, array: AtlasArray) -> Result<Retained<ProtocolObject<dyn MTLTexture>>, String> {
    let format = match array.family {
        AtlasFamily::Mask => MTLPixelFormat::R8Unorm,
        AtlasFamily::GlyphOutline => MTLPixelFormat::RGBA8Unorm,
        AtlasFamily::Glyph | AtlasFamily::Image => MTLPixelFormat::RGBA8Unorm_sRGB,
    };
    // SAFETY: the planner bounds the extent and mip count and uses at most two slices.
    let descriptor = unsafe {
        let descriptor = MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            format,
            array.size[0] as usize,
            array.size[1] as usize,
            array.max_lod != 0,
        );
        descriptor.setTextureType(MTLTextureType::Type2DArray);
        descriptor.setArrayLength(array.layers as usize);
        descriptor.setMipmapLevelCount(usize::from(array.max_lod) + 1);
        descriptor
    };
    descriptor.setStorageMode(MTLStorageMode::Private);
    descriptor.setUsage(MTLTextureUsage::ShaderRead);
    device.newTextureWithDescriptor(&descriptor).ok_or_else(|| "Could not allocate Metal atlas texture array".into())
}
