#![cfg(feature = "software")]

#[path = "software/oracle.rs"]
mod oracle;

use octara_core::model::{
    capture::Picture,
    image::{ExternalTextureHandle, ExternalTextureKind, Image, VideoTransfer},
    paint::{FontFace, FontId},
};
use octara_render::frame::assets::GlyphRequest;
use octara_render::frame::pack_half4;
use octara_render::{
    frame::{
        BackdropStyle, CLIP_ROOT, CLIP_X_ONLY, ClipNode, ClipShape, CutoutDraw, DrawItem, DrawPayload, FrameWriter, GRADIENT_RADIAL,
        GlyphDraw, GradientParam, GradientStop, ImageDraw, ParamRecord, PassOp, QUAD_GRADIENT, QUAD_SHADOW, QuadDraw, RamFrameWriter,
        ShadowParam, Transform2D, VideoColorParam,
        assets::{
            AssetResolver, CpuAssetResolver, DeviceAssets, FontInstanceKey, FrameAssets, GlyphBinding, GpuCompletionToken,
            ImageBindingSource,
        },
    },
    software::{CaptureOutcome, UnsupportedFeature, rasterize},
};

const RED: octara_render::frame::PackedColor = pack_half4([1.0, 0.0, 0.0, 1.0]);
const GREEN: octara_render::frame::PackedColor = pack_half4([0.0, 1.0, 0.0, 1.0]);
const BLUE: octara_render::frame::PackedColor = pack_half4([0.0, 0.0, 1.0, 1.0]);

fn complete(writer: RamFrameWriter, assets: &FrameAssets) -> Picture {
    let frame = writer.finish().unwrap();
    let CaptureOutcome::Complete(picture) = rasterize(frame.view(), assets).unwrap() else {
        panic!("the fixture uses supported software operations");
    };
    picture
}

fn quad(writer: &mut RamFrameWriter, rect: [f32; 4], color: octara_render::frame::PackedColor, clip: u32, quad: QuadDraw) -> u32 {
    writer.push_draw(DrawItem::new(rect, clip, 0, color, DrawPayload::Quad(quad))).unwrap()
}

fn span(writer: &mut RamFrameWriter, start: u32, end: u32) {
    writer.push_pass_op(PassOp::DrawSpan(start..end)).unwrap();
}

#[test]
fn solid_rounded_border_and_linear_gradient_quads_preserve_their_geometry() {
    let mut writer = RamFrameWriter::new([17.0, 12.0], 1.0);
    writer.push_transform(Transform2D::IDENTITY).unwrap();
    quad(
        &mut writer,
        [2.0, 2.0, 10.0, 10.0],
        GREEN,
        CLIP_ROOT,
        QuadDraw { radii: [3.0; 4], border_width: 1.0, border_color: RED, ..QuadDraw::default() },
    );
    writer.push_param(ParamRecord::GradientStop(GradientStop { position: 0.0, color: pack_half4([0.0, 0.0, 0.0, 1.0]), _pad: 0 })).unwrap();
    writer.push_param(ParamRecord::GradientStop(GradientStop { position: 1.0, color: pack_half4([1.0, 1.0, 1.0, 1.0]), _pad: 0 })).unwrap();
    let param_offset = writer
        .push_param(ParamRecord::Gradient(GradientParam { geometry: [12.0, 0.0, 16.0, 0.0], stop_count: 2, ..Default::default() }))
        .unwrap();
    quad(&mut writer, [12.0, 2.0, 16.0, 10.0], [0; 2], CLIP_ROOT, QuadDraw { flags: QUAD_GRADIENT, param_offset, ..QuadDraw::default() });
    span(&mut writer, 0, 2);
    let picture = complete(writer, &FrameAssets::default());
    assert_eq!(picture.pixel(2, 2), Some([0; 4]));
    assert_eq!(picture.pixel(2, 5), Some([255, 0, 0, 255]));
    assert_eq!(picture.pixel(5, 5), Some([0, 255, 0, 255]));
    assert_eq!(picture.pixel(13, 5), Some([165, 165, 165, 255]));
    assert_eq!(picture.pixel(16, 5), Some([0; 4]));
}

#[test]
fn isolated_children_blend_before_group_opacity_is_applied() {
    let mut writer = RamFrameWriter::new([16.0, 10.0], 1.0);
    writer.push_transform(Transform2D::IDENTITY).unwrap();
    quad(&mut writer, [0.0, 0.0, 16.0, 10.0], GREEN, CLIP_ROOT, QuadDraw::default());
    span(&mut writer, 0, 1);
    writer
        .push_pass_op(PassOp::BeginGroup {
            rect: [3.0, 2.0, 13.0, 8.0],
            opacity: 0.5,
            clip_chain_id: CLIP_ROOT,
            target_format: 2,
            flags: 0,
        })
        .unwrap();
    quad(&mut writer, [3.0, 2.0, 10.0, 8.0], RED, CLIP_ROOT, QuadDraw::default());
    quad(&mut writer, [6.0, 2.0, 13.0, 8.0], BLUE, CLIP_ROOT, QuadDraw::default());
    span(&mut writer, 1, 3);
    writer.push_pass_op(PassOp::EndGroup).unwrap();
    let picture = complete(writer, &FrameAssets::default());
    assert_eq!(picture.pixel(2, 4), Some([0, 255, 0, 255]));
    assert_eq!(picture.pixel(4, 4), Some([188, 188, 0, 255]));
    assert_eq!(picture.pixel(8, 4), Some([0, 188, 188, 255]));
}

