//! Bundle shaping coverage for hanzi, kana, CJK punctuation, and adjacent Latin text.

use octara::{
    model::paint::{FontData, FontId},
    prelude::*,
};
use octara_pipeline::{DrawRole, NativeEngine, NativeEngineConfig};
use octara_render::frame::{
    FrameWriter, NullFrameWriter,
    assets::{AssetError, AssetResolver, CpuAssetResolver, CurveBinding, CurveChunk, FontInstanceKey, GlyphBinding, ImageBindingSource},
};
use std::{collections::HashMap, sync::Arc};

static BUNDLED_FACES: [&[u8]; 2] = [octara_render::fonts::cjk::REGULAR, octara_render::fonts::cjk::SEMIBOLD];

#[derive(Default)]
struct Fonts {
    source: HashMap<FontId, FontData>,
    resolver: CpuAssetResolver,
}

impl AssetResolver for Fonts {
    fn resolve_glyph(&mut self, font: &FontInstanceKey, glyph: u32, size: f32) -> Result<GlyphBinding, AssetError> {
        self.source.entry(font.face.id).or_insert_with(|| font.face.data.clone());
        self.resolver.resolve_glyph(font, glyph, size)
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
            let viewport = engine.latest().unwrap().viewport;
            let sample = engine.sample_capture(tree, viewport, now).unwrap();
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
    col()
        .child(text("Hello 你好，世界。ひらがな カタカナ").test_id("mixed"))
        .child(text("加粗的标题").test_id("bold").text_weight(600))
        .child(input().test_id("field").w(px(240.0)).value("输入框").on_input(|_, _| {}))
}

fn configured_window(bundled: bool) -> App {
    let mut app = App::new(move |_, _| {
        let mut engine = NativeEngine::direct(NativeEngineConfig::default());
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
