//! GPU preparation for ordinary RGBA images and the output color specialization.

use crate::{
    MetalError,
    target::{self, Command, Device, Library, Queue, Texture},
};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
use objc2_metal::*;
use std::ptr::NonNull;

const HEAP_SIZE: usize = 4 * 1024 * 1024;
const SMALL_IMAGE_LIMIT: usize = 128;

pub(crate) struct PreparedImage {
    pub(crate) texture: Texture,
    command: Retained<Command>,
}

impl PreparedImage {
    pub(crate) fn ready(&self) -> bool {
        matches!(self.command.status(), MTLCommandBufferStatus::Completed | MTLCommandBufferStatus::Error)
    }
}

pub(crate) struct ImageResources {
    queue: Retained<Queue>,
    prepare: Retained<ProtocolObject<dyn MTLComputePipelineState>>,
    heaps: Vec<Retained<ProtocolObject<dyn MTLHeap>>>,
}

impl ImageResources {
    pub(crate) fn new(device: &Device, queue: Retained<Queue>, library: &Library) -> Result<Self, MetalError> {
        let function =
            library.newFunctionWithName(&NSString::from_str("octara_prepare_image")).ok_or("Missing Metal image preparation kernel")?;
        let prepare = device.newComputePipelineStateWithFunction_error(&function).map_err(|error| error.to_string())?;
        Ok(Self { queue, prepare, heaps: Vec::new() })
    }

    pub(crate) fn trim_empty_heaps(&mut self) {
        self.heaps.retain(|heap| heap.usedSize() != 0);
    }

    pub(crate) fn prepare(&mut self, device: &Device, width: usize, height: usize, pixels: &[u8]) -> Result<PreparedImage, MetalError> {
        let row = width.checked_mul(4).ok_or("Metal image row size overflowed")?;
        if row.checked_mul(height) != Some(pixels.len()) || pixels.is_empty() {
            return Err("Metal image data has an invalid extent or byte count".into());
        }

        let source =
            target::texture(device, MTLPixelFormat::RGBA8Unorm_sRGB, width, height, MTLStorageMode::Shared, MTLTextureUsage::ShaderRead)?;
        let grid = MTLSize { width, height, depth: 1 };
        let region = MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: grid };
        // SAFETY: The source is mapped here and the validated slice covers the entire image.
        unsafe { source.replaceRegion_mipmapLevel_withBytes_bytesPerRow(region, 0, NonNull::from_ref(&pixels[0]).cast(), row) };
        let mipmapped = width > 1 || height > 1;
        // SAFETY: The dimensions are nonzero and the texture is used as a 2D GPU image.
        let descriptor = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::RGBA16Float,
                width,
                height,
                mipmapped,
            )
        };
        descriptor.setStorageMode(MTLStorageMode::Private);
        descriptor.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite);
        let image = if width.max(height) <= SMALL_IMAGE_LIMIT {
            self.small_texture(device, &descriptor)?
        } else {
            device.newTextureWithDescriptor(&descriptor).ok_or("Could not allocate a prepared Metal image")?
        };

        let command = self.queue.commandBuffer().ok_or("Could not allocate the Metal image preparation command")?;
        let encoder = command.computeCommandEncoder().ok_or("Could not encode Metal image preparation")?;
        encoder.setComputePipelineState(&self.prepare);
        // SAFETY: The texture arguments match the kernel, and each thread writes a unique pixel.
        unsafe {
            encoder.setTexture_atIndex(Some(&source), 0);
            encoder.setTexture_atIndex(Some(&image), 1);
            encoder.dispatchThreads_threadsPerThreadgroup(grid, MTLSize { width: 8, height: 8, depth: 1 });
        }
        encoder.endEncoding();
        if mipmapped {
            let blit = command.blitCommandEncoder().ok_or("Could not encode Metal image mipmaps")?;
            blit.generateMipmapsForTexture(&image);
            blit.endEncoding();
        }
        // Window render commands follow image uploads on the same queue.
        command.commit();
        Ok(PreparedImage { texture: image, command })
    }

    fn small_texture(&mut self, device: &Device, descriptor: &MTLTextureDescriptor) -> Result<Texture, MetalError> {
        let capacity = device.heapTextureSizeAndAlignWithDescriptor(descriptor);
        for heap in &self.heaps {
            if heap.maxAvailableSizeWithAlignment(capacity.align) >= capacity.size {
                return heap.newTextureWithDescriptor(descriptor).ok_or_else(|| "Could not allocate a Metal heap image".into());
            }
        }
        let info = MTLHeapDescriptor::new();
        info.setStorageMode(MTLStorageMode::Private);
        info.setSize(HEAP_SIZE.max(capacity.size));
        let heap = device.newHeapWithDescriptor(&info).ok_or("Could not allocate the shared Metal image heap")?;
        let image = heap.newTextureWithDescriptor(descriptor).ok_or("Could not initialize a Metal heap image")?;
        self.heaps.push(heap);
        Ok(image)
    }
}

/// Compile an entry that uses the output color-space function constant.
pub(crate) fn display_function(
    library: &Library,
    name: &str,
    format: MTLPixelFormat,
) -> Result<Retained<ProtocolObject<dyn MTLFunction>>, MetalError> {
    let constants = MTLFunctionConstantValues::new();
    let p3 = format == MTLPixelFormat::RGBA16Float;
    // SAFETY: The shader declares this function constant as a Metal bool.
    unsafe { constants.setConstantValue_type_atIndex(NonNull::from(&p3).cast(), MTLDataType::Bool, 0) };
    library
        .newFunctionWithName_constantValues_error(&NSString::from_str(name), &constants)
        .map_err(|error| format!("Could not specialize Metal shader {name}: {error}").into())
}
