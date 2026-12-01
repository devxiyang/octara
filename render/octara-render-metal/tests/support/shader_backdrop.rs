use super::*;
use octara_model::custom::{BackdropEffect, ShaderMaterial};
use octara_shader_macros::octara_shader;

#[cfg(all(debug_assertions, feature = "live-shaders"))]
#[path = "live_patch.rs"]
mod live_patch;

#[test]
fn compiled_backdrop_chain_matches_five_materialized_passes() {
    macro_rules! artifact {
        ($($stage:ident),*) => {
            octara_shader!(
                backdrop,
                r#"
fn tint(input: BackdropInput, color: vec4f) -> vec4f {
    return vec4f(color.rgb * vec3f(0.5, 0.25, 0.5), color.a);
}
fn grain(input: BackdropInput, color: vec4f) -> vec4f {
    let amount = f32(i32(input.pixel.x + input.pixel.y) & 1) * 0.03125;
    return vec4f(color.rgb + vec3f(amount), color.a);
}
fn rim(input: BackdropInput, color: vec4f) -> vec4f {
    let amount = select(0.0, 0.125, input.uv.y < 0.125);
    return vec4f(color.rgb + vec3f(amount), color.a);
}
fn gamut(input: BackdropInput, color: vec4f) -> vec4f {
    return vec4f(color.b, (color.r + color.g) * 0.5, color.g, color.a);
}
fn backdrop(input: BackdropInput, bg: texture_2d<f32>) -> vec4f {
    let pixel = vec2i(input.pixel);
    let color = textureLoad(bg, pixel, 0);
    switch u32(input.params.x) {
        case 1u: { return tint(input, color); }
        case 2u: { return grain(input, color); }
        case 3u: { return rim(input, color); }
        case 4u: { return gamut(input, color); }
        default: {
            let right = min(pixel + vec2i(1, 0), vec2i(textureDimensions(bg)) - 1);
            return (color + textureLoad(bg, right, 0)) * 0.5;
        }
    }
}
"#,
                [$($stage),*],
            )
        };
    }
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let draw = |artifact, stage| {
            Item::Custom(CustomPaint {
                fallback: fixtures::quad(Rect::new(0.0, 0.0, 32.0, 24.0), 0.0, Color::BLACK),
                program: BackdropEffect::Shader(ShaderMaterial::new(artifact)).into(),
                input: [stage, 0.0, 0.0, 0.0].into(),
                opacity: 1.0,
                mount: PaintMount::default(),
                exiting: false,
            })
        };
        let background = Item::Quad(fixtures::quad(Rect::new(14.0, 0.0, 18.0, 24.0), 0.0, Color::WHITE));
        let scene = |items| fixtures::list((32.0, 24.0), Color::BLACK, std::iter::once(background.clone()).chain(items));
        let reference = scene((0..5).map(|stage| draw(artifact!(), stage as f32)).collect::<Vec<_>>());
        let fused = scene(vec![draw(artifact!(tint, grain, rim, gamut), 0.0)]);
        let (expected, reference_frame) = metal.capture(&reference, 1.0, None);
        let (actual, fused_frame) = metal.capture(&fused, 1.0, None);
        exact(&expected, &actual);
        assert_eq!(reference_frame.profile.backdrop_copy_pixels, 5 * 32 * 24);
        assert_eq!(fused_frame.profile.backdrop_copy_pixels, 32 * 24);
        assert_eq!(reference_frame.profile.render_passes - fused_frame.profile.render_passes, 4);
        assert_ne!(actual.pixel(5, 5), actual.pixel(19, 5));
    });
}

