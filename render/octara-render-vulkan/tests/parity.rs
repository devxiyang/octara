#![cfg(target_os = "linux")]

use octara_model::{
    backdrop::BackdropFilter,
    capture::{PaintOutcome, PaintSample},
    geometry::{Rect, Size, point},
    identity::NodeId,
    image::Image,
    motion::{RevealCurve, TextRevealSample},
    paint::{ChunkRef, CustomPaint, FontFace, FontId, FrameScene, Glyph, GlyphRun, ImagePaint, Item, PaintMount, Part, Quad},
    theme::{Color, rgb},
};
use octara_render::CpuRenderer;
use octara_render_vulkan::{Capture, Device, Instance, Renderer};
use std::{sync::Arc, time::Duration};

fn renderer() -> Option<Renderer> {
    let device = match Instance::new().and_then(|instance| Device::new(instance, None)) {
        Ok(device) => device,
        Err(error) => {
            assert!(std::env::var_os("OCTARA_REQUIRE_GPU").is_none(), "{error}");
            eprintln!("Vulkan device unavailable: {error}");
            return None;
        }
    };
    let name = device.properties().device_name_as_c_str().expect("device name");
    eprintln!("Vulkan device: {}", name.to_string_lossy());
    Some(Renderer::new(device).expect("Vulkan renderer"))
}

fn quad(rect: Rect, fill: Color) -> Quad {
    Quad {
        source: NodeId::default(),
        rect,
        radius: [0.0; 4],
        fill: Some(fill),
        gradient: None,
        border: [0.0; 4],
        border_color: Color::TRANSPARENT,
    }
}

fn list(width: f32, height: f32, background: Color, items: impl IntoIterator<Item = Item>) -> FrameScene {
    FrameScene::new(Size::new(width, height), background, items.into_iter().map(Part::item).collect())
}

fn pixel(capture: &Capture, x: usize, y: usize) -> &[u8] {
    let offset = (y * capture.width as usize + x) * 4;
    &capture.rgba[offset..offset + 4]
}

#[test]
fn solid_and_translucent_passes_match_the_cpu_reference() {
    let Some(mut vulkan) = renderer() else { return };
    let mut cpu = CpuRenderer::new();
    let scene = list(
        12.0,
        10.0,
        rgb(0x142840),
        [
            Item::Quad(quad(Rect::new(1.0, 1.0, 9.0, 7.0), rgb(0x85_34_20))),
            Item::Quad(quad(Rect::new(4.0, 3.0, 7.0, 6.0), Color::new([0.2, 0.75, 0.4, 0.5]))),
        ],
    );
    for _ in 0..6 {
        let actual = vulkan.capture(&scene, 1.0, None).unwrap();
        let reference = cpu.render(&scene, 1.0);
        assert_eq!((actual.width, actual.height), (reference.width(), reference.height()));
        let max_delta = actual.rgba.iter().zip(reference.rgba()).map(|(&actual, &want)| actual.abs_diff(want)).max().unwrap();
        assert!(max_delta <= 1, "Vulkan and CPU differed by {max_delta} byte values");
    }
}

#[test]
fn packed_chunks_stay_resident_around_an_isolated_layer() {
    let Some(mut vulkan) = renderer() else { return };
    let mut cpu = CpuRenderer::new();
    let base = ChunkRef::new(Arc::from([Part::item(Item::Quad(quad(Rect::new(0.0, 0.0, 76.0, 72.0), rgb(0x173452))))]));
    let overlay = |fill| Part::item(Item::Quad(quad(Rect::new(12.0, 18.0, 13.0, 17.0), fill)));
    let mark = ChunkRef::new(Arc::from([overlay(rgb(0xe9f4ff).multiply_alpha(0.5))]));
    let revised = ChunkRef::retained(mark.chunk.id, 1, Arc::from([overlay(rgb(0x0182d2).multiply_alpha(0.6))]));
    let source = NodeId::default();
    let layer = ChunkRef::new(Arc::from([
        Part::item(Item::PushLayer { source, opacity: 0.65 }),
        Part::item(Item::Quad(quad(Rect::new(7.0, 9.0, 39.0, 41.0), rgb(0x9dc94a)))),
        Part::item(Item::PopLayer),
    ]));
    let mut instance_bytes = 0;
    for (revision, mark, work) in [(0, mark, (0, 2)), (1, revised, (1, 1))] {
        let scene = FrameScene::from_chunks(
            Size::new(80.0, 72.0),
            Color::BLACK,
            Arc::from([base.clone(), layer.clone(), mark]),
            Default::default(),
        );
        let actual = vulkan.capture(&scene, 1.0, Some(PaintSample { revision, sampled_at: Duration::ZERO })).unwrap();
        let reference = cpu.render(&scene, 1.0);
        let max_delta = actual.rgba.iter().zip(reference.rgba()).map(|(&actual, &want)| actual.abs_diff(want)).max().unwrap();
        assert!(max_delta <= 1, "Vulkan and CPU differed by {max_delta} byte values");
        let profile = actual.profile;
        assert_eq!((profile.scheduled_chunks_reused, profile.scheduled_chunks_built), work);
        if revision == 0 {
            instance_bytes = profile.instance_upload_bytes;
        } else {
            assert!(profile.partial_raster, "{profile:?}");
            assert_eq!(profile.instance_buffer_allocations, 0);
            assert!(profile.instance_upload_bytes < instance_bytes);
            eprintln!("Vulkan mixed packet edit: {instance_bytes} B initial, {} B after one edit", profile.instance_upload_bytes);
        }
    }
}

