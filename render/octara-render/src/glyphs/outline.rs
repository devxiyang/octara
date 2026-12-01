//! Scale-independent glyph contours stored as normalized line segments.

use super::{GlyphImage, VectorGlyph};
use kurbo::{BezPath, PathEl, Point, flatten};
use swash::scale::outline::Outline;
use swash::zeno::{Command, PathData};

pub(super) const EM: f32 = 128.0;
// The native and portable shaders read a 32-texel row, beginning with 16
// (first texel, edge count) headers. Each segment uses one texel per endpoint.
const ROW_WIDTH: usize = 32;
const BINS: usize = 16;
const PADDING: f64 = 8.0;
const FLATNESS: f64 = 0.025;

type PackedPoint = [u16; 2];

pub(super) fn pack(outline: &Outline) -> Option<VectorGlyph> {
    let mut path = BezPath::new();
    for command in outline.path().commands() {
        // Font outlines use a baseline with positive Y up.
        let point = |p: swash::zeno::Point| Point::new(f64::from(p.x), -f64::from(p.y));
        path.push(match command {
            Command::MoveTo(p) => PathEl::MoveTo(point(p)),
            Command::LineTo(p) => PathEl::LineTo(point(p)),
            Command::QuadTo(a, p) => PathEl::QuadTo(point(a), point(p)),
            Command::CurveTo(a, b, p) => PathEl::CurveTo(point(a), point(b), point(p)),
            Command::Close => PathEl::ClosePath,
        });
    }
    if !path.is_finite() || path.elements().is_empty() {
        return None;
    }
    let bounds = kurbo::Shape::bounding_box(&path).inflate(PADDING, PADDING);
    let origin = Point::new(bounds.x0.floor(), bounds.y0.floor());
    let extent = [(bounds.x1.ceil() - origin.x) as u32, (bounds.y1.ceil() - origin.y) as u32];
    let [width, height] = extent.map(|axis| u16::try_from(axis).ok());
    let size = [width?, height?];
    let normalized = |p: Point| {
        let quantize = |v: f64, size| (v / f64::from(size) * f64::from(u16::MAX)).round() as u16;
        [quantize(p.x - origin.x, size[0]), quantize(p.y - origin.y, size[1])]
    };
    let mut edges = Vec::new();
    let mut first = [0; 2];
    let mut previous = first;
    flatten(path, FLATNESS, |el| {
        let end = match el {
            PathEl::MoveTo(p) => {
                first = normalized(p);
                previous = first;
                return;
            }
            PathEl::LineTo(p) => normalized(p),
            PathEl::ClosePath => first,
            _ => unreachable!("flattened glyph curve"),
        };
        if end != previous {
            edges.push([previous, end]);
        }
        previous = end;
    });
    if edges.is_empty() {
        return None;
    }
    let mut texels = vec![[0; 4]; BINS];
    for bin in 0..BINS {
        let start = u16::try_from(texels.len()).ok()?;
        // Include edges touching either boundary, including horizontal edges.
        let low = bin * 65_536 / BINS;
        let high = (bin + 1) * 65_536 / BINS;
        for [a, b] in edges.iter().copied() {
            if usize::from(a[1].min(b[1])) <= high && usize::from(a[1].max(b[1])) >= low {
                texels.extend([pair(a), pair(b)]);
            }
        }
        let count = u16::try_from((texels.len() - usize::from(start)) / 2).ok()?;
        texels[bin] = pair([start, count]);
    }
    let rows = texels.len().div_ceil(ROW_WIDTH);
    texels.resize(rows * ROW_WIDTH, [0; 4]);
    Some(VectorGlyph {
        image: GlyphImage {
            left: origin.x as i32,
            top: -origin.y as i32,
            width: ROW_WIDTH as u32,
            height: rows as u32,
            color: false,
            data: texels.into_flattened().into(),
        },
        outline_size: Some(size),
    })
}

fn pair([a, b]: PackedPoint) -> [u8; 4] {
    let [a0, a1] = a.to_le_bytes();
    let [b0, b1] = b.to_le_bytes();
    [a0, a1, b0, b1]
}
