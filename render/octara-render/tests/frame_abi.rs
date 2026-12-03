use std::mem::{align_of, offset_of, size_of};

use octara_core::model::{
    backdrop::BackdropBlendMode,
    diagnostics::{Severity, codes},
};
use octara_render::capabilities::UnsupportedGpuHardware;
use octara_render::frame::*;

#[test]
fn direct_frame_layout_and_generated_shader_headers_agree() {
    assert_eq!((size_of::<FrameHeader>(), align_of::<FrameHeader>()), (112, 16));
    assert_eq!((size_of::<Transform2D>(), align_of::<Transform2D>()), (32, 16));
    assert_eq!((size_of::<ClipNode>(), align_of::<ClipNode>()), (16, 16));
    assert_eq!((size_of::<ClipShape>(), align_of::<ClipShape>()), (32, 16));
    assert_eq!((size_of::<DrawItem>(), align_of::<DrawItem>()), (80, 16));
    assert_eq!((size_of::<GradientParam>(), align_of::<GradientParam>()), (32, 16));
    assert_eq!((size_of::<GradientStop>(), align_of::<GradientStop>()), (16, 16));
    assert_eq!((size_of::<ShadowParam>(), align_of::<ShadowParam>()), (32, 16));
    assert_eq!((size_of::<VideoColorParam>(), align_of::<VideoColorParam>()), (64, 16));
    assert_eq!((size_of::<QuadraticBezier>(), align_of::<QuadraticBezier>()), (32, 16));
    assert_eq!((size_of::<CurveBand>(), align_of::<CurveBand>()), (32, 16));
    assert_eq!(offset_of!(FrameHeader, text_contrast), 100);
    assert_eq!(offset_of!(QuadraticBezier, end), 16);
    assert_eq!(offset_of!(CurveBand, interval), 16);
    assert_eq!(offset_of!(DrawItem, color), 16);
    assert_eq!(offset_of!(DrawItem, kind), 24);
    assert_eq!(offset_of!(DrawItem, clip_chain_id), 28);
    assert_eq!(offset_of!(DrawItem, transform_id), 32);
    assert_eq!(offset_of!(DrawItem, payload), 36);
    assert_eq!(FrameStream::ALL.map(FrameStream::stride), [32, 16, 32, 80, 32, 16, 32, 64, 32, 32, 4]);

    assert!(FRAME_ABI_METAL_HEADER.contains(&format!("#define FRAME_ABI_VERSION 0x{FRAME_ABI_VERSION:016x}ul")));
    assert!(FRAME_ABI_GLSL_HEADER.contains(&format!(
        "#define FRAME_ABI_VERSION uvec2(0x{:08x}u, 0x{:08x}u)",
        FRAME_ABI_VERSION as u32,
        (FRAME_ABI_VERSION >> 32) as u32,
    )));
    for header in [FRAME_ABI_METAL_HEADER, FRAME_ABI_GLSL_HEADER] {
        assert!(header.contains("text_contrast"));
        assert!(header.contains("#define GLYPH_STEM_DARKEN (1u)"));
        assert!(header.contains("#define CURVE_TEXT_STEM_DARKEN (2u)"));
        assert!(header.contains("octara_draw_quad_radii"));
        assert!(header.contains("octara_draw_glyph_uv_max"));
        assert!(header.contains("octara_draw_image_texture_slot"));
        assert!(header.contains("octara_draw_curve_band_count"));
        assert!(header.contains("octara_draw_cutout_depth"));
    }
}

#[test]
fn unsupported_hardware_uses_the_registered_diagnostic() {
    let error = UnsupportedGpuHardware::new("the device has no usable graphics queue");
    assert_eq!(error.0.code, codes::lookup("UNSUPPORTED_GPU_HARDWARE").unwrap());
    assert_eq!(error.0.severity(), Severity::Error);
    assert_eq!(error.to_string(), "UNSUPPORTED_GPU_HARDWARE: the device has no usable graphics queue");
}

