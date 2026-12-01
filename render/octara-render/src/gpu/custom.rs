use super::GpuPassKind;
use super::WORKING_FORMAT;
use super::pipeline::{Phase, SHARED_SHADER, render_pipeline};
use super::profile::{FrameMeasurement, Instant, TimestampFrame};
use crate::plan::CustomPassPaint;
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
use crate::plan::paint::canvas_size;
use octara_model::capture::PaintFallback;
use octara_model::custom::{CustomComputePass, CustomPass, CustomPassMode, ShaderMaterial};
use octara_model::geometry::Rect;
use octara_model::identity::NodeId;
use octara_model::paint::{PaintInput, PaintProgram};
use rustc_hash::FxHashMap;
use std::any::Any;
use std::future::Future;
use std::sync::Weak;
use std::time::Duration;

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
pub mod local;

mod backdrop;
mod transition;

pub(super) use backdrop::BackdropCopy;
pub(super) use transition::{Transition, TransitionImage};

type PassCallback = dyn Fn(&mut WgpuPass<'_>) -> Result<(), PaintFallback> + Send + Sync;

/// An optional wgpu backend binding for [`CustomPass`].
///
/// Octara clears a local target to transparent before calling the encoder. Write premultiplied
/// linear-light RGBA with sRGB primaries to the target, and keep recorded resources unmapped
/// and undestroyed through submission. Octara may skip or replay an invocation.
/// For retained passes, record deterministic pixels from the frozen input, local size and
/// corner radii, and device. Publish a new [`PaintInput`] when author data changes.
pub struct WgpuPassEncoder(Box<PassCallback>);

impl WgpuPassEncoder {
    /// Binds commands recorded through a frame-scoped wgpu context.
    pub fn new(encode: impl Fn(&mut WgpuPass<'_>) + Send + Sync + 'static) -> Self {
        Self::try_new(move |pass| {
            encode(pass);
            Ok(())
        })
    }

    /// Binds an encoder that can refuse a pass and select the authored fallback.
    pub fn try_new(encode: impl Fn(&mut WgpuPass<'_>) -> Result<(), PaintFallback> + Send + Sync + 'static) -> Self {
        Self(Box::new(encode))
    }
}

/// The working target and sampled parameters for one invocation of [`WgpuPassEncoder`].
pub struct WgpuPass<'a> {
    pub device: &'a wgpu::Device,
    pub encoder: &'a mut wgpu::CommandEncoder,
    /// Single-sampled `Rgba16Float`, with render attachment, storage, sampling and copy
    /// usages. The renderer owns this view and its texture. Use them within the callback.
    pub target: &'a wgpu::TextureView,
    /// Width and height in pixels, rounded up from the laid-out size at `scale`.
    pub size: [u32; 2],
    pub scale: f32,
    /// The resolved box in logical window coordinates, or local coordinates for a retained pass.
    pub rect: Rect,
    /// The box's resolved corner radii in logical pixels.
    pub radius: [f32; 4],
    /// The App clock sampled by a published frame, when available. Retained passes receive `None`.
    pub sampled_at: Option<Duration>,
    /// The drawing's parameters and optional immutable author data, fixed when it was published.
    pub input: &'a PaintInput,
    compute_spec: Option<CustomComputePass>,
    timestamps: Option<&'a mut TimestampFrame>,
}

impl WgpuPass<'_> {
    pub fn compute_spec(&self) -> Option<CustomComputePass> {
        self.compute_spec
    }

    /// Format for render and storage bindings that write the local target.
    pub const FORMAT: wgpu::TextureFormat = WORKING_FORMAT;

    /// Begins a render pass and requests a timestamp pair under `name` when GPU profiling is
    /// active. Use a stable name to identify this pass in reports. The pass still records when
    /// timing is unavailable, and timestamp writes provided in the descriptor take precedence.
    pub fn begin_render_pass(&mut self, name: &'static str, desc: &wgpu::RenderPassDescriptor<'_>) -> wgpu::RenderPass<'_> {
        if let Some(timestamps) = self.timestamps.as_deref_mut()
            && desc.timestamp_writes.is_none()
            && let Some(writes) = timestamps.pass(GpuPassKind::Author(name))
        {
            return self.encoder.begin_render_pass(&wgpu::RenderPassDescriptor { timestamp_writes: Some(writes), ..desc.clone() });
        }
        self.encoder.begin_render_pass(desc)
    }

    /// Begins a compute pass and requests a timestamp pair under `name` using the same rules as
    /// [`Self::begin_render_pass`].
    pub fn begin_compute_pass(&mut self, name: &'static str, desc: &wgpu::ComputePassDescriptor<'_>) -> wgpu::ComputePass<'_> {
        if let Some(timestamps) = self.timestamps.as_deref_mut()
            && desc.timestamp_writes.is_none()
            && let Some(writes) = timestamps.compute_pass(GpuPassKind::Author(name))
        {
            return self.encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { timestamp_writes: Some(writes), ..desc.clone() });
        }
        self.encoder.begin_compute_pass(desc)
    }
}

