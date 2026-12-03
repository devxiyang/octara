//! Scoped Metal hooks for authored custom canvas passes.

use crate::{
    GpuContext, MetalError, SubmitBackend,
    extensions::ProfileStage,
    submit::{ComputeEncoder, FrameEncoder, RenderEncoder, RenderProfile},
    target::{self, Device},
};
use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use octara_core::model::custom::CustomPass;
use octara_render::frame::{CustomPassBinding, FrameView};
use std::{any::Any, cell::Cell};

type Texture = ProtocolObject<dyn MTLTexture>;
type Fence = ProtocolObject<dyn MTLFence>;
type Buffer = ProtocolObject<dyn MTLBuffer>;
type ComputePipeline = ProtocolObject<dyn MTLComputePipelineState>;
type RenderPipeline = ProtocolObject<dyn MTLRenderPipelineState>;
type CustomProgram = dyn Fn(&mut MetalCustomPassContext<'_>) -> Result<(), MetalError> + Send + Sync;

/// Metal-specific commands for an authored offscreen canvas.
pub struct MetalCustomPass(Box<CustomProgram>);

impl MetalCustomPass {
    pub fn new(encode: impl Fn(&mut MetalCustomPassContext<'_>) -> Result<(), MetalError> + Send + Sync + 'static) -> Self {
        Self(Box::new(encode))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct MetalCustomCapabilities {
    pub submission_backend: SubmitBackend,
    pub max_threads_per_group: [usize; 3],
    pub target_format: MTLPixelFormat,
}

impl GpuContext {
    /// Reports the scoped custom canvas contract available on this device.
    pub fn custom_pass_capabilities(&self) -> MetalCustomCapabilities {
        let MTLSize { width, height, depth } = self.device().maxThreadsPerThreadgroup();
        MetalCustomCapabilities {
            submission_backend: self.submit_backend(),
            max_threads_per_group: [width, height, depth],
            target_format: MTLPixelFormat::RGBA16Float,
        }
    }
}

/// Commands are recorded in one frame and retained through its GPU completion.
/// The target is linear RGBA16F in the enclosing target's primaries.
pub struct MetalCustomPassContext<'a> {
    pub device: &'a Device,
    pub target: &'a Texture,
    pub binding: &'a CustomPassBinding,
    pub extent_px: [u32; 2],
    pub scale: f32,
    pub display_p3: bool,
    commands: &'a mut dyn Commands,
}

impl MetalCustomPassContext<'_> {
    pub fn input<T: Any>(&self) -> Option<&T> {
        self.binding.input.data()
    }

    pub fn graphics(&mut self, mut encode: impl FnMut(&dyn MetalCustomGraphics) -> Result<(), MetalError>) -> Result<(), MetalError> {
        self.commands.graphics(&mut encode)
    }

    pub fn compute(&mut self, mut encode: impl FnMut(&dyn MetalCustomCompute) -> Result<(), MetalError>) -> Result<(), MetalError> {
        self.commands.compute(&mut encode)
    }
}

pub trait MetalCustomGraphics {
    fn set_pipeline(&self, pipeline: &RenderPipeline);
    fn set_vertex_buffer(&self, index: usize, buffer: &Buffer);
    fn set_fragment_buffer(&self, index: usize, buffer: &Buffer);
    fn set_fragment_texture(&self, index: usize, texture: &Texture);
    fn set_vertex_bytes(&self, index: usize, bytes: &[u8]);
    fn set_fragment_bytes(&self, index: usize, bytes: &[u8]);
    fn draw(&self, vertices: usize, instance_count: usize);
}

pub trait MetalCustomCompute {
    fn set_pipeline(&self, pipeline: &ComputePipeline);
    fn set_texture(&self, index: usize, texture: &Texture);
    fn set_buffer(&self, index: usize, buffer: &Buffer);
    fn set_bytes(&self, index: usize, bytes: &[u8]);
    fn dispatch(&self, threads: [usize; 3], group: [usize; 3]);
}

trait Commands {
    fn graphics(&mut self, encode: &mut dyn FnMut(&dyn MetalCustomGraphics) -> Result<(), MetalError>) -> Result<(), MetalError>;
    fn compute(&mut self, encode: &mut dyn FnMut(&dyn MetalCustomCompute) -> Result<(), MetalError>) -> Result<(), MetalError>;
}

struct Recording<'a, F> {
    frame: &'a F,
    target: &'a Texture,
    fence: &'a Fence,
    extent: [u32; 2],
    ordered: bool,
    render_passes: &'a mut u32,
    draw_calls: &'a mut u32,
}

impl<F: FrameEncoder> Commands for Recording<'_, F> {
    fn graphics(&mut self, encode: &mut dyn FnMut(&dyn MetalCustomGraphics) -> Result<(), MetalError>) -> Result<(), MetalError> {
        let desc = target::pass_descriptor(self.target, None, MTLLoadAction::Load, [0.0; 4]);
        desc.setRenderTargetWidth(self.extent[0] as usize);
        desc.setRenderTargetHeight(self.extent[1] as usize);
        let pass = self.frame.render(&desc, None, RenderProfile::Color)?;
        if self.ordered {
            pass.wait_fence(self.fence, MTLRenderStages::Vertex | MTLRenderStages::Fragment);
        }
        let [width, height] = self.extent.map(f64::from);
        pass.set_viewport(MTLViewport { originX: 0.0, originY: 0.0, width, height, znear: 0.0, zfar: 1.0 });
        let draws = Cell::new(0);
        let result = encode(&Graphics { frame: self.frame, encoder: &pass, draws: &draws });
        *self.draw_calls += draws.get();
        pass.update_fence(self.fence, MTLRenderStages::Fragment);
        pass.finish();
        self.ordered = true;
        *self.render_passes += 1;
        result
    }

    fn compute(&mut self, encode: &mut dyn FnMut(&dyn MetalCustomCompute) -> Result<(), MetalError>) -> Result<(), MetalError> {
        let pass = self.frame.compute(None, ProfileStage::Prepare)?;
        if self.ordered {
            pass.wait_fence(self.fence);
        }
        let result = encode(&Compute { frame: self.frame, encoder: &pass });
        pass.update_fence(self.fence);
        pass.finish();
        self.ordered = true;
        result
    }
}

