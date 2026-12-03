use octara::tree::tables::CustomPaintBinding;
use octara_core::model::capture::PaintFallback;
use octara_core::model::custom::{CustomComputePass, CustomPass, CustomPassMode, ShaderMaterial};
use octara_core::model::geometry::Rect;
use octara_core::model::identity::NodeId;
use octara_core::model::memory::MemoryPressure;
use octara_core::model::paint::{PaintInput, PaintMount, PaintProgram};
use rustc_hash::FxHashMap;
use std::cell::{Cell, RefCell};
use std::future::{Future, poll_fn};
use std::pin::pin;
use std::sync::Arc;
use std::task::{Poll, Waker};
use std::time::Duration;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{
    GpuAutoLayoutMode, GpuBindGroup, GpuBindGroupDescriptor, GpuBindGroupEntry, GpuBuffer, GpuBufferBinding, GpuBufferDescriptor,
    GpuColorTargetState, GpuCommandBuffer, GpuCommandEncoder, GpuCommandEncoderDescriptor, GpuDevice, GpuErrorFilter, GpuExtent3dDict,
    GpuFragmentState, GpuLoadOp, GpuQueue, GpuRenderPassColorAttachment, GpuRenderPassDescriptor, GpuRenderPassEncoder, GpuRenderPipeline,
    GpuRenderPipelineDescriptor, GpuShaderModuleDescriptor, GpuStoreOp, GpuTextureDescriptor, GpuTextureFormat, GpuTextureView,
    GpuVertexState, gpu_buffer_usage, gpu_texture_usage,
};

type PaintError = (PaintFallback, String);
type EncodePass = dyn Fn(&mut WebGpuPass<'_>) -> Result<(), PaintFallback> + Send + Sync;
const PAINT_FORMAT: GpuTextureFormat = GpuTextureFormat::Rgba16float;
const PAINT_LABEL: &str = "Octara WebGPU paint";

/// A browser WebGPU encoder for a [`CustomPass`].
pub struct WebGpuPassEncoder(Box<EncodePass>);

impl WebGpuPassEncoder {
    pub fn new(encode: impl Fn(&mut WebGpuPass<'_>) + Send + Sync + 'static) -> Self {
        Self::try_new(move |pass| {
            encode(pass);
            Ok(())
        })
    }

    pub fn try_new(encode: impl Fn(&mut WebGpuPass<'_>) -> Result<(), PaintFallback> + Send + Sync + 'static) -> Self {
        Self(Box::new(encode))
    }
}

/// One committed paint region and its browser-owned working attachment.
pub struct WebGpuPass<'a> {
    pub device: &'a GpuDevice,
    pub encoder: &'a GpuCommandEncoder,
    /// A transparent-cleared single-sample texture for linear premultiplied RGBA.
    pub target: &'a GpuTextureView,
    pub node: NodeId,
    pub revision: u64,
    pub size: [u32; 2],
    pub scale: f32,
    pub rect: Rect,
    pub radius: [f32; 4],
    pub sampled_at: Option<Duration>,
    pub program: &'a PaintProgram,
    pub input: &'a PaintInput,
    pub compute: Option<CustomComputePass>,
}

impl WebGpuPass<'_> {
    pub const FORMAT: GpuTextureFormat = PAINT_FORMAT;
}

/// Creates a browser encoder for each WebGPU device, also after device loss.
pub type WebGpuRendererFactory = Arc<dyn Fn(&GpuDevice) -> Box<dyn WebGpuRenderer> + Send + Sync>;

/// Records local WebGPU paint supplied by the browser host.
pub trait WebGpuRenderer {
    /// Returns whether this renderer recorded the region. The host submits accepted commands.
    /// Returning false discards the commands and invokes the program's built-in encoder.
    fn record(&mut self, pass: &mut WebGpuPass<'_>) -> Result<bool, PaintFallback>;
}

#[derive(Clone)]
pub(super) struct Paint {
    rect: Rect,
    radius: [f32; 4],
    scale: f32,
    sampled_at: Option<Duration>,
    program: PaintProgram,
    input: PaintInput,
    mount: PaintMount,
}

impl Paint {
    pub(super) fn new(binding: &CustomPaintBinding, mut rect: Rect, radius: [f32; 4], scale: f32, now: Duration) -> Option<Self> {
        let sampled_at = if let Some(pass) = binding.program.downcast_ref::<CustomPass>()
            && pass.backend::<WebGpuPassEncoder>().is_some()
        {
            match pass.mode() {
                CustomPassMode::Retained => {
                    rect.x = 0.0;
                    rect.y = 0.0;
                    None
                }
                CustomPassMode::Volatile => Some(now),
            }
        } else {
            let material = binding.program.downcast_ref::<ShaderMaterial>()?;
            material.wgsl_source()?;
            material.uses_time().then_some(now)
        };
        Some(Self {
            rect,
            radius: rect.corner_radii(radius),
            scale,
            sampled_at,
            program: binding.program.clone(),
            input: binding.input.clone(),
            mount: binding.mount.clone(),
        })
    }

    pub(super) fn uses_time(&self) -> bool {
        self.program.downcast_ref::<ShaderMaterial>().is_some_and(ShaderMaterial::uses_time)
    }

    pub(super) fn resampled(&self, now: Duration) -> Self {
        Self { sampled_at: Some(now), ..self.clone() }
    }

    pub(super) fn extent(&self, max: u32) -> Option<[u32; 2]> {
        let size = [self.rect.w, self.rect.h].map(|axis| (axis * self.scale).ceil());
        size.iter().all(|&axis| axis >= 1.0 && axis <= max as f32).then(|| size.map(|axis| axis as u32))
    }

    fn pass<'a>(
        &'a self,
        device: &'a GpuDevice,
        encoder: &'a GpuCommandEncoder,
        target: &'a GpuTextureView,
        node: NodeId,
        size: [u32; 2],
        revision: u64,
    ) -> WebGpuPass<'a> {
        WebGpuPass {
            device,
            encoder,
            target,
            node,
            revision,
            size,
            scale: self.scale,
            rect: self.rect,
            radius: self.radius,
            sampled_at: self.sampled_at,
            program: &self.program,
            input: &self.input,
            compute: self.program.downcast_ref::<CustomPass>().and_then(CustomPass::compute),
        }
    }
}