#[test]
fn localized_atlas_uploads_preserve_image_pixels_after_reuse() {
    let Some(mut vulkan) = renderer() else { return };
    let image = Image::rgba(1, 1, [45, 130, 220, 255]);
    let source = |image: &Image| {
        Item::Image(ImagePaint {
            source: NodeId::default(),
            rect: Rect::new(1.0, 1.0, 5.0, 5.0),
            image: image.sample(),
            bounds: Rect::new(1.0, 1.0, 5.0, 5.0),
            radius: [0.0; 4],
            opacity: 1.0,
        })
    };
    let first = list(7.0, 7.0, Color::BLACK, [source(&image)]);
    for _ in 0..6 {
        let actual = vulkan.capture(&first, 1.0, None).unwrap();
        assert_eq!(pixel(&actual, 3, 3), [45, 130, 220, 255]);
    }
    image.set(1, 1, [212, 71, 29, 255]);
    let updated = list(7.0, 7.0, Color::BLACK, [source(&image)]);
    let new = vulkan.capture(&updated, 1.0, None).unwrap();
    assert_eq!(pixel(&new, 3, 3), [212, 71, 29, 255]);
    let frozen = vulkan.capture(&first, 1.0, None).unwrap();
    assert_eq!(pixel(&frozen, 3, 3), [45, 130, 220, 255]);
}

#[test]
fn builtin_backdrop_filters_the_painter_prefix_before_compositing() {
    let Some(mut vulkan) = renderer() else { return };
    let filter = CustomPaint {
        fallback: quad(Rect::new(2.0, 2.0, 12.0, 8.0), rgb(0xf800e0)),
        program: BackdropFilter::new(4.0).into(),
        mount: PaintMount::default(),
        exiting: false,
        input: Default::default(),
        opacity: 1.0,
    };
    let scene = list(16.0, 12.0, Color::BLACK, [Item::Quad(quad(Rect::new(0.0, 0.0, 8.0, 12.0), Color::WHITE)), Item::Custom(filter)]);
    let sample = PaintSample { revision: 1, sampled_at: Duration::ZERO };
    let actual = vulkan.capture(&scene, 1.0, Some(sample)).unwrap();
    let [r, g, b, _] = pixel(&actual, 9, 6) else { panic!("RGBA pixel") };
    assert!(*r > 0 && *r < 255 && r == g && g == b, "unexpected blurred pixel: {:?}", pixel(&actual, 9, 6));
    assert_eq!(pixel(&actual, 15, 6), [0, 0, 0, 255]);
    assert!(actual.effects.iter().all(|receipt| !matches!(&receipt.outcome, PaintOutcome::Fallback { .. })));
}

#[test]
fn text_reveal_changes_gpu_glyph_visibility_without_changing_the_glyph_run() {
    let Some(mut vulkan) = renderer() else { return };
    let face = FontFace { id: FontId(88), data: octara_fonts::cjk::REGULAR.into(), index: 0 };
    let font = swash::FontRef::from_index(&face.data, 0).unwrap();
    let glyphs = ['\u{ff21}', '\u{ff22}']
        .into_iter()
        .enumerate()
        .map(|(index, character)| {
            let id = font.charmap().map(character);
            assert_ne!(id, 0);
            Glyph { id: u32::from(id), x: index as f32 * 30.0, y: 0.0, source_end: (index + 1) * character.len_utf8() }
        })
        .collect();
    let source = NodeId::default();
    let scene = list(
        60.0,
        32.0,
        Color::BLACK,
        [Item::Glyphs(GlyphRun {
            source,
            font: face,
            size: 20.0,
            coords: Vec::new(),
            embolden: false,
            skew: 0.0,
            color: Color::WHITE,
            colors: None,
            origin: point(4.0, 24.0),
            glyphs,
        })],
    );
    let capture = |vulkan: &mut Renderer, byte_limit| {
        let reveal = TextRevealSample { byte_limit, opaque_through: byte_limit, curve: RevealCurve::Cutoff, tint: None };
        vulkan.capture(&scene.clone().with_reveals(vec![(source, reveal)]), 1.0, None).unwrap()
    };
    let count = |capture: &Capture, right: bool| {
        capture.rgba.as_chunks::<4>().0.iter().enumerate().filter(|(i, pixel)| (i % 60 >= 30) == right && pixel[0] > 0).count()
    };
    let partial = capture(&mut vulkan, 3);
    let complete = capture(&mut vulkan, 6);
    assert!(count(&partial, false) > 0);
    assert_eq!(count(&partial, false), count(&complete, false));
    assert_eq!(count(&partial, true), 0);
    assert!(count(&complete, true) > 0);
}