struct Graphics<'a, F, E> {
    frame: &'a F,
    encoder: &'a E,
    draws: &'a Cell<u32>,
}

impl<F: FrameEncoder, E: RenderEncoder> MetalCustomGraphics for Graphics<'_, F, E> {
    fn set_pipeline(&self, pipeline: &RenderPipeline) {
        self.frame.keep_resource(ProtocolObject::from_ref(pipeline));
        self.encoder.set_pipeline(pipeline);
    }
    fn set_vertex_buffer(&self, index: usize, buffer: &Buffer) {
        self.frame.keep_resource(ProtocolObject::from_ref(buffer));
        self.encoder.set_vertex_buffer(index, buffer, 0);
    }
    fn set_fragment_buffer(&self, index: usize, buffer: &Buffer) {
        self.frame.keep_resource(ProtocolObject::from_ref(buffer));
        self.encoder.set_fragment_buffer(index, buffer, 0);
    }
    fn set_fragment_texture(&self, index: usize, texture: &Texture) {
        self.frame.keep_resource(ProtocolObject::from_ref(texture));
        self.encoder.set_fragment_texture(index, texture);
    }
    fn set_vertex_bytes(&self, index: usize, bytes: &[u8]) {
        self.encoder.set_vertex_bytes(index, bytes);
    }
    fn set_fragment_bytes(&self, index: usize, bytes: &[u8]) {
        self.encoder.set_fragment_bytes(index, bytes);
    }
    fn draw(&self, vertices: usize, instance_count: usize) {
        self.encoder.draw_instances(vertices, 0, instance_count);
        self.draws.set(self.draws.get() + 1);
    }
}

