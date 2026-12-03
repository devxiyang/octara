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
use octara_render::{
    frame::{
        FrameView,
        assets::{DeviceAssets, FrameAssets, FrameReservation, PreparedFrameAssets},
    },
    pixels::LinearP3Picture,
    presentation::GpuError,
};

use super::{FrameInput, MappedMetalFrame, MetalFrameSession};

pub(super) struct Offscreen {
    pub(super) extent: [u32; 2],
    pub(super) target: Texture,
    pixels: Buffer,
    stride: usize,
    row: usize,
    length: usize,
    pub(super) residency: Residency,
}

impl Offscreen {
    #[cfg(test)]
    pub(super) fn new(device: &Device, width: u32, height: u32) -> Result<Self, MetalError> {
        Self::with_format(device, [width, height], MTLPixelFormat::RGBA8Unorm_sRGB)
    }

    pub(super) fn with_format(device: &Device, [width, height]: [u32; 2], format: MTLPixelFormat) -> Result<Self, MetalError> {
        let pixel_size = if format == MTLPixelFormat::RGBA16Float { 8 } else { 4 };
        let row = (width as usize).checked_mul(pixel_size).ok_or("Metal readback row overflow")?;
        let stride = row.checked_next_multiple_of(256).ok_or("Metal readback row overflow")?;
        let length = stride.checked_mul(height as usize).ok_or("Metal readback size overflow")?;
        let target = target::texture(
            device,
            format,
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
        Ok(Self { extent: [width, height], target, pixels, stride, row, length, residency })
    }

    pub(super) fn copy(&self) -> ReadbackCopy<'_> {
        let [width, height] = self.extent.map(|px| px as usize);
        ReadbackCopy { pixels: &self.pixels, size: MTLSize { width, height, depth: 1 }, row: self.stride, bytes: self.length }
    }

    pub(super) fn picture(&self) -> Result<Picture, MetalError> {
        let [width, height] = self.extent;
        let mut rgba = Vec::with_capacity(self.row * height as usize);
        for scanline in self.scanlines() {
            rgba.extend_from_slice(scanline);
        }
        octara_render::pixels::premultiplied_srgb_to_picture(width, height, rgba)
            .ok_or_else(|| "Metal returned an invalid frame readback".into())
    }

    pub(super) fn linear_p3_picture(&self) -> LinearP3Picture {
        let [width, height] = self.extent;
        let rgba = self
            .scanlines()
            .flat_map(|row| row.as_chunks::<8>().0)
            .map(|pixel| std::array::from_fn(|i| u16::from_le_bytes([pixel[i * 2], pixel[i * 2 + 1]])))
            .collect();
        LinearP3Picture { width, height, rgba }
    }

    fn scanlines(&self) -> impl Iterator<Item = &[u8]> {
        // SAFETY: The readback command completed and the mapped buffer spans the checked rows.
        let bytes = unsafe { std::slice::from_raw_parts(self.pixels.contents().cast::<u8>().as_ptr(), self.length) };
        bytes.chunks_exact(self.stride).map(|row| &row[..self.row])
    }
}

impl MetalFrameSession {
    pub fn capture_mapped(&mut self, frame: MappedMetalFrame, assets: &FrameAssets) -> Result<Picture, GpuError> {
        self.capture_cpu_assets(FrameInput::Mapped(frame), assets)
    }

    pub fn capture(&mut self, view: FrameView<'_>, assets: &FrameAssets) -> Result<Picture, GpuError> {
        self.capture_cpu_assets(FrameInput::Ram(view), assets)
    }

    /// Reads the native extended linear Display P3 surface before SDR conversion.
    pub fn capture_linear_p3(
        &mut self,
        view: FrameView<'_>,
        assets: &FrameAssets,
    ) -> Result<octara_render::pixels::LinearP3Picture, GpuError> {
        if assets.device_generation().is_some() {
            return Err(GpuError::Readback("device frame assets require a Metal capture reservation".into()));
        }
        self.capture_output(FrameInput::Ram(view), assets, None, MTLPixelFormat::RGBA16Float, |output| Ok(output.linear_p3_picture()))
    }