pub(super) fn pass_mode(program: &PaintProgram) -> Option<CustomPassMode> {
    let pass = program.downcast_ref::<CustomPass>()?;
    pass.backend::<WgpuPassEncoder>()?;
    Some(pass.mode())
}

fn pass_encoder(program: &PaintProgram) -> Option<&WgpuPassEncoder> {
    program.downcast_ref::<CustomPass>()?.backend::<WgpuPassEncoder>()
}

#[derive(Default)]
pub(super) struct Programs {
    materials: FxHashMap<(ShaderMaterial, wgpu::TextureFormat), Option<wgpu::RenderPipeline>>,
    failed_passes: FxHashMap<usize, Weak<dyn Any + Send + Sync>>,
    /// Reuse an exact-size allocation at each frame slot.
    targets: Vec<wgpu::Texture>,
    pub(super) backdrops: backdrop::Backdrops,
    pub(super) transitions: transition::Transitions,
}

pub(super) enum CanvasTarget<'a> {
    Transient(usize),
    Working(Option<&'a wgpu::Texture>),
}

impl Programs {
    pub(super) async fn prepare_material(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        format: wgpu::TextureFormat,
        material: &ShaderMaterial,
        node: NodeId,
    ) -> Result<ShaderMaterial, PaintFallback> {
        let mut candidate = material;
        loop {
            match self.prepare_material_pipeline(device, layout, format, candidate, node).await {
                Ok(()) => {
                    candidate.mark_patch_prepared();
                    return Ok(candidate.retain());
                }
                Err(error) => {
                    candidate.mark_patch_rejected();
                    candidate = candidate.previous_patch().ok_or(error)?;
                }
            }
        }
    }

    async fn prepare_material_pipeline(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        format: wgpu::TextureFormat,
        material: &ShaderMaterial,
        node: NodeId,
    ) -> Result<(), PaintFallback> {
        let source = material.wgsl_source().ok_or(PaintFallback::UnsupportedProgram)?;
        use std::collections::hash_map::Entry;
        let pipeline = match self.materials.entry((material.retain(), format)) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let pipeline = checked_async(device, || {
                    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                        label: Some("octara material"),
                        source: wgpu::ShaderSource::Wgsl(format!("{source}\n{SHARED_SHADER}{}", include_str!("material.wgsl")).into()),
                    });
                    render_pipeline(device, layout, format, &shader, "octara material", Phase::Material, true)
                })
                .await
                .map_err(|error| eprintln!("Octara material at {node:?}: {error}"))
                .ok();
                entry.insert(pipeline)
            }
        };
        pipeline.as_ref().map(|_| ()).ok_or(PaintFallback::PreparationFailed)
    }

    pub(super) fn material_pipeline(&self, material: &ShaderMaterial, format: wgpu::TextureFormat) -> &wgpu::RenderPipeline {
        self.materials[&(material.retain(), format)].as_ref().expect("validated material pipeline")
    }

    pub(super) fn prune_canvases(&mut self) {
        self.failed_passes.retain(|_, program| program.strong_count() != 0);
    }

    pub(super) fn finish_canvases(&mut self, active: usize) {
        self.targets.truncate(active);
    }

    pub(super) async fn encode_canvas(
        &mut self,
        device: &wgpu::Device,
        paint: &CustomPassPaint,
        scale: f32,
        target: CanvasTarget<'_>,
        mut measurement: Option<&mut FrameMeasurement>,
    ) -> Result<(wgpu::TextureView, wgpu::CommandBuffer), PaintFallback> {
        let draw = pass_encoder(&paint.program).ok_or(PaintFallback::UnsupportedProgram)?;
        let start = measurement.is_some().then(Instant::now);
        let reuse = match target {
            CanvasTarget::Transient(slot) => self.targets.get(slot),
            CanvasTarget::Working(texture) => texture,
        };
        let mut timestamps = measurement.as_mut().and_then(|measurement| measurement.timestamps.as_mut());
        let checkpoint = timestamps.as_deref().map(TimestampFrame::checkpoint);
        let output = checked_async(device, || record_pass(draw, device, paint, scale, reuse, timestamps.as_deref_mut())).await;
        let (view, command) = match output {
            Ok(Ok(output)) => output,
            Ok(Err(reason)) => {
                if let Some((timestamps, checkpoint)) = timestamps.zip(checkpoint) {
                    timestamps.discard_since(checkpoint);
                }
                return Err(reason);
            }
            Err(error) => {
                if let Some((timestamps, checkpoint)) = timestamps.zip(checkpoint) {
                    timestamps.discard_since(checkpoint);
                }
                let program = paint.program.downgrade();
                let key = program.as_ptr().cast::<()>().addr();
                if self.failed_passes.insert(key, program).is_none() {
                    eprintln!("Octara custom pass at {:?}: {error}", paint.source);
                }
                return Err(PaintFallback::EncodingFailed);
            }
        };
        if let Some(start) = start
            && let Some(measurement) = measurement
        {
            measurement.canvas_encode += start.elapsed();
            let [width, height] = paint.size;
            measurement.profile.canvas_pixels += u64::from(width) * u64::from(height);
        }
        if let CanvasTarget::Transient(slot) = target {
            if let Some(target) = self.targets.get_mut(slot) {
                *target = view.texture().clone();
            } else {
                self.targets.push(view.texture().clone());
            }
        }
        Ok((view, command))
    }
}

