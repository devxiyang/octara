#![cfg(any(target_os = "linux", target_os = "windows", target_os = "android"))]

use octara_core::model::image::Image;
use octara_render::frame::{
    abi::{CLIP_ROOT, DrawItem, DrawPayload, ImageDraw, QuadDraw, Transform2D},
    assets::{AssetResolver, CpuAssetResolver, FrameAssets, ImageBindingSource},
    ops::PassOp,
    writer::{FrameWriter, RamFrameWriter},
};
use octara_render_vulkan::{GpuContext, VulkanError, VulkanFrameCapture};
use std::sync::Arc;

fn device() -> Option<Arc<GpuContext>> {
    match GpuContext::headless_frame() {
        Ok(context) => Some(context),
        Err(VulkanError::Unsupported(reason)) if std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => {
            eprintln!("{}: {}", reason.code, reason.message);
            None
        }
        Err(error) => panic!("{error}"),
    }
}

fn channels(actual: [u8; 4], expected: [u8; 4], tolerance: u8) {
    assert!(actual.into_iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= tolerance), "{actual:?} != {expected:?}");
}

#[test]
fn one_draw_span_samples_distinct_image_slots() {
    let Some(context) = device() else { return };
    let count = context.frame_capabilities().sampled_images.min(100);
    let width = 2 * count;
    let mut session = VulkanFrameCapture::new(context).unwrap();
    let mut writer = RamFrameWriter::new([width as f32, 4.0], 1.0);
    let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
    let mut resolver = CpuAssetResolver::default();
    let colors: Vec<_> = (0..count as u8).map(|index| [index * 2, 255 - index * 2, 37, 255]).collect();
    for (index, color) in colors.iter().copied().enumerate() {
        let image = ImageBindingSource::Pixels(Image::rgba(1, 1, color).sample());
        let slot = resolver.resolve_image(&image).unwrap().unwrap();
        let x = index as f32 * 2.0;
        writer
            .push_draw(DrawItem::new(
                [x, 0.0, x + 2.0, 4.0],
                CLIP_ROOT,
                transform,
                u32::MAX,
                DrawPayload::Image(ImageDraw { texture_slot: slot, uv_max: [1.0; 2], ..ImageDraw::default() }),
            ))
            .unwrap();
    }
    writer.push_pass_op(PassOp::DrawSpan(0..count)).unwrap();
    let frame = writer.finish().unwrap();
    let picture = session.capture(frame.view(), &resolver.finish(), width, 4, [0.0; 4]).unwrap();
    for (index, color) in colors.into_iter().enumerate() {
        channels(picture.pixel(index as u32 * 2 + 1, 2).unwrap(), color, 1);
    }
}

#[test]
fn twenty_thousand_overlapping_instances_preserve_painter_order() {
    let Some(context) = device() else { return };
    let mut session = VulkanFrameCapture::new(context).unwrap();
    let mut writer = RamFrameWriter::new([4.0; 2], 1.0);
    let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
    let opaque_red = [255, 0, 0, 255];
    let half_blue = [0, 0, 188, 128];
    let opaque_green = [0, 255, 0, 255];
    let half_red = [188, 0, 0, 128];
    for color in [opaque_red, half_blue].into_iter().cycle().take(19_998).chain([opaque_green, half_red]) {
        writer
            .push_draw(DrawItem::new(
                [0.0, 0.0, 4.0, 4.0],
                CLIP_ROOT,
                transform,
                u32::from_le_bytes(color),
                DrawPayload::Quad(QuadDraw::default()),
            ))
            .unwrap();
    }
    writer.push_pass_op(PassOp::DrawSpan(0..20_000)).unwrap();
    let frame = writer.finish().unwrap();
    let picture = session.capture(frame.view(), &FrameAssets::default(), 4, 4, [0.0; 4]).unwrap();
    channels(picture.pixel(2, 2).unwrap(), [188, 187, 0, 255], 2);
}
