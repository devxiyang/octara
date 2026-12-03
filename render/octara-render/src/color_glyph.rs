//! Bounded COLR painting into a device-independent RGBA image.

mod budget;
mod paint;

use crate::{bitmap::EmbeddedColorGlyph, curves::font_unit_outline, raster};
use kurbo::{Affine, BezPath, Point, Rect, Shape};
use octara_core::model::paint::Image;
use paint::{Paint, Pixel, composite};
use skrifa::{
    FontRef, GlyphId, MetadataProvider,
    color::{Brush, Color, ColorGlyphFormat, ColorPainter, ColorPalettes, CompositeMode, Transform},
    instance::LocationRef,
    raw::{TableProvider, types::BoundingBox},
};
use std::sync::Arc;

const MAX_EDGE: f64 = 128.0;
const MAX_DEPTH: usize = 64;
const MAX_OPS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct ColorRequest {
    pub tier: u8,
    pub foreground: Option<[u8; 4]>,
}

impl ColorRequest {
    pub fn new(ppem: f32, foreground: [u8; 4]) -> Self {
        let tier = if ppem <= 32.0 {
            32
        } else if ppem <= 64.0 {
            64
        } else {
            128
        };
        // The draw applies text opacity once to the finished color glyph.
        let [r, g, b, _] = foreground;
        Self { tier, foreground: Some([r, g, b, 255]) }
    }
}

pub(crate) fn available(font: &FontRef<'_>, glyph: Option<u32>) -> bool {
    match glyph {
        Some(glyph) => font.color_glyphs().get(GlyphId::new(glyph)).is_some(),
        None => font.colr().is_ok(),
    }
}

pub(crate) fn render(
    font: &FontRef<'_>,
    glyph: u32,
    location: LocationRef<'_>,
    request: ColorRequest,
) -> Option<(EmbeddedColorGlyph, bool)> {
    let glyph = GlyphId::new(glyph);
    let table = font.colr().ok()?;
    let collection = font.color_glyphs();
    [ColorGlyphFormat::ColrV1, ColorGlyphFormat::ColrV0].into_iter().find_map(|format| {
        budget::check(&table, glyph, format)?;
        let color = collection.get_with_format(glyph, format)?;
        render_format(font, color, location, request)
    })
}

fn render_format(
    font: &FontRef<'_>,
    color: skrifa::color::ColorGlyph<'_>,
    location: LocationRef<'_>,
    request: ColorRequest,
) -> Option<(EmbeddedColorGlyph, bool)> {
    let units = f64::from(font.head().ok()?.units_per_em());
    if units == 0.0 {
        return None;
    }
    let palettes = ColorPalettes::new(font);
    let palette = palettes.get(0);
    let mut painter = Recorder {
        font,
        location,
        palette: palette.as_ref().map_or(&[], |palette| palette.colors()),
        foreground: request.foreground.unwrap_or([0, 0, 0, 255]),
        uses_foreground: false,
        transforms: vec![Affine::IDENTITY],
        clips: Vec::new(),
        layers: 0,
        ops: Vec::new(),
        bounds: Rect::ZERO,
        invalid: false,
    };
    color.paint(location, &mut painter).ok()?;
    let uses_foreground = painter.uses_foreground;
    let image = painter.finish(f64::from(request.tier) / units, units)?;
    Some((image, uses_foreground))
}

enum Op {
    Clip(BezPath),
    Unclip,
    Fill(Paint, Affine),
    Layer,
    Composite(CompositeMode),
}

struct Recorder<'a> {
    font: &'a FontRef<'a>,
    location: LocationRef<'a>,
    palette: &'a [Color],
    foreground: [u8; 4],
    uses_foreground: bool,
    transforms: Vec<Affine>,
    clips: Vec<Rect>,
    layers: usize,
    ops: Vec<Op>,
    bounds: Rect,
    invalid: bool,
}

impl Recorder<'_> {
    fn add(&mut self, op: Op) {
        if self.ops.len() >= MAX_OPS {
            self.invalid = true;
        }
        if !self.invalid {
            self.ops.push(op);
        }
    }

    fn transform(&self) -> Affine {
        self.transforms.last().copied().unwrap_or(Affine::IDENTITY)
    }

    fn clip_path(&mut self, path: BezPath) {
        let path = self.transform() * path;
        if self.clips.len() >= MAX_DEPTH || path.elements().len() > 16_384 || !path.is_finite() {
            self.invalid = true;
            return;
        }
        let bounds = path.bounding_box();
        self.clips.push(self.clips.last().map_or(bounds, |clip| bounds.intersect(*clip)));
        self.add(Op::Clip(path));
    }

    fn finish(self, scale: f64, units: f64) -> Option<EmbeddedColorGlyph> {
        if self.invalid || self.transforms.len() != 1 || self.layers != 0 || !self.clips.is_empty() {
            return None;
        }
        let bounds = self.bounds;
        let edge = bounds.width().max(bounds.height());
        if !bounds.is_finite() || edge <= 0.0 {
            return None;
        }
        let scale = scale.min((MAX_EDGE - 2.0) / edge);
        let space = Rect::new(bounds.x0 * scale, -bounds.y1 * scale, bounds.x1 * scale, -bounds.y0 * scale).expand();
        if !(1.0..=MAX_EDGE).contains(&space.width()) || !(1.0..=MAX_EDGE).contains(&space.height()) {
            return None;
        }
        let width = space.width() as u32;
        let height = space.height() as u32;
        let to_pixels = Affine::translate((-space.x0, -space.y0)) * Affine::scale_non_uniform(scale, -scale);
        let rgba = paint_pixels(self.ops, to_pixels, width, height)?;
        let unit_scale = scale * units;
        let bounds = [space.x0, space.y0, space.x1, space.y1].map(|v| (v / unit_scale) as f32);
        Some(EmbeddedColorGlyph { image: Image::rgba(width, height, rgba), bounds })
    }
}