fn record_pass(
    draw: &WgpuPassEncoder,
    device: &wgpu::Device,
    paint: &CustomPassPaint,
    scale: f32,
    target: Option<&wgpu::Texture>,
    timestamps: Option<&mut TimestampFrame>,
) -> Result<(wgpu::TextureView, wgpu::CommandBuffer), PaintFallback> {
    let view = working_view(device, target, paint.size);
    // A failed author pass can invalidate its encoder, so record each pass independently.
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("octara custom pass") });
    TimestampFrame::commands(timestamps, &mut encoder, GpuPassKind::Canvas, |encoder, mut timestamps| {
        let timestamp_writes = timestamps.as_deref_mut().and_then(|timestamps| timestamps.clear_pass(GpuPassKind::CanvasClear));
        drop(super::encode::color_pass(encoder, &view, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), timestamp_writes));
        (draw.0)(&mut WgpuPass {
            device,
            encoder,
            target: &view,
            size: paint.size,
            scale,
            rect: paint.rect,
            radius: paint.radius,
            sampled_at: paint.sampled_at,
            input: &paint.input,
            compute_spec: paint.compute(),
            timestamps,
        })
    })?;
    Ok((view, encoder.finish()))
}

fn working_view(device: &wgpu::Device, target: Option<&wgpu::Texture>, [width, height]: [u32; 2]) -> wgpu::TextureView {
    let texture = target
        .filter(|target| target.width() == width && target.height() == height)
        .cloned()
        .unwrap_or_else(|| canvas_target(device, width, height));
    texture.create_view(&Default::default())
}

fn fullscreen_pipeline(
    device: &wgpu::Device,
    label: &'static str,
    source: &str,
    layout: Option<&wgpu::PipelineLayout>,
    fragment: &'static str,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(format!("{source}\n{}", include_str!("custom/fullscreen.wgsl")).into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout,
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("octara_fullscreen_vs"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some(fragment),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState { format: WORKING_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn canvas_target(device: &wgpu::Device, width: u32, height: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("octara canvas target"),
        size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: WORKING_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

pub(super) async fn checked_async<T>(device: &wgpu::Device, record: impl FnOnce() -> T) -> Result<T, wgpu::Error> {
    let (output, error) = with_error_scopes_async(device, record).await;
    error.map_or(Ok(output), Err)
}

#[cfg(not(target_arch = "wasm32"))]
#[doc(hidden)]
pub fn with_error_scopes<T>(device: &wgpu::Device, record: impl FnOnce() -> T) -> (T, Option<wgpu::Error>) {
    crate::block_on(with_error_scopes_async(device, record))
}

pub(super) async fn with_error_scopes_async<T>(device: &wgpu::Device, record: impl FnOnce() -> T) -> (T, Option<wgpu::Error>) {
    let scopes = ErrorScopes::new(device);
    let output = record();
    (output, scopes.pop().await)
}

pub struct ErrorScopes {
    validation: wgpu::ErrorScopeGuard,
    internal: wgpu::ErrorScopeGuard,
    memory: wgpu::ErrorScopeGuard,
}

impl ErrorScopes {
    pub fn new(device: &wgpu::Device) -> Self {
        let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        Self { validation, internal, memory }
    }

    /// Pops all scopes synchronously. Only their receipts are awaited.
    pub fn pop(self) -> impl Future<Output = Option<wgpu::Error>> {
        let validation = self.validation.pop();
        let internal = self.internal.pop();
        let memory = self.memory.pop();
        async move {
            let validation = validation.await;
            let internal = internal.await;
            let memory = memory.await;
            validation.or(internal).or(memory)
        }
    }
}
