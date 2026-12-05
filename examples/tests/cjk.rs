//! Bundle shaping coverage for hanzi, kana, CJK punctuation, and adjacent Latin text.

use octara::{
    model::paint::{FontData, FontId},
    prelude::*,
};
use octara_pipeline::{DrawRole, NativeEngine, NativeEngineConfig};
use octara_render::frame::{
    FrameWriter, NullFrameWriter,
    assets::{
        AssetError, AssetResolver, CpuAssetResolver, CurveBinding, CurveChunk, FontInstanceKey, GlyphBinding, GlyphRequest,
        ImageBindingSource,
    },
};
use std::{collections::HashMap, sync::Arc};

static BUNDLED_FACES: [&[u8]; 2] = [octara_render::fonts::cjk::REGULAR, octara_render::fonts::cjk::SEMIBOLD];

#[derive(Default)]
struct Fonts {
    source: HashMap<FontId, FontData>,
    resolver: CpuAssetResolver,
}

impl AssetResolver for Fonts {
    fn resolve_glyph(&mut self, font: &FontInstanceKey, request: GlyphRequest) -> Result<GlyphBinding, AssetError> {
        self.source.entry(font.face.id).or_insert_with(|| font.face.data.clone());
        self.resolver.resolve_glyph(font, request)
    }

    fn resolve_image(&mut self, image: &ImageBindingSource) -> Result<Option<u32>, AssetError> {
        self.resolver.resolve_image(image)
    }

    fn resolve_curve(&mut self, chunk: Arc<CurveChunk>) -> Result<CurveBinding, AssetError> {
        self.resolver.resolve_curve(chunk)
    }
}

fn glyphs<T>(app: &mut App, id: &str, mut inspect: impl FnMut((u32, Point, f32), &[u8]) -> T) -> Vec<T> {
    let runtime = app.runtime_mut();
    let (&window, _) = runtime.windows().next().unwrap();
    let now = runtime.now();
    runtime
        .with_host_engine_mut::<NativeEngine, _>(window, |tree, engine| {
            let node = tree.test_ids(id)[0];
            let viewport = engine.latest().unwrap().viewport.clone();
            let sample = engine.sample_capture(tree, viewport.clone(), now).unwrap();
            let mut writer = NullFrameWriter::new(sample.viewport_px(), viewport.scale);
            let mut fonts = Fonts::default();
            let mut observations = Vec::new();
            sample
                .emit_observed(&mut writer, &mut fonts, &mut |draw| {
                    if draw.node == Some(node)
                        && let DrawRole::Glyph { font, glyph, baseline, size, .. } = draw.role
                    {
                        observations.push((font, glyph, baseline, size));
                    }
                })
                .unwrap();
            writer.seal().unwrap();
            observations
                .into_iter()
                .map(|(font, glyph, baseline, size)| inspect((glyph, baseline, size), fonts.source[&font].as_ref()))
                .collect()
        })
        .unwrap()
}

#[ui]
fn view(_: &mut BuildCx<'_>) -> El {
    vstack()
        .child(text("Hello 你好，世界。ひらがな カタカナ").test_id("mixed"))
        .child(text("加粗的标题").test_id("bold").font_weight(600))
        .child(input().test_id("field").width(logical_pixels(240.0)).value("输入框").on_input(|_, _| {}))
}

fn configured_window(bundled: bool) -> App {
    let mut app = App::new(move |_, _| {
        let mut engine = NativeEngine::new(NativeEngineConfig::default());
        if bundled {
            for data in BUNDLED_FACES {
                engine.register_font_data(data.into(), &octara_render::fonts::cjk::SCRIPTS);
            }
        }
        Box::new(engine)
    });
    app.open_window(WindowOptions::default(), view).unwrap();
    app
}

#[test]
fn cjk_falls_back_to_the_subset_on_the_first_frame() {
    let mut app = configured_window(false);
    let missing = |app: &mut App, id: &str| glyphs(app, id, |(glyph, _, _), _| glyph).into_iter().filter(|&glyph| glyph == 0).count();
    assert!(missing(&mut app, "mixed") > 0);
    let mut app = configured_window(true);
    for id in ["mixed", "bold", "field"] {
        assert_eq!(missing(&mut app, id), 0, "{id} has missing glyphs");
    }
    let mixed = glyphs(&mut app, "mixed", |_, font| {
        (font == octara_render::fonts::cjk::REGULAR, std::ptr::eq(font.as_ptr(), BUNDLED_FACES[0].as_ptr()))
    });
    assert!(mixed.iter().any(|&(regular, _)| regular), "hanzi use Noto Sans SC");
    assert!(mixed.iter().any(|&(_, shared)| shared), "embedded bytes are shared");
    assert!(mixed.iter().any(|&(regular, _)| !regular), "Latin uses Inter");
    for (id, face) in [("bold", octara_render::fonts::cjk::SEMIBOLD), ("field", octara_render::fonts::cjk::REGULAR)] {
        let matches = glyphs(&mut app, id, |_, font| font == face);
        assert!(!matches.is_empty() && matches.into_iter().all(|matches| matches));
    }
    assert!(app.runtime_mut().take_diagnostics().is_empty());
}

