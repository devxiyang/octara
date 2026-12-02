use crate::MetalError;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::*;

pub(crate) type Library = ProtocolObject<dyn MTLLibrary>;
pub(crate) type Device = ProtocolObject<dyn MTLDevice>;
pub(crate) type Queue = ProtocolObject<dyn MTLCommandQueue>;
pub(crate) type Command = ProtocolObject<dyn MTLCommandBuffer>;
pub(crate) type Texture = Retained<ProtocolObject<dyn MTLTexture>>;
pub(crate) type Buffer = Retained<ProtocolObject<dyn MTLBuffer>>;
pub(crate) type Encoder = Retained<ProtocolObject<dyn MTLRenderCommandEncoder>>;

pub(crate) fn shared_buffer(device: &Device, byte_count: usize) -> Result<Buffer, MetalError> {
    let options = MTLResourceOptions::StorageModeShared | MTLResourceOptions::HazardTrackingModeUntracked;
    device.newBufferWithLength_options(byte_count.max(16), options).ok_or_else(|| "Could not allocate a shared Metal buffer".into())
}

pub(crate) fn gpu_buffer(device: &Device, byte_count: usize) -> Result<Buffer, MetalError> {
    device
        .newBufferWithLength_options(byte_count.max(16), MTLResourceOptions::StorageModePrivate)
        .ok_or_else(|| "Could not allocate a private Metal buffer".into())
}

pub(crate) fn texture(
    device: &Device,
    format: MTLPixelFormat,
    width: usize,
    height: usize,
    storage: MTLStorageMode,
    usage: MTLTextureUsage,
) -> Result<Texture, MetalError> {
    if width == 0 || height == 0 {
        return Err("A Metal texture requires nonzero dimensions".into());
    }
    let descriptor = unsafe {
        // All formats used here are 2D attachments or shader-readable color textures.
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(format, width, height, false)
    };
    descriptor.setStorageMode(storage);
    descriptor.setUsage(usage);
    device.newTextureWithDescriptor(&descriptor).ok_or_else(|| "Could not allocate a Metal texture".into())
}

pub(crate) fn pass_descriptor(
    target: &ProtocolObject<dyn MTLTexture>,
    depth: Option<&ProtocolObject<dyn MTLTexture>>,
    load: MTLLoadAction,
    clear: [f64; 4],
) -> Retained<MTLRenderPassDescriptor> {
    let pass = MTLRenderPassDescriptor::renderPassDescriptor();
    let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
    color.setTexture(Some(target));
    color.setLoadAction(load);
    color.setStoreAction(MTLStoreAction::Store);
    let [red, green, blue, alpha] = clear;
    color.setClearColor(MTLClearColor { red, green, blue, alpha });
    if let Some(depth) = depth {
        let attachment = pass.depthAttachment();
        attachment.setTexture(Some(depth));
        attachment.setLoadAction(MTLLoadAction::Clear);
        attachment.setClearDepth(1.0);
        attachment.setStoreAction(MTLStoreAction::DontCare);
    }
    pass
}

pub(crate) fn begin_configured_pass(command: &Command, pass: &MTLRenderPassDescriptor) -> Result<Encoder, MetalError> {
    command.renderCommandEncoderWithDescriptor(pass).ok_or_else(|| "Could not begin the Metal display pass".into())
}
