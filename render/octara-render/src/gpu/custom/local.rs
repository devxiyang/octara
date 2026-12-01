//! Records a local program for composition outside a frame scene.

use super::super::{
    FrameInput, FrameProfileRequest, FrameTarget, OutputColor, SurfaceRenderer, WgpuRenderer, resolve::Blit, surface::record_surface,
};
use super::{
    CustomPassMode, CustomPassPaint, ErrorScopes, PaintProgram, ShaderMaterial, canvas_size, canvas_target, pass_encoder, pass_mode,
    record_pass,
};
use octara_model::capture::{PaintOutcome, PaintReceipt, PaintSample};
use octara_model::geometry::Size;
use octara_model::paint::{CustomPaint, FrameScene, Item, Part};
use octara_model::theme::Color;
use rustc_hash::FxHashMap;
use std::time::Duration;

pub fn supports(program: &PaintProgram) -> bool {
    pass_mode(program).is_some() || material(program).is_some()
}

fn material(program: &PaintProgram) -> Option<&ShaderMaterial> {
    let material = program.downcast_ref::<ShaderMaterial>()?;
    material.wgsl_source().is_some().then_some(material)
}

/// Frozen arguments belonging to an accepted layout. Retained programs ignore movement and time.
#[derive(Clone)]
pub struct Frame {
    paint: CustomPaint,
    scale: f32,
    sampled_at: Option<Duration>,
}

impl Frame {
    pub fn new(mut paint: CustomPaint, scale: f32, sampled_at: Duration) -> Option<Self> {
        let rect = &mut paint.fallback.rect;
        let sampled_at = match pass_mode(&paint.program) {
            Some(CustomPassMode::Retained) => {
                rect.x = 0.0;
                rect.y = 0.0;
                None
            }
            Some(CustomPassMode::Volatile) => Some(sampled_at),
            None => material(&paint.program)?.uses_time().then_some(sampled_at),
        };
        paint.fallback.radius = rect.corner_radii(paint.fallback.radius);
        Some(Self { paint, scale, sampled_at })
    }

    pub fn uses_time(&self) -> bool {
        material(&self.paint.program).is_some_and(ShaderMaterial::uses_time)
    }

    pub fn resampled(&self, now: Duration) -> Self {
        let mut frame = self.clone();
        if frame.uses_time() {
            frame.sampled_at = Some(now);
        }
        frame
    }

    pub fn extent(&self, max: u32) -> Option<[u32; 2]> {
        let rect = self.paint.fallback.rect;
        canvas_size([0.0, 0.0, rect.w * self.scale, rect.h * self.scale], max)
    }

    fn frame_scene(&self) -> FrameScene {
        let mut paint = self.paint.clone();
        let rect = &mut paint.fallback.rect;
        rect.x = 0.0;
        rect.y = 0.0;
        FrameScene::new(Size::new(rect.w, rect.h), Color::TRANSPARENT, vec![Part::item(Item::Custom(paint))])
    }
}

impl PartialEq for Frame {
    fn eq(&self, other: &Self) -> bool {
        self.paint == other.paint && self.scale == other.scale && (self.uses_time() || self.sampled_at == other.sampled_at)
    }
}

/// The device's reusable programs and one private working texture, independent of browser surfaces.
#[derive(Default)]
pub struct Renderer {
    renderer: Option<WgpuRenderer>,
    output: FxHashMap<wgpu::TextureFormat, Blit>,
    working: Option<wgpu::Texture>,
    surface_renderer: Option<Box<dyn SurfaceRenderer>>,
    pressure: octara_model::memory::MemoryPressure,
}

impl Renderer {
    pub fn trim_memory(&mut self, pressure: octara_model::memory::MemoryPressure) {
        self.pressure = pressure;
        if pressure == octara_model::memory::MemoryPressure::Critical {
            self.working = None;
            self.prune();
        }
        if let Some(renderer) = &mut self.renderer {
            renderer.trim_memory(pressure);
        }
    }

    pub fn with_surface_renderer(surface_renderer: Box<dyn SurfaceRenderer>) -> Self {
        Self { surface_renderer: Some(surface_renderer), ..Self::default() }
    }

