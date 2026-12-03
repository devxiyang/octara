use super::visual::{check_pixel, render};
use octara_core::model::{
    capture::Picture,
    geometry::point,
    image::{ExternalTextureHandle, ExternalTextureKind, Image},
    paint::{FillRule, FontFace, FontId, LineCap, LineJoin, Path, PathCmd::*, PathStyle, Stroke, Transform},
};
use octara_inspect::driver::PaintedCapture;
use octara_render::frame::assets::GlyphRequest;
use octara_render::frame::pack_half4;
use octara_render::{
    curves::CurveBuf,
    fonts::cjk,
    frame::{
        assets::{AssetResolver, CpuAssetResolver, FontInstanceKey, FrameAssets, GlyphBinding, ImageBindingSource},
        *,
    },
};

fn font_frame(provider: &mut PaintedCapture, data: &'static [u8], scale: f32, glyphs: &[(f32, [f32; 2])]) -> Picture {
    let font =
        FontInstanceKey { face: FontFace { id: FontId(17), data: data.into(), index: 0 }, coords: Vec::new(), embolden: false, skew: 0.0 };
    let mut resolver = CpuAssetResolver::default();
    let mut writer = RamFrameWriter::new([104.0 * scale, 84.0 * scale], scale);
    let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();

    for &(size, [x, y]) in glyphs {
        // Both bundled weights use glyph 351 for U+4E2D.
        let GlyphBinding::Outline(binding) = resolver.resolve_glyph(&font, GlyphRequest::new(351, size * scale)).unwrap() else {
            panic!("the fixture font must resolve its test glyph");
        };
        let [x0, y0, x1, y1] = binding.bounds;
        writer
            .push_draw(DrawItem::new(
                [x + size * x0, y + size * y0, x + size * x1, y + size * y1],
                CLIP_ROOT,
                transform,
                pack_half4([1.0, 1.0, 1.0, 1.0]),
                DrawPayload::Curve(binding.into()),
            ))
            .unwrap();
    }
    writer.push_pass_op(PassOp::DrawSpan(0..glyphs.len() as u32)).unwrap();
    render(provider, writer, &resolver.finish())
}

pub(super) fn font_replacement(provider: &mut PaintedCapture) {
    let small = (8.0, [10.25, 27.75]);
    let large = (40.0, [40.25, 62.75]);
    for dpi in [1.0, 2.0] {
        let regular = font_frame(provider, cjk::REGULAR, dpi, &[small, large]);
        let reverse = font_frame(provider, cjk::REGULAR, dpi, &[large, small]);
        assert_eq!(regular, reverse, "a small glyph and a large glyph must retain coverage in either order");
        let covered = |start: f32, end: f32| {
            let [start, end] = [start, end].map(|x| (x * dpi) as u32);
            (0..regular.height())
                .flat_map(|y| (start..end).map(move |x| (x, y)))
                .filter(|&(x, y)| regular.pixel(x, y).unwrap()[3] > 32)
                .count()
        };
        assert!(covered(0.0, 34.0) > 10);
        assert!(covered(36.0, 95.0) > 150);
        let semibold = font_frame(provider, cjk::SEMIBOLD, dpi, &[small, large]);
        assert_ne!(regular, semibold, "replacing bytes at the same font identity and glyph ID must change the picture");
        assert_eq!(regular, font_frame(provider, cjk::REGULAR, dpi, &[small, large]));
    }
}

fn path_frame(provider: &mut PaintedCapture, path: &Path, style: &PathStyle, transform: Transform, scale: f32, extent: f32) -> Picture {
    let mut curves = CurveBuf::default();
    let range = curves.add_path(path, style, transform).unwrap();
    let mut writer = RamFrameWriter::new([extent * scale; 2], scale);
    let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
    let bands = writer.push_transient_curves(&curves.curves, &curves.bands, &curves.indices).unwrap();
    writer
        .push_draw(DrawItem::new(
            range.bounds,
            CLIP_ROOT,
            transform,
            pack_half4([1.0, 1.0, 1.0, 1.0]),
            DrawPayload::Curve(CurveDraw {
                curve_space_id: CurveSpaceId::TRANSIENT,
                first_band: bands.start + range.first_band,
                band_count: range.band_count,
                fill_flags: range.flags,
                curve_bounds: range.bounds,
            }),
        ))
        .unwrap();
    writer.push_pass_op(PassOp::DrawSpan(0..1)).unwrap();
    render(provider, writer, &FrameAssets::default())
}

