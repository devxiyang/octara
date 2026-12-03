use super::{COLOR, FrameRenderer, FrameSource, MappedFramePool, MappedVulkanFrame, MappedVulkanFrameWriter, RenderTarget};
use crate::{
    GpuContext, VulkanError,
    memory::{Buffer, Image},
};
use ash::vk;
use octara_core::model::capture::Picture;
use octara_core::model::memory::MemoryPressure;
use octara_render::frame::{
    assets::{DeviceAssets, FrameAssets, FrameReservation, GpuCompletionToken, PreparedFrameAssets},
    view::FrameView,
};
use std::sync::Arc;

const FORMAT: vk::Format = vk::Format::R8G8B8A8_SRGB;

/// Retains an offscreen render slot across captures on the same Vulkan device.
pub struct VulkanFrameCapture {
    renderer: FrameRenderer,
    mapped: MappedFramePool,
    target: Option<CaptureTarget>,
}

struct CaptureTarget {
    image: Image,
    readback: Buffer,
    extent: vk::Extent2D,
}

impl VulkanFrameCapture {
    pub fn new(context: Arc<GpuContext>) -> Result<Self, VulkanError> {
        Ok(Self { renderer: FrameRenderer::new(context)?, mapped: MappedFramePool::default(), target: None })
    }

    pub fn frame_assets(&self, generation: u64) -> DeviceAssets {
        self.renderer.context.frame_assets(generation)
    }

    pub fn set_memory_pressure(&mut self, pressure: MemoryPressure) {
        self.renderer.context.set_memory_pressure(pressure);
        self.renderer.set_memory_pressure(pressure);
        if pressure == MemoryPressure::Critical {
            self.mapped.trim();
        }
    }

    /// Creates a write-only slot for a capture on a device with coherent UMA memory.
    /// Obtain device-bound frame assets before leasing their writer.
    pub fn mapped_writer(&self, viewport_px: [f32; 2], scale: f32) -> Result<MappedVulkanFrameWriter, VulkanError> {
        let context = &self.renderer.context;
        let generation = context.current_frame_assets().map_or(0, |assets| assets.device_generation());
        self.mapped.writer(context, generation, viewport_px, scale)
    }

    /// Read back tightly packed straight-alpha sRGB pixels in top-to-bottom order.
    pub fn capture(
        &mut self,
        view: FrameView<'_>,
        assets: &FrameAssets,
        width: u32,
        height: u32,
        clear_color: [f32; 4],
    ) -> Result<Picture, VulkanError> {
        if assets.device_generation().is_some() {
            return Err(VulkanError::Invalid("device-bound Vulkan capture requires its prepared reservation"));
        }
        self.capture_frame(FrameSource::Staged(view), assets, [width, height], clear_color, None)
    }

    /// Captures a directly emitted mapped frame in straight-alpha sRGB.
    pub fn capture_mapped(
        &mut self,
        frame: MappedVulkanFrame,
        assets: &FrameAssets,
        width: u32,
        height: u32,
        clear_color: [f32; 4],
    ) -> Result<Picture, VulkanError> {
        if assets.device_generation().is_some() {
            return Err(VulkanError::Invalid("device-bound Vulkan capture requires its prepared reservation"));
        }
        self.capture_frame(FrameSource::Mapped(frame), assets, [width, height], clear_color, None)
    }

    /// Submits a device-bound frame and retires its asset reservation after the readback.
    pub fn capture_prepared(
        &mut self,
        view: FrameView<'_>,
        prepared: PreparedFrameAssets,
        width: u32,
        height: u32,
        clear_color: [f32; 4],
    ) -> Result<Picture, VulkanError> {
        self.capture_prepared_frame(FrameSource::Staged(view), prepared, [width, height], clear_color)
    }

    /// Captures a directly emitted frame and retires its asset reservation on GPU completion.
    pub fn capture_prepared_mapped(
        &mut self,
        frame: MappedVulkanFrame,
        prepared: PreparedFrameAssets,
        width: u32,
        height: u32,
        clear_color: [f32; 4],
    ) -> Result<Picture, VulkanError> {
        self.capture_prepared_frame(FrameSource::Mapped(frame), prepared, [width, height], clear_color)
    }

