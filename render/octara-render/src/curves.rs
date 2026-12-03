//! Offline outline conversion and per-axis curve bands.

use kurbo::{Affine, BezPath, PathSeg, Point, QuadBez, Shape};
use octara_core::model::paint::{FillRule, FontFace, LineCap, LineJoin, Path, PathCmd, PathStyle, Transform};
use skrifa::{
    FontRef, GlyphId, MetadataProvider,
    instance::{LocationRef, NormalizedCoord, Size},
    outline::{DrawSettings, OutlinePen},
    raw::TableProvider,
};

use crate::abi::{CurveBand, GlyphOutline, QuadraticBezier};
use crate::bitmap::{ColorStrikes, EmbeddedColorGlyph};
use crate::pages::SceneFontInstance;

const CURVE_TOLERANCE: f64 = 0.015625;
const OUTLINE_TOLERANCE_EM: f64 = 1.0 / 2048.0;
pub const CURVE_FILL_EVEN_ODD: u32 = 1;

/// A curve's local bounding rect and two equally sized, contiguous band tables.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CurveRange {
    pub bounds: [f32; 4],
    pub first_band: u32,
    /// Number of bands per axis. Horizontal bands precede vertical bands.
    pub band_count: u32,
    pub flags: u32,
}

impl From<CurveRange> for GlyphOutline {
    fn from(range: CurveRange) -> Self {
        Self { bounds: range.bounds, first_band: range.first_band, band_count: range.band_count, flags: range.flags, _pad: 0 }
    }
}

/// A parsed font face and its normalized instance coordinates.
pub struct OutlineFont<'a> {
    font: FontRef<'a>,
    coords: Vec<NormalizedCoord>,
    normalization: Affine,
    embolden: bool,
}

impl<'a> OutlineFont<'a> {
    pub fn new(instance: &'a SceneFontInstance) -> Option<Self> {
        Self::from_face(&instance.face, &instance.coords, instance.embolden, instance.skew)
    }

    pub(crate) fn from_face(face: &'a FontFace, coords: &[i16], embolden: bool, skew: f32) -> Option<Self> {
        let font = FontRef::from_index(face.data.as_ref(), face.index).ok()?;
        let units_per_em = font.head().ok()?.units_per_em();
        if units_per_em == 0 || !skew.is_finite() {
            return None;
        }
        let size = f64::from(units_per_em).recip();
        let shear = f64::from(skew).to_radians().tan();
        Some(Self {
            font,
            coords: coords.iter().copied().map(NormalizedCoord::from_bits).collect(),
            normalization: Affine::new([size, 0.0, -shear * size, size, 0.0, 0.0]),
            embolden,
        })
    }

    fn outline(&self, glyph_id: u32) -> Option<BezPath> {
        let outlines = self.font.outline_glyphs();
        let glyph = outlines.get(GlyphId::new(glyph_id))?;
        let mut pen = FontOutline::default();
        glyph.draw(DrawSettings::unhinted(Size::unscaled(), LocationRef::new(&self.coords)), &mut pen).ok()?;
        let mut outline = pen.0;
        outline.apply_affine(self.normalization);
        if self.embolden && outline.is_finite() {
            let stroke = kurbo::Stroke::new(1.0 / 24.0).with_join(kurbo::Join::Round);
            let expanded = kurbo::stroke(outline.iter(), &stroke, &kurbo::StrokeOpts::default(), OUTLINE_TOLERANCE_EM);
            // Keep the expanded stroke's interior winding consistent with the font.
            let expanded = if outline.area().is_sign_negative() != expanded.area().is_sign_negative() {
                expanded.reverse_subpaths()
            } else {
                expanded
            };
            for element in expanded {
                outline.push(element);
            }
        }
        Some(outline)
    }
}

/// Reusable outline data awaiting GPU upload.
#[derive(Default, Debug)]
pub struct CurveBuf {
    pub curves: Vec<QuadraticBezier>,
    pub bands: Vec<CurveBand>,
    pub indices: Vec<u32>,
}

/// The font instances and glyph IDs requested by a set of dirty pages.
pub struct GlyphBatchRequest {
    pub fonts: Vec<SceneFontInstance>,
    pub keys: Vec<(u32, u32)>,
}

/// A prepared batch with local curve indices, ready to append to a GPU asset table.
pub struct GlyphBatch {
    pub fonts: Vec<SceneFontInstance>,
    pub curves: CurveBuf,
    pub entries: Vec<(u32, u32, Option<GlyphOutline>)>,
    pub color_glyphs: Vec<(u32, u32, EmbeddedColorGlyph)>,
}