pub(super) fn icons_and_implicit_closure(provider: &mut PaintedCapture) {
    let plus =
        Path::from_commands([MoveTo(point(12.0, 5.0)), LineTo(point(12.0, 19.0)), MoveTo(point(5.0, 12.0)), LineTo(point(19.0, 12.0))]);
    let plus_icon = octara_kit::icons::PLUS.to_icon();
    for (source, style, source_extent) in [
        (
            &plus,
            PathStyle::Stroke(Stroke {
                width: 1.75,
                cap: LineCap::Round,
                join: LineJoin::Round,
                miter_limit: 4.0,
                dash: Default::default(),
                dash_offset: 0.0,
            }),
            24.0,
        ),
        (&plus_icon.shapes()[0].path, plus_icon.shapes()[0].style.clone(), 256.0),
    ] {
        for (size, dpi, offset) in [(16.0, 2.0, 0.25), (24.0, 1.0, 0.5), (30.0, 2.0, 0.25)] {
            let scale = size / source_extent;
            let transform = Transform { xx: scale, yy: scale, xy: 0.0, yx: 0.0, x: offset, y: offset };
            let image = path_frame(provider, source, &style, transform, dpi, size + 4.0);
            let pixels = (size * dpi) as u32;
            assert!(image.pixel(pixels / 2, pixels / 2).unwrap()[3] > 190);
            for y in (0..pixels * 3 / 8).chain((pixels * 5).div_ceil(8)..pixels) {
                for x in 0..pixels * 3 / 8 {
                    check_pixel(&image, x, y, [0; 4], 0);
                }
            }
        }
    }

    let commands = [
        MoveTo(point(2.0, 2.0)),
        LineTo(point(14.0, 2.0)),
        LineTo(point(2.0, 14.0)),
        Close,
        LineTo(point(24.0, 2.0)),
        LineTo(point(24.0, 24.0)),
    ];
    let implicit = Path::from_commands(commands);
    let explicit = Path::from_commands(commands.into_iter().chain([Close]));
    for fill in [FillRule::NonZero, FillRule::EvenOdd] {
        let style = PathStyle::Fill(fill);
        let implicit = path_frame(provider, &implicit, &style, Transform::IDENTITY, 1.0, 30.0);
        let explicit = path_frame(provider, &explicit, &style, Transform::IDENTITY, 1.0, 30.0);
        assert_eq!(implicit, explicit);
        check_pixel(&implicit, 21, 8, [255; 4], 1);
        check_pixel(&implicit, 5, 21, [0; 4], 0);
    }
}

pub(super) fn image_and_cutout(provider: &mut PaintedCapture) {
    let sample = Image::rgba(1, 1, [255, 0, 128, 255]).sample();
    let external = ExternalTextureHandle::new(ExternalTextureKind::Vulkan, (1, 1), sample.clone());
    let render_source = |provider: &mut PaintedCapture, source| {
        let mut resolver = CpuAssetResolver::default();
        let texture = resolver.resolve_image(&source).unwrap().unwrap();
        let mut writer = RamFrameWriter::new([48.0, 36.0], 1.0);
        let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
        for (rect, payload, color) in [
            ([0.0, 0.0, 48.0, 36.0], DrawPayload::Quad(QuadDraw::default()), pack_half4([0.0, 0.0, 1.0, 1.0])),
            ([12.0, 8.0, 34.0, 32.0], DrawPayload::Cutout(CutoutDraw { depth: 0.5, ..Default::default() }), [0; 2]),
            (
                [21.0, 13.0, 28.0, 23.0],
                DrawPayload::Image(ImageDraw { texture_slot: texture, uv_max: [1.0; 2], ..Default::default() }),
                pack_half4([1.0; 4]),
            ),
        ] {
            writer.push_draw(DrawItem::new(rect, CLIP_ROOT, transform, color, payload)).unwrap();
        }
        writer.push_pass_op(PassOp::DrawSpan(0..3)).unwrap();
        render(provider, writer, &resolver.finish())
    };

    let image = render_source(provider, ImageBindingSource::Pixels(sample));
    assert_eq!(image, render_source(provider, ImageBindingSource::External(external)));
    check_pixel(&image, 3, 4, [0, 0, 255, 255], 0);
    check_pixel(&image, 16, 14, [0; 4], 0);
    check_pixel(&image, 23, 15, [255, 0, 128, 255], 1);
}
