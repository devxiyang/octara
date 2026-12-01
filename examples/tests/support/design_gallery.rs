//! CPU reference fixtures shared with the desktop Metal test.

use octara::{FrameScene, Picture, model::paint::Item, prelude::*};
use octara_examples::{
    design_gallery::{self, GalleryOptions, GalleryPage},
    window_options,
};
use octara_pipeline::{NativeEngine, NativeEngineConfig};
use octara_render::CpuRenderer;
use std::{sync::Arc, time::Duration};

pub fn reference(options: GalleryOptions) -> (Arc<FrameScene>, Picture) {
    let mut app = App::new(|_, _| Box::new(NativeEngine::new(NativeEngineConfig::default())));
    let (width, height) = design_gallery::SIZE;
    let window = app
        .open_window(window_options(design_gallery::TITLE, width, height), move |build| design_gallery::view_with(build, options))
        .unwrap();
    app.advance_to(Duration::from_millis(500)).unwrap();
    let runtime = app.runtime().window(window).unwrap();
    let tree = runtime.tree();
    let gallery = tree.test_ids("gallery")[0];
    assert_eq!(tree.theme_at(gallery).density(), options.density);
    assert_eq!(tree.visual(gallery).background, Some(options.theme.theme().get(ColorToken::Background)));
    let page = tree.test_ids(&format!("gallery-tabs-panel-{}", options.page))[0];
    assert!(tree.is_shown(page));

    let draw = runtime.last_commit().unwrap().draw.clone().unwrap();
    let glyphs = draw.glyph_runs().filter(|glyph| tree.is_within(glyph.source, page)).count();
    assert!(glyphs >= 8, "the active page must paint labels");
    if options.page == GalleryPage::Inputs {
        let slider = tree.test_ids("gallery-slider")[0];
        assert!(draw.paths().any(|path| path.source == slider), "slider must have a visible track");
    }
    if options.page == GalleryPage::Overlays && options.preview_glass {
        let stage = tree.test_ids("gallery-glass-stage")[0];
        let card = tree.test_ids("gallery-glass-card")[0];
        let stage = draw.quads().find(|quad| quad.source == stage).unwrap();
        let card = draw.quads().find(|quad| quad.source == card).unwrap();
        assert!(stage.radius[0] > 0.0 && stage.radius[0] < card.radius[0]);
        let panel = tree.test_ids("gallery-glass-popover")[0];
        assert_eq!(tree.theme_at(panel).get(ColorToken::Background), options.theme.theme().get(ColorToken::Background));
        assert!(draw.items().iter().any(|item| matches!(item, Item::Custom(paint)
            if paint.fallback.source == panel && paint.program.downcast_ref::<BackdropEffect>().is_some())));
    }

    let picture = CpuRenderer::new().render(&draw, 1.0);
    assert_eq!((picture.width(), picture.height()), (width as u32, height as u32));
    let surface = picture.pixel(0, 0).unwrap();
    assert_eq!(surface[3], 255);
    assert!(picture.rgba().as_chunks::<4>().0.iter().any(|pixel| pixel != &surface));
    (draw, picture)
}
