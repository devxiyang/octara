//! Zero-copy Metal views of externally produced images.

use crate::target::{Command, Device, Texture};
use block2::RcBlock;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_core_foundation::{CFRetained, CFString};
use objc2_core_video::{
    CVMetalTexture, CVMetalTextureCache, CVMetalTextureGetTexture, CVPixelBuffer, CVPixelBufferGetHeight, CVPixelBufferGetIOSurface,
    CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth, CVReturn, kCVPixelFormatType_32BGRA as PIXEL_FORMAT_BGRA8,
    kCVPixelFormatType_32RGBA as PIXEL_FORMAT_RGBA8, kCVPixelFormatType_64RGBAHalf as PIXEL_FORMAT_RGBA16_FLOAT, kCVReturnSuccess,
};
use objc2_io_surface::IOSurfaceRef;
use objc2_metal::*;
use octara_model::image::{ExternalTextureHandle, ExternalTextureKind, VideoColor, VideoPrimaries, VideoTransfer, YcbcrMatrix};
use std::{
    num::NonZeroU64,
    ptr::{self, NonNull},
    sync::{Mutex, MutexGuard},
};

/// A value on a shareable Metal timeline.
#[derive(Clone, Debug)]
pub struct MetalTextureFence {
    event: Retained<ProtocolObject<dyn MTLSharedEvent>>,
    value: NonZeroU64,
}

impl MetalTextureFence {
    pub fn new(event: Retained<ProtocolObject<dyn MTLSharedEvent>>, value: NonZeroU64) -> Self {
        Self { event, value }
    }

    pub fn event(&self) -> &ProtocolObject<dyn MTLSharedEvent> {
        &self.event
    }

    pub fn value(&self) -> NonZeroU64 {
        self.value
    }

    /// Waits for this value on the GPU. Supply an open command buffer with no active encoder.
    pub fn encode_wait(&self, command: &Command) {
        command.encodeWaitForEvent_value(ProtocolObject::from_ref(&*self.event), self.value.get());
    }

    /// Signals this value on the GPU. Supply an open command buffer with no active encoder.
    pub fn encode_signal(&self, command: &Command) {
        command.encodeSignalEvent_value(ProtocolObject::from_ref(&*self.event), self.value.get());
    }

    fn is_signaled(&self) -> bool {
        self.event.signaledValue() >= self.value.get()
    }
}

/// Exposes a retained, shader-readable 2D color texture to the Metal compositor.
///
/// The texture must contain premultiplied linear-sRGB samples after Metal's pixel-format
/// decoding, with the first row at the top. Synchronize producer writes before Octara
/// reads the texture and wait for the compositor to finish before reusing its pixels.
pub fn external_texture_from_metal(texture: Retained<ProtocolObject<dyn MTLTexture>>) -> Result<ExternalTextureHandle, String> {
    image(texture, None, None)
}

/// Imports a Metal texture whose first frame becomes readable at `ready`.
///
/// The initial revision is 1. Use [`publish_metal_texture_frame`] before reusing
/// the texture for each subsequent revision. The texture follows the format
/// and color requirements of [`external_texture_from_metal`].
pub fn external_texture_from_metal_with_fence(
    texture: Retained<ProtocolObject<dyn MTLTexture>>,
    ready: MetalTextureFence,
) -> Result<ExternalTextureHandle, String> {
    image(texture, None, Some(ready))
}

/// Creates a Metal texture view of a packed RGB IOSurface on the compositor's device.
///
/// The pixel format describes the surface's layout and must match its format if tagged.
/// The surface stays in use for the lifetime of the handle and any frame sampling it.
/// The producer synchronizes pixel writes and follows the same color convention as
/// [`external_texture_from_metal`].
pub fn external_texture_from_iosurface(
    device: &ProtocolObject<dyn MTLDevice>,
    surface: &IOSurfaceRef,
    format: MTLPixelFormat,
) -> Result<ExternalTextureHandle, String> {
    external_texture_from_metal(iosurface(device, surface, format)?)
}

/// Imports an IOSurface view with the same frame handoff as [`external_texture_from_metal_with_fence`].
pub fn external_texture_from_iosurface_with_fence(
    device: &ProtocolObject<dyn MTLDevice>,
    surface: &IOSurfaceRef,
    format: MTLPixelFormat,
    ready: MetalTextureFence,
) -> Result<ExternalTextureHandle, String> {
    external_texture_from_metal_with_fence(iosurface(device, surface, format)?, ready)
}

