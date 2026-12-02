//! Cached device-pixel masks and scale-independent GPU glyph outlines.

mod outline;

use crate::RenderOptFlags;
use half::f16;
use octara_model::paint::{FontFace, Glyph, GlyphRun};
use rustc_hash::FxHashMap;
use std::sync::Arc;
use swash::FontRef;
use swash::scale::image::{Content, Image};
use swash::scale::{Render, ScaleContext, Source, StrikeWith};
use swash::zeno::{Angle, Format, Transform, Vector};

/// Horizontal bitmap positions are quantized to this many steps per pixel.
pub const SUBPIXEL_STEPS: f32 = 4.0;
pub(crate) const BITMAP_SCALE_LIMIT: f32 = 3.0;

/// Glyph sample bytes and placement relative to the pen.
#[derive(Clone, Debug)]
pub struct GlyphImage {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    /// Color glyphs carry straight sRGB RGBA.
    pub color: bool,
    pub data: Arc<[u8]>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct GlyphKey {
    font: u64,
    index: u32,
    glyph: u32,
    size_bits: u32,
    subpixel: u8,
    embolden: bool,
    vector: bool,
    skew_bits: u32,
    coords: Vec<i16>,
}

impl GlyphKey {
    pub(crate) fn new(run: &GlyphRun, glyph: u32, size: f32, subpixel: u8) -> Self {
        Self {
            font: run.font.id.0,
            index: run.font.index,
            glyph,
            size_bits: size.to_bits(),
            subpixel,
            embolden: run.embolden,
            vector: false,
            skew_bits: run.skew.to_bits(),
            coords: run.coords.clone(),
        }
    }

    fn vector(run: &GlyphRun, glyph: u32) -> Self {
        Self { vector: true, ..Self::new(run, glyph, 0.0, 0) }
    }

    fn skew_transform(&self) -> Option<Transform> {
        let skew = f32::from_bits(self.skew_bits);
        (skew.is_finite() && skew != 0.0).then(|| Transform::skew(Angle::from_degrees(skew), Angle::from_degrees(0.0)))
    }
}

struct VectorGlyph {
    image: GlyphImage,
    outline_size: Option<[u16; 2]>,
}

pub(crate) struct GlyphPlacement<'a> {
    pub key: GlyphKey,
    pub image: &'a GlyphImage,
    pub rect: [f32; 4],
    pub vector_scale: f32,
    pub outline_size: Option<[u16; 2]>,
}

/// Retains glyph masks and GPU outline records for the frame planner.
#[derive(Default)]
pub struct GlyphCache {
    context: ScaleContext,
    cache: FxHashMap<GlyphKey, Option<GlyphImage>>,
    vectors: FxHashMap<GlyphKey, Option<VectorGlyph>>,
    optimizations: RenderOptFlags,
}

impl GlyphCache {
    /// Sets the policy for choosing an outline or a device-pixel glyph mask.
    pub fn with_optimizations(optimizations: RenderOptFlags) -> Self {
        Self { optimizations, ..Self::default() }
    }

    pub(crate) fn use_outline(&self) -> bool {
        self.optimizations.contains(RenderOptFlags::ANALYTIC_ZOOM_TEXT)
    }

    #[cfg(all(test, feature = "wgpu", not(target_arch = "wasm32")))]
    pub(crate) fn insert_test_glyph(&mut self, key: GlyphKey, image: GlyphImage) {
        self.cache.insert(key, Some(image));
    }

    /// The image of `glyph` at `size` device pixels with a horizontal offset of `subpixel` /
    /// `SUBPIXEL_STEPS` of a pixel. `None` for blank glyphs (spaces).
    pub fn get(&mut self, font: &FontFace, glyph: u32, size: f32, subpixel: u8, embolden: bool, coords: &[i16]) -> Option<&GlyphImage> {
        let key = GlyphKey {
            font: font.id.0,
            index: font.index,
            glyph,
            size_bits: size.to_bits(),
            subpixel,
            embolden,
            vector: false,
            skew_bits: 0,
            coords: coords.to_vec(),
        };
        self.rasterize(font, key)
    }

    pub(crate) fn rasterize(&mut self, font: &FontFace, key: GlyphKey) -> Option<&GlyphImage> {
        let context = &mut self.context;
        self.cache
            .entry(key)
            .or_insert_with_key(|key| {
                let font_ref = FontRef::from_index(&font.data, font.index as usize)?;
                let size = f32::from_bits(key.size_bits);
                let mut scaler = context.builder(font_ref).size(size).hint(false).normalized_coords(&key.coords).build();
                let mut render = Render::new(&[Source::ColorOutline(0), Source::ColorBitmap(StrikeWith::BestFit), Source::Outline]);
                render.format(Format::Alpha).offset(Vector::new(key.subpixel as f32 / SUBPIXEL_STEPS, 0.0)).transform(key.skew_transform());
                if key.embolden {
                    render.embolden(size / 24.0);
                }
                bitmap(render.render(&mut scaler, key.glyph as u16)?)
            })
            .as_ref()
    }