    fn capture_prepared_frame(
        &mut self,
        source: FrameSource<'_>,
        prepared: PreparedFrameAssets,
        extent: [u32; 2],
        clear_color: [f32; 4],
    ) -> Result<Picture, VulkanError> {
        let PreparedFrameAssets { assets, reservation, missing } = prepared;
        if missing.is_some() {
            return Err(VulkanError::Busy);
        }
        let policy = self
            .renderer
            .context
            .current_frame_assets()
            .filter(|policy| policy.owns(&reservation) && reservation.owns_assets(&assets))
            .ok_or(VulkanError::Invalid("the Vulkan capture reservation does not belong to this device and asset table"))?;
        self.capture_frame(source, &assets, extent, clear_color, Some((reservation, policy)))
    }

    fn capture_frame(
        &mut self,
        source: FrameSource<'_>,
        assets: &FrameAssets,
        [width, height]: [u32; 2],
        clear_color: [f32; 4],
        reservation: Option<(FrameReservation, DeviceAssets)>,
    ) -> Result<Picture, VulkanError> {
        let device = &self.renderer.context.device;
        let max = device.limits.max_image_dimension2_d;
        let extent = vk::Extent2D { width, height };
        if width == 0 || height == 0 || width > max || height > max {
            return Err(VulkanError::Invalid("the Vulkan capture extent is outside the device limit"));
        }
        let bytes = octara_render::pixels::count(width, height)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or(VulkanError::Invalid("Vulkan capture byte size overflows"))?;
        if self.target.as_ref().is_none_or(|target| target.extent != extent) {
            let usage = vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC;
            let image = Image::new(device, extent, FORMAT, usage, COLOR)?;
            let readback = Buffer::frame_staging(device, bytes as u64, vk::BufferUsageFlags::TRANSFER_DST)?;
            self.target = Some(CaptureTarget { image, readback, extent });
        }
        let capture = self.target.as_ref().expect("the capture target is allocated");
        let target = RenderTarget {
            image: capture.image.raw,
            view: capture.image.view,
            extent,
            format: FORMAT,
            color: octara_render::OutputColor::SrgbPremultiplied,
            present: None,
            copy: Some(&capture.readback),
        };
        let submission = self.renderer.submit(&target, source, assets, clear_color)?.submission;
        if let Some((reservation, policy)) = reservation {
            let token = GpuCompletionToken { device_gen: reservation.device_generation(), submission: submission.epoch() };
            reservation.commit(token).map_err(|_| VulkanError::Invalid("Vulkan capture asset submission was rejected"))?;
            let result = submission.wait();
            policy.complete(token, result.is_ok());
            result?;
        } else {
            submission.wait()?;
        }
        capture.readback.invalidate(0, bytes)?;
        // SAFETY: The timeline confirms the readback copy completed and CPU visibility was established.
        let mut rgba = unsafe { capture.readback.read::<u8>(bytes) }.to_vec();
        octara_render::pixels::premultiplied_srgb_to_straight(&mut rgba);
        self.renderer.retire_completed()?;
        Picture::new(width, height, rgba).ok_or(VulkanError::Invalid("the Vulkan capture byte count does not match its extent"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use octara_render::frame::{
        abi::{CLIP_ROOT, ClipNode, ClipShape, CutoutDraw, DrawItem, DrawPayload, QuadDraw, Transform2D},
        ops::{BackdropStyle, PassOp},
        writer::{FrameWriter, RamFrameWriter},
    };

    fn gpu() -> Option<VulkanFrameCapture> {
        let context = match GpuContext::headless_frame() {
            Ok(context) => context,
            Err(VulkanError::Unsupported(_)) if std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => return None,
            Err(error) => panic!("{error}"),
        };
        Some(VulkanFrameCapture::new(context).unwrap())
    }

    #[test]
    fn nonlinear_p3_target_encodes_the_composited_color() {
        let Some(mut capture) = gpu() else { return };
        let device = capture.renderer.context.device.clone();
        let extent = vk::Extent2D { width: 4, height: 4 };
        let format = vk::Format::R8G8B8A8_UNORM;
        let usage = vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC;
        let image = Image::new(&device, extent, format, usage, COLOR).unwrap();
        let buffer = Buffer::frame_staging(&device, 64, vk::BufferUsageFlags::TRANSFER_DST).unwrap();
        let target = RenderTarget {
            image: image.raw,
            view: image.view,
            extent,
            format,
            color: octara_render::OutputColor::DisplayP3Nonlinear,
            present: None,
            copy: Some(&buffer),
        };
        let mut writer = RamFrameWriter::new([4.0; 2], 1.0);
        let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
        let ink = octara_core::model::theme::p3(0.45, 1.0, 0.0);
        writer
            .push_draw(DrawItem::new(
                [0.0, 0.0, 4.0, 4.0],
                CLIP_ROOT,
                transform,
                octara_render::frame::pack_color(ink),
                DrawPayload::Quad(QuadDraw::default()),
            ))
            .unwrap();
        writer.push_pass_op(PassOp::DrawSpan(0..1)).unwrap();
        let frame = writer.finish().unwrap();
        let assets = FrameAssets::default();
        capture.renderer.submit(&target, FrameSource::Staged(frame.view()), &assets, [0.0; 4]).unwrap().submission.wait().unwrap();
        buffer.invalidate(0, 64).unwrap();
        // SAFETY: The completed submission copied exactly sixteen four-byte pixels into this buffer.
        let pixels = unsafe { buffer.read::<u8>(64) };
        let pixel = &pixels[40..44];
        for (&actual, expected) in pixel.iter().zip([115, 255, 0, 255]) {
            assert!(actual.abs_diff(expected) <= 1, "P3 target pixel {pixel:?}");
        }
    }

    #[test]
    fn direct_frame_captures_and_reuses_the_gpu_slot() {
        let context = || -> Result<Arc<GpuContext>, VulkanError> {
            use crate::Probe;
            let probe = Arc::new(Probe::with_maximum(vk::API_VERSION_1_3)?);
            let adapter = probe.select_adapter()?;
            assert_eq!(adapter.api_version, vk::API_VERSION_1_3);
            GpuContext::new(probe, adapter, false).map(Arc::new)
        };
        let context = match context() {
            Ok(context) => context,
            Err(VulkanError::Unsupported(_)) if std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => return,
            Err(error) => panic!("{error}"),
        };
        let mut capture = VulkanFrameCapture::new(context).unwrap();
        let mut writer = RamFrameWriter::new([32.0, 24.0], 1.0);
        let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
        writer
            .push_draw(DrawItem::new(
                [4.0, 6.0, 16.0, 18.0],
                CLIP_ROOT,
                transform,
                octara_render::frame::pack_half4([1.0, 0.0, 0.0, 1.0]),
                DrawPayload::Quad(QuadDraw::default()),
            ))
            .unwrap();
        writer.push_pass_op(PassOp::DrawSpan(0..1)).unwrap();
        let frame = writer.finish().unwrap();
        let assets = FrameAssets::default();
        let first = capture.capture(frame.view(), &assets, 32, 24, [0.0; 4]).unwrap();
        assert_eq!(first.pixel(6, 8), Some([255, 0, 0, 255]));
        assert_eq!(first.pixel(6, 19), Some([0, 0, 0, 0]));
        let second = capture.capture(frame.view(), &assets, 32, 24, [0.0; 4]).unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn axis_aligned_quad_covers_exact_pixel_area() {
        let Some(mut capture) = gpu() else { return };
        let assets = FrameAssets::default();
        for (bounds, alpha) in [([0.0, 0.0, 1.0, 1.0], 255), ([0.25, 0.25, 0.75, 0.75], 64)] {
            let mut writer = RamFrameWriter::new([1.0; 2], 1.0);
            let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
            writer
                .push_draw(DrawItem::new(
                    bounds,
                    CLIP_ROOT,
                    transform,
                    octara_render::frame::pack_half4([1.0, 0.0, 0.0, 1.0]),
                    DrawPayload::Quad(QuadDraw::default()),
                ))
                .unwrap();
            writer.push_pass_op(PassOp::DrawSpan(0..1)).unwrap();
            let frame = writer.finish().unwrap();
            let picture = capture.capture(frame.view(), &assets, 1, 1, [0.0; 4]).unwrap();
            assert_eq!(picture.pixel(0, 0).unwrap()[3], alpha);
        }
    }

    #[test]
    fn direct_clip_mask_includes_ancestors_beyond_the_inline_budget() {
        let Some(mut capture) = gpu() else { return };
        let mut writer = RamFrameWriter::new([32.0, 24.0], 1.0);
        let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
        let narrow = writer.push_clip_shape(ClipShape { rect: [5.0, 4.0, 18.0, 22.0], radii: [0.0; 4] }).unwrap();
        let wide = writer.push_clip_shape(ClipShape { rect: [0.0, 0.0, 32.0, 24.0], radii: [0.0; 4] }).unwrap();
        let mut parent = CLIP_ROOT;
        for shape_id in std::iter::once(narrow).chain(std::iter::repeat_n(wide, 9)) {
            parent = writer.push_clip_node(ClipNode { parent_id: parent, shape_id, transform_id: transform, flags: 0 }).unwrap();
        }
        writer
            .push_draw(DrawItem::new(
                [0.0, 0.0, 32.0, 24.0],
                parent,
                transform,
                octara_render::frame::pack_half4([1.0, 1.0, 1.0, 1.0]),
                DrawPayload::Quad(QuadDraw::default()),
            ))
            .unwrap();
        writer.push_pass_op(PassOp::DrawSpan(0..1)).unwrap();
        let frame = writer.finish().unwrap();
        let picture = capture.capture(frame.view(), &FrameAssets::default(), 32, 24, [0.0; 4]).unwrap();
        assert_eq!(picture.pixel(10, 10), Some([255; 4]));
        assert_eq!(picture.pixel(23, 10), Some([0; 4]));
    }

    #[test]
    fn direct_cutout_erases_its_prefix_and_keeps_later_foreground() {
        let Some(mut capture) = gpu() else { return };
        let mut writer = RamFrameWriter::new([32.0, 24.0], 1.0);
        let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
        writer
            .push_draw(DrawItem::new(
                [0.0, 0.0, 32.0, 24.0],
                CLIP_ROOT,
                transform,
                octara_render::frame::pack_half4([1.0, 0.0, 0.0, 1.0]),
                DrawPayload::Quad(QuadDraw::default()),
            ))
            .unwrap();
        writer
            .push_draw(DrawItem::new([4.0, 3.0, 28.0, 21.0], CLIP_ROOT, transform, [0; 2], DrawPayload::Cutout(CutoutDraw::default())))
            .unwrap();
        writer
            .push_draw(DrawItem::new(
                [12.0, 9.0, 20.0, 15.0],
                CLIP_ROOT,
                transform,
                octara_render::frame::pack_half4([0.0, 0.0, 1.0, 1.0]),
                DrawPayload::Quad(QuadDraw::default()),
            ))
            .unwrap();
        writer.push_pass_op(PassOp::DrawSpan(0..3)).unwrap();
        let frame = writer.finish().unwrap();
        let picture = capture.capture(frame.view(), &FrameAssets::default(), 32, 24, [0.0; 4]).unwrap();
        assert_eq!(picture.pixel(1, 1), Some([255, 0, 0, 255]));
        assert_eq!(picture.pixel(7, 7), Some([0; 4]));
        assert_eq!(picture.pixel(15, 12), Some([0, 0, 255, 255]));
    }

    #[test]
    fn direct_blur_halo_does_not_extend_the_composite_aperture() {
        let Some(mut capture) = gpu() else { return };
        let mut writer = RamFrameWriter::new([32.0, 24.0], 1.0);
        let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
        writer
            .push_draw(DrawItem::new(
                [0.0, 0.0, 32.0, 24.0],
                CLIP_ROOT,
                transform,
                octara_render::frame::pack_half4([0.0, 1.0, 0.0, 1.0]),
                DrawPayload::Quad(QuadDraw::default()),
            ))
            .unwrap();
        writer.push_pass_op(PassOp::DrawSpan(0..1)).unwrap();
        writer
            .push_pass_op(PassOp::BackdropBlur {
                rect: [8.0, 6.0, 24.0, 18.0],
                sigma_px: 2.0,
                clip_chain_id: CLIP_ROOT,
                tint: octara_render::frame::pack_half4([1.0, 0.0, 0.0, 1.0]),
                style: BackdropStyle::default(),
                flags: 0,
            })
            .unwrap();
        let frame = writer.finish().unwrap();
        let picture = capture.capture(frame.view(), &FrameAssets::default(), 32, 24, [0.0; 4]).unwrap();
        assert_eq!(picture.pixel(4, 10), Some([0, 255, 0, 255]));
        assert_eq!(picture.pixel(16, 12), Some([255, 0, 0, 255]));
    }
}
