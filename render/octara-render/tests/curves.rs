use octara_core::model::geometry::point;
use octara_core::model::paint::{FillRule, FontFace, FontId, Path, PathStyle, Stroke, Transform};
use octara_render::curves::{CURVE_FILL_EVEN_ODD, CurveBuf, GlyphBatchRequest, OutlineFont};
use octara_render::pages::SceneFontInstance;
use skrifa::{FontRef, MetadataProvider};

#[test]
fn cubic_and_open_contours_are_converted_to_closed_quadratics_and_two_band_axes() {
    let shape = Path::new()
        .move_to(point(0.0, 0.0))
        .cubic_bezier_to(point(12.0, 10.0), point(0.0, 9.0), point(7.0, 13.0))
        .line_to(point(12.0, 0.0));
    let mut store = CurveBuf::default();
    let shape = store.add_path(&shape, &PathStyle::Fill(FillRule::EvenOdd), Transform::translate(10.0, 20.0)).unwrap();
    assert_eq!(shape.flags, CURVE_FILL_EVEN_ODD);
    assert_eq!(shape.bounds[0..3], [10.0, 20.0, 22.0]);
    assert!(store.curves.len() > 3);
    assert_eq!(store.curves.last().unwrap().end, store.curves.first().unwrap().start);
    assert_eq!(store.bands.len(), 2 * shape.band_count as usize);

    for band in &store.bands {
        let axis = band.axis as usize;
        for &entry in &store.indices[band.first_index as usize..(band.first_index + band.index_count) as usize] {
            let curve = store.curves[entry as usize];
            let [a, b, c] = [curve.start[axis], curve.control[axis], curve.end[axis]];
            assert!(a.min(b).min(c) <= band.interval[1]);
            assert!(a.max(b).max(c) >= band.interval[0]);
        }
    }
}

#[test]
fn a_contour_continuing_after_close_is_implicitly_closed_for_both_fill_rules() {
    let first = Path::new().move_to(point(1.0, 1.0)).line_to(point(4.0, 1.0)).line_to(point(4.0, 4.0)).close();
    let second_corner = point(8.0, 5.0);
    let third_corner = point(2.0, 8.0);
    for continuation in [
        first.clone().line_to(second_corner).line_to(third_corner),
        first.clone().line_to(second_corner).curve_to(third_corner, point(8.0, 8.0)),
        first.line_to(second_corner).cubic_bezier_to(third_corner, point(8.0, 8.0), point(4.0, 9.0)),
    ] {
        for fill in [FillRule::NonZero, FillRule::EvenOdd] {
            let style = PathStyle::Fill(fill);
            let mut implicit = CurveBuf::default();
            let mut explicit = CurveBuf::default();
            let a = implicit.add_path(&continuation, &style, Transform::IDENTITY).unwrap();
            let b = explicit.add_path(&continuation.clone().close(), &style, Transform::IDENTITY).unwrap();
            assert_eq!(a, b);
            assert_eq!(bytemuck::cast_slice::<_, u8>(&implicit.curves), bytemuck::cast_slice::<_, u8>(&explicit.curves));
            assert_eq!(bytemuck::cast_slice::<_, u8>(&implicit.bands), bytemuck::cast_slice::<_, u8>(&explicit.bands));
            assert_eq!(implicit.indices, explicit.indices);
            assert_eq!(implicit.curves.last().unwrap().end, [1.0, 1.0]);
        }
    }
}

#[test]
fn strokes_expand_into_closed_outlines_before_banding() {
    let path = Path::new().move_to(point(2.0, 6.0)).line_to(point(10.0, 6.0));
    let mut store = CurveBuf::default();
    let shape = store.add_path(&path, &PathStyle::Stroke(Stroke::new(2.0)), Transform::IDENTITY).unwrap();
    assert_eq!(shape.bounds, [2.0, 5.0, 10.0, 7.0]);
    assert_eq!(store.curves.len(), 4);
    assert_eq!(store.bands.len(), 4);
}

#[test]
fn glyph_bands_preserve_the_shaped_face_synthesis_in_em_coordinates() {
    let data: &'static [u8] = include_bytes!("../fonts/NotoSansSC-Regular-subset.ttf");
    let glyph = FontRef::new(data).unwrap().charmap().map('\u{4e2d}').unwrap().to_u32();
    let instance = SceneFontInstance::from(FontFace { id: FontId(1), data: data.into(), index: 0 });
    let mut store = CurveBuf::default();
    let regular = store.add_glyph(&OutlineFont::new(&instance).unwrap(), glyph).unwrap();
    let italic = store.add_glyph_instance(&SceneFontInstance { skew: 12.0, ..instance.clone() }, glyph).unwrap();
    let bold = store.add_glyph_instance(&SceneFontInstance { embolden: true, ..instance.clone() }, glyph).unwrap();

    assert_eq!(regular.bounds[1], italic.bounds[1]);
    assert_eq!(regular.bounds[3], italic.bounds[3]);
    assert_ne!([regular.bounds[0], regular.bounds[2]], [italic.bounds[0], italic.bounds[2]]);
    assert!(bold.bounds[0] < regular.bounds[0] && bold.bounds[2] > regular.bounds[2]);
    assert!(regular.first_band < italic.first_band && italic.first_band < bold.first_band);

    let prepared = GlyphBatchRequest { fonts: vec![instance], keys: vec![(0, glyph), (0, glyph)] }.prepare();
    assert_eq!(prepared.entries.len(), 1);
    let first_curve = store.curves.len() as u32;
    let first_index = store.indices.len() as u32;
    let first_band = store.append_batch(prepared.curves).unwrap() as usize;
    assert_eq!(store.bands[first_band].first_index, first_index);
    assert!(store.indices[first_index as usize..].iter().all(|&index| index >= first_curve));
}
