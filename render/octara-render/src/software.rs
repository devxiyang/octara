//! Deterministic software capture of a sealed frame.
//!
//! Draws use a fixed four-by-four subpixel grid. Image and glyph coverage
//! samples are bilinear and clamp to the edge. Blending and group compositing
//! use premultiplied linear light, and the picture contains straight sRGB RGBA8.

mod atlas;
mod color;
mod curve;
mod draw;
mod geometry;

use self::{
    color::Pixel,
    draw::Prepared,
    geometry::{Geometry, Rect, Region, SAMPLE_WEIGHT, contains, samples},
};
use crate::{
    frame::{CLIP_ROOT, FrameError, FrameView, PassOp, assets::FrameAssets},
    pixels,
};
use octara_core::model::capture::Picture;
use std::{collections::BTreeSet, fmt};

// The root and active isolated targets share a bounded store of linear RGBA pixels.
const MAX_ACTIVE_PIXELS: usize = 32 * 1024 * 1024;

/// A feature skipped by the scoped software renderer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum UnsupportedFeature {
    BackdropBlur,
    ExternalVideo,
    HdrVideo,
    NativeCutout,
    CustomPass,
    RadialGradient,
    Shadow,
}

impl UnsupportedFeature {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BackdropBlur => "backdrop_blur",
            Self::ExternalVideo => "external_video",
            Self::HdrVideo => "hdr_video",
            Self::NativeCutout => "native_cutout",
            Self::CustomPass => "custom_pass",
            Self::RadialGradient => "radial_gradient",
            Self::Shadow => "shadow",
        }
    }
}

/// A straight-alpha software picture and its verified coverage of the frame's features.
#[derive(Debug)]
pub enum CaptureOutcome {
    Complete(Picture),
    Partial { picture: Picture, unsupported: Vec<UnsupportedFeature> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoftwareError {
    Frame(FrameError),
    Dimensions,
    Capacity,
    MissingAsset(&'static str),
    Malformed(&'static str),
}

impl fmt::Display for SoftwareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Frame(error) => error.fmt(f),
            Self::Dimensions => f.write_str("software capture dimensions are outside the supported coordinate range"),
            Self::Capacity => f.write_str("software capture storage budget exceeded"),
            Self::MissingAsset(kind) => write!(f, "software capture requires a bound {kind}"),
            Self::Malformed(reason) => f.write_str(reason),
        }
    }
}

impl std::error::Error for SoftwareError {}

/// Rasterizes a frame into a transparent target using CPU assets only.
///
/// Known unsupported operations leave their region untouched and appear in
/// the partial outcome. Invalid streams and missing required assets are errors.
pub fn rasterize(frame: FrameView<'_>, assets: &FrameAssets) -> Result<CaptureOutcome, SoftwareError> {
    frame.validate().map_err(SoftwareError::Frame)?;
    let [width, height] = frame.header.viewport_px;
    let (width, height) = pixels::dimensions((width, height), 1.0).map_err(|_| SoftwareError::Dimensions)?;
    let bounds = Region { left: 0, top: 0, right: width, bottom: height };
    let surface = Surface::new(bounds, MAX_ACTIVE_PIXELS)?;
    let mut renderer = Renderer {
        frame,
        assets,
        geometry: Geometry::new(frame.streams, frame.header.scale),
        allocated: surface.pixels.len(),
        layers: vec![Layer { surface, rect: [0.0; 4], clip: CLIP_ROOT, opacity: 1.0 }],
        unsupported: BTreeSet::new(),
    };
    renderer.render()?;
    let picture = renderer.layers.pop().expect("the root target remains active").surface.into_picture()?;
    Ok(if renderer.unsupported.is_empty() {
        CaptureOutcome::Complete(picture)
    } else {
        CaptureOutcome::Partial { picture, unsupported: renderer.unsupported.into_iter().collect() }
    })
}

struct Surface {
    bounds: Region,
    pixels: Vec<Pixel>,
}

impl Surface {
    fn new(bounds: Region, budget: usize) -> Result<Self, SoftwareError> {
        let count = pixels::count(bounds.width(), bounds.height()).ok_or(SoftwareError::Capacity)?;
        if count > budget {
            return Err(SoftwareError::Capacity);
        }
        let mut pixels = Vec::new();
        pixels.try_reserve_exact(count).map_err(|_| SoftwareError::Capacity)?;
        pixels.resize(count, Pixel::default());
        Ok(Self { bounds, pixels })
    }

    fn blend(&mut self, x: u32, y: u32, source: Pixel) {
        let index = self.bounds.pixel(x, y);
        self.pixels[index] = source.sdr().over(self.pixels[index]);
    }

