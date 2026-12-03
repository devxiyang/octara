//! Offline outline conversion and per-axis curve bands.

use kurbo::{Affine, BezPath, PathSeg, Point, QuadBez, Shape};
use octara_core::model::paint::{FillRule, FontFace, LineCap, LineJoin, Path, PathCmd, PathStyle, Transform};
use skrifa::{
    FontRef, GlyphId, MetadataProvider,
    instance::{LocationRef, NormalizedCoord, Size},
    outline::{DrawSettings, Engine, GlyphStyles, HintingInstance, HintingOptions, OutlinePen, SmoothMode, Target},
    raw::TableProvider,
};
use std::{
    cell::OnceCell,
    sync::{Arc, OnceLock},
};

use crate::frame::{CurveBand, QuadraticBezier};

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

/// Grid-fitting strength for grayscale glyph coverage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GlyphHintMode {
    #[default]
    None,
    SmoothLight,
    SmoothNormal,
}

/// Physical size and quarter-pixel horizontal phase for an atlas cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HintSpec {
    pub ppem_px: u16,
    pub subpixel_x: u8,
    pub mode: GlyphHintMode,
}

/// The visible interior of a pixel-aligned atlas cell, relative to its baseline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlyphPixels {
    pub origin: [i32; 2],
    pub size: [u32; 2],
    pub subpixel_x: u8,
}

/// A parsed font face and its normalized instance coordinates.
pub struct OutlineFont<'a> {
    font: FontRef<'a>,
    coords: Vec<NormalizedCoord>,
    units_per_em: u16,
    shear: f64,
    embolden: bool,
    styles: OnceCell<GlyphStyles>,
    shared_styles: Option<SharedGlyphStyles>,
}

pub(crate) type SharedGlyphStyles = Arc<OnceLock<GlyphStyles>>;

impl<'a> OutlineFont<'a> {
    pub fn from_face(face: &'a FontFace, coords: &[i16], embolden: bool, skew: f32) -> Option<Self> {
        let font = FontRef::from_index(face.data.as_ref(), face.index).ok()?;
        let units_per_em = font.head().ok()?.units_per_em();
        if units_per_em == 0 || !skew.is_finite() {
            return None;
        }
        let shear = f64::from(skew).to_radians().tan();
        Some(Self {
            font,
            coords: coords.iter().copied().map(NormalizedCoord::from_bits).collect(),
            units_per_em,
            shear,
            embolden,
            styles: OnceCell::new(),
            shared_styles: None,
        })
    }

    pub(crate) fn use_styles(&mut self, styles: SharedGlyphStyles) {
        self.shared_styles = Some(styles);
    }

    pub(crate) fn hinter(&self, ppem: u16, mode: GlyphHintMode) -> Option<HintingInstance> {
        let mode = match mode {
            GlyphHintMode::None => return None,
            GlyphHintMode::SmoothLight => SmoothMode::Light,
            GlyphHintMode::SmoothNormal => SmoothMode::Normal,
        };
        let target = Target::Smooth { mode, symmetric_rendering: false, preserve_linear_metrics: true };
        let outlines = self.font.outline_glyphs();
        let engine = if outlines.prefer_interpreter() {
            Engine::Interpreter
        } else {
            let build = || GlyphStyles::new(&outlines);
            let styles = if let Some(shared) = &self.shared_styles { shared.get_or_init(build) } else { self.styles.get_or_init(build) };
            Engine::Auto(Some(styles.clone()))
        };
        HintingInstance::new(&outlines, Size::new(f32::from(ppem)), LocationRef::new(&self.coords), HintingOptions { engine, target }).ok()
    }

    fn outline(&self, glyph_id: u32, hinter: Option<&HintingInstance>, phase: f64) -> Option<BezPath> {
        let outlines = self.font.outline_glyphs();
        let glyph = outlines.get(GlyphId::new(glyph_id))?;
        let mut pen = FontOutline::default();
        let settings = match hinter {
            Some(instance) => DrawSettings::hinted(instance, false),
            None => DrawSettings::unhinted(Size::unscaled(), LocationRef::new(&self.coords)),
        };
        let units = hinter.and_then(|instance| instance.size().ppem()).map_or(f64::from(self.units_per_em), f64::from);
        glyph.draw(settings, &mut pen).ok()?;
        let mut outline = pen.0;
        let normalize = units.recip();
        outline.apply_affine(Affine::new([normalize, 0.0, -self.shear * normalize, normalize, phase, 0.0]));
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

    pub(crate) fn mask(&self, glyph: u32, spec: HintSpec, hinter: Option<&HintingInstance>) -> Option<(Vec<u8>, GlyphPixels, [f32; 4])> {
        let ppem = f64::from(spec.ppem_px);
        let phase = f64::from(spec.subpixel_x) / (4.0 * ppem);
        let path = close_contours(self.outline(glyph, hinter, phase)?);
        if !path.is_finite() || path.elements().len() > 16_384 {
            return None;
        }
        let path = Affine::scale(ppem) * path;
        let bounds = path.bounding_box().expand();
        if !(1.0..=62.0).contains(&bounds.width())
            || !(1.0..=62.0).contains(&bounds.height())
            || bounds.x0.abs().max(bounds.y0.abs()) > 4096.0
        {
            return None;
        }
        let pixel = GlyphPixels {
            origin: [bounds.x0 as i32, bounds.y0 as i32],
            size: [bounds.width() as u32, bounds.height() as u32],
            subpixel_x: spec.subpixel_x,
        };
        let mask = crate::raster::glyph_mask(&(Affine::translate((-bounds.x0, -bounds.y0)) * path), pixel.size);
        Some((mask, pixel, [bounds.x0, bounds.y0, bounds.x1, bounds.y1].map(|v| (v / ppem) as f32)))
    }
}

pub(crate) fn font_unit_outline(font: &FontRef<'_>, location: LocationRef<'_>, glyph: GlyphId) -> Option<BezPath> {
    let outlines = font.outline_glyphs();
    let mut pen = FontOutline::default();
    outlines.get(glyph)?.draw(DrawSettings::unhinted(Size::unscaled(), location), &mut pen).ok()?;
    Some(Affine::scale_non_uniform(1.0, -1.0) * close_contours(pen.0))
}

/// Reusable outline data awaiting GPU upload.
#[derive(Default, Debug)]
pub struct CurveBuf {
    pub curves: Vec<QuadraticBezier>,
    pub bands: Vec<CurveBand>,
    pub indices: Vec<u32>,
}

impl CurveBuf {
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

    /// Adds a glyph from an already opened face when processing a batch.
    pub fn add_glyph(&mut self, font: &OutlineFont<'_>, glyph_id: u32) -> Option<CurveRange> {
        self.append_outline(font.outline(glyph_id, None, 0.0)?, 0, OUTLINE_TOLERANCE_EM)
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
        self.append_banded(curves, flags, outline_bounds(curves)?)
    }

    fn append_banded(&mut self, curves: &[QuadraticBezier], flags: u32, bounds: [f32; 4]) -> Option<CurveRange> {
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

fn outline_bounds(curves: &[QuadraticBezier]) -> Option<[f32; 4]> {
    if curves.is_empty() || !curves.iter().all(|curve| curve.start.into_iter().chain(curve.control).chain(curve.end).all(f32::is_finite)) {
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
    (bounds[0] < bounds[2] && bounds[1] < bounds[3]).then_some(bounds)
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