fn iosurface(device: &Device, surface: &IOSurfaceRef, format: MTLPixelFormat) -> Result<Texture, String> {
    let bytes_per_pixel = packed_format(surface.pixel_format(), format)?;
    let width = surface.width();
    let height = surface.height();
    if width == 0 || height == 0 || surface.plane_count() != 0 || surface.bytes_per_element() != bytes_per_pixel {
        return Err("Octara Metal requires a nonempty packed RGB IOSurface".into());
    }
    // The surface supplies validated 2D dimensions and its compatible color format.
    let descriptor =
        unsafe { MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(format, width, height, false) };
    descriptor.setStorageMode(MTLStorageMode::Shared);
    descriptor.setUsage(MTLTextureUsage::ShaderRead);
    device
        .newTextureWithDescriptor_iosurface_plane(&descriptor, surface, 0)
        .ok_or_else(|| "Could not create an Octara Metal IOSurface view".into())
}

/// Reusable Core Video texture cache for one Metal device.
pub struct MetalTextureCache(CFRetained<CVMetalTextureCache>);

impl MetalTextureCache {
    /// Creates a Core Video cache on the device Octara will use to sample its textures.
    pub fn new(device: &ProtocolObject<dyn MTLDevice>) -> Result<Self, String> {
        let mut cache = ptr::null_mut();
        // All optional dictionaries use defaults and the output points to a writable slot.
        let status = unsafe { CVMetalTextureCache::create(None, None, device, None, NonNull::from(&mut cache)) };
        Ok(Self(created(status, cache, "texture cache")?))
    }

    /// Maps an IOSurface-backed packed RGB pixel buffer without uploading its pixels.
    ///
    /// BGRA8, RGBA8 and RGBA16Float buffers use the corresponding Metal pixel format.
    /// The caller chooses the format's transfer function and supplies premultiplied
    /// linear-sRGB samples after Metal decoding. Synchronize producer writes before
    /// compositing. The picture remains retained until Octara finishes sampling it.
    pub fn texture(&self, pixel_buffer: &CVPixelBuffer, format: MTLPixelFormat) -> Result<ExternalTextureHandle, String> {
        self.import(pixel_buffer, format, None)
    }

    /// Imports a Core Video view with the same frame handoff as [`external_texture_from_metal_with_fence`].
    pub fn texture_with_fence(
        &self,
        pixel_buffer: &CVPixelBuffer,
        format: MTLPixelFormat,
        ready: MetalTextureFence,
    ) -> Result<ExternalTextureHandle, String> {
        self.import(pixel_buffer, format, Some(ready))
    }

    pub(crate) fn planes(&self, pixels: &CVPixelBuffer) -> Result<PlanarImage, String> {
        use objc2_core_video::*;
        #[allow(non_upper_case_globals)]
        let (ten_bit, full_range) = match CVPixelBufferGetPixelFormatType(pixels) {
            kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange => (false, false),
            kCVPixelFormatType_420YpCbCr8BiPlanarFullRange => (false, true),
            kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange => (true, false),
            kCVPixelFormatType_420YpCbCr10BiPlanarFullRange => (true, true),
            format => return Err(format!("Unsupported Core Video plane format {format:#010x}")),
        };
        if CVPixelBufferGetPlaneCount(pixels) != 2 || CVPixelBufferGetIOSurface(Some(pixels)).is_none() {
            return Err("Bi-planar Core Video frames require two IOSurface-backed planes".into());
        }
        let map = |index, format| {
            let mut raw = ptr::null_mut();
            let width = CVPixelBufferGetWidthOfPlane(pixels, index);
            let height = CVPixelBufferGetHeightOfPlane(pixels, index);
            if width == 0 || height == 0 {
                return Err("The Core Video frame has an empty plane".into());
            }
            // SAFETY: This live bi-planar pixel buffer has the validated format and extent.
            let status = unsafe {
                CVMetalTextureCache::create_texture_from_image(
                    None,
                    &self.0,
                    pixels,
                    None,
                    format,
                    width,
                    height,
                    index,
                    NonNull::from(&mut raw),
                )
            };
            let mapped = created(status, raw, "video plane")?;
            let texture = CVMetalTextureGetTexture(&mapped).ok_or("Core Video could not expose a Metal plane")?;
            Ok::<_, String>((mapped, texture))
        };
        let (luma, chroma) = if ten_bit {
            (MTLPixelFormat::R16Unorm, MTLPixelFormat::RG16Unorm)
        } else {
            (MTLPixelFormat::R8Unorm, MTLPixelFormat::RG8Unorm)
        };
        let (y, luminance) = map(0, luma)?;
        let (uv, chrominance) = map(1, chroma)?;
        // SAFETY: The caller is borrowing a live CVPixelBuffer. Retain it until the plane views retire.
        let backing = unsafe { CFRetained::retain(NonNull::from(pixels)) };
        Ok(PlanarImage {
            textures: [luminance, chrominance],
            color: video_color(pixels, full_range),
            ten_bit,
            _mapped: [y, uv],
            _pixels: backing,
        })
    }