    fn into_picture(self) -> Result<Picture, SoftwareError> {
        let mut rgba = Vec::new();
        let bytes = self.pixels.len().checked_mul(4).ok_or(SoftwareError::Capacity)?;
        rgba.try_reserve_exact(bytes).map_err(|_| SoftwareError::Capacity)?;
        for pixel in self.pixels {
            rgba.extend_from_slice(&pixel.straight_rgba());
        }
        Picture::new(self.bounds.width(), self.bounds.height(), rgba).ok_or(SoftwareError::Dimensions)
    }
}

struct Layer {
    surface: Surface,
    rect: Rect,
    clip: u32,
    opacity: f32,
}

struct Renderer<'a> {
    frame: FrameView<'a>,
    assets: &'a FrameAssets,
    geometry: Geometry<'a>,
    allocated: usize,
    layers: Vec<Layer>,
    unsupported: BTreeSet<UnsupportedFeature>,
}

impl Renderer<'_> {
    fn render(&mut self) -> Result<(), SoftwareError> {
        for op in self.frame.streams.pass_ops {
            match op {
                PassOp::DrawSpan(span) => {
                    for &draw in &self.frame.streams.draws[span.start as usize..span.end as usize] {
                        self.draw(draw)?;
                    }
                }
                PassOp::BeginGroup { rect, opacity, clip_chain_id, target_format, .. } => {
                    if *target_format > 2 {
                        return Err(SoftwareError::Malformed("unknown software isolated group format"));
                    }
                    self.begin_group(rect.map(f64::from), *opacity, *clip_chain_id)?;
                }
                PassOp::EndGroup => self.end_group(),
                PassOp::BackdropBlur { .. } => {
                    self.unsupported.insert(UnsupportedFeature::BackdropBlur);
                }
                PassOp::CustomPass { .. } => {
                    self.unsupported.insert(UnsupportedFeature::CustomPass);
                }
            }
        }
        Ok(())
    }

    fn draw(&mut self, draw: crate::frame::DrawItem) -> Result<(), SoftwareError> {
        let paint = match draw::prepare(draw, self.frame, self.assets)? {
            Prepared::Unsupported(feature) => {
                self.unsupported.insert(feature);
                return Ok(());
            }
            Prepared::Paint(paint) => paint,
        };
        let Some(transform) = self.geometry.transform(draw.transform_id) else { return Ok(()) };
        let opacity = self.frame.streams.transforms[draw.transform_id as usize].opacity;
        let local = draw.bounds.map(f64::from);
        let layer = self.layers.last_mut().expect("a target is active");
        let bounds = layer.surface.bounds.within(transform.project(local), self.geometry.scale);
        for y in bounds.top..bounds.bottom {
            for x in bounds.left..bounds.right {
                let pixel_samples = samples(x, y, self.geometry.scale)
                    .map(|point| (point, self.geometry.clip_coverage(draw.clip_chain_id, layer.clip, point)));
                let source = if paint.uses_center_sample() {
                    let point = [(f64::from(x) + 0.5) / self.geometry.scale, (f64::from(y) + 0.5) / self.geometry.scale];
                    let visible = pixel_samples.map(|(_, coverage)| coverage).sum::<f32>() * SAMPLE_WEIGHT;
                    paint.center_sample(local, transform, point, self.geometry.scale).scaled(visible * opacity)
                } else {
                    pixel_samples
                        .filter(|&(_, coverage)| coverage > 0.0)
                        .fold(Pixel::default(), |source, (point, coverage)| {
                            source.add(paint.sample(local, transform.to_local(point)).scaled(coverage))
                        })
                        .scaled(opacity * SAMPLE_WEIGHT)
                };
                layer.surface.blend(x, y, source);
            }
        }
        Ok(())
    }

    fn begin_group(&mut self, rect: Rect, opacity: f32, clip: u32) -> Result<(), SoftwareError> {
        let bounds = self.layers.last().expect("a parent target is active").surface.bounds.within(rect, self.geometry.scale);
        let surface = Surface::new(bounds, MAX_ACTIVE_PIXELS - self.allocated)?;
        self.allocated += surface.pixels.len();
        self.layers.push(Layer { surface, rect, clip, opacity });
        Ok(())
    }

    fn end_group(&mut self) {
        let group = self.layers.pop().expect("a group target is active");
        self.allocated -= group.surface.pixels.len();
        let parent = self.layers.last_mut().expect("a parent target is active");
        let bounds = group.surface.bounds;
        for y in bounds.top..bounds.bottom {
            for x in bounds.left..bounds.right {
                let visible = samples(x, y, self.geometry.scale)
                    .filter(|&point| contains(group.rect, point))
                    .map(|point| self.geometry.clip_coverage(group.clip, parent.clip, point))
                    .sum::<f32>();
                let source = group.surface.pixels[bounds.pixel(x, y)].scaled(group.opacity * visible * SAMPLE_WEIGHT);
                parent.surface.blend(x, y, source);
            }
        }
    }
}