impl PartialEq for Paint {
    fn eq(&self, other: &Self) -> bool {
        self.rect == other.rect
            && self.radius == other.radius
            && self.scale == other.scale
            && self.program == other.program
            && self.input == other.input
            && self.mount == other.mount
            && (self.uses_time() || self.sampled_at == other.sampled_at)
    }
}

pub(super) struct Painter {
    surface_renderer: Option<Box<dyn WebGpuRenderer>>,
    working: Option<([u32; 2], GpuTextureView)>,
    materials: FxHashMap<ShaderMaterial, Result<GpuRenderPipeline, String>>,
    output: Option<GpuRenderPipeline>,
    uniform: Option<GpuBuffer>,
}

impl Painter {
    pub(super) fn new(surface_renderer: Option<Box<dyn WebGpuRenderer>>) -> Self {
        Self { surface_renderer, working: None, materials: FxHashMap::default(), output: None, uniform: None }
    }

    pub(super) fn trim_memory(&mut self, pressure: MemoryPressure) {
        if pressure == MemoryPressure::Critical {
            self.working = None;
            self.materials.clear();
        }
    }

    pub(super) async fn draw(
        &mut self,
        device: &GpuDevice,
        queue: &GpuQueue,
        key: NodeId,
        paint: &Paint,
        size: [u32; 2],
        revision: u64,
    ) -> Result<GpuTextureView, PaintError> {
        let view = self.working_view(device, size).await?;

        if let Some(renderer) = &mut self.surface_renderer {
            let scopes = ErrorScopes::new(device);
            let encoder = command_encoder(device);
            color_pass(&encoder, &view).map_err(encoding_error)?.end();
            let recorded = renderer.record(&mut paint.pass(device, &encoder, &view, key, size, revision));
            if recorded == Ok(true) {
                queue.submit(&[encoder.finish()]);
            }
            if let Err(reason) = recorded {
                let _ = scopes.pop().await;
                return Err((reason, "the WebGPU renderer rejected the paint region".into()));
            }
            let validation = scopes.pop().await;
            if recorded == Ok(true) {
                return encoding_result(validation, view);
            }
        }

        if let Some(material) = paint.program.downcast_ref::<ShaderMaterial>() {
            let pipeline = self.material(device, material).await?;
            let scopes = ErrorScopes::new(device);
            let uniform = match &self.uniform {
                Some(uniform) => uniform,
                None => {
                    let desc = GpuBufferDescriptor::new(48, gpu_buffer_usage::UNIFORM | gpu_buffer_usage::COPY_DST);
                    desc.set_label(PAINT_LABEL);
                    self.uniform.insert(device.create_buffer(&desc).map_err(encoding_error)?)
                }
            };
            let extent = [paint.rect.w * paint.scale, paint.rect.h * paint.scale];
            let time = paint.sampled_at.unwrap_or_default().as_secs_f32();
            let data = [paint.input.params, paint.radius.map(|radius| radius * paint.scale), [extent[0], extent[1], time, 0.0]];
            queue.write_buffer_with_u32_and_u8_slice(uniform, 0, bytemuck::bytes_of(&data)).map_err(encoding_error)?;
            let binding = GpuBindGroupEntry::new_with_gpu_buffer_binding(0, &GpuBufferBinding::new(uniform));
            let bind = bind_resource(device, &pipeline, binding);
            let encoder = command_encoder(device);
            draw_triangle(&encoder, &view, &pipeline, &bind).map_err(encoding_error)?;
            queue.submit(&[encoder.finish()]);
            return encoding_result(scopes.pop().await, view);
        }

        let draw = paint.program.downcast_ref::<CustomPass>().and_then(CustomPass::backend::<WebGpuPassEncoder>);
        let draw = draw.ok_or((PaintFallback::UnsupportedProgram, "the program has no browser WebGPU encoder".into()))?;
        let scopes = ErrorScopes::new(device);
        let encoder = command_encoder(device);
        color_pass(&encoder, &view).map_err(encoding_error)?.end();
        let recorded = (draw.0)(&mut paint.pass(device, &encoder, &view, key, size, revision));
        if recorded.is_ok() {
            queue.submit(&[encoder.finish()]);
        }
        let validation = scopes.pop().await;
        recorded.map_err(|reason| (reason, "the browser WebGPU encoder rejected the paint region".into()))?;
        encoding_result(validation, view)
    }

