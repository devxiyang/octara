use octara::tree::tables::CustomPaintBinding;
use octara_model::capture::PaintFallback;
use octara_model::custom::{CustomComputePass, CustomPass, CustomPassMode, ShaderMaterial};
use octara_model::geometry::Rect;
use octara_model::identity::NodeId;
use octara_model::memory::MemoryPressure;
use octara_model::paint::{PaintInput, PaintMount, PaintProgram};
use rustc_hash::FxHashMap;
use std::future::{Future, poll_fn};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};
use std::time::Duration;

type PaintError = (PaintFallback, String);
type EncodePass = dyn Fn(&mut WebGpuPass<'_>) -> Result<(), PaintFallback> + Send + Sync;
const PAINT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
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
    pub device: &'a wgpu::Device,
    pub encoder: &'a mut wgpu::CommandEncoder,
    /// A transparent-cleared single-sample texture for linear premultiplied RGBA.
    pub target: &'a wgpu::TextureView,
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
    pub const FORMAT: wgpu::TextureFormat = PAINT_FORMAT;
}

/// Creates a browser encoder for each WebGPU device, also after device loss.
pub type WebGpuRendererFactory = Arc<dyn Fn(&wgpu::Device) -> Box<dyn WebGpuRenderer> + Send + Sync>;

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
        device: &'a wgpu::Device,
        encoder: &'a mut wgpu::CommandEncoder,
        target: &'a wgpu::TextureView,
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
    working: Option<wgpu::Texture>,
    materials: FxHashMap<ShaderMaterial, Result<wgpu::RenderPipeline, String>>,
    output: FxHashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    uniform: Option<wgpu::Buffer>,
}

impl Painter {
    pub(super) fn new(surface_renderer: Option<Box<dyn WebGpuRenderer>>) -> Self {
        Self { surface_renderer, working: None, materials: FxHashMap::default(), output: FxHashMap::default(), uniform: None }
    }

    pub(super) fn trim_memory(&mut self, pressure: MemoryPressure) {
        if pressure == MemoryPressure::Critical {
            self.working = None;
            self.materials.clear();
        }
    }

    pub(super) async fn draw(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        key: NodeId,
        paint: &Paint,
        size: [u32; 2],
        revision: u64,
    ) -> Result<wgpu::TextureView, PaintError> {
        if self.working.as_ref().is_none_or(|target| [target.width(), target.height()] != size) {
            self.working = Some(working_texture(device, size));
        }
        let view = self.working.as_ref().expect("browser paint target").create_view(&Default::default());

        if let Some(renderer) = &mut self.surface_renderer {
            let scopes = ErrorScopes::new(device);
            let mut encoder = command_encoder(device);
            clear(&mut encoder, &view);
            let recorded = renderer.record(&mut paint.pass(device, &mut encoder, &view, key, size, revision));
            if recorded == Ok(true) {
                queue.submit([encoder.finish()]);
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
            let uniform = self.uniform.get_or_insert_with(|| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(PAINT_LABEL),
                    size: 48,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            });
            let extent = [paint.rect.w * paint.scale, paint.rect.h * paint.scale];
            let time = paint.sampled_at.unwrap_or_default().as_secs_f32();
            let data = [paint.input.params, paint.radius.map(|radius| radius * paint.scale), [extent[0], extent[1], time, 0.0]];
            queue.write_buffer(uniform, 0, bytemuck::bytes_of(&data));
            let bind = bind_resource(device, &pipeline, uniform.as_entire_binding());
            let mut encoder = command_encoder(device);
            draw_triangle(&mut encoder, &view, &pipeline, &bind);
            queue.submit([encoder.finish()]);
            return encoding_result(scopes.pop().await, view);
        }

        let draw = paint.program.downcast_ref::<CustomPass>().and_then(CustomPass::backend::<WebGpuPassEncoder>);
        let draw = draw.ok_or((PaintFallback::UnsupportedProgram, "the program has no browser WebGPU encoder".into()))?;
        let scopes = ErrorScopes::new(device);
        let mut encoder = command_encoder(device);
        clear(&mut encoder, &view);
        let recorded = (draw.0)(&mut paint.pass(device, &mut encoder, &view, key, size, revision));
        if recorded.is_ok() {
            queue.submit([encoder.finish()]);
        }
        let validation = scopes.pop().await;
        recorded.map_err(|reason| (reason, "the browser WebGPU encoder rejected the paint region".into()))?;
        encoding_result(validation, view)
    }

