use super::{
    SoftwareError, UnsupportedFeature,
    atlas::{Atlas, Tile},
    color::{Pixel, sample_image},
    curve::Curve,
    geometry::{Point, Rect, contains, rounded_contains},
};
use crate::frame::{
    DrawItem, DrawPayload, FrameView, GRADIENT_LINEAR, GradientStop, NO_PARAM, QUAD_GRADIENT, QUAD_SHADOW,
    assets::{FrameAssets, ImageBindingSource},
};
use octara_core::model::image::{ImageFrame, VideoTransfer};

pub(super) enum Prepared<'a> {
    Paint(Paint<'a>),
    Unsupported(UnsupportedFeature),
}

pub(super) enum Paint<'a> {
    Quad(Quad<'a>),
    Glyph { atlas: &'a Tile, uv: Rect, ink: Pixel },
    Image { image: &'a ImageFrame, uv: Rect, ink: Pixel },
    Curve { curve: Curve<'a>, ink: Pixel },
}

pub(super) fn prepare<'a>(
    draw: DrawItem,
    frame: FrameView<'a>,
    assets: &'a FrameAssets,
    atlas: &'a mut Atlas,
) -> Result<Prepared<'a>, SoftwareError> {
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
                Fill::Gradient { geometry: gradient.geometry.map(f64::from), stops: &frame.streams.gradient_stops[start..end] }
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
        DrawPayload::Glyph(glyph) => {
            Paint::Glyph { atlas: atlas.glyph(glyph, frame, assets)?, uv: uv_rect(glyph.uv_min, glyph.uv_max), ink }
        }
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
            Paint::Image { image: sample.frame(), uv: uv_rect(image.uv_min, image.uv_max), ink }
        }
        DrawPayload::Curve(curve) => Paint::Curve { curve: Curve::resolve(curve, frame, assets)?, ink },
        DrawPayload::Cutout(_) => return Ok(Prepared::Unsupported(UnsupportedFeature::NativeCutout)),
    };
    Ok(Prepared::Paint(paint))
}

impl Paint<'_> {
    pub(super) fn sample(&self, rect: Rect, point: Point) -> Pixel {
        if !contains(rect, point) {
            return Pixel::default();
        }
        let uv = || [(point[0] - rect[0]) / (rect[2] - rect[0]), (point[1] - rect[1]) / (rect[3] - rect[1])];
        match self {
            Self::Quad(quad) => quad.sample(rect, point),
            Self::Glyph { atlas, uv: bounds, ink } => ink.scaled(atlas.coverage(interpolate(*bounds, uv()))),
            Self::Image { image, uv: bounds, ink } => sample_image(image, interpolate(*bounds, uv())).multiply(*ink),
            Self::Curve { curve, ink } => {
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
    Gradient { geometry: Rect, stops: &'a [GradientStop] },
}

impl Fill<'_> {
    fn sample(&self, point: Point) -> Pixel {
        let ([x0, y0, x1, y1], stops) = match self {
            Self::Solid(ink) => return *ink,
            Self::Gradient { geometry, stops } => (*geometry, *stops),
        };
        let [dx, dy] = [x1 - x0, y1 - y0];
        let t = (((point[0] - x0) * dx + (point[1] - y0) * dy) / (dx * dx + dy * dy).max(f64::EPSILON)) as f32;
        let mut previous = stops[0];
        for &next in &stops[1..] {
            if t < next.position {
                let position = ((t - previous.position) / (next.position - previous.position).max(f32::EPSILON)).clamp(0.0, 1.0);
                return Pixel::from_ink(previous.color).mixed(Pixel::from_ink(next.color), position);
            }
            previous = next;
        }
        Pixel::from_ink(previous.color)
    }
}
