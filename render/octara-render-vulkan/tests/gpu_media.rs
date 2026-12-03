#![cfg(any(target_os = "linux", target_os = "windows", target_os = "android"))]

use octara_core::model::image::Image;
use octara_render::{
    abi::{PrimHeader, PrimKind, QuadPayload},
    pages::{GpuScene, SceneTexture},
};
use octara_render_vulkan::{GpuContext, capture};

#[test]
fn gpu_mipmaps_discard_hidden_rgb_before_filtering() {
    let context = match GpuContext::headless() {
        Ok(context) => context,
        Err(error) if std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => {
            eprintln!("{error}");
            return;
        }
        Err(error) => panic!("{error}"),
    };
    let source: Vec<_> =
        (0..16).flat_map(|row| (0..16).flat_map(move |col| if (row + col) % 2 == 0 { [255, 0, 0, 255] } else { [0, 255, 0, 0] })).collect();
    let mut scene = GpuScene::new();
    scene.textures.push(SceneTexture::Pixels(Image::rgba(16, 16, source).sample()));
    let rect = [0.0, 0.0, 4.0, 4.0];
    let quad = QuadPayload { rect, texture: 0, color: u32::MAX, ..Default::default() };
    scene.alloc_page(0, 0, rect, &[(PrimHeader::new(PrimKind::RoundedQuad, 0, 0, 0), quad.into())]).unwrap();
    let readback = capture(context, &scene, 4, 4, 1.0).unwrap();
    let [r, g, b, a]: [u8; 4] = readback.rgba[20..24].try_into().unwrap();
    assert!(r > 245 && g < 4 && b < 4 && a.abs_diff(128) < 4, "{r} {g} {b} {a}");
}
