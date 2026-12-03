use super::{SoftwareError, geometry::Point};
use crate::frame::{
    GlyphDraw,
    assets::{FrameAssets, GlyphAtlasPolicy, GlyphMask},
};

const SIDE: u32 = GlyphAtlasPolicy::page_size();

pub(super) fn glyph(draw: GlyphDraw, assets: &FrameAssets) -> Result<Tile<'_>, SoftwareError> {
    let [x0, y0, x1, y1] = [draw.uv_min[0], draw.uv_min[1], draw.uv_max[0], draw.uv_max[1]].map(|uv| uv * SIDE as f32);
    if x0 < 1.0 || y0 < 1.0 || x1 >= SIDE as f32 || y1 >= SIDE as f32 || x0 >= x1 || y0 >= y1 {
        return Err(SoftwareError::Malformed("glyph UV bounds are outside the atlas page"));
    }
    // UVs address the inside of the tile, excluding the zero-coverage border.
    let rect = [x0.round() as u32 - 1, y0.round() as u32 - 1, (x1 - x0).round() as u32 + 2, (y1 - y0).round() as u32 + 2];
    let mask = assets.glyph_mask(draw.atlas_page, rect).ok_or(SoftwareError::MissingAsset("atlas glyph mask"))?;
    if mask.pixels.len() != rect[2] as usize * rect[3] as usize {
        return Err(SoftwareError::Malformed("the atlas glyph mask has an invalid length"));
    }
    Ok(Tile(mask))
}

#[derive(Clone, Copy)]
pub(super) struct Tile<'a>(&'a GlyphMask);

impl Tile<'_> {
    pub(super) fn coverage(&self, uv: Point) -> f32 {
        let [x, y, width, height] = self.0.rect_px;
        let texel =
            |uv: f64, origin: u32, size: u32| (uv * f64::from(SIDE) - f64::from(origin)).floor().clamp(0.0, f64::from(size - 1)) as usize;
        let index = texel(uv[1], y, height) * width as usize + texel(uv[0], x, width);
        f32::from(self.0.pixels[index]) / 255.0
    }
}