#[test]
fn backdrop_sampling_keeps_its_pixel_origin_at_the_viewport_edges() {
    let Some(mut vulkan) = renderer() else { return };
    let scene = |bounds| {
        let filter = CustomPaint {
            fallback: quad(bounds, rgb(0xf800e0)),
            program: BackdropFilter::new(4.0).into(),
            mount: PaintMount::default(),
            exiting: false,
            input: Default::default(),
            opacity: 1.0,
        };
        list(16.0, 12.0, Color::BLACK, [Item::Quad(quad(Rect::new(0.0, 0.0, 5.0, 8.0), Color::WHITE)), Item::Custom(filter)])
    };
    let clipped = vulkan.capture(&scene(Rect::new(-6.0, 4.0, 17.0, 14.0)), 1.0, None).unwrap();
    let visible = vulkan.capture(&scene(Rect::new(0.0, 4.0, 11.0, 8.0)), 1.0, None).unwrap();
    assert_eq!(clipped.rgba, visible.rgba);
}

#[test]
fn independent_nested_layers_reuse_an_attachment_after_the_parent_samples_it() {
    let Some(mut vulkan) = renderer() else { return };
    let root = NodeId::SYNTHETIC;
    let mut parts = Vec::new();
    for (x, color) in [(1.0, rgb(0xff7135)), (19.0, rgb(0x331aff))] {
        parts.extend(
            [
                Item::PushLayer { source: root, opacity: 0.7 },
                Item::Quad(quad(Rect::new(x, 2.0, 12.0, 12.0), rgb(0x418264))),
                Item::PushLayer { source: root, opacity: 0.65 },
                Item::Quad(quad(Rect::new(x + 2.0, 4.0, 8.0, 8.0), color)),
                Item::PopLayer,
                Item::PopLayer,
            ]
            .into_iter()
            .map(Part::item),
        );
    }
    let scene = FrameScene::new(Size::new(32.0, 16.0), Color::WHITE, parts);
    let expected = CpuRenderer::new().render(&scene, 1.0);
    for _ in 0..3 {
        let capture = vulkan.capture(&scene, 1.0, None).unwrap();
        let max_delta = capture.rgba.iter().zip(expected.rgba()).map(|(&actual, &want)| actual.abs_diff(want)).max().unwrap();
        assert!(max_delta <= 1, "Vulkan layer alias differed from the reference by {max_delta}");
    }
}

#[test]
fn analytic_glyphs_preserve_coverage_and_atlas_residency_across_scale() {
    let Some(mut vulkan) = renderer() else { return };
    let mut cpu = CpuRenderer::new();
    let face = FontFace { id: FontId(1), data: octara_fonts::cjk::REGULAR.into(), index: 0 };
    let font = swash::FontRef::from_index(&face.data, 0).expect("fixture font");
    let glyph = u32::from(font.charmap().map('\u{FF2F}'));
    assert_ne!(glyph, 0, "fixture font must contain the glyph");
    let run = GlyphRun {
        source: NodeId::default(),
        font: face,
        size: 16.0,
        coords: Vec::new(),
        embolden: false,
        skew: 0.0,
        color: Color::WHITE,
        colors: None,
        origin: point(4.0, 20.0),
        glyphs: [Glyph { id: glyph, x: 0.0, y: 0.0, source_end: 1 }].into(),
    };
    let scene = list(24.0, 26.0, Color::TRANSPARENT, [Item::Glyphs(run)]);
    let mut capacity = None;
    for scale in [3.5, 5.0, 8.0] {
        let actual = vulkan.capture(&scene, scale, None).unwrap();
        let reference = cpu.render(&scene, scale);
        assert_eq!((actual.width, actual.height), (reference.width(), reference.height()));
        let (error, total) = actual
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(reference.rgba().as_chunks::<4>().0)
            .fold((0, 0), |(error, total), (actual, want)| (error + u64::from(actual[3].abs_diff(want[3])), total + u64::from(want[3])));
        assert!(total > 10_000);
        assert!(error * 50 <= total, "Vulkan analytic coverage at {scale}x differed by {error}/{total}");
        if let Some(bytes) = capacity {
            assert_eq!(actual.profile.atlas_upload_bytes, 0);
            assert_eq!(actual.profile.atlas_resident_bytes, bytes);
        } else {
            assert!(actual.profile.atlas_upload_bytes > 0);
            capacity = Some(actual.profile.atlas_resident_bytes);
        }
        eprintln!("Vulkan vector text {scale}x: {:.2}% relative coverage error", 100.0 * error as f64 / total as f64);
    }
}
