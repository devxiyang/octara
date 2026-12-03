//! Persistent offscreen color and CPU readback buffers.

use crate::{
    MetalError,
    residency::Residency,
    submit::ReadbackCopy,
    target::{self, Buffer, Device, Texture},
};
use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use octara_core::model::capture::Picture;

pub(super) struct Offscreen {
    pub(super) extent: [u32; 2],
    pub(super) target: Texture,
    pixels: Buffer,
    stride: usize,
    length: usize,
    pub(super) residency: Residency,
}

impl Offscreen {
    pub(super) fn new(device: &Device, width: u32, height: u32) -> Result<Self, MetalError> {
        let stride =
            (width as usize).checked_mul(4).and_then(|row| row.checked_next_multiple_of(256)).ok_or("Metal readback row overflow")?;
        let length = stride.checked_mul(height as usize).ok_or("Metal readback size overflow")?;
        let target = target::texture(
            device,
            MTLPixelFormat::RGBA8Unorm_sRGB,
            width as usize,
            height as usize,
            MTLStorageMode::Private,
            MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead,
        )?;
        let pixels = target::shared_buffer(device, length)?;
        let mut residency = Residency::new(device, "Octara persistent frame readback")?;
        residency.add(ProtocolObject::from_ref(&*target));
        residency.add(ProtocolObject::from_ref(&*pixels));
        residency.commit();
        Ok(Self { extent: [width, height], target, pixels, stride, length, residency })
    }

    pub(super) fn copy(&self) -> ReadbackCopy<'_> {
        let [width, height] = self.extent.map(|px| px as usize);
        ReadbackCopy { pixels: &self.pixels, size: MTLSize { width, height, depth: 1 }, row: self.stride, bytes: self.length }
    }

    pub(super) fn picture(&self) -> Result<Picture, MetalError> {
        let [width, height] = self.extent;
        let row = width as usize * 4;
        let mut rgba = Vec::with_capacity(row * height as usize);
        // SAFETY: The readback command completed and the mapped buffer spans the checked rows.
        let bytes = unsafe { std::slice::from_raw_parts(self.pixels.contents().cast::<u8>().as_ptr(), self.length) };
        for scanline in bytes.chunks_exact(self.stride) {
            rgba.extend_from_slice(&scanline[..row]);
        }
        octara_render::pixels::premultiplied_srgb_to_picture(width, height, rgba)
            .ok_or_else(|| "Metal returned an invalid frame readback".into())
    }
}