struct Compute<'a, F, E> {
    frame: &'a F,
    encoder: &'a E,
}

impl<F: FrameEncoder, E: ComputeEncoder> MetalCustomCompute for Compute<'_, F, E> {
    fn set_pipeline(&self, pipeline: &ComputePipeline) {
        self.frame.keep_resource(ProtocolObject::from_ref(pipeline));
        self.encoder.set_pipeline(pipeline);
    }
    fn set_texture(&self, index: usize, texture: &Texture) {
        self.frame.keep_resource(ProtocolObject::from_ref(texture));
        self.encoder.set_texture(index, texture);
    }
    fn set_buffer(&self, index: usize, buffer: &Buffer) {
        self.frame.keep_resource(ProtocolObject::from_ref(buffer));
        self.encoder.set_buffer(index, buffer, 0);
    }
    fn set_bytes(&self, index: usize, bytes: &[u8]) {
        self.encoder.set_bytes(index, bytes);
    }
    fn dispatch(&self, [width, height, depth]: [usize; 3], group: [usize; 3]) {
        let [gx, gy, gz] = group;
        self.encoder.dispatch_threads(MTLSize { width, height, depth }, MTLSize { width: gx, height: gy, depth: gz });
    }
}

pub(super) fn extent(view: &FrameView<'_>, binding: &CustomPassBinding) -> Result<[u32; 2], MetalError> {
    let [left, top, right, bottom] = binding.rect;
    let t = view.streams.transforms.get(binding.transform_id as usize).ok_or("Metal custom canvas transform is out of bounds")?;
    if binding.clip_chain_id != octara_render::frame::CLIP_ROOT && binding.clip_chain_id as usize >= view.streams.clip_nodes.len() {
        return Err("Metal custom canvas clip is out of bounds".into());
    }
    let scale = view.header.scale;
    let x = t.m[0].hypot(t.m[1]) * scale;
    let y = t.m[2].hypot(t.m[3]) * scale;
    let width = ((right - left) * x).ceil();
    let height = ((bottom - top) * y).ceil();
    if !width.is_finite() || !height.is_finite() || width > 16_384.0 || height > 16_384.0 {
        return Err("Metal custom canvas extent exceeds its supported bounds".into());
    }
    Ok([width as u32, height as u32])
}

pub(super) fn render<F: FrameEncoder>(
    frame: &F,
    target: &Texture,
    binding: &CustomPassBinding,
    fence: &Fence,
    view: &FrameView<'_>,
    display_p3: bool,
    (passes, draws): (&mut u32, &mut u32),
) -> Result<[u32; 2], MetalError> {
    let encoder = binding
        .program
        .downcast_ref::<CustomPass>()
        .and_then(|program| program.backend::<MetalCustomPass>())
        .ok_or("custom canvas has no Metal pass capability")?;
    let extent = extent(view, binding)?;
    if extent.contains(&0) {
        return Ok(extent);
    }
    let desc = target::pass_descriptor(target, None, MTLLoadAction::Clear, [0.0; 4]);
    let pass = frame.render(&desc, None, RenderProfile::Color)?;
    if *passes != 0 {
        pass.wait_fence(fence, MTLRenderStages::Fragment);
    }
    pass.update_fence(fence, MTLRenderStages::Fragment);
    pass.finish();
    *passes += 1;
    let mut commands = Recording { frame, target, fence, extent, ordered: true, render_passes: passes, draw_calls: draws };
    let device = target.device();
    (encoder.0)(&mut MetalCustomPassContext {
        device: &device,
        target,
        extent_px: extent,
        scale: view.header.scale,
        binding,
        display_p3,
        commands: &mut commands,
    })?;
    Ok(extent)
}
