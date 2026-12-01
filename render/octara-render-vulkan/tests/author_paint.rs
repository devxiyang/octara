//! Author effects on the same offscreen Vulkan encoder used by native surfaces.

#![cfg(target_os = "linux")]

use octara_model::{
    capture::{PaintFallback, PaintOutcome, PaintSample},
    custom::{BackdropEffect, CustomPass, CustomPassMode, ShaderArtifact, ShaderMaterial},
    geometry::{Rect, Size},
    identity::NodeId,
    paint::{CustomPaint, FrameScene, Item, PaintInput, PaintMount, PaintProgram, Part, Quad},
    theme::{Color, rgb},
};
use octara_render_vulkan::{Capture, Device, Instance, Renderer, VulkanPassEncoder, vk};
use octara_shader_macros::octara_shader;
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

const MATERIAL: ShaderArtifact =
    octara_shader!(material, "fn material(input: MaterialInput) -> vec4f { return vec4f(input.params.x, 0.0, 0.0, 1.0); }");
const BACKDROP: ShaderArtifact = octara_shader!(
    backdrop,
    "fn backdrop(input: BackdropInput, bg: texture_2d<f32>) -> vec4f {
        let color = textureLoad(bg, vec2i(input.pixel), 0);
        return vec4f(color.b, color.g, color.r, color.a);
    }"
);

fn renderer() -> Option<Renderer> {
    let result = Instance::new().and_then(|instance| Device::new(instance, None)).and_then(Renderer::new);
    match result {
        Ok(renderer) => Some(renderer),
        Err(error) => {
            assert!(std::env::var_os("OCTARA_REQUIRE_GPU").is_none(), "Vulkan author effects require a GPU: {error}");
            eprintln!("Vulkan author effects skipped: {error}");
            None
        }
    }
}

fn quad(rect: Rect, radius: f32) -> Quad {
    Quad {
        source: NodeId::default(),
        rect,
        radius: [radius; 4],
        fill: Some(rgb(0x00ff00)),
        gradient: None,
        border: [0.0; 4],
        border_color: Color::TRANSPARENT,
    }
}

fn scene(program: PaintProgram, mount: PaintMount, input: PaintInput, background: Color) -> FrameScene {
    let source = NodeId::default();
    let items = [
        Item::PushClip { source, rect: Rect::new(6.0, 0.0, 20.0, 32.0), radius: [0.0; 4] },
        Item::Custom(CustomPaint {
            fallback: quad(Rect::new(4.0, 4.0, 16.0, 16.0), 7.0),
            program,
            mount,
            exiting: false,
            input,
            opacity: 1.0,
        }),
        Item::PopClip,
    ];
    FrameScene::new(Size::new(40.0, 32.0), background, items.into_iter().map(Part::item).collect())
}

fn pixel(frame: &Capture, x: u32, y: u32) -> [u8; 4] {
    let start = ((y * frame.width + x) * 4) as usize;
    frame.rgba[start..start + 4].try_into().unwrap()
}

#[test]
fn aot_material_inherits_corner_and_ancestor_clipping() {
    let Some(mut renderer) = renderer() else { return };
    let scene = scene(ShaderMaterial::new(MATERIAL).into(), PaintMount::default(), [1.0, 0.0, 0.0, 0.0].into(), Color::BLACK);
    let pixels = renderer.capture(&scene, 1.0, None).unwrap();
    assert_eq!(pixels.effects[0].outcome, PaintOutcome::Rendered);
    assert_eq!(pixel(&pixels, 10, 12), [255, 0, 0, 255]);
    assert_eq!(pixel(&pixels, 5, 12), [0, 0, 0, 255]);
    assert_eq!(pixel(&pixels, 6, 4), [0, 0, 0, 255]);
}

#[test]
fn aot_backdrop_samples_the_cropped_prefix() {
    let Some(mut renderer) = renderer() else { return };
    let scene =
        scene(BackdropEffect::Shader(ShaderMaterial::new(BACKDROP)).into(), PaintMount::default(), PaintInput::default(), rgb(0xff0000));
    let pixels = renderer.capture(&scene, 1.0, None).unwrap();
    assert_eq!(pixels.effects[0].outcome, PaintOutcome::Rendered);
    assert_eq!(pixel(&pixels, 10, 12), [0, 0, 255, 255]);
    assert_eq!(pixel(&pixels, 5, 12), [255, 0, 0, 255]);
}

