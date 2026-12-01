//! Direct Vulkan 1.3 rendering for Octara on Linux.

#![cfg(target_os = "linux")]
#![deny(unsafe_op_in_unsafe_fn)]

mod atlas;
mod blur;
mod capture;
mod custom;
mod device;
mod encode;
mod pipeline;
mod ring;
mod ring_timestamps;
mod surface;
mod texture;

pub use ash::{Device as RawDevice, vk};
pub use capture::Capture;
pub use custom::{DmaBufImage, DmaBufTimeline, VulkanPass, VulkanPassEncoder, external_texture_from_dma_buf};
pub use device::{Device, Instance};
pub use surface::{Acquire, Acquired, Surface};

use capture::Readback;
use encode::{Encoder, Prepared};
use octara_model::{
    capture::{PaintReceipt, PaintSample},
    memory::MemoryPressure,
    paint::FrameScene,
};
use octara_render::{
    RenderOptFlags,
    plan::{FrameProfile, OutputColor},
};
use ring::{FrameRing, Submission};
use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};
use texture::Texture;

/// Commands submitted by the renderer, ready for the host to present.
pub struct RenderedFrame {
    pub profile: FrameProfile,
    pub receipts: Vec<PaintReceipt>,
    pub submission: u64,
    pub presentation: Option<Presentation>,
}

/// Backdrop history visible only after the host accepts a presented frame.
pub struct Presentation {
    backdrops: custom::BackdropChanges,
    sample: Option<PaintSample>,
}

#[derive(Clone, Copy)]
pub(crate) struct RenderTarget {
    pub image: vk::Image,
    pub view: vk::ImageView,
    pub format: vk::Format,
    pub extent: [u32; 2],
    pub color: OutputColor,
    pub surface_id: u64,
    pub initial_layout: vk::ImageLayout,
    pub final_layout: vk::ImageLayout,
    pub copyable: bool,
}

struct Scene<'a> {
    target: RenderTarget,
    list: &'a FrameScene,
    scale: f32,
    sample: Option<PaintSample>,
}

struct Submitted {
    submission: Submission,
    prepared: Prepared,
    new_arena: bool,
}

/// Device-owned GPU resources and independent backing state for each surface.
/// Use one renderer on the device worker. The host owns surface presentation.
pub struct Renderer {
    // The ring waits for submitted frames before the encoder releases its resources.
    ring: FrameRing,
    encoder: Encoder,
    device: Arc<Device>,
    surfaces: HashMap<u64, Weak<Surface>>,
    upload_buffer: vk::Buffer,
}

impl Renderer {
    pub fn new(device: Arc<Device>) -> Result<Self, String> {
        Self::with_optimizations(device, RenderOptFlags::ALL)
    }

    /// Creates a Vulkan renderer with the selected optional passes.
    /// Shader-tail fusion and cached isolated-layer pixels are Metal policies.
    pub fn with_optimizations(device: Arc<Device>, optimizations: RenderOptFlags) -> Result<Self, String> {
        let encoder = Encoder::new(&device, optimizations)?;
        let ring = FrameRing::new(device.clone())?;
        Ok(Self { ring, encoder, device, surfaces: HashMap::new(), upload_buffer: vk::Buffer::null() })
    }