    /// Pre-rasterizes printable ASCII glyphs (`'!'..='~'`) at phase 0 so cold code/text
    /// blocks do not trigger burst rasterization spikes during interactive scrolling.
    pub fn prewarm_ascii(&mut self, font: &FontFace, size: f32, embolden: bool, coords: &[i16]) -> usize {
        let Some(face) = FontRef::from_index(&font.data, font.index as usize) else {
            return 0;
        };
        let charmap = face.charmap();
        let mut warmed = 0;
        for ch in '!'..='~' {
            let glyph = u32::from(charmap.map(ch));
            if glyph != 0 && self.get(font, glyph, size, 0, embolden, coords).is_some() {
                warmed += 1;
            }
        }
        warmed
    }

    /// Use exact pen positions for vector glyphs and retain the existing quarter-pixel
    /// horizontal phases and snapped baselines for body text.
    pub(crate) fn place(&mut self, run: &GlyphRun, glyph: Glyph, scale: f32, use_outline: bool) -> Option<GlyphPlacement<'_>> {
        let size = run.size * scale;
        let x = glyph.x * scale;
        let y = glyph.y * scale;
        if use_outline {
            let factor = f16::from_f32(size / outline::EM).to_f32();
            if factor.is_finite() && factor > 0.0 {
                let key = GlyphKey::vector(run, glyph.id);
                let context = &mut self.context;
                let VectorGlyph { image, outline_size } =
                    self.vectors.entry(key.clone()).or_insert_with_key(|key| vector(context, &run.font, key)).as_ref()?;
                let [w, h] = outline_size.map_or([image.width as f32, image.height as f32], |size| size.map(f32::from));
                let rect = [x + image.left as f32 * factor, y - image.top as f32 * factor, w * factor, h * factor];
                return Some(GlyphPlacement { key, image, rect, vector_scale: factor, outline_size: *outline_size });
            }
        }
        // At >=2x Retina density, 2 device-pixel phases already give quarter-logical-pixel
        // precision while halving glyph atlas upload churn during fast scrolling.
        let raw_phase = (((x - x.floor()) * SUBPIXEL_STEPS).floor() as u8).min(SUBPIXEL_STEPS as u8 - 1);
        let phase = if scale >= 2.0 { raw_phase & !1 } else { raw_phase };
        let key = GlyphKey::new(run, glyph.id, size, phase);
        let image = self.rasterize(&run.font, key.clone())?;
        let rect = [x.floor() + image.left as f32, y.round() - image.top as f32, image.width as f32, image.height as f32];
        Some(GlyphPlacement { key, image, rect, vector_scale: 0.0, outline_size: None })
    }
}

fn vector(context: &mut ScaleContext, font: &FontFace, key: &GlyphKey) -> Option<VectorGlyph> {
    let face = FontRef::from_index(&font.data, font.index as usize)?;
    let mut scaler = context.builder(face).size(outline::EM).hint(false).normalized_coords(&key.coords).build();
    let glyph = key.glyph as u16;
    let transform = key.skew_transform();
    if scaler.has_color_outlines() || scaler.has_color_bitmaps() {
        // Keep the original colors for font glyphs with embedded color layers or strikes.
        let mut render = Render::new(&[Source::ColorOutline(0), Source::ColorBitmap(StrikeWith::BestFit)]);
        if let Some(image) = render.format(Format::Alpha).transform(transform).render(&mut scaler, glyph).and_then(bitmap) {
            return Some(VectorGlyph { image, outline_size: None });
        }
    }
    let mut outline = scaler.scale_outline(glyph)?;
    if key.embolden {
        let strength = outline::EM / 24.0;
        outline.embolden(strength, strength);
    }
    if let Some(transform) = transform {
        outline.transform(&transform);
    }
    outline::pack(&outline).or_else(|| {
        let mut render = Render::new(&[Source::Outline]);
        render.format(Format::Alpha).transform(transform);
        if key.embolden {
            render.embolden(outline::EM / 24.0);
        }
        bitmap(render.render(&mut scaler, glyph)?).map(|image| VectorGlyph { image, outline_size: None })
    })
}

fn bitmap(mut image: Image) -> Option<GlyphImage> {
    if image.placement.width == 0 || image.placement.height == 0 {
        return None;
    }
    if matches!(image.source, Source::ColorOutline(_)) {
        // Convert the scaler's associated sRGB into straight color for the sRGB atlas.
        for pixel in image.data.as_chunks_mut::<4>().0 {
            let alpha = u32::from(pixel[3]);
            for channel in &mut pixel[..3] {
                let associated = u32::from(*channel) * 255 + alpha / 2;
                *channel = associated.checked_div(alpha).unwrap_or(0).min(255) as u8;
            }
        }
    }
    Some(GlyphImage {
        left: image.placement.left,
        top: image.placement.top,
        width: image.placement.width,
        height: image.placement.height,
        color: image.content == Content::Color,
        data: image.data.into(),
    })
}
