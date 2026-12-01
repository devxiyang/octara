use super::atlas::SceneTextures;
use super::encode::color_pass;
use super::pipeline::color_texture;
use super::*;
use crate::plan::batch::Draw;
use crate::plan::{self, FramePlan, TargetInfo};
use octara_model::capture::{PaintFallback, PaintOutcome, PaintReceipt};
use octara_model::custom::{BackdropEffect, CustomPass, CustomPassMode, ShaderArtifact, ShaderMaterial, TransitionEffect};
use octara_model::geometry::{Rect, Size};
use octara_model::identity::NodeId;
use octara_model::paint::{ChunkRef, CustomPaint, Item, PaintInput, PaintMount, PaintProgram, Part, Picture, Quad, TransitionPaint};
use octara_model::theme::{Color, rgb};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

fn solid(rect: Rect, color: Color) -> Quad {
    Quad {
        source: NodeId::default(),
        rect,
        radius: [0.0; 4],
        fill: Some(color),
        gradient: None,
        border: [0.0; 4],
        border_color: Color::TRANSPARENT,
    }
}

const PICTURE_SIZE: Size = Size::new(32.0, 24.0);

fn picture(items: impl IntoIterator<Item = Item>) -> FrameScene {
    picture_parts(items.into_iter().map(Part::item).collect())
}

fn picture_parts(parts: Vec<Part>) -> FrameScene {
    FrameScene::new(PICTURE_SIZE, Color::TRANSPARENT, parts)
}

fn close(actual: [u8; 4], expected: [u8; 4]) {
    assert!(actual.into_iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 1), "pixel {actual:?}, expected {expected:?}");
}

fn device_target(device: &wgpu::Device, usage: wgpu::TextureUsages) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width: 32, height: 24, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: WORKING_FORMAT,
        usage: usage | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    })
}

fn linear_target(texture: &wgpu::Texture) -> FrameTarget<'_> {
    FrameTarget { texture, color: OutputColor::Linear }
}

fn half_pixel(pixel: [f32; 4]) -> [u8; 8] {
    pixel.map(|channel| half::f16::from_f32(channel).to_bits().to_le_bytes()).as_flattened().try_into().unwrap()
}

const PARAM_MATERIAL: &str = "fn octara_material(uv: vec2f, params: vec4f, time: f32) -> vec4f { return params; }";
const COPY_BACKDROP: &str = "
fn octara_backdrop(uv: vec2f, params: vec4f, time: f32, pixel: vec2f, bg: texture_2d<f32>) -> vec4f {
    let color = textureLoad(bg, vec2i(pixel), 0);
    return vec4f(color.rgb / max(color.a, 0.00001), color.a);
}";

fn material(source: &'static str) -> PaintProgram {
    ShaderMaterial::new(ShaderArtifact::Wgsl(source)).into()
}

fn shader_backdrop(source: &'static str) -> PaintProgram {
    BackdropEffect::Shader(ShaderMaterial::new(ShaderArtifact::Wgsl(source))).into()
}

fn gpu_pass(mode: CustomPassMode, draw: impl Fn(&mut WgpuPass<'_>) + Send + Sync + 'static) -> PaintProgram {
    CustomPass::new(mode).with_backend(WgpuPassEncoder::new(draw)).into()
}

fn program_box(rect: Rect, program: PaintProgram, params: [f32; 4]) -> CustomPaint {
    CustomPaint {
        fallback: solid(rect, rgb(0xff00ff)),
        program,
        input: params.into(),
        opacity: 1.0,
        mount: PaintMount::default(),
        exiting: false,
    }
}

fn profile_frame<'a>(
    gpu: &'a mut WgpuRenderer,
    target: &wgpu::Texture,
    list: &FrameScene,
    scale: f32,
    revision: u64,
) -> (RecordedFrame<'a>, FrameProfile) {
    let encoder = gpu.device().create_command_encoder(&Default::default());
    let sample = Some(PaintSample { revision, sampled_at: Duration::from_millis(revision) });
    let (frame, profile) =
        gpu.record(encoder, linear_target(target), FrameInput { list, scale, sample }, FrameProfileRequest::Gpu(Box::new(|_| {}))).unwrap();
    (frame, profile.expect("a profiled frame"))
}

mod canvases;
mod composition;
mod damage;
mod frames;
mod shaders;