    async fn material(&mut self, device: &wgpu::Device, mut material: &ShaderMaterial) -> Result<wgpu::RenderPipeline, PaintError> {
        loop {
            let result = match self.materials.entry(material.retain()) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    let source = material.wgsl_source().ok_or((PaintFallback::UnsupportedProgram, "expected a WGSL material".into()))?;
                    let scopes = ErrorScopes::new(device);
                    let source = format!("{source}\n{}", include_str!("material.wgsl"));
                    let candidate = fullscreen_pipeline(device, &source, PAINT_FORMAT, &[]);
                    let error = scopes.pop().await;
                    entry.insert(error.map_or(Ok(candidate), |error| Err(error.to_string())))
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

    pub(super) fn resolve(&mut self, device: &wgpu::Device, source: &wgpu::TextureView, target: &wgpu::TextureView) -> wgpu::CommandBuffer {
        let format = target.texture().format();
        let pipeline = self.output.entry(format).or_insert_with(|| {
            let srgb = f64::from(u8::from(format.is_srgb()));
            fullscreen_pipeline(device, include_str!("output.wgsl"), format, &[("srgb_attachment", srgb)])
        });
        let bind = bind_resource(device, pipeline, wgpu::BindingResource::TextureView(source));
        let mut encoder = command_encoder(device);
        draw_triangle(&mut encoder, target, pipeline, &bind);
        encoder.finish()
    }
}

fn command_encoder(device: &wgpu::Device) -> wgpu::CommandEncoder {
    device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some(PAINT_LABEL) })
}

fn encoding_result(error: Option<wgpu::Error>, output: wgpu::TextureView) -> Result<wgpu::TextureView, PaintError> {
    error.map_or(Ok(output), |error| Err((PaintFallback::EncodingFailed, error.to_string())))
}

fn working_texture(device: &wgpu::Device, [width, height]: [u32; 2]) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(PAINT_LABEL),
        size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: PAINT_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn fullscreen_pipeline(
    device: &wgpu::Device,
    source: &str,
    format: wgpu::TextureFormat,
    constants: &[(&str, f64)],
) -> wgpu::RenderPipeline {
    let source = format!("{source}\n{}", include_str!("triangle.wgsl"));
    let shader = device
        .create_shader_module(wgpu::ShaderModuleDescriptor { label: Some(PAINT_LABEL), source: wgpu::ShaderSource::Wgsl(source.into()) });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(PAINT_LABEL),
        layout: None,
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("web_vertex"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("web_fragment"),
            compilation_options: wgpu::PipelineCompilationOptions { constants, ..Default::default() },
            targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn bind_resource(device: &wgpu::Device, pipeline: &wgpu::RenderPipeline, resource: wgpu::BindingResource<'_>) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(PAINT_LABEL),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry { binding: 0, resource }],
    })
}

fn clear(encoder: &mut wgpu::CommandEncoder, view: &wgpu::TextureView) {
    drop(color_pass(encoder, view));
}

fn draw_triangle(encoder: &mut wgpu::CommandEncoder, view: &wgpu::TextureView, pipeline: &wgpu::RenderPipeline, bind: &wgpu::BindGroup) {
    let mut pass = color_pass(encoder, view);
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, bind, &[]);
    pass.draw(0..3, 0..1);
}

fn color_pass<'a>(encoder: &'a mut wgpu::CommandEncoder, view: &wgpu::TextureView) -> wgpu::RenderPass<'a> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(PAINT_LABEL),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
        })],
        ..Default::default()
    })
}

pub(super) struct ErrorScopes {
    validation: wgpu::ErrorScopeGuard,
    internal: wgpu::ErrorScopeGuard,
    memory: wgpu::ErrorScopeGuard,
}

impl ErrorScopes {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        Self { validation, internal, memory }
    }

    pub(super) fn pop(self) -> impl Future<Output = Option<wgpu::Error>> {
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

#[derive(Default)]
pub(super) struct DeviceLoss {
    lost: AtomicBool,
    waiter: Mutex<Option<Waker>>,
}

impl DeviceLoss {
    pub(super) fn record(&self) -> bool {
        if self.lost.swap(true, Ordering::AcqRel) {
            return false;
        }
        let waiter = self.waiter.lock().expect("device loss waiter").take();
        if let Some(waiter) = waiter {
            waiter.wake();
        }
        true
    }

    pub(super) fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Acquire)
    }

    pub(super) async fn until_lost<T>(&self, work: impl Future<Output = T>) -> Option<T> {
        let mut work = pin!(work);
        let _clear_waiter = std::mem::DropGuard::new(self, |loss| {
            let waiter = loss.waiter.lock().expect("device loss waiter").take();
            drop(waiter);
        });
        poll_fn(|cx| {
            {
                let mut waiter = self.waiter.lock().expect("device loss waiter");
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