impl GlyphBatchRequest {
    /// Performs offline outline extraction on the caller's utility lane.
    pub fn prepare(mut self) -> GlyphBatch {
        self.keys.sort_unstable();
        self.keys.dedup();
        let mut curves = CurveBuf::default();
        let mut entries = Vec::with_capacity(self.keys.len());
        let mut color_glyphs = Vec::new();
        for group in self.keys.chunk_by(|a, b| a.0 == b.0) {
            let instance = self.fonts.get(group[0].0 as usize);
            let font = instance.and_then(OutlineFont::new);
            let strikes = font.as_ref().and_then(|font| ColorStrikes::new(&font.font));
            for &(font_id, glyph_id) in group {
                if let Some(bitmap) = strikes.as_ref().and_then(|strikes| strikes.read(glyph_id)) {
                    color_glyphs.push((font_id, glyph_id, bitmap));
                    entries.push((font_id, glyph_id, None));
                    continue;
                }
                let outline = font.as_ref().and_then(|font| curves.add_glyph(font, glyph_id)).map(GlyphOutline::from);
                entries.push((font_id, glyph_id, outline));
            }
        }
        GlyphBatch { fonts: self.fonts, curves, entries, color_glyphs }
    }
}

impl CurveBuf {
    /// Appends normalized curves from a prepared job and returns the first band index.
    pub fn append_batch(&mut self, source: CurveBuf) -> Option<u32> {
        let first_curve = u32::try_from(self.curves.len()).ok()?;
        let first_index = u32::try_from(self.indices.len()).ok()?;
        let first_band = u32::try_from(self.bands.len()).ok()?;
        u32::try_from(self.curves.len().checked_add(source.curves.len())?).ok()?;
        u32::try_from(self.indices.len().checked_add(source.indices.len())?).ok()?;
        u32::try_from(self.bands.len().checked_add(source.bands.len())?).ok()?;
        if source.indices.iter().any(|&index| index as usize >= source.curves.len())
            || source.bands.iter().any(|band| u64::from(band.first_index) + u64::from(band.index_count) > source.indices.len() as u64)
        {
            return None;
        }
        self.curves.extend(source.curves);
        self.indices.extend(source.indices.into_iter().map(|index| index + first_curve));
        self.bands.extend(source.bands.into_iter().map(|mut band| {
            band.first_index += first_index;
            band
        }));
        Some(first_band)
    }

    pub fn add_path(&mut self, path: &Path, style: &PathStyle, transform: Transform) -> Option<CurveRange> {
        let mut bez = BezPath::new();
        for cmd in path.commands() {
            let point = |p: octara_core::model::geometry::Point| Point::new(f64::from(p.x), f64::from(p.y));
            match *cmd {
                PathCmd::MoveTo(p) => bez.move_to(point(p)),
                PathCmd::LineTo(p) => bez.line_to(point(p)),
                PathCmd::QuadTo(c, p) => bez.quad_to(point(c), point(p)),
                PathCmd::CurveTo(c0, c1, p) => bez.curve_to(point(c0), point(c1), point(p)),
                PathCmd::Close => bez.close_path(),
            }
        }
        if !bez.is_finite() {
            return None;
        }
        let mut flags = 0;
        match style {
            PathStyle::Fill(FillRule::EvenOdd) => flags |= CURVE_FILL_EVEN_ODD,
            PathStyle::Fill(FillRule::NonZero) => {}
            PathStyle::Stroke(stroke) => {
                if !stroke.width.is_finite() || stroke.width <= 0.0 {
                    return None;
                }
                let cap = match stroke.cap {
                    LineCap::Butt => kurbo::Cap::Butt,
                    LineCap::Round => kurbo::Cap::Round,
                    LineCap::Square => kurbo::Cap::Square,
                };
                let join = match stroke.join {
                    LineJoin::Miter => kurbo::Join::Miter,
                    LineJoin::Round => kurbo::Join::Round,
                    LineJoin::Bevel => kurbo::Join::Bevel,
                };
                let mut style = kurbo::Stroke::new(f64::from(stroke.width))
                    .with_caps(cap)
                    .with_join(join)
                    .with_miter_limit(f64::from(stroke.miter_limit.max(1.0)));
                if !stroke.dash.is_empty() && stroke.dash.iter().all(|d| d.is_finite() && *d > 0.0) && stroke.dash_offset.is_finite() {
                    style = style.with_dashes(f64::from(stroke.dash_offset), stroke.dash.iter().copied().map(f64::from));
                }
                bez = kurbo::stroke(bez, &style, &kurbo::StrokeOpts::default(), CURVE_TOLERANCE);
            }
        }

        let affine = Affine::new([transform.xx, transform.xy, transform.yx, transform.yy, transform.x, transform.y].map(f64::from));
        bez.apply_affine(affine);
        self.append_outline(bez, flags, CURVE_TOLERANCE)
    }

    /// Converts a glyph to em-space quadratics and horizontal and vertical bands.
    pub fn add_glyph_instance(&mut self, instance: &SceneFontInstance, glyph_id: u32) -> Option<CurveRange> {
        self.add_glyph(&OutlineFont::new(instance)?, glyph_id)
    }

    /// Adds a glyph from an already opened face when processing a batch.
    pub fn add_glyph(&mut self, font: &OutlineFont<'_>, glyph_id: u32) -> Option<CurveRange> {
        self.append_outline(font.outline(glyph_id)?, 0, OUTLINE_TOLERANCE_EM)
    }