#[test]
fn frame_colors_allow_extended_components_and_reject_nonfinite_or_invalid_alpha() {
    let mut writer = RamFrameWriter::new([16.0; 2], 1.0);
    let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
    let draw =
        |color| DrawItem::new([0.0, 0.0, 16.0, 16.0], CLIP_ROOT, transform, pack_half4(color), DrawPayload::Quad(QuadDraw::default()));
    for color in [[f32::NAN, 0.0, 0.0, 1.0], [0.0, f32::INFINITY, 0.0, 1.0], [0.0, 0.0, 0.0, -0.25], [0.0, 0.0, 0.0, 1.25]] {
        assert!(writer.push_draw(draw(color)).is_err());
    }
    let p3 = [-0.25, 1.5, -0.125, 1.0];
    assert_eq!(writer.push_draw(draw(p3)).unwrap(), 0);
    let written = writer.finish().unwrap();
    assert_eq!(unpack_half4(written.view().streams.draws[0].color), p3);
    written.view().validate().unwrap();
}

#[test]
fn typed_draw_payloads_round_trip_the_documented_words() {
    let cases = [
        (
            DrawKind::Quad,
            DrawPayload::Quad(QuadDraw {
                radii: [1., 2., 3., 4.],
                border_width: 1.5,
                border_color: pack_half4([1.0, 0.0, 0.0, 1.0]),
                flags: QUAD_GRADIENT,
                param_offset: 65_536,
                blur_sigma: 0.5,
            }),
            [0x4000_3c00, 0x4400_4200, 1.5_f32.to_bits(), 0x0000_3c00, 0x3c00_0000, QUAD_GRADIENT, 65_536, 0.5_f32.to_bits()],
        ),
        (
            DrawKind::Glyph,
            DrawPayload::Glyph(GlyphDraw { atlas_page: 3, uv_min: [0.25, 0.5], uv_max: [0.75, 1.], flags: 2 }),
            [3, 0.25_f32.to_bits(), 0.5_f32.to_bits(), 0.75_f32.to_bits(), 1_f32.to_bits(), 2, 0, 0],
        ),
        (
            DrawKind::Image,
            DrawPayload::Image(ImageDraw {
                texture_slot: 70_000,
                uv_min: [0.125, 0.25],
                uv_max: [0.875, 0.75],
                sampler_flags: 12,
                param_offset: NO_PARAM,
            }),
            [70_000, 0.125_f32.to_bits(), 0.25_f32.to_bits(), 0.875_f32.to_bits(), 0.75_f32.to_bits(), 12, NO_PARAM, 0],
        ),
        (
            DrawKind::Curve,
            DrawPayload::Curve(CurveDraw {
                curve_space_id: CurveSpaceId(72_000),
                first_band: 88_000,
                band_count: 6,
                fill_flags: 1,
                curve_bounds: [-1., -2., 3., 4.],
            }),
            [72_000, 88_000, 6, 1, (-1_f32).to_bits(), (-2_f32).to_bits(), 3_f32.to_bits(), 4_f32.to_bits()],
        ),
        (
            DrawKind::Cutout,
            DrawPayload::Cutout(CutoutDraw { radii: [4., 3., 2., 1.], depth: 0.25, flags: 13 }),
            [0x4200_4400, 0x3c00_4000, 0.25_f32.to_bits(), 13, 0, 0, 0, 0],
        ),
    ];
    for (kind, payload, words) in cases {
        let item = DrawItem::new([0., 1., 2., 3.], 65_536, 65_537, pack_half4([0.5, 0.25, 0.125, 0.75]), payload);
        assert_eq!(item.clip_chain_id, 65_536);
        assert_eq!(item.transform_id, 65_537);
        assert_eq!(item.kind(), Some(kind));
        assert_eq!(item.payload, words);
        assert_eq!(item.decoded_payload(), Some(payload));
    }
    assert_eq!(QuadDraw::default().param_offset, NO_PARAM);
    assert_eq!(ImageDraw::default().param_offset, NO_PARAM);
    assert_eq!(DrawItem { kind: u32::MAX, ..DrawItem::default() }.decoded_payload(), None);
}