    fn capture_cpu_assets(&mut self, source: FrameInput<'_>, assets: &FrameAssets) -> Result<Picture, GpuError> {
        if assets.device_generation().is_some() {
            return Err(GpuError::Readback("device frame assets require a Metal capture reservation".into()));
        }
        self.capture_with_reservation(source, assets, None)
    }

    /// Captures a frame using the same atlas reservation lifecycle as a display frame.
    pub fn capture_prepared(&mut self, view: FrameView<'_>, prepared: PreparedFrameAssets) -> Result<Picture, GpuError> {
        self.capture_device_assets(FrameInput::Ram(view), prepared)
    }

    pub fn capture_mapped_prepared(&mut self, frame: MappedMetalFrame, prepared: PreparedFrameAssets) -> Result<Picture, GpuError> {
        self.capture_device_assets(FrameInput::Mapped(frame), prepared)
    }

    fn capture_device_assets(&mut self, source: FrameInput<'_>, prepared: PreparedFrameAssets) -> Result<Picture, GpuError> {
        let generation = prepared.reservation.device_generation();
        let assets =
            self.context.frame_asset_policy().ok_or_else(|| GpuError::Readback("the Metal session has no device asset policy".into()))?;
        if assets.device_generation() != generation
            || !assets.owns(&prepared.reservation)
            || !prepared.reservation.owns_assets(&prepared.assets)
        {
            return Err(GpuError::Readback("the Metal capture reservation belongs to a stale generation".into()));
        }
        self.capture_with_reservation(source, &prepared.assets, Some((prepared.reservation, assets)))
    }

    fn capture_with_reservation(
        &mut self,
        source: FrameInput<'_>,
        assets: &FrameAssets,
        reservation: Option<(FrameReservation, DeviceAssets)>,
    ) -> Result<Picture, GpuError> {
        self.capture_output(source, assets, reservation, MTLPixelFormat::RGBA8Unorm_sRGB, Offscreen::picture)
    }

    fn capture_output<T>(
        &mut self,
        source: FrameInput<'_>,
        assets: &FrameAssets,
        reservation: Option<(FrameReservation, DeviceAssets)>,
        format: MTLPixelFormat,
        read: impl FnOnce(&Offscreen) -> Result<T, MetalError>,
    ) -> Result<T, GpuError> {
        let fail = |error: MetalError| GpuError::Readback(error.to_string());
        let [width, height] = source.header().viewport_px;
        let extent = octara_render::pixels::dimensions((width, height), 1.0).map_err(GpuError::Readback)?;
        if self.offscreen.as_ref().is_none_or(|capture| capture.extent != [extent.0, extent.1] || capture.target.pixelFormat() != format) {
            self.offscreen = Some(Offscreen::with_format(self.context.device(), [extent.0, extent.1], format).map_err(fail)?);
        }

        let offscreen = self.offscreen.take().expect("Metal frame capture target");
        let capture = (|| {
            self.record_frame(&offscreen.target, source, assets, [0.0; 4], Some(offscreen.residency.set()), Some(offscreen.copy()))?;
            let (completed, retirement) = std::sync::mpsc::sync_channel(1);
            if let Err(error) = self.submit(None, false, reservation, move |result| {
                let _ = completed.send(result.map_err(|failure| failure.error));
            }) {
                self.discard_unsubmitted();
                return Err(error);
            }
            self.wait_for_frame()?;
            retirement
                .recv_timeout(std::time::Duration::from_secs(5))
                .map_err(|_| MetalError::from("Metal capture did not retire its GPU asset reservation"))?
                .map_err(MetalError::from)?;
            read(&offscreen)
        })();
        self.offscreen = Some(offscreen);
        capture.map_err(fail)
    }
}