    fn import(
        &self,
        pixel_buffer: &CVPixelBuffer,
        format: MTLPixelFormat,
        ready: Option<MetalTextureFence>,
    ) -> Result<ExternalTextureHandle, String> {
        packed_format(CVPixelBufferGetPixelFormatType(pixel_buffer), format)?;
        if CVPixelBufferGetIOSurface(Some(pixel_buffer)).is_none() {
            return Err("Octara Metal requires an IOSurface-backed CVPixelBuffer".into());
        }
        let mut mapped = ptr::null_mut();
        // The color format matches the single packed plane and the output slot is valid.
        let status = unsafe {
            CVMetalTextureCache::create_texture_from_image(
                None,
                &self.0,
                pixel_buffer,
                None,
                format,
                CVPixelBufferGetWidth(pixel_buffer),
                CVPixelBufferGetHeight(pixel_buffer),
                0,
                NonNull::from(&mut mapped),
            )
        };
        let mapped = created(status, mapped, "pixel buffer view")?;
        let texture = CVMetalTextureGetTexture(&mapped).ok_or("Core Video did not return an Octara Metal texture")?;
        // The borrowed CVPixelBuffer is live. The new retained owner can outlive the caller.
        let pixels = unsafe { CFRetained::retain(NonNull::from(pixel_buffer)) };
        image(texture, Some(VideoBacking { _mapped: mapped, _pixels: pixels }), ready)
    }
}

fn packed_format(code: u32, format: MTLPixelFormat) -> Result<usize, String> {
    match (code, format) {
        (0 | PIXEL_FORMAT_BGRA8, MTLPixelFormat::BGRA8Unorm | MTLPixelFormat::BGRA8Unorm_sRGB)
        | (0 | PIXEL_FORMAT_RGBA8, MTLPixelFormat::RGBA8Unorm | MTLPixelFormat::RGBA8Unorm_sRGB) => Ok(4),
        (0 | PIXEL_FORMAT_RGBA16_FLOAT, MTLPixelFormat::RGBA16Float) => Ok(8),
        _ => Err(format!("Octara Metal cannot map packed texture format {code:#010x} as {format:?}")),
    }
}

fn created<T: objc2_core_foundation::Type>(status: CVReturn, value: *mut T, name: &str) -> Result<CFRetained<T>, String> {
    if status != kCVReturnSuccess {
        return Err(format!("Could not create Octara Metal {name} (Core Video status {status})"));
    }
    let value = NonNull::new(value).ok_or_else(|| format!("Core Video did not return an Octara Metal {name}"))?;
    // Both creation APIs transfer a +1 reference on success.
    Ok(unsafe { CFRetained::from_raw(value) })
}

fn video_color(pixels: &CVPixelBuffer, full_range: bool) -> VideoColor {
    use objc2_core_video::*;

    let attachment = |key: &CFString| {
        // SAFETY: The buffer is live, and null requests no attachment mode output.
        unsafe { pixels.attachment(key, ptr::null_mut()) }.and_then(|value| value.downcast::<CFString>().ok())
    };
    // SAFETY: Core Video exports these immutable CFString names for the process lifetime.
    unsafe {
        let matrix = attachment(kCVImageBufferYCbCrMatrixKey);
        let matrix = match matrix.as_deref() {
            Some(matrix) if matrix == kCVImageBufferYCbCrMatrix_ITU_R_601_4 => YcbcrMatrix::Bt601,
            Some(matrix) if matrix == kCVImageBufferYCbCrMatrix_ITU_R_2020 => YcbcrMatrix::Bt2020,
            _ => YcbcrMatrix::Bt709,
        };
        let transfer = attachment(kCVImageBufferTransferFunctionKey);
        let transfer = match transfer.as_deref() {
            Some(transfer) if transfer == kCVImageBufferTransferFunction_sRGB => VideoTransfer::Srgb,
            Some(transfer) if transfer == kCVImageBufferTransferFunction_Linear => VideoTransfer::Linear,
            Some(transfer) if transfer == kCVImageBufferTransferFunction_SMPTE_ST_2084_PQ => VideoTransfer::Pq,
            Some(transfer) if transfer == kCVImageBufferTransferFunction_ITU_R_2100_HLG => VideoTransfer::Hlg,
            _ => VideoTransfer::Bt709,
        };
        let primaries = attachment(kCVImageBufferColorPrimariesKey);
        let primaries = match primaries.as_deref() {
            Some(primaries) if primaries == kCVImageBufferColorPrimaries_P3_D65 => VideoPrimaries::DisplayP3,
            Some(primaries) if primaries == kCVImageBufferColorPrimaries_ITU_R_2020 => VideoPrimaries::Bt2020,
            _ => VideoPrimaries::Srgb,
        };
        VideoColor { matrix, transfer, primaries, full_range }
    }
}