#[test]
fn aot_fused_backdrop_matches_two_materialized_passes() {
    let Some(mut renderer) = renderer() else { return };
    let tint = octara_shader!(
        backdrop,
        "fn backdrop(input: BackdropInput, bg: texture_2d<f32>) -> vec4f {
            let color = textureLoad(bg, vec2i(input.pixel), 0);
            return vec4f(color.rgb * 0.5, color.a);
        }"
    );
    let fused = octara_shader!(
        backdrop,
        "fn backdrop(input: BackdropInput, bg: texture_2d<f32>) -> vec4f {
            let color = textureLoad(bg, vec2i(input.pixel), 0);
            return vec4f(color.b, color.g, color.r, color.a);
        }
        fn tint(input: BackdropInput, color: vec4f) -> vec4f {
            return vec4f(color.rgb * 0.5, color.a);
        }",
        [tint]
    );
    let scene = |stages: &[ShaderArtifact]| {
        let draws = stages
            .iter()
            .map(|&artifact| {
                Part::item(Item::Custom(CustomPaint {
                    fallback: quad(Rect::new(2.0, 2.0, 16.0, 12.0), 0.0),
                    program: BackdropEffect::Shader(ShaderMaterial::new(artifact)).into(),
                    mount: PaintMount::default(),
                    exiting: false,
                    input: PaintInput::default(),
                    opacity: 1.0,
                }))
            })
            .collect();
        FrameScene::new(Size::new(20.0, 16.0), rgb(0xff0000), draws)
    };
    let reference = renderer.capture(&scene(&[BACKDROP, tint]), 1.0, None).unwrap();
    let fused = renderer.capture(&scene(&[fused]), 1.0, None).unwrap();
    assert_eq!(reference.effects.len(), 2);
    assert_eq!(fused.effects.len(), 1);
    assert!(reference.effects.iter().chain(&fused.effects).all(|receipt| receipt.outcome == PaintOutcome::Rendered));
    assert_eq!(reference.rgba, fused.rgba);
    assert_eq!(pixel(&fused, 10, 10), [0, 0, 188, 255]);
}

#[test]
fn mismatched_spirv_entry_uses_the_ordinary_paint_fallback() {
    let Some(mut renderer) = renderer() else { return };
    for program in [BackdropEffect::Shader(ShaderMaterial::new(MATERIAL)).into(), ShaderMaterial::new(BACKDROP).into()] {
        let scene = scene(program, PaintMount::default(), PaintInput::default(), Color::BLACK);
        let pixels = renderer.capture(&scene, 1.0, None).unwrap();
        assert_eq!(pixels.effects[0].outcome, PaintOutcome::Fallback { reason: PaintFallback::UnsupportedProgram });
        assert_eq!(pixel(&pixels, 10, 12), [0, 255, 0, 255]);
    }
}

#[test]
fn native_command_buffer_output_is_retained_by_mount_and_input() {
    let Some(mut renderer) = renderer() else { return };
    let calls = Arc::new(AtomicUsize::new(0));
    let records = calls.clone();
    let encoder = VulkanPassEncoder::new(move |pass| {
        records.fetch_add(1, Ordering::Relaxed);
        assert_eq!(pass.size, [16, 16]);
        assert_eq!(pass.rect, Rect::new(0.0, 0.0, 16.0, 16.0));
        assert_eq!(pass.sampled_at, None);
        let color = pass.input.params;
        pass.render(|| {
            let clear = vk::ClearAttachment::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .color_attachment(0)
                .clear_value(vk::ClearValue { color: vk::ClearColorValue { float32: color } });
            let rect = vk::ClearRect::default()
                .rect(vk::Rect2D { offset: vk::Offset2D::default(), extent: vk::Extent2D { width: 16, height: 16 } })
                .base_array_layer(0)
                .layer_count(1);
            // SAFETY: VulkanPass::render owns one color attachment of this exact extent.
            unsafe { pass.device.cmd_clear_attachments(pass.command_buffer, &[clear], &[rect]) };
            Ok(())
        })
    });
    let program: PaintProgram = CustomPass::new(CustomPassMode::Retained).with_backend(encoder).into();
    let mount = PaintMount::default();
    let make = |params| scene(program.clone(), mount.clone(), PaintInput::from(params), Color::BLACK);
    let time = |revision| Some(PaintSample { revision, sampled_at: Duration::from_millis(revision) });
    let red = make([1.0, 0.0, 0.0, 1.0]);
    let first = renderer.capture(&red, 1.0, time(1)).unwrap();
    let replay = renderer.capture(&red, 1.0, time(2)).unwrap();
    assert_eq!(first.effects[0].outcome, PaintOutcome::Rendered);
    assert_eq!(replay.effects[0].outcome, PaintOutcome::Retained { revision: Some(1) });
    assert_eq!(pixel(&replay, 10, 12), [255, 0, 0, 255]);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    let blue = make([0.0, 0.0, 1.0, 1.0]);
    let changed = renderer.capture(&blue, 1.0, time(3)).unwrap();
    assert_eq!(changed.effects[0].outcome, PaintOutcome::Rendered);
    assert_eq!(pixel(&changed, 10, 12), [0, 0, 255, 255]);
    assert_eq!(calls.load(Ordering::Relaxed), 2);
}
