//! Embedded color glyph images. Contour rendering stays on the GPU.

use crate::pages::SceneFontInstance;
use octara_core::model::paint::Image;
use png::{ColorType, Decoder, Transformations};
use skrifa::{
    FontRef, GlyphId, MetadataProvider,
    bitmap::{BitmapData, BitmapGlyph, BitmapStrikes, Origin},
    instance::Size,
    raw::TableProvider,
};
use std::io::Cursor;

const MAX_STRIKE_EDGE: u32 = 2048;

/// A font's embedded color image and its baseline-relative bounds in ems.
pub struct EmbeddedColorGlyph {
    pub image: Image,
    pub bounds: [f32; 4],
}

pub fn read_color_glyph(instance: &SceneFontInstance, glyph: u32) -> Option<EmbeddedColorGlyph> {
    let font = FontRef::from_index(instance.face.data.as_ref(), instance.face.index).ok()?;
    ColorStrikes::new(&font)?.read(glyph)
}

pub(crate) struct ColorStrikes<'a> {
    strikes: BitmapStrikes<'a>,
    units_per_em: f32,
}

impl<'a> ColorStrikes<'a> {
    pub(crate) fn new(font: &FontRef<'a>) -> Option<Self> {
        let strikes = font.bitmap_strikes();
        let units_per_em = f32::from(font.head().ok()?.units_per_em());
        (!strikes.is_empty() && units_per_em > 0.0).then_some(Self { strikes, units_per_em })
    }

    pub(crate) fn read(&self, glyph: u32) -> Option<EmbeddedColorGlyph> {
        let glyph = self.strikes.glyph_for_size(Size::unscaled(), GlyphId::new(glyph))?;
        decode_color(glyph, self.units_per_em)
    }
}

fn decode_color(glyph: BitmapGlyph<'_>, units_per_em: f32) -> Option<EmbeddedColorGlyph> {
    if glyph.ppem_x <= 0.0
        || glyph.ppem_y <= 0.0
        || glyph.width == 0
        || glyph.height == 0
        || glyph.width > MAX_STRIKE_EDGE
        || glyph.height > MAX_STRIKE_EDGE
    {
        return None;
    }
    let width = glyph.width as usize;
    let height = glyph.height as usize;
    let rgba = match glyph.data {
        BitmapData::Png(bytes) => decode_png(bytes, glyph.width, glyph.height)?,
        BitmapData::Bgra(bytes) if bytes.len() == width * height * 4 => bytes
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|&[blue, green, red, coverage]| {
                let alpha = u32::from(coverage);
                if alpha == 0 {
                    return [0; 4];
                }
                let straight = |value| ((u32::from(value) * 255 + alpha / 2) / alpha).min(255) as u8;
                [straight(red), straight(green), straight(blue), coverage]
            })
            .collect(),
        _ => return None,
    };
    let left = glyph.bearing_x / units_per_em + glyph.inner_bearing_x / glyph.ppem_x;
    let mut top = -glyph.bearing_y / units_per_em - glyph.inner_bearing_y / glyph.ppem_y;
    let width_em = glyph.width as f32 / glyph.ppem_x;
    let height_em = glyph.height as f32 / glyph.ppem_y;
    if glyph.placement_origin == Origin::BottomLeft {
        top -= height_em;
    }
    Some(EmbeddedColorGlyph { image: Image::rgba(glyph.width, glyph.height, rgba), bounds: [left, top, left + width_em, top + height_em] })
}

fn decode_png(bytes: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let mut decoder = Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(Transformations::EXPAND | Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    if reader.info().width != width || reader.info().height != height {
        return None;
    }
    let mut decoded = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut decoded).ok()?;
    let pixels = decoded.get(..info.buffer_size())?;
    Some(match info.color_type {
        ColorType::Rgba => {
            decoded.truncate(info.buffer_size());
            decoded
        }
        ColorType::Rgb => pixels.as_chunks::<3>().0.iter().flat_map(|&[red, green, blue]| [red, green, blue, 255]).collect(),
        ColorType::GrayscaleAlpha => pixels.as_chunks::<2>().0.iter().flat_map(|&[gray, alpha]| [gray, gray, gray, alpha]).collect(),
        ColorType::Grayscale => pixels.iter().flat_map(|&gray| [gray, gray, gray, 255]).collect(),
        ColorType::Indexed => return None,
    })
}
