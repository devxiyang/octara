//! Bundle shaping coverage for hanzi, kana, CJK punctuation, and adjacent Latin text.

use octara::prelude::*;
use octara_pipeline::{NativeEngine, NativeEngineConfig};
use octara_render::abi::{GlyphPayload, PrimKind};

static BUNDLED_FACES: [&[u8]; 2] = [octara_render::fonts::cjk::REGULAR, octara_render::fonts::cjk::SEMIBOLD];

fn glyphs<T>(app: &App, id: &str, mut inspect: impl FnMut(GlyphPayload, &[u8]) -> T) -> Vec<T> {
    let window = app.runtime().windows().next().unwrap().1;
    let node = window.tree().test_ids(id)[0];
    window
        .host_engine::<NativeEngine>()
        .unwrap()
        .with_gpu_scene(|projection, _| {
            projection
                .primitives()
                .filter(|(source, header, _)| *source == Some(node) && header.kind() == Some(PrimKind::GlyphPrim))
                .map(|(_, _, payload)| {
                    let glyph = GlyphPayload::from(*payload);
                    inspect(glyph, projection.scene.fonts[glyph.font_id as usize].face.data.as_ref())
                })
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
    let app = configured_window(false);
    let missing = |app: &App, id: &str| glyphs(app, id, |glyph, _| glyph.glyph_id).into_iter().filter(|&glyph| glyph == 0).count();
    assert!(missing(&app, "mixed") > 0);
    let mut app = configured_window(true);
    for id in ["mixed", "bold", "field"] {
        assert_eq!(missing(&app, id), 0, "{id} has missing glyphs");
    }
    let mixed = glyphs(&app, "mixed", |_, font| {
        (font == octara_render::fonts::cjk::REGULAR, std::ptr::eq(font.as_ptr(), BUNDLED_FACES[0].as_ptr()))
    });
    assert!(mixed.iter().any(|&(regular, _)| regular), "hanzi use Noto Sans SC");
    assert!(mixed.iter().any(|&(_, shared)| shared), "embedded bytes are shared");
    assert!(mixed.iter().any(|&(regular, _)| !regular), "Latin uses Inter");
    for (id, face) in [("bold", octara_render::fonts::cjk::SEMIBOLD), ("field", octara_render::fonts::cjk::REGULAR)] {
        let matches = glyphs(&app, id, |_, font| font == face);
        assert!(!matches.is_empty() && matches.into_iter().all(|matches| matches));
    }
    assert!(app.runtime_mut().take_diagnostics().is_empty());
}

#[test]
fn shaping_is_deterministic_with_bundled_fonts() {
    let first = configured_window(true);
    let second = configured_window(true);
    for id in ["mixed", "bold", "field"] {
        let metrics = |app: &App| glyphs(app, id, |glyph, _| glyph);
        assert_eq!(metrics(&first), metrics(&second));
    }
}
