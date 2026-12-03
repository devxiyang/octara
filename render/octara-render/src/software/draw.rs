use super::{
    SoftwareError, UnsupportedFeature,
    atlas::{Tile, glyph},
    color::{Pixel, sample_image, text_coverage},
    curve::Curve,
    geometry::{Affine, Point, Rect, contains, rounded_contains},
};
use crate::frame::{
    CURVE_TEXT_STEM_DARKEN, DrawItem, DrawPayload, FrameView, GLYPH_STEM_DARKEN, GRADIENT_LINEAR, GradientStop, IMAGE_COLOR_GLYPH,
    NO_PARAM, QUAD_GRADIENT, QUAD_SHADOW,
    assets::{FrameAssets, ImageBindingSource},
};
use octara_core::model::image::{ImageFrame, VideoTransfer};

pub(super) enum Prepared<'a> {
    Paint(Paint<'a>),
    Unsupported(UnsupportedFeature),
}

pub(super) enum Paint<'a> {
    Quad(Quad<'a>),
    Glyph { atlas: Tile<'a>, uv: Rect, ink: Pixel, strength: f32 },
    Image { image: &'a ImageFrame, uv: Rect, ink: Pixel, color_glyph: bool },
    Curve { curve: Curve<'a>, ink: Pixel, strength: Option<f32> },
}

pub(super) fn prepare<'a>(draw: DrawItem, frame: FrameView<'a>, assets: &'a FrameAssets) -> Result<Prepared<'a>, SoftwareError> {
    let payload = draw.decoded_payload().ok_or(SoftwareError::Malformed("draw item has an invalid payload"))?;
    let ink = Pixel::from_ink(draw.color);
    let paint = match payload {
        DrawPayload::Quad(quad) => {
            if quad.flags & QUAD_SHADOW != 0 {
                return Ok(Prepared::Unsupported(UnsupportedFeature::Shadow));
            }
            let fill = if quad.flags & QUAD_GRADIENT != 0 {
                let gradient = frame.streams.gradients[quad.param_offset as usize];
                if gradient.kind != GRADIENT_LINEAR {
                    return Ok(Prepared::Unsupported(UnsupportedFeature::RadialGradient));
                }
                if gradient.stop_count == 0 {
                    return Err(SoftwareError::Malformed("linear gradient has no color stops"));
                }
                let start = gradient.first_stop as usize;
                let end = start + gradient.stop_count as usize;
                Fill::Gradient {
                    geometry: gradient.geometry.map(f64::from),
                    stops: &frame.streams.gradient_stops[start..end],
                    space: gradient.interpolation,
                }
            } else {
                Fill::Solid(ink)
            };
            Paint::Quad(Quad {
                radii: quad.radii.map(f64::from),
                fill,
                border_width: f64::from(quad.border_width.max(0.0)),
                border: Pixel::from_ink(quad.border_color),
            })
        }
        DrawPayload::Glyph(draw) => Paint::Glyph {
            atlas: glyph(draw, assets)?,
            uv: uv_rect(draw.uv_min, draw.uv_max),
            ink,
            strength: if draw.flags & GLYPH_STEM_DARKEN != 0 { ink.text_strength(frame.header.text_contrast, draw.flags) } else { 0.0 },
        },
        DrawPayload::Image(image) => {
            if image.param_offset != NO_PARAM {
                let color = frame.streams.video_colors[image.param_offset as usize];
                let hdr = color.headroom > 1.0 || color.transfer == VideoTransfer::Pq as u32 || color.transfer == VideoTransfer::Hlg as u32;
                return Ok(Prepared::Unsupported(if hdr { UnsupportedFeature::HdrVideo } else { UnsupportedFeature::ExternalVideo }));
            }
            let source = assets.image(image.texture_slot).ok_or(SoftwareError::MissingAsset("image"))?;
            let sample = match source {
                ImageBindingSource::Pixels(sample) => sample,
                ImageBindingSource::External(_) => {
                    let Some(sample) = source.pixel_fallback() else {
                        return Ok(Prepared::Unsupported(UnsupportedFeature::ExternalVideo));
                    };
                    sample
                }
            };
            Paint::Image {
                image: sample.frame(),
                uv: uv_rect(image.uv_min, image.uv_max),
                ink,
                color_glyph: image.sampler_flags & IMAGE_COLOR_GLYPH != 0,
            }
        }
        DrawPayload::Curve(curve) => Paint::Curve {
            curve: Curve::resolve(curve, frame, assets)?,
            ink,
            strength: (curve.fill_flags & CURVE_TEXT_STEM_DARKEN != 0)
                .then(|| ink.text_strength(frame.header.text_contrast, curve.fill_flags)),
        },
        DrawPayload::Cutout(_) => return Ok(Prepared::Unsupported(UnsupportedFeature::NativeCutout)),
    };
    Ok(Prepared::Paint(paint))
}

impl Paint<'_> {
    pub(super) fn uses_center_sample(&self) -> bool {
        matches!(self, Self::Glyph { .. } | Self::Curve { strength: Some(_), .. } | Self::Image { color_glyph: true, .. })
    }

    pub(super) fn center_sample(&self, rect: Rect, transform: Affine, point: Point, scale: f64) -> Pixel {
        let local = transform.to_local(point);
        if !contains(rect, local) {
            return Pixel::default();
        }
        let extent = [rect[2] - rect[0], rect[3] - rect[1]];
        let uv = [(local[0] - rect[0]) / extent[0], (local[1] - rect[1]) / extent[1]];
        let (ink, strength, mask) = match *self {
            Self::Glyph { atlas, uv: bounds, ink, strength } => (ink, strength, atlas.coverage(interpolate(bounds, uv))),
            Self::Curve { curve, ink, strength: Some(strength) } => {
                let [x, y] = transform.local_pixel_extent(scale);
                let [x0, y0, x1, y1] = curve.bounds;
                let pixel = [x * (x1 - x0) / extent[0], y * (y1 - y0) / extent[1]];
                (ink, strength, curve.glyph_coverage(curve.point_at(uv), pixel))
            }
            Self::Image { image, uv: bounds, ink, .. } => return sample_image(image, interpolate(bounds, uv)).multiply(ink),
            _ => unreachable!("only glyphs use center sampling"),
        };
        ink.scaled(text_coverage(mask, strength))
    }

    pub(super) fn sample(&self, rect: Rect, point: Point) -> Pixel {
        if !contains(rect, point) {
            return Pixel::default();
        }
        let uv = || [(point[0] - rect[0]) / (rect[2] - rect[0]), (point[1] - rect[1]) / (rect[3] - rect[1])];
        match self {
            Self::Quad(quad) => quad.sample(rect, point),
            Self::Glyph { .. } => unreachable!("atlas glyphs sample at the pixel center"),
            Self::Image { image, uv: bounds, ink, .. } => sample_image(image, interpolate(*bounds, uv())).multiply(*ink),
            Self::Curve { curve, ink, .. } => {
                if curve.contains(curve.point_at(uv())) {
                    *ink
                } else {
                    Pixel::default()
                }
            }
        }
    }
}

fn uv_rect(lo: [f32; 2], hi: [f32; 2]) -> Rect {
    [lo[0], lo[1], hi[0], hi[1]].map(f64::from)
}

fn interpolate(rect: Rect, uv: Point) -> Point {
    [rect[0] + (rect[2] - rect[0]) * uv[0], rect[1] + (rect[3] - rect[1]) * uv[1]]
}

pub(super) struct Quad<'a> {
    radii: Rect,
    fill: Fill<'a>,
    border_width: f64,
    border: Pixel,
}

impl Quad<'_> {
    fn sample(&self, rect: Rect, point: Point) -> Pixel {
        if !rounded_contains(rect, self.radii, point) {
            return Pixel::default();
        }
        if self.border_width > 0.0 {
            let [x0, y0, x1, y1] = rect;
            let [width, height] = [x1 - x0, y1 - y0];
            let limit = width.min(height) * 0.5;
            let border = self.border_width;
            let inner = [x0 + border, y0 + border, x1 - border, y1 - border];
            if !rounded_contains(inner, self.radii.map(|radius| radius.min(limit) - border), point) {
                return self.border;
            }
        }
        self.fill.sample(point)
    }
}

enum Fill<'a> {
    Solid(Pixel),
    Gradient { geometry: Rect, stops: &'a [GradientStop], space: u32 },
}

impl Fill<'_> {
    fn sample(&self, point: Point) -> Pixel {
        let ([x0, y0, x1, y1], stops, space) = match self {
            Self::Solid(ink) => return *ink,
            Self::Gradient { geometry, stops, space } => (*geometry, *stops, *space),
        };
        let [dx, dy] = [x1 - x0, y1 - y0];
        let t = (((point[0] - x0) * dx + (point[1] - y0) * dy) / (dx * dx + dy * dy).max(f64::EPSILON)) as f32;
        let mut previous = stops[0];
        for &next in &stops[1..] {
            if t < next.position {
                let position = ((t - previous.position) / (next.position - previous.position).max(f32::EPSILON)).clamp(0.0, 1.0);
                return Pixel::from_ink(previous.color).gradient(Pixel::from_ink(next.color), position, space);
            }
            previous = next;
        }
        Pixel::from_ink(previous.color)
    }
}