#[test]
fn replay_codec_has_versioned_tags_and_capture_local_assets() {
    let rect = [1., 2., 10., 11.];
    let replay = ReplayOps {
        assets: ReplayAssets { atlas_pages: vec![[1; 32]], curve_chunks: vec![[2; 32]], custom_passes: vec![[3; 32]] },
        ops: vec![
            PassOp::DrawSpan(7..9),
            PassOp::BeginGroup { rect, opacity: 0.5, clip_chain_id: CLIP_ROOT, target_format: 2, flags: 0 },
            PassOp::BackdropBlur {
                rect,
                sigma_px: 3.,
                clip_chain_id: 65_536,
                tint: pack_half4([0.0, 0.0, 1.0, 1.0]),
                style: BackdropStyle {
                    saturation: 1.2,
                    contrast: 1.3,
                    vibrancy: 0.1,
                    grain: 0.015,
                    highlight: 0.3,
                    chromatic: 0.21,
                    blend_mode: BackdropBlendMode::Overlay,
                },
                flags: BACKDROP_READ_PARENT,
            },
            PassOp::CustomPass { pass_id: 0 },
            PassOp::EndGroup,
        ],
    };
    let bytes = replay.encode().unwrap();
    assert_eq!(&bytes[..8], b"OFRM\x02\x00\x00\x00");
    let first_op = 24 + 3 * 32;
    assert_eq!(&bytes[first_op..first_op + 12], b"\0\0\0\0\x07\0\0\0\x09\0\0\0");
    assert_eq!(ReplayOps::decode(&bytes), Ok(replay.clone()));

    let mut future = bytes.clone();
    future[4] = 3;
    assert_eq!(ReplayOps::decode(&future), Err(ReplayError::UnsupportedVersion(3)));
    let mut bad_tag = bytes.clone();
    bad_tag[first_op] = 255;
    assert_eq!(ReplayOps::decode(&bad_tag), Err(ReplayError::UnknownOp(255)));
    let mut bad_blend = bytes.clone();
    let blend_offset = first_op + 12 + 36 + 40;
    bad_blend[blend_offset] = 255;
    assert_eq!(ReplayOps::decode(&bad_blend), Err(ReplayError::UnknownBackdropBlend(255)));
    assert_eq!(ReplayOps::decode(&bytes[..bytes.len() - 1]), Err(ReplayError::Truncated));
    let mut oversized = bytes.clone();
    oversized[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(matches!(ReplayOps::decode(&oversized), Err(ReplayError::Truncated | ReplayError::CountOverflow)));
    let mut padded = bytes;
    padded.push(0);
    assert_eq!(ReplayOps::decode(&padded), Err(ReplayError::TrailingBytes));

    let mut bad_asset = replay;
    bad_asset.ops[3] = PassOp::CustomPass { pass_id: 2 };
    assert_eq!(bad_asset.encode(), Err(ReplayError::UnknownAsset));
}

#[test]
fn text_contrast_is_validated_on_all_ram_frame_entry_points() {
    let mut writer = RamFrameWriter::new([16.0; 2], 1.0);
    assert_eq!(FrameHeader::default().text_contrast, 1.0);
    for invalid in [f32::NAN, f32::INFINITY, -0.01, 2.01] {
        assert!(writer.set_text_contrast(invalid).is_err());
    }
    writer.set_text_contrast(0.25).unwrap();
    let frame = writer.finish().unwrap();
    assert_eq!(frame.view().header.text_contrast, 0.25);
    assert!(frame.view().validate().is_ok());
    let header = FrameHeader { text_contrast: f32::NAN, ..*frame.view().header };
    assert!(FrameView { header: &header, ..frame.view() }.validate().is_err());

    let mut validator = NullFrameWriter::new([16.0; 2], 1.0);
    assert_eq!(validator.seal().unwrap().text_contrast, 1.0);
    assert_eq!(validator.set_text_contrast(0.0), Err(FrameError::Sealed));
}