    async fn working_view(&mut self, device: &GpuDevice, size: [u32; 2]) -> Result<GpuTextureView, PaintError> {
        if let Some((current, view)) = &self.working
            && *current == size
        {
            return Ok(view.clone());
        }
        let scopes = ErrorScopes::new(device);
        let candidate = working_view(device, size);
        let validation = scopes.pop().await;
        let view = candidate.map_err(|error| (PaintFallback::PreparationFailed, error_message(error)))?;
        if let Some(error) = validation {
            return Err((PaintFallback::PreparationFailed, error));
        }
        self.working = Some((size, view.clone()));
        Ok(view)
    }

    async fn material(&mut self, device: &GpuDevice, mut material: &ShaderMaterial) -> Result<GpuRenderPipeline, PaintError> {
        loop {
            let result = match self.materials.entry(material.retain()) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    let source = material.wgsl_source().ok_or((PaintFallback::UnsupportedProgram, "expected a WGSL material".into()))?;
                    let scopes = ErrorScopes::new(device);
                    let source = format!("{source}\n{}", include_str!("material.wgsl"));
                    let candidate = fullscreen_pipeline(device, &source, PAINT_FORMAT);
                    let error = scopes.pop().await;
                    entry.insert(match error {
                        Some(error) => Err(error),
                        None => candidate.map_err(error_message),
                    })
                }
            };
            match result {
                Ok(pipeline) => {
                    material.mark_patch_prepared();
                    return Ok(pipeline.clone());
                }
                Err(error) => {
                    material.mark_patch_rejected();
                    material = material.previous_patch().ok_or_else(|| (PaintFallback::PreparationFailed, error.clone()))?;
                }
            }
        }
    }

    pub(super) fn resolve(
        &mut self,
        device: &GpuDevice,
        source: &GpuTextureView,
        target: &GpuTextureView,
        format: GpuTextureFormat,
    ) -> Result<GpuCommandBuffer, JsValue> {
        let pipeline = match &self.output {
            Some(pipeline) => pipeline,
            None => self.output.insert(fullscreen_pipeline(device, include_str!("output.wgsl"), format)?),
        };
        let bind = bind_resource(device, pipeline, GpuBindGroupEntry::new_with_gpu_texture_view(0, source));
        let encoder = command_encoder(device);
        draw_triangle(&encoder, target, pipeline, &bind)?;
        Ok(encoder.finish())
    }
}

fn command_encoder(device: &GpuDevice) -> GpuCommandEncoder {
    let desc = GpuCommandEncoderDescriptor::new();
    desc.set_label(PAINT_LABEL);
    device.create_command_encoder_with_descriptor(&desc)
}

pub(super) fn error_message(error: JsValue) -> String {
    error
        .as_string()
        .or_else(|| error.dyn_ref::<js_sys::Error>().map(|error| error.message().into()))
        .unwrap_or_else(|| format!("{error:?}"))
}

fn encoding_error(error: JsValue) -> PaintError {
    (PaintFallback::EncodingFailed, error_message(error))
}

fn encoding_result(error: Option<String>, output: GpuTextureView) -> Result<GpuTextureView, PaintError> {
    error.map_or(Ok(output), |error| Err((PaintFallback::EncodingFailed, error)))
}

fn working_view(device: &GpuDevice, [width, height]: [u32; 2]) -> Result<GpuTextureView, JsValue> {
    let size = GpuExtent3dDict::new(width);
    size.set_height(height);
    let usage = gpu_texture_usage::RENDER_ATTACHMENT
        | gpu_texture_usage::TEXTURE_BINDING
        | gpu_texture_usage::STORAGE_BINDING
        | gpu_texture_usage::COPY_SRC
        | gpu_texture_usage::COPY_DST;
    let desc = GpuTextureDescriptor::new_with_gpu_extent_3d_dict(PAINT_FORMAT, &size, usage);
    desc.set_label(PAINT_LABEL);
    device.create_texture(&desc)?.create_view()
}