    fn append_outline(&mut self, outline: BezPath, flags: u32, tolerance: f64) -> Option<CurveRange> {
        if !outline.is_finite() {
            return None;
        }
        let curves = quadratics(close_contours(outline), tolerance);
        self.append_curves(&curves, flags)
    }

    /// Adds a closed contour or collection of contours already in quadratic form.
    pub fn append_curves(&mut self, curves: &[QuadraticBezier], flags: u32) -> Option<CurveRange> {
        if curves.is_empty()
            || !curves.iter().all(|curve| curve.start.into_iter().chain(curve.control).chain(curve.end).all(f32::is_finite))
        {
            return None;
        }
        let mut bounds = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
        for curve in curves {
            for axis in 0..2 {
                let [min, max] = control_bounds(curve, axis);
                bounds[axis] = bounds[axis].min(min);
                bounds[axis + 2] = bounds[axis + 2].max(max);
            }
        }
        if bounds[0] >= bounds[2] || bounds[1] >= bounds[3] {
            return None;
        }

        let count = curves.len().isqrt().clamp(1, 32);
        let first_curve = u32::try_from(self.curves.len()).ok()?;
        let first_band = u32::try_from(self.bands.len()).ok()?;
        u32::try_from(self.curves.len().checked_add(curves.len())?).ok()?;
        u32::try_from(self.bands.len().checked_add(2 * count)?).ok()?;
        u32::try_from(self.indices.len().checked_add(curves.len().checked_mul(2 * count)?)?).ok()?;
        self.curves.extend_from_slice(curves);
        let mut entries: Vec<_> = (0..curves.len()).collect();
        for axis in [1, 0] {
            entries.sort_by(|&a, &b| control_bounds(&curves[b], 1 - axis)[1].total_cmp(&control_bounds(&curves[a], 1 - axis)[1]));
            let start = f64::from(bounds[axis]);
            let extent = f64::from(bounds[axis + 2]) - start;
            let pad = (extent * 1e-5).max(1e-6) as f32;
            for band in 0..count {
                let bound = |i| (start + i as f64 * extent / count as f64) as f32;
                let interval = [bound(band), bound(band + 1)];
                let first_index = self.indices.len() as u32;
                self.indices.extend(
                    entries
                        .iter()
                        .copied()
                        .filter(|&entry| {
                            let [min, max] = control_bounds(&curves[entry], axis);
                            min <= interval[1] + pad && max >= interval[0] - pad
                        })
                        .map(|entry| first_curve + entry as u32),
                );
                self.bands.push(CurveBand {
                    first_index,
                    index_count: self.indices.len() as u32 - first_index,
                    axis: axis as u32,
                    interval,
                    ..CurveBand::default()
                });
            }
        }
        Some(CurveRange { bounds, first_band, band_count: count as u32, flags })
    }
}

fn control_bounds(curve: &QuadraticBezier, axis: usize) -> [f32; 2] {
    let [a, b, c] = [curve.start[axis], curve.control[axis], curve.end[axis]];
    [a.min(b).min(c), a.max(b).max(c)]
}

fn close_contours(outline: BezPath) -> BezPath {
    let mut closed = BezPath::new();
    let mut open = false;
    for &element in outline.elements() {
        match element {
            kurbo::PathEl::MoveTo(_) => {
                if open {
                    closed.close_path();
                }
                open = true;
            }
            kurbo::PathEl::ClosePath => open = false,
            kurbo::PathEl::LineTo(_) | kurbo::PathEl::QuadTo(..) | kurbo::PathEl::CurveTo(..) => open = true,
        }
        closed.push(element);
    }
    if open {
        closed.close_path();
    }
    closed
}

fn quadratics(path: BezPath, tolerance: f64) -> Vec<QuadraticBezier> {
    let mut curves = Vec::new();
    let mut push = |quad: QuadBez| {
        let coordinates = |p: Point| [p.x as f32, p.y as f32];
        curves.push(QuadraticBezier {
            start: coordinates(quad.p0),
            control: coordinates(quad.p1),
            end: coordinates(quad.p2),
            ..QuadraticBezier::default()
        });
    };
    for segment in path.segments() {
        match segment {
            PathSeg::Line(line) => push(QuadBez::new(line.p0, line.p0.midpoint(line.p1), line.p1)),
            PathSeg::Quad(quad) => push(quad),
            PathSeg::Cubic(cubic) => {
                for (_, _, quad) in cubic.to_quads(tolerance) {
                    push(quad);
                }
            }
        }
    }
    curves
}

#[derive(Default)]
struct FontOutline(BezPath);

impl OutlinePen for FontOutline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to((f64::from(x), -f64::from(y)));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to((f64::from(x), -f64::from(y)));
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.0.quad_to((f64::from(cx), -f64::from(cy)), (f64::from(x), -f64::from(y)));
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.0.curve_to((f64::from(cx0), -f64::from(cy0)), (f64::from(cx1), -f64::from(cy1)), (f64::from(x), -f64::from(y)));
    }

    fn close(&mut self) {
        self.0.close_path();
    }
}