pub(crate) struct PlanarImage {
    pub(crate) textures: [Texture; 2],
    pub(crate) color: VideoColor,
    pub(crate) ten_bit: bool,
    _mapped: [CFRetained<CVMetalTexture>; 2],
    _pixels: CFRetained<CVPixelBuffer>,
}

struct SurfaceBacking(Retained<IOSurfaceRef>);

impl Drop for SurfaceBacking {
    fn drop(&mut self) {
        self.0.decrement_use_count();
    }
}

struct VideoBacking {
    _mapped: CFRetained<CVMetalTexture>,
    _pixels: CFRetained<CVPixelBuffer>,
}

pub(crate) struct MetalImage {
    pub(crate) texture: Texture,
    _surface: Option<SurfaceBacking>,
    _video: Option<VideoBacking>,
    fence: Option<Mutex<PublishedFrame>>,
}

// The backing references only pin lifetime and release on drop. IOSurface use counts
// and Core Foundation reference counts are thread-safe. The Metal texture is shareable.
unsafe impl Send for MetalImage {}
unsafe impl Sync for MetalImage {}

fn image(texture: Texture, video: Option<VideoBacking>, ready: Option<MetalTextureFence>) -> Result<ExternalTextureHandle, String> {
    let usage = texture.usage();
    if texture.textureType() != MTLTextureType::Type2D
        || texture.isFramebufferOnly()
        || texture.storageMode() == MTLStorageMode::Memoryless
        || (usage != MTLTextureUsage::Unknown && !usage.contains(MTLTextureUsage::ShaderRead))
        || !matches!(
            texture.pixelFormat(),
            MTLPixelFormat::BGRA8Unorm
                | MTLPixelFormat::BGRA8Unorm_sRGB
                | MTLPixelFormat::RGBA8Unorm
                | MTLPixelFormat::RGBA8Unorm_sRGB
                | MTLPixelFormat::RGBA16Float
                | MTLPixelFormat::RGB10A2Unorm
                | MTLPixelFormat::BGR10A2Unorm
        )
    {
        return Err("Octara Metal requires a shader-readable 2D texture in a supported RGB format".into());
    }
    let extent = (texture.width() as u32, texture.height() as u32);
    let surface = texture.iosurface().map(|surface| {
        surface.increment_use_count();
        SurfaceBacking(surface)
    });
    let fence = ready.map(|ready| Mutex::new(PublishedFrame { revision: NonZeroU64::MIN, ready, readers: Vec::new() }));
    let fenced = fence.is_some();
    let handle =
        ExternalTextureHandle::new(ExternalTextureKind::Metal, extent, MetalImage { texture, _surface: surface, _video: video, fence });
    if fenced {
        handle.publish_frame(NonZeroU64::MIN);
    }
    Ok(handle)
}

struct PublishedFrame {
    revision: NonZeroU64,
    ready: MetalTextureFence,
    readers: Vec<MetalTextureFence>,
}

