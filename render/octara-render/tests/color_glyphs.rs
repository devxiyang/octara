#[path = "fixtures/colr.rs"]
mod colr;

use octara_core::model::paint::{FontFace, FontId};
use octara_render::frame::assets::{AssetResolver, CpuAssetResolver, FontInstanceKey, GlyphBinding, GlyphRequest, ImageBindingSource};
use std::sync::Arc;

fn font(bytes: Vec<u8>) -> FontInstanceKey {
    FontInstanceKey {
        face: FontFace { id: FontId(220), data: Arc::<[u8]>::from(bytes).into(), index: 0 },
        coords: Vec::new(),
        embolden: false,
        skew: 0.0,
    }
}

fn compare_colored_runs(bytes: Vec<u8>) {
    let font = font(bytes);
    let mut resolver = CpuAssetResolver::default();
    let emit = |resolver: &mut CpuAssetResolver, foreground| {
        let request = GlyphRequest { foreground, ..GlyphRequest::new(u32::from(colr::BASE), 28.0) };
        let GlyphBinding::Image { texture_slot, bounds, color_glyph: true } = resolver.resolve_glyph(&font, request).unwrap() else {
            panic!("COLR must produce RGBA pixels")
        };
        assert!(bounds[2] > bounds[0] && bounds[3] > bounds[1]);
        texture_slot
    };
    let green = emit(&mut resolver, [0, 255, 0, 255]);
    let blue = emit(&mut resolver, [0, 0, 255, 255]);
    assert_ne!(green, blue);
    let assets = resolver.finish();
    let (Some(ImageBindingSource::Pixels(green)), Some(ImageBindingSource::Pixels(blue))) = (assets.image(green), assets.image(blue))
    else {
        panic!("expected device-independent image bindings")
    };
    let (green, blue) = (green.frame(), blue.frame());
    assert_eq!((green.width, green.height), (blue.width, blue.height));
    assert!(green.width <= 128 && green.height <= 128);
    assert_ne!(green.rgba, blue.rgba);
    assert!(green.rgba.as_chunks::<4>().0.iter().any(|p| p[1] > p[2] && p[3] > 64));
    assert!(blue.rgba.as_chunks::<4>().0.iter().any(|p| p[2] > p[1] && p[3] > 64));
}

#[test]
fn colrv0_renders_layers_and_resolves_the_foreground_index() {
    compare_colored_runs(colr::v0());
}

#[test]
fn colrv1_renders_linear_radial_and_sweep_gradients_with_each_extension() {
    for format in [4, 6, 8] {
        for extend in [0, 1, 2] {
            compare_colored_runs(colr::v1(format, extend));
        }
    }
}

#[test]
fn a_deep_colr_graph_falls_back_to_the_monochrome_outline() {
    let mut resolver = CpuAssetResolver::default();
    let binding = resolver.resolve_glyph(&font(colr::deep_v1()), GlyphRequest::new(u32::from(colr::BASE), 24.0)).unwrap();
    assert!(matches!(binding, GlyphBinding::Outline(_)));
}

#[test]
fn colrv1_composites_transformed_layers_and_shares_color_independent_images() {
    let render = |mode| {
        let font = font(colr::composite(mode));
        let mut resolver = CpuAssetResolver::default();
        let request = GlyphRequest::new(u32::from(colr::BASE), 32.0);
        let a = resolver.resolve_glyph(&font, request).unwrap();
        let b = resolver.resolve_glyph(&font, GlyphRequest { foreground: [24, 150, 255, 255], ..request }).unwrap();
        assert_eq!(a, b);
        let GlyphBinding::Image { texture_slot, .. } = a else {
            panic!("composited COLR glyph must produce an image");
        };
        let assets = resolver.finish();
        let Some(ImageBindingSource::Pixels(image)) = assets.image(texture_slot) else { panic!("missing composite") };
        image.frame().rgba.to_vec()
    };
    let normal = render(3);
    for mode in [5, 12, 13, 23] {
        assert_ne!(normal, render(mode));
    }
}