#[test]
fn shader_backdrop_reads_cropped_prefix_and_uses_accepted_pixels_on_exit() {
    let artifact = octara_shader!(
        backdrop,
        r#"
        fn backdrop(input: BackdropInput, bg: texture_2d<f32>) -> vec4f {
            let color = textureLoad(bg, vec2i(input.pixel), 0);
            let alpha = select(color.a, 0.0, i32(input.pixel.x) == 2);
            return vec4f(color.b, input.time, color.r, alpha);
        }
    "#
    );
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let mount = PaintMount::default();
        let quad = |rect, fill| Item::Quad(fixtures::quad(rect, 0.0, fill));
        let make = |background, distant, exiting| {
            fixtures::list(
                (96.0, 72.0),
                background,
                [
                    quad(Rect::new(10.0, 4.0, 4.0, 7.0), Color::WHITE),
                    Item::PushClip { source: NodeId::default(), rect: Rect::new(7.0, 4.0, 12.0, 12.0), radius: [0.0; 4] },
                    Item::Custom(CustomPaint {
                        fallback: fixtures::quad(Rect::new(3.0, 3.0, 14.0, 14.0), 2.0, Color::BLACK),
                        program: BackdropEffect::Shader(ShaderMaterial::new(artifact).animated()).into(),
                        input: Default::default(),
                        opacity: 1.0,
                        mount: mount.clone(),
                        exiting,
                    }),
                    Item::PopClip,
                    quad(Rect::new(14.0, 4.0, 2.0, 12.0), Color::new([0.0, 1.0, 0.0, 1.0])),
                    quad(Rect::new(41.0, 6.0, 4.0, 3.0), distant),
                ],
            )
        };
        let sample = |revision, seconds| Some(PaintSample { revision, sampled_at: Duration::from_secs(seconds) });
        let red = Color::new([1.0, 0.0, 0.0, 1.0]);
        let blue = Color::new([0.0, 0.0, 1.0, 1.0]);
        let (first, frame) = metal.capture(&make(red, Color::BLACK, false), 1.0, sample(1, 0));
        assert_eq!(frame.receipts[0].outcome, PaintOutcome::Rendered);
        assert_eq!(frame.profile.backdrop_copy_pixels, 10 * 12);
        assert_eq!(first.pixel(6, 8), Some([255, 0, 0, 255]));
        assert_eq!(first.pixel(8, 8), Some([0, 0, 255, 255]));
        assert_eq!(first.pixel(9, 8), Some([255, 0, 0, 255]));
        assert_eq!(first.pixel(11, 8), Some([255, 0, 255, 255]));
        assert_eq!(first.pixel(15, 8), Some([0, 255, 0, 255]));
        metal.renderer.accept_presentation(frame.presentation);

        let updated = make(red, Color::WHITE, false);
        let (discarded, frame) = metal.capture(&updated, 1.0, sample(2, 1));
        assert!(frame.profile.partial_raster, "{:?}", frame.profile);
        assert_eq!(discarded.pixel(8, 8), Some([0, 255, 255, 255]));
        let mut fresh = Metal::new().unwrap();
        exact(&fresh.capture(&updated, 1.0, sample(2, 1)).0, &discarded);
        drop(frame.presentation);

        let (exit, frame) = metal.capture(&make(blue, Color::WHITE, true), 1.0, sample(3, 1));
        assert_eq!(frame.receipts[0].outcome, PaintOutcome::Retained { revision: Some(1) });
        assert_eq!(frame.profile.backdrop_copy_pixels, 0);
        assert_eq!(frame.profile.retained_backdrops, 1);
        assert_eq!(exit.pixel(8, 8), first.pixel(8, 8));
    });
}

#[cfg(all(debug_assertions, feature = "live-shaders"))]
#[test]
fn live_replacements_change_material_and_backdrop_pixels_and_keep_last_working_pipelines() {
    use octara_model::custom::{LiveShaderArtifact, ShaderArtifact};

    const MATERIAL_RED: ShaderArtifact =
        octara_shader!(material, "fn material(input: MaterialInput) -> vec4f { return vec4f(1.0, 0.0, 0.0, 1.0); }");
    const MATERIAL_BLUE: ShaderArtifact =
        octara_shader!(material, "fn material(input: MaterialInput) -> vec4f { return vec4f(0.0, 0.0, 1.0, 1.0); }");
    const BACKDROP_RED: ShaderArtifact =
        octara_shader!(backdrop, "fn backdrop(input: BackdropInput, bg: texture_2d<f32>) -> vec4f { return vec4f(1.0, 0.0, 0.0, 1.0); }");
    const BACKDROP_BLUE: ShaderArtifact =
        octara_shader!(backdrop, "fn backdrop(input: BackdropInput, bg: texture_2d<f32>) -> vec4f { return vec4f(0.0, 0.0, 1.0, 1.0); }");

    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        for (original, replacement, backdrop) in [(MATERIAL_RED, MATERIAL_BLUE, false), (BACKDROP_RED, BACKDROP_BLUE, true)] {
            let mount = PaintMount::default();
            let mut sample = 0;
            let mut capture = |shader: &ShaderMaterial| {
                let shader = shader.retain();
                let program = if backdrop { BackdropEffect::Shader(shader).into() } else { shader.into() };
                let scene = fixtures::list(
                    (32.0, 24.0),
                    Color::BLACK,
                    [Item::Custom(CustomPaint {
                        fallback: fixtures::quad(Rect::new(4.0, 4.0, 16.0, 16.0), 0.0, Color::BLACK),
                        program,
                        input: Default::default(),
                        opacity: 1.0,
                        mount: mount.clone(),
                        exiting: false,
                    })],
                );
                sample += 1;
                let (picture, frame) = metal.capture(&scene, 1.0, Some(PaintSample { revision: sample, sampled_at: Duration::ZERO }));
                assert_eq!(frame.receipts[0].outcome, PaintOutcome::Rendered);
                picture.pixel(8, 8)
            };
            let material = ShaderMaterial::new(original);
            assert_eq!(capture(&material), Some([255, 0, 0, 255]));
            let ShaderArtifact::Metal(source) = replacement else { unreachable!() };
            let patched = material.with_live_shader(LiveShaderArtifact::msl(source.into()));
            let queued = patched.with_live_shader(LiveShaderArtifact::msl("invalid Metal source".into()));
            assert_eq!(capture(&queued), Some([0, 0, 255, 255]));
            assert_eq!(capture(&patched), Some([0, 0, 255, 255]));
            let rejected = patched.with_live_shader(LiveShaderArtifact::msl("invalid Metal source".into()));
            assert_eq!(capture(&rejected), Some([0, 0, 255, 255]));
        }
    });
}