#[test]
fn shaping_is_deterministic_with_bundled_fonts() {
    let mut first = configured_window(true);
    let mut second = configured_window(true);
    for id in ["mixed", "bold", "field"] {
        let metrics = |app: &mut App| glyphs(app, id, |glyph, _| glyph);
        assert_eq!(metrics(&mut first), metrics(&mut second));
    }
}

#[test]
fn pixel_aligned_atlas_preserves_logical_glyph_placement_at_both_dpis() {
    use octara_render::frame::{DrawPayload, RamFrameWriter, Transform2D};

    fn capture(scale: f32) -> Vec<(u32, Point, f32)> {
        let mut app = App::new(|_, _| {
            let mut engine = NativeEngine::new(NativeEngineConfig::default());
            engine.register_font_data(octara_render::fonts::cjk::REGULAR.into(), &octara_render::fonts::cjk::SCRIPTS);
            Box::new(engine)
        });
        let mut options = WindowOptions::default();
        options.viewport.scale = scale;
        let window = app.open_window(options, |_| text("HIll 0O 永国中").font_size(16.0)).unwrap();
        let runtime = app.runtime_mut();
        let now = runtime.now();
        runtime
            .with_host_engine_mut::<NativeEngine, _>(window, |tree, engine| {
                let viewport = engine.latest().unwrap().viewport.clone();
                let sample = engine.sample_capture(tree, viewport, now).unwrap();
                let mut writer = RamFrameWriter::new(sample.viewport_px(), scale);
                let mut resolver = CpuAssetResolver::default();
                let mut placement = Vec::new();
                sample
                    .emit_observed(&mut writer, &mut resolver, &mut |draw| {
                        if let DrawRole::Glyph { glyph, baseline, size, .. } = draw.role {
                            placement.push((glyph, baseline, size));
                        }
                    })
                    .unwrap();
                let frame = writer.finish().unwrap();
                let view = frame.view();
                assert!(!resolver.finish().glyph_uploads().is_empty());
                assert!(placement.len() >= 8);
                for draw in view.streams.draws {
                    let Some(DrawPayload::Glyph(glyph)) = draw.decoded_payload() else { continue };
                    let Transform2D { m: [xx, _, _, yy, x, y], .. } = view.streams.transforms[draw.transform_id as usize];
                    let [left, top, right, bottom] = draw.bounds;
                    let projected = [(xx * left + x) * scale, (yy * top + y) * scale, (xx * right + x) * scale, (yy * bottom + y) * scale];
                    assert!(projected.into_iter().all(|edge| (edge - edge.round()).abs() < 1e-4), "{projected:?}");
                    let [w, h] =
                        [((glyph.uv_max[0] - glyph.uv_min[0]) * 2048.0).round(), ((glyph.uv_max[1] - glyph.uv_min[1]) * 2048.0).round()];
                    assert_eq!([(projected[2] - projected[0]).round(), (projected[3] - projected[1]).round()], [w, h]);
                }
                placement
            })
            .unwrap()
    }

    assert_eq!(capture(1.0), capture(2.0));
}

#[test]
fn a_font_preference_event_refreshes_shaping_and_frame_contrast() {
    use octara_core::model::window::{SystemPreferences, TextHintingPreference};
    use octara_render::frame::RamFrameWriter;

    let mut app = App::new(|_, _| Box::new(NativeEngine::new(NativeEngineConfig::default())));
    let window = app.open_window(WindowOptions::default(), |_| text("Bold preference").test_id("label")).unwrap();
    let before = glyphs(&mut app, "label", |_, bytes| bytes.to_vec());
    app.runtime_mut()
        .set_system_preferences(SystemPreferences {
            locale: "ja-JP".into(),
            bold_text: true,
            font_contrast: 1.25,
            high_contrast: true,
            font_hinting: TextHintingPreference::None,
            ..Default::default()
        })
        .unwrap();
    let after = glyphs(&mut app, "label", |_, bytes| bytes.to_vec());
    assert!(!before.is_empty() && !after.is_empty());
    assert_ne!(before, after, "bold text must resolve a new face in the live window");
    let runtime = app.runtime_mut();
    let now = runtime.now();
    runtime
        .with_host_engine_mut::<NativeEngine, _>(window, |tree, engine| {
            let viewport = engine.latest().unwrap().viewport.clone();
            let sample = engine.sample_capture(tree, viewport.clone(), now).unwrap();
            let mut writer = RamFrameWriter::new(sample.viewport_px(), viewport.scale);
            sample.emit(&mut writer, &mut CpuAssetResolver::default()).unwrap();
            assert_eq!(writer.finish().unwrap().view().header.text_contrast, 1.4);
        })
        .unwrap();
}