#[test]
fn nested_axis_and_rotated_rounded_clips_use_local_geometry() {
    let mut writer = RamFrameWriter::new([16.0; 2], 1.0);
    writer.push_transform(Transform2D::IDENTITY).unwrap();
    let s = std::f32::consts::FRAC_1_SQRT_2;
    let rotated = writer.push_transform(Transform2D { m: [s, s, -s, s, 8.0, 8.0], ..Transform2D::IDENTITY }).unwrap();
    let shape_id = writer.push_clip_shape(ClipShape { rect: [7.0, 0.0, 15.0, 1.0], radii: [0.0; 4] }).unwrap();
    let axis = writer.push_clip_node(ClipNode { parent_id: CLIP_ROOT, shape_id, transform_id: 0, flags: CLIP_X_ONLY }).unwrap();
    let shape_id = writer.push_clip_shape(ClipShape { rect: [-4.0, -4.0, 4.0, 4.0], radii: [1.5; 4] }).unwrap();
    let clip = writer.push_clip_node(ClipNode { parent_id: axis, shape_id, transform_id: rotated, flags: 0 }).unwrap();
    quad(&mut writer, [0.0, 0.0, 16.0, 16.0], RED, clip, QuadDraw::default());
    span(&mut writer, 0, 1);
    let picture = complete(writer, &FrameAssets::default());
    assert_eq!(picture.pixel(8, 8), Some([255, 0, 0, 255]));
    assert_eq!(picture.pixel(5, 8), Some([0; 4]));
    assert_eq!(picture.pixel(11, 11), Some([0; 4]));
}

#[test]
fn rgba_images_filter_premultiplied_texels_even_for_a_copy_fallback() {
    let sample = Image::rgba(2, 1, [255, 0, 0, 255, 0, 0, 255, 0]).sample();
    let sources = [
        ImageBindingSource::Pixels(sample.clone()),
        ImageBindingSource::External(ExternalTextureHandle::new(ExternalTextureKind::Vulkan, (2, 1), sample)),
    ];
    let mut resolver = CpuAssetResolver::default();
    let mut writer = RamFrameWriter::new([3.0, 2.0], 1.0);
    writer.push_transform(Transform2D::IDENTITY).unwrap();
    for (y, source) in sources.into_iter().enumerate() {
        let slot = resolver.resolve_image(&source).unwrap().unwrap();
        let y = y as f32;
        let draw = ImageDraw { texture_slot: slot, uv_max: [1.0; 2], ..ImageDraw::default() };
        writer
            .push_draw(DrawItem::new([0.0, y, 3.0, y + 1.0], CLIP_ROOT, 0, pack_half4([1.0, 1.0, 1.0, 1.0]), DrawPayload::Image(draw)))
            .unwrap();
    }
    span(&mut writer, 0, 2);
    let picture = complete(writer, &resolver.finish());
    let [r, g, b, a] = picture.pixel(1, 0).unwrap();
    assert_eq!([r, g, b], [255, 0, 0]);
    assert!(a.abs_diff(128) <= 1);
    assert_eq!(picture.rgba()[..12], picture.rgba()[12..]);
}