fn fullscreen_pipeline(device: &GpuDevice, source: &str, format: GpuTextureFormat) -> Result<GpuRenderPipeline, JsValue> {
    let source = format!("{source}\n{}", include_str!("triangle.wgsl"));
    let module = GpuShaderModuleDescriptor::new(&source);
    module.set_label(PAINT_LABEL);
    let shader = device.create_shader_module(&module);
    let vertex = GpuVertexState::new(&shader);
    vertex.set_entry_point("web_vertex");
    let fragment = GpuFragmentState::new(&shader, &[js_sys::JsNullable::wrap(GpuColorTargetState::new(format))]);
    fragment.set_entry_point("web_fragment");
    let desc = GpuRenderPipelineDescriptor::new_with_gpu_auto_layout_mode(GpuAutoLayoutMode::Auto, &vertex);
    desc.set_label(PAINT_LABEL);
    desc.set_fragment(&fragment);
    device.create_render_pipeline(&desc)
}

fn bind_resource(device: &GpuDevice, pipeline: &GpuRenderPipeline, resource: GpuBindGroupEntry) -> GpuBindGroup {
    let desc = GpuBindGroupDescriptor::new(&[resource], &pipeline.get_bind_group_layout(0));
    desc.set_label(PAINT_LABEL);
    device.create_bind_group(&desc)
}

fn draw_triangle(
    encoder: &GpuCommandEncoder,
    view: &GpuTextureView,
    pipeline: &GpuRenderPipeline,
    bind: &GpuBindGroup,
) -> Result<(), JsValue> {
    let pass = color_pass(encoder, view)?;
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, Some(bind));
    pass.draw(3);
    pass.end();
    Ok(())
}

fn color_pass(encoder: &GpuCommandEncoder, view: &GpuTextureView) -> Result<GpuRenderPassEncoder, JsValue> {
    // The WebGPU default clear color is transparent black.
    let attachment = GpuRenderPassColorAttachment::new_with_gpu_texture_view(GpuLoadOp::Clear, GpuStoreOp::Store, view);
    let desc = GpuRenderPassDescriptor::new(&[js_sys::JsNullable::wrap(attachment)]);
    desc.set_label(PAINT_LABEL);
    encoder.begin_render_pass(&desc)
}

pub(super) struct ErrorScopes {
    device: GpuDevice,
    pending: bool,
}

impl ErrorScopes {
    pub(super) fn new(device: &GpuDevice) -> Self {
        device.push_error_scope(GpuErrorFilter::OutOfMemory);
        device.push_error_scope(GpuErrorFilter::Internal);
        device.push_error_scope(GpuErrorFilter::Validation);
        Self { device: device.clone(), pending: true }
    }

    pub(super) fn pop(mut self) -> impl Future<Output = Option<String>> {
        self.pending = false;
        let [validation, internal, memory] = std::array::from_fn(|_| self.device.pop_error_scope());
        async move {
            [validation.await, internal.await, memory.await].into_iter().find_map(|result| match result {
                Ok(error) => error.into_option().map(|error| error.message()),
                Err(error) => Some(error_message(error)),
            })
        }
    }
}

impl Drop for ErrorScopes {
    fn drop(&mut self) {
        if self.pending {
            for _ in 0..3 {
                let _ = self.device.pop_error_scope();
            }
        }
    }
}

#[derive(Default)]
pub(super) struct DeviceLoss {
    lost: Cell<bool>,
    waiter: RefCell<Option<Waker>>,
}

impl DeviceLoss {
    pub(super) fn record(&self) -> bool {
        if self.lost.replace(true) {
            return false;
        }
        let waiter = self.waiter.borrow_mut().take();
        if let Some(waiter) = waiter {
            waiter.wake();
        }
        true
    }

    pub(super) fn is_lost(&self) -> bool {
        self.lost.get()
    }

    pub(super) async fn until_lost<T>(&self, work: impl Future<Output = T>) -> Option<T> {
        let mut work = pin!(work);
        let _clear_waiter = std::mem::DropGuard::new(self, |loss| {
            let waiter = loss.waiter.borrow_mut().take();
            drop(waiter);
        });
        poll_fn(|cx| {
            {
                let mut waiter = self.waiter.borrow_mut();
                if self.is_lost() {
                    return Poll::Ready(None);
                }
                if waiter.as_ref().is_none_or(|waker| !waker.will_wake(cx.waker())) {
                    *waiter = Some(cx.waker().clone());
                }
            }
            work.as_mut().poll(cx).map(|value| (!self.is_lost()).then_some(value))
        })
        .await
    }
}