/// Publishes the next frame of a group of fenced Metal imports and returns the
/// GPU waits required before overwriting their storage.
///
/// Call this once for all handles a producer command will overwrite, including
/// any imports aliasing the same storage. The revision must advance for every
/// handle. Allocate an unsignaled `ready` value and use a producer queue separate
/// from any queue that consumes these textures. Encode all returned waits before
/// modifying the textures, then signal `ready` after all writes. Submit commands
/// on each producer queue in publication order, and signal increasing values in
/// order on any timeline shared by multiple queues.
/// The compositor can record against the new value as soon as this call returns.
///
/// The returned waits cover the previous producer writes and every compositor
/// command that acquired the previous pixels. Submit or discard each of those
/// compositor commands so the next producer write can proceed. Reads on multiple
/// queues are tracked independently. See [`crate::WindowGpuState::encode`] for
/// the lifetime of an unsubmitted recording.
pub fn publish_metal_texture_frame(
    textures: &[&ExternalTextureHandle],
    revision: NonZeroU64,
    ready: MetalTextureFence,
) -> Result<Vec<MetalTextureFence>, String> {
    if textures.is_empty() || ready.is_signaled() {
        return Err("Publishing a Metal frame requires fenced textures and an unsignaled readiness value".into());
    }
    let states = textures
        .iter()
        .map(|handle| {
            handle
                .downcast_ref::<MetalImage>()
                .and_then(|image| image.fence.as_ref())
                .ok_or("Publishing a Metal frame requires imports with a shared event")
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut states = lock_states(states);
    if states.iter().any(|previous| {
        revision <= previous.revision || (ptr::eq(ready.event(), previous.ready.event()) && ready.value <= previous.ready.value)
    }) {
        return Err("Publishing a Metal frame requires increasing revisions and readiness values".into());
    }

    let mut waits = Vec::new();
    for state in &mut states {
        add_wait(&mut waits, std::mem::replace(&mut state.ready, ready.clone()));
        for reader in state.readers.drain(..).filter(|reader| !reader.is_signaled()) {
            add_wait(&mut waits, reader);
        }
        state.revision = revision;
    }
    for handle in textures {
        handle.publish_frame(revision);
    }
    Ok(waits)
}

fn lock_states(mut states: Vec<&Mutex<PublishedFrame>>) -> Vec<MutexGuard<'_, PublishedFrame>> {
    // Acquire the complete set in a common order so publication cannot split a
    // consumer command between the old and new revisions of a producer batch.
    states.sort_unstable_by_key(|state| ptr::from_ref(*state).addr());
    states.dedup_by(|a, b| ptr::eq(*a, *b));
    states.into_iter().map(|state| state.lock().unwrap_or_else(|e| e.into_inner())).collect()
}

fn add_wait(waits: &mut Vec<MetalTextureFence>, fence: MetalTextureFence) {
    if let Some(existing) = waits.iter_mut().find(|existing| ptr::eq(existing.event(), fence.event())) {
        existing.value = existing.value.max(fence.value);
    } else {
        waits.push(fence);
    }
}

#[derive(Default)]
pub(crate) struct Frame {
    completion: Option<MetalTextureFence>,
}

impl Frame {
    pub(crate) fn begin<'a>(command: &Command, external: impl IntoIterator<Item = &'a ExternalTextureHandle>) -> Result<Self, String> {
        let images: Vec<_> = external.into_iter().cloned().collect();
        if images.is_empty() {
            return Ok(Self::default());
        }
        let states: Vec<_> = images.iter().filter_map(|handle| handle.downcast_ref::<MetalImage>()?.fence.as_ref()).collect();
        let completion = if states.is_empty() {
            None
        } else {
            let event = command.device().newSharedEvent().ok_or("Could not create an Octara Metal consumer event")?;
            Some(MetalTextureFence::new(event, NonZeroU64::MIN))
        };
        let mut waits = Vec::new();
        {
            let mut states = lock_states(states);
            if let Some(completion) = &completion {
                for state in &mut states {
                    state.readers.retain(|reader| !reader.is_signaled());
                    state.readers.push(completion.clone());
                    add_wait(&mut waits, state.ready.clone());
                }
            }
        };
        let in_flight = Mutex::new(Some(InFlight { _images: images, completion: completion.clone() }));
        let completed = RcBlock::new(move |_: NonNull<Command>| {
            drop(in_flight.lock().unwrap_or_else(|e| e.into_inner()).take());
        });
        // Metal copies the block and the captured owners can be released on any thread.
        unsafe { command.addCompletedHandler(RcBlock::as_ptr(&completed)) };
        for wait in &waits {
            wait.encode_wait(command);
        }
        Ok(Self { completion })
    }

    pub(crate) fn finish(self, command: &Command) {
        if let Some(completion) = self.completion {
            completion.encode_signal(command);
        }
    }
}

struct InFlight {
    // These owners pin IOSurface and Core Video pool storage throughout GPU sampling.
    _images: Vec<ExternalTextureHandle>,
    completion: Option<MetalTextureFence>,
}

impl Drop for InFlight {
    fn drop(&mut self) {
        // A failed command may skip the GPU signal. A discarded command never
        // executes it. Either way the GPU can no longer read from the textures.
        if let Some(completion) = &self.completion
            && !completion.is_signaled()
        {
            completion.event.setSignaledValue(completion.value.get());
        }
    }
}