#[test]
fn skipped_operations_report_a_partial_picture_and_unique_reasons() {
    let rect = [0.0, 0.0, 8.0, 8.0];
    let mut writer = RamFrameWriter::new([8.0; 2], 1.0);
    writer.push_transform(Transform2D::IDENTITY).unwrap();
    quad(&mut writer, rect, RED, CLIP_ROOT, QuadDraw::default());
    writer.push_draw(DrawItem::new(rect, CLIP_ROOT, 0, [0; 2], DrawPayload::Cutout(CutoutDraw::default()))).unwrap();
    let mut resolver = CpuAssetResolver::default();
    let video = ExternalTextureHandle::new(ExternalTextureKind::Vulkan, (8, 8), ());
    let slot = resolver.resolve_image(&ImageBindingSource::External(video)).unwrap().unwrap();
    let hdr = writer
        .push_param(ParamRecord::VideoColor(VideoColorParam { headroom: 2.0, transfer: VideoTransfer::Pq as u32, ..Default::default() }))
        .unwrap();
    for param_offset in [octara_render::frame::NO_PARAM, hdr] {
        writer
            .push_draw(DrawItem::new(
                rect,
                CLIP_ROOT,
                0,
                pack_half4([1.0, 1.0, 1.0, 1.0]),
                DrawPayload::Image(ImageDraw { texture_slot: slot, param_offset, ..ImageDraw::default() }),
            ))
            .unwrap();
    }
    writer.push_param(ParamRecord::GradientStop(GradientStop { position: 0.0, color: BLUE, _pad: 0 })).unwrap();
    let radial =
        writer.push_param(ParamRecord::Gradient(GradientParam { stop_count: 1, kind: GRADIENT_RADIAL, ..Default::default() })).unwrap();
    quad(&mut writer, rect, BLUE, CLIP_ROOT, QuadDraw { flags: QUAD_GRADIENT, param_offset: radial, ..QuadDraw::default() });
    let shadow = writer.push_param(ParamRecord::Shadow(ShadowParam::default())).unwrap();
    quad(&mut writer, rect, BLUE, CLIP_ROOT, QuadDraw { flags: QUAD_SHADOW, param_offset: shadow, ..QuadDraw::default() });
    span(&mut writer, 0, 6);
    for _ in 0..2 {
        writer
            .push_pass_op(PassOp::BackdropBlur {
                rect,
                sigma_px: 1.0,
                clip_chain_id: CLIP_ROOT,
                tint: BLUE,
                style: BackdropStyle::default(),
                flags: 0,
            })
            .unwrap();
    }
    writer.push_pass_op(PassOp::CustomPass { pass_id: 0 }).unwrap();

    let frame = writer.finish().unwrap();
    let CaptureOutcome::Partial { picture, unsupported } = rasterize(frame.view(), &resolver.finish()).unwrap() else {
        panic!("the skipped operations must be reported");
    };
    assert_eq!(
        unsupported,
        [
            UnsupportedFeature::BackdropBlur,
            UnsupportedFeature::ExternalVideo,
            UnsupportedFeature::HdrVideo,
            UnsupportedFeature::NativeCutout,
            UnsupportedFeature::CustomPass,
            UnsupportedFeature::RadialGradient,
            UnsupportedFeature::Shadow,
        ]
    );
    assert_eq!(picture.pixel(4, 4), Some([255, 0, 0, 255]));
}

#[test]
fn cold_and_retained_masks_produce_identical_software_glyphs() {
    let font = FontInstanceKey {
        face: FontFace { id: FontId(1), data: (&include_bytes!("../fonts/NotoSansSC-Regular-subset.ttf")[..]).into(), index: 0 },
        coords: Vec::new(),
        embolden: false,
        skew: 0.0,
    };
    let device = DeviceAssets::new(1, 1);
    let capture = |cold| {
        let mut resolver = device.begin_sync().unwrap();
        let GlyphBinding::Atlas { page, uv, pixel, .. } = resolver
            .resolve_glyph(
                &font,
                GlyphRequest::pixel_aligned(
                    351,
                    octara_render::frame::assets::HintSpec {
                        ppem_px: 20,
                        subpixel_x: 0,
                        mode: octara_render::frame::assets::GlyphHintMode::None,
                    },
                ),
            )
            .unwrap()
        else {
            panic!("the glyph must resolve to the atlas");
        };
        let mut writer = RamFrameWriter::new([28.0; 2], 1.0);
        writer.push_transform(Transform2D::IDENTITY).unwrap();
        let glyph = GlyphDraw { atlas_page: page, uv_min: [uv[0], uv[1]], uv_max: [uv[2], uv[3]], flags: 0 };
        writer
            .push_draw(DrawItem::new(
                [4.0, 4.0, 4.0 + pixel.size[0] as f32, 4.0 + pixel.size[1] as f32],
                CLIP_ROOT,
                0,
                pack_half4([1.0, 1.0, 1.0, 1.0]),
                DrawPayload::Glyph(glyph),
            ))
            .unwrap();
        span(&mut writer, 0, 1);
        let prepared = resolver.finish();
        let picture = complete(writer, &prepared.assets);
        assert_eq!(prepared.assets.glyph_uploads().len(), usize::from(cold));
        if cold {
            let mask = &prepared.assets.glyph_uploads()[0];
            let width = mask.rect_px[2] as usize;
            for y in 0..pixel.size[1] {
                for x in 0..pixel.size[0] {
                    assert_eq!(picture.pixel(4 + x, 4 + y).unwrap()[3], mask.pixels[(y as usize + 1) * width + x as usize + 1]);
                }
            }
        }
        let token = GpuCompletionToken { device_gen: 1, submission: if cold { 1 } else { 2 } };
        prepared.reservation.commit(token).unwrap();
        device.complete(token, true);
        picture
    };
    let cold = capture(true);
    let warm = capture(false);
    assert_eq!(cold.rgba(), warm.rgba());
    let alphas = cold.rgba().as_chunks::<4>().0.iter().map(|pixel| pixel[3]);
    let covered = alphas.clone().filter(|&alpha| alpha >= 128).count();
    let maximum = alphas.max().unwrap();
    assert!(covered >= 40 && maximum >= 220, "expected visible thin CJK strokes, found {covered} covered pixels and peak alpha {maximum}");
    assert_eq!(cold.pixel(2, 2), Some([0; 4]));
}
