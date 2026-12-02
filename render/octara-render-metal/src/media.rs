//! GPU preparation for ordinary RGBA images and the output color specialization.

use crate::{
    MetalError,
    extensions::ProfileStage,
    submit::{
        ComputeEncoder, Fence, FrameEncoder, Prepared, Queue, SubmitResult, SubmitStatus,
        metal3::Metal3Frame,
        metal4::{Metal4Queue, Metal4Window},
    },
    target::{self, Device, Library, Texture},
};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
use objc2_metal::*;
use std::{
    collections::VecDeque,
    ptr::{self, NonNull},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

const HEAP_SIZE: usize = 4 * 1024 * 1024;
const SMALL_IMAGE_LIMIT: usize = 128;

pub(crate) struct PreparedImage {
    pub(crate) texture: Texture,
    batch: u64,
}

struct ImageUpload {
    source: Texture,
    target: Texture,
    size: MTLSize,
}

enum TransferQueue {
    Metal3 { queue: Retained<ProtocolObject<dyn MTLCommandQueue>>, readiness: Arc<ImageReadiness> },
    Metal4 { queue: Metal4Queue, reusable: Option<Box<Metal4Window>> },
}

/// The Metal 3 queue's explicit producer dependency for bindless textures.
pub(crate) struct ImageReadiness {
    event: Retained<ProtocolObject<dyn MTLSharedEvent>>,
    submitted: AtomicU64,
    retired: AtomicU64,
}

// SAFETY: Shared Metal events synchronize host threads and GPU queues. The
// handoff between the asset writer and each recording uses release/acquire.
unsafe impl Send for ImageReadiness {}
unsafe impl Sync for ImageReadiness {}

impl ImageReadiness {
    fn new(device: &Device) -> Result<Self, MetalError> {
        let event = device.newSharedEvent().ok_or("Could not create the Metal image upload timeline")?;
        Ok(Self { event, submitted: AtomicU64::new(0), retired: AtomicU64::new(0) })
    }

    pub(crate) fn encode_wait(&self, frame: &impl FrameEncoder) {
        let submitted = self.submitted.load(Ordering::Acquire);
        if self.retired.load(Ordering::Acquire) < submitted {
            frame.wait_event(&self.event, submitted);
        }
    }

    fn complete(&self, batch: u64, result: SubmitResult) {
        if result.is_err() && self.event.signaledValue() < batch {
            self.event.setSignaledValue(batch);
        }
        self.retired.fetch_max(batch, Ordering::Release);
    }
}

pub(crate) struct ImageResources {
    transfers: TransferQueue,
    prepare: Retained<ProtocolObject<dyn MTLComputePipelineState>>,
    heaps: Vec<Retained<ProtocolObject<dyn MTLHeap>>>,
    pending: Vec<ImageUpload>,
    in_flight: VecDeque<(u64, Prepared)>,
    submitted: u64,
    retired: u64,
}

impl ImageResources {
    pub(crate) fn new(device: &Device, queue: Queue, library: &Library) -> Result<Self, MetalError> {
        let function =
            library.newFunctionWithName(&NSString::from_str("octara_prepare_image")).ok_or("Missing Metal image preparation kernel")?;
        let prepare = device.newComputePipelineStateWithFunction_error(&function).map_err(|error| error.to_string())?;
        let transfers = match queue {
            Queue::Metal3(queue) => TransferQueue::Metal3 { queue, readiness: Arc::new(ImageReadiness::new(device)?) },
            Queue::Metal4(queue) => TransferQueue::Metal4 { queue, reusable: None },
        };
        Ok(Self { transfers, prepare, heaps: Vec::new(), pending: Vec::new(), in_flight: VecDeque::new(), submitted: 0, retired: 0 })
    }

    pub(crate) fn readiness(&self) -> Option<Arc<ImageReadiness>> {
        match &self.transfers {
            TransferQueue::Metal3 { readiness, .. } => Some(readiness.clone()),
            TransferQueue::Metal4 { .. } => None,
        }
    }

    pub(crate) fn trim_empty_heaps(&mut self) {
        if self.in_flight.is_empty()
            && let TransferQueue::Metal4 { reusable, .. } = &mut self.transfers
        {
            *reusable = None;
        }
        self.heaps.retain(|heap| heap.usedSize() != 0);
    }

    pub(crate) fn release_unused(&mut self, image: &PreparedImage) -> bool {
        image.batch <= self.retired || self.discard_unsubmitted(image)
    }

    pub(crate) fn discard_unsubmitted(&mut self, image: &PreparedImage) -> bool {
        if image.batch <= self.submitted {
            return false;
        }
        self.pending.retain(|upload| !ptr::eq(&*upload.target, &*image.texture));
        true
    }

    pub(crate) fn reap(&mut self) {
        while self.in_flight.front().is_some_and(|(_, command)| match command {
            Prepared::Metal3(command) => matches!(command.status(), SubmitStatus::Completed | SubmitStatus::Failed),
            Prepared::Metal4(command) => command.transfer_retired(),
        }) {
            let (batch, command) = self.in_flight.pop_front().expect("retired image transfer");
            if let Prepared::Metal4(command) = &command {
                command.release_transfer_resources();
            }
            self.retired = batch;
        }
    }

    pub(crate) fn flush(&mut self) -> Result<(), MetalError> {
        if self.pending.is_empty() {
            return Ok(());
        }
        self.reap();
        let batch = self.submitted.checked_add(1).ok_or("Metal image upload timeline exhausted")?;
        let prepared = match &mut self.transfers {
            TransferQueue::Metal3 { queue, readiness } => {
                let frame = Metal3Frame::new(queue)?;
                readiness.encode_wait(&frame);
                let fence = self.prepare.device().newFence().ok_or("Could not create a Metal image preparation fence")?;
                encode_uploads(&frame, &self.prepare, &self.pending, Some(&fence))?;
                frame.signal_event(&readiness.event, batch);
                let prepared = frame.finish()?;
                let completion = readiness.clone();
                prepared.submit(None, false, Some(move |result| completion.complete(batch, result)))?;
                readiness.submitted.store(batch, Ordering::Release);
                Prepared::Metal3(prepared)
            }
            TransferQueue::Metal4 { queue, reusable } => {
                let device = self.prepare.device();
                if reusable.is_none() {
                    *reusable = Some(Box::new(Metal4Window::new(&device)?));
                }
                let reusable = reusable.as_ref().expect("Metal image upload slots");
                let overflow;
                let lane = if reusable.is_available() {
                    reusable
                } else {
                    // A new batch can arrive before both shared slots have retired.
                    // The submitted command owns its slot from this temporary lane.
                    overflow = Metal4Window::new(&device)?;
                    &overflow
                };
                let frame = lane.begin(queue)?;
                for upload in &self.pending {
                    frame.retain_allocation(ProtocolObject::from_ref(&*upload.source));
                    frame.retain_allocation(ProtocolObject::from_ref(&*upload.target));
                }
                encode_uploads(&frame, &self.prepare, &self.pending, None)?;
                let prepared = frame.finish()?;
                prepared.submit(None, false, None::<fn(SubmitResult)>)?;
                // The shared asset lock keeps these textures private until after
                // their GPU readiness event is ordered before later submissions.
                prepared.order_consumers();
                Prepared::Metal4(prepared)
            }
        };
        self.submitted = batch;
        self.in_flight.push_back((batch, prepared));
        self.pending.clear();
        Ok(())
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

        let batch = self.submitted.checked_add(1).ok_or("Metal image upload timeline exhausted")?;
        self.pending.push(ImageUpload { source, target: image.clone(), size: grid });
        Ok(PreparedImage { texture: image, batch })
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

fn encode_uploads(
    frame: &impl FrameEncoder,
    pipeline: &ProtocolObject<dyn MTLComputePipelineState>,
    uploads: &[ImageUpload],
    fence: Option<&Fence>,
) -> Result<(), MetalError> {
    let encoder = frame.compute(None, ProfileStage::Prepare)?;
    encoder.set_pipeline(pipeline);
    for upload in uploads {
        encoder.set_texture(0, &upload.source);
        encoder.set_texture(1, &upload.target);
        encoder.dispatch_threads(upload.size, MTLSize { width: 8, height: 8, depth: 1 });
    }
    if let Some(fence) = fence {
        // Small images live on untracked heaps. Metal 3 blit encoders wait
        // explicitly for the compute pass that writes these base levels.
        encoder.update_fence(fence);
    }
    encoder.finish();
    for upload in uploads {
        if upload.target.mipmapLevelCount() > 1 {
            frame.generate_mipmaps(&upload.target, fence)?;
        }
    }
    Ok(())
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