impl ColorPainter for Recorder<'_> {
    fn push_transform(&mut self, transform: Transform) {
        let matrix = Affine::new([transform.xx, transform.yx, transform.xy, transform.yy, transform.dx, transform.dy].map(f64::from));
        let next = self.transform() * matrix;
        if self.transforms.len() >= MAX_DEPTH || !next.is_finite() {
            self.invalid = true;
            return;
        }
        self.transforms.push(next);
    }

    fn pop_transform(&mut self) {
        self.transforms.pop();
    }

    fn push_clip_glyph(&mut self, glyph: GlyphId) {
        if self.invalid {
            return;
        }
        if let Some(path) = font_unit_outline(self.font, self.location, glyph) {
            self.clip_path(path);
        } else {
            self.invalid = true;
        }
    }

    fn push_clip_box(&mut self, clip: BoundingBox<f32>) {
        let rect = Rect::new(f64::from(clip.x_min), f64::from(clip.y_min), f64::from(clip.x_max), f64::from(clip.y_max));
        self.clip_path(rect.to_path(0.0));
    }

    fn pop_clip(&mut self) {
        self.clips.pop();
        self.add(Op::Unclip);
    }

    fn fill(&mut self, brush: Brush<'_>) {
        let Some(&clip) = self.clips.last() else {
            self.invalid = true;
            return;
        };
        if self.invalid || clip.is_zero_area() {
            return;
        }
        let inverse = self.transform().inverse();
        let Some(paint) = Paint::new(brush, self.palette, self.foreground, &mut self.uses_foreground) else {
            self.invalid = true;
            return;
        };
        if !inverse.is_finite() {
            self.invalid = true;
            return;
        }
        self.bounds = if self.bounds.is_zero_area() { clip } else { self.bounds.union(clip) };
        self.add(Op::Fill(paint, inverse));
    }

    fn push_layer(&mut self, _: CompositeMode) {
        self.layers += 1;
        self.invalid |= self.layers > MAX_DEPTH;
        self.add(Op::Layer);
    }

    fn pop_layer_with_mode(&mut self, mode: CompositeMode) {
        self.layers = self.layers.saturating_sub(1);
        self.invalid |= mode == CompositeMode::Unknown;
        self.add(Op::Composite(mode));
    }
}

fn paint_pixels(ops: Vec<Op>, to_pixels: Affine, width: u32, height: u32) -> Option<Vec<u8>> {
    let count = width as usize * height as usize;
    let stride = width as usize + 2;
    let mut layers = vec![vec![[0.0; 4]; count]];
    let mut clips: Vec<Arc<[u8]>> = Vec::new();
    let mut work = 0usize;
    for op in ops {
        work = work.checked_add(count)?;
        if work > 32 * 1024 * 1024 {
            return None;
        }
        match op {
            Op::Clip(path) => {
                let path = to_pixels * path;
                let bounds = path.bounding_box();
                if !bounds.is_finite() || bounds.width().max(bounds.height()) > MAX_EDGE * 32.0 {
                    return None;
                }
                let padded = raster::glyph_mask(&path, [width, height]);
                let mut mask: Vec<u8> =
                    padded.chunks_exact(stride).skip(1).take(height as usize).flat_map(|row| row[1..stride - 1].iter().copied()).collect();
                if let Some(parent) = clips.last() {
                    for (a, &b) in mask.iter_mut().zip(parent.iter()) {
                        *a = ((u16::from(*a) * u16::from(b) + 127) / 255) as u8;
                    }
                }
                clips.push(mask.into());
            }
            Op::Unclip => {
                clips.pop()?;
            }
            Op::Fill(paint, inverse) => {
                let clip = clips.last()?;
                let transform = inverse * to_pixels.inverse();
                let target = layers.last_mut()?;
                for (i, &coverage) in clip.iter().enumerate() {
                    if coverage != 0 {
                        let x = (i % width as usize) as f64 + 0.5;
                        let y = (i / width as usize) as f64 + 0.5;
                        let src = paint.at(transform * Point::new(x, y)).map(|v| v * (f32::from(coverage) / 255.0));
                        target[i] = composite(target[i], src, CompositeMode::SrcOver);
                    }
                }
            }
            Op::Layer => layers.push(vec![[0.0; 4]; count]),
            Op::Composite(mode) => {
                let source = layers.pop()?;
                let target = layers.last_mut()?;
                for (i, (dst, src)) in target.iter_mut().zip(source).enumerate() {
                    if clips.last().is_none_or(|mask| mask[i] != 0) {
                        *dst = composite(*dst, src, mode);
                    }
                }
            }
        }
    }
    let target: Vec<Pixel> = layers.pop()?;
    let byte = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    Some(
        target
            .into_iter()
            .flat_map(|[r, g, b, a]| {
                let a8 = byte(a);
                if a8 == 0 {
                    return [0; 4];
                }
                let straight = |value: f32| byte(crate::pixels::linear_to_srgb((value / a).clamp(0.0, 1.0)));
                [straight(r), straight(g), straight(b), a8]
            })
            .collect(),
    )
}
