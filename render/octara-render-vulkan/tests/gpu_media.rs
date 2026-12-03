#![cfg(any(target_os = "linux", target_os = "windows", target_os = "android"))]

use octara_core::model::image::Image;
use octara_render::frame::pack_half4;
use octara_render::frame::{
    abi::{CLIP_ROOT, DrawItem, DrawPayload, ImageDraw, Transform2D},
    assets::{AssetResolver, CpuAssetResolver, ImageBindingSource},
    ops::PassOp,
    writer::{FrameWriter, RamFrameWriter},
};
use octara_render_vulkan::{GpuContext, VulkanError, VulkanFrameCapture};

#[test]
fn image_minification_discards_hidden_rgb_before_filtering() {
    let context = match GpuContext::headless_frame() {
        Ok(context) => context,
        Err(VulkanError::Unsupported(reason)) if std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => {
            eprintln!("{}: {}", reason.code, reason.message);
            return;
        }
        Err(error) => panic!("{error}"),
    };
    let source: Vec<_> =
        (0..16).flat_map(|row| (0..16).flat_map(move |col| if (row + col) % 2 == 0 { [255, 0, 0, 255] } else { [0, 255, 0, 0] })).collect();
    let mut resolver = CpuAssetResolver::default();
    let image = ImageBindingSource::Pixels(Image::rgba(16, 16, source).sample());
    let slot = resolver.resolve_image(&image).unwrap().unwrap();
    let mut writer = RamFrameWriter::new([4.0; 2], 1.0);
    let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
    writer
        .push_draw(DrawItem::new(
            [0.0, 0.0, 4.0, 4.0],
            CLIP_ROOT,
            transform,
            pack_half4([1.0, 1.0, 1.0, 1.0]),
            DrawPayload::Image(ImageDraw { texture_slot: slot, uv_max: [1.0; 2], ..ImageDraw::default() }),
        ))
        .unwrap();
    writer.push_pass_op(PassOp::DrawSpan(0..1)).unwrap();
    let frame = writer.finish().unwrap();
    let mut session = VulkanFrameCapture::new(context).unwrap();
    let picture = session.capture(frame.view(), &resolver.finish(), 4, 4, [0.0; 4]).unwrap();
    let [r, g, b, a] = picture.pixel(1, 1).unwrap();
    assert!(r > 245 && g < 4 && b < 4 && a.abs_diff(128) < 4, "{r} {g} {b} {a}");
}