    pub fn prune(&mut self) {
        if let Some(renderer) = &mut self.renderer {
            renderer.programs.prune_canvases();
        }
    }

    /// Validates and submits to a private texture. Only the host may make it visible.
    pub async fn draw(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: &Frame,
        size: [u32; 2],
        revision: u64,
    ) -> Result<wgpu::TextureView, String> {
        if material(&frame.paint.program).is_some() || self.surface_renderer.is_some() {
            let texture = self
                .working
                .clone()
                .filter(|texture| [texture.width(), texture.height()] == size)
                .unwrap_or_else(|| canvas_target(device, size[0], size[1]));
            let list = frame.frame_scene();
            let sample = frame.sampled_at.map(|sampled_at| PaintSample { revision, sampled_at });
            let input = FrameInput { list: &list, scale: frame.scale, sample };
            let target = FrameTarget { texture: &texture, color: OutputColor::Linear };
            let output = if let Some(renderer) = &mut self.surface_renderer {
                record_surface(renderer.as_mut(), device, target, input).await.map_err(|error| error.to_string())?
            } else {
                None
            };
            if let Some((commands, receipts)) = output {
                check_receipts(&receipts)?;
                queue.submit([commands]);
            } else if material(&frame.paint.program).is_some() {
                let renderer = self.renderer.get_or_insert_with(|| {
                    let mut renderer = WgpuRenderer::with_device(device.clone(), queue.clone());
                    renderer.trim_memory(self.pressure);
                    renderer
                });
                let encoder = device.create_command_encoder(&Default::default());
                let (recorded, _) =
                    renderer.record_async(encoder, target, input, FrameProfileRequest::Off).await.map_err(|error| error.to_string())?;
                check_receipts(recorded.paint_receipts())?;
                let (_, pending) = recorded.submit_for_presentation_async().await.map_err(|error| error.to_string())?;
                drop(pending);
            } else {
                return self.draw_pass(device, queue, frame, size).await;
            }
            let view = texture.create_view(&Default::default());
            self.working = Some(texture);
            return Ok(view);
        }
        self.draw_pass(device, queue, frame, size).await
    }

    async fn draw_pass(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: &Frame,
        size: [u32; 2],
    ) -> Result<wgpu::TextureView, String> {
        let draw = pass_encoder(&frame.paint.program).ok_or("unsupported local custom pass")?;
        let paint = CustomPassPaint {
            program: frame.paint.program.clone(),
            source: frame.paint.fallback.source,
            size,
            input: frame.paint.input.clone(),
            rect: frame.paint.fallback.rect,
            radius: frame.paint.fallback.radius,
            sampled_at: frame.sampled_at,
        };
        let scopes = ErrorScopes::new(device);
        let output = record_pass(draw, device, &paint, frame.scale, self.working.as_ref(), None);
        let output = output.map(|(view, commands)| {
            queue.submit([commands]);
            view
        });
        if let Some(error) = scopes.pop().await {
            return Err(format!("drawing a local custom pass: {error}"));
        }
        let view = output.map_err(|reason| format!("drawing a local custom pass: {reason:?}"))?;
        self.working = Some(view.texture().clone());
        Ok(view)
    }

    pub fn resolve(&mut self, device: &wgpu::Device, source: &wgpu::TextureView, target: &wgpu::TextureView) -> wgpu::CommandBuffer {
        let format = target.texture().format();
        let pipeline = self.output.entry(format).or_insert_with(|| Blit::new(device, format, OutputColor::SrgbPremultiplied));
        let bind = pipeline.bind(device, source);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("octara local paint output") });
        pipeline.encode(&mut encoder, &bind, target, None);
        encoder.finish()
    }
}

fn check_receipts(receipts: &[PaintReceipt]) -> Result<(), String> {
    if let Some(reason) = receipts.iter().find_map(|receipt| match receipt.outcome {
        PaintOutcome::Fallback { reason } => Some(reason),
        _ => None,
    }) {
        return Err(format!("drawing local paint: {reason:?}"));
    }
    Ok(())
}
