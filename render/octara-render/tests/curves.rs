use octara_model::geometry::point;
use octara_model::paint::{FillRule, Path, PathStyle, Stroke, Transform};
use octara_render::curves::{CURVE_FILL_EVEN_ODD, CurveBuf};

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
fn strokes_expand_into_closed_outlines_before_banding() {
    let path = Path::new().move_to(point(2.0, 6.0)).line_to(point(10.0, 6.0));
    let mut store = CurveBuf::default();
    let shape = store.add_path(&path, &PathStyle::Stroke(Stroke::new(2.0)), Transform::IDENTITY).unwrap();
    assert_eq!(shape.bounds, [2.0, 5.0, 10.0, 7.0]);
    assert_eq!(store.curves.len(), 4);
    assert_eq!(store.bands.len(), 4);
}