    /// Submit one drawable while leaving acceptance and presentation to its host.
    pub fn draw(
        &mut self,
        acquired: &mut Acquired,
        list: &FrameScene,
        scale: f32,
        sample: Option<PaintSample>,
    ) -> Result<RenderedFrame, String> {
        positive_scale(scale)?;
        if !Arc::ptr_eq(&self.device, acquired.device()) {
            return Err("The Vulkan drawable belongs to a different device".into());
        }
        acquired.wait_ready()?;
        self.collect_surfaces()?;
        let surface_id = acquired.surface_id();
        self.surfaces.entry(surface_id).or_insert_with(|| Arc::downgrade(acquired.surface()));
        let target = RenderTarget {
            image: acquired.image(),
            view: acquired.view(),
            format: acquired.format(),
            extent: acquired.extent(),
            color: acquired.color(),
            surface_id,
            initial_layout: vk::ImageLayout::UNDEFINED,
            final_layout: vk::ImageLayout::PRESENT_SRC_KHR,
            copyable: acquired.usage().contains(vk::ImageUsageFlags::TRANSFER_DST),
        };
        let signal =
            vk::SemaphoreSubmitInfo::default().semaphore(acquired.signal_semaphore()).stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS);
        let submitted = self.submit(Scene { target, list, scale, sample }, &[signal], |_| {})?;
        // SAFETY: The same acquired image's presentation semaphore was included in the successful submit.
        unsafe { acquired.mark_submitted() };
        let (mut profile, receipts, backdrops) = self.encoder.finish(submitted.prepared, true)?;
        profile.instance_buffer_allocations += u32::from(submitted.new_arena);
        Ok(RenderedFrame {
            profile,
            receipts,
            submission: submitted.submission.value(),
            presentation: backdrops.map(|backdrops| Presentation { backdrops, sample }),
        })
    }

    /// Render pixels offscreen through the same pipelines used by windows.
    pub fn capture(&mut self, list: &FrameScene, scale: f32, sample: Option<PaintSample>) -> Result<Capture, String> {
        positive_scale(scale)?;
        let maximum = self.device.properties().limits.max_image_dimension2_d;
        let extent = capture::extent(list, scale, maximum)?;
        let image = Texture::new(
            &self.device,
            extent,
            vk::Format::R8G8B8A8_UNORM,
            vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::TRANSFER_DST,
            vk::ImageAspectFlags::COLOR,
        )?;
        let readback = Readback::new(&self.device, extent)?;
        let target = RenderTarget {
            image: image.image(),
            view: image.view(),
            format: image.format(),
            extent,
            color: OutputColor::SrgbStraight,
            surface_id: 0,
            initial_layout: vk::ImageLayout::UNDEFINED,
            final_layout: vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            copyable: false,
        };
        let submitted = self.submit(Scene { target, list, scale, sample }, &[], |command| readback.record(command, &image))?;
        let output = self.encoder.finish(submitted.prepared, true);
        // Complete the GPU copy before either the target or its mapping can leave scope.
        submitted.submission.wait()?;
        self.ring.collect_completed()?;
        let (profile, effects, _) = output?;
        readback.finish(effects, profile)
    }

    pub fn accept_presentation(&mut self, presentation: Presentation) {
        self.encoder.accept_presentation(presentation.backdrops, presentation.sample);
    }

    pub fn completed_submission(&mut self) -> Result<u64, String> {
        self.ring.collect_completed()
    }

    pub fn submission_gpu_time(&self, value: u64) -> Option<std::time::Duration> {
        self.ring.gpu_time(value)
    }

    pub fn wait_submission(&self, value: u64) -> Result<(), String> {
        self.ring.wait(value)
    }

    pub fn set_backpressure(&mut self, pressure: octara_model::frame_pacing::FrameBackpressure) {
        self.encoder.set_backpressure(pressure);
    }

    pub fn trim_memory(&mut self, pressure: MemoryPressure) {
        self.encoder.trim_memory(pressure);
        if pressure == MemoryPressure::Critical {
            let _ = self.collect_surfaces();
        }
    }

    fn collect_surfaces(&mut self) -> Result<(), String> {
        let closed = self.surfaces.values().any(|surface| surface.strong_count() == 0);
        if closed {
            self.device.idle()?;
            self.surfaces.retain(|&id, surface| {
                if surface.strong_count() == 0 {
                    self.encoder.forget_surface(id);
                    return false;
                }
                true
            });
        }
        Ok(())
    }

    fn submit(
        &mut self,
        scene: Scene<'_>,
        signals: &[vk::SemaphoreSubmitInfo<'_>],
        after_render: impl FnOnce(vk::CommandBuffer),
    ) -> Result<Submitted, String> {
        let mut prepared = self.encoder.prepare(scene.target, scene.list, scene.scale, scene.sample)?;
        let submitted = (|| {
            self.ring.ensure_capacity(prepared.reserve_bytes())?;
            let mut frame = self.ring.begin()?;
            let buffer = frame.buffer();
            self.encoder.record(&mut frame, &mut prepared)?;
            after_render(frame.command());
            // SAFETY: The root holds the acquired generation and its semaphore throughout
            // recording. The encoder retains every other recorded resource in the frame.
            let submission = unsafe { frame.submit(prepared.waits(), signals) }?;
            Ok((submission, buffer))
        })();
        match submitted {
            Ok((submission, buffer)) => {
                let new_arena = std::mem::replace(&mut self.upload_buffer, buffer) != buffer;
                Ok(Submitted { submission, prepared, new_arena })
            }
            Err(error) => {
                let _ = self.encoder.finish(prepared, false);
                Err(error)
            }
        }
    }
}

fn positive_scale(scale: f32) -> Result<(), String> {
    if scale.is_finite() && scale > 0.0 { Ok(()) } else { Err("Vulkan render scale must be finite and positive".into()) }
}
