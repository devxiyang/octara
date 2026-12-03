use super::{
    SoftwareError,
    curve::Curve,
    geometry::{Point, SAMPLE_WEIGHT, samples},
};
use crate::frame::{
    CurveDraw, CurveSpaceId, FrameView, GlyphDraw,
    assets::{FrameAssets, GlyphAtlasPolicy},
};
use std::collections::HashMap;

const MAX_ATLAS_BYTES: usize = 64 * 1024 * 1024;
const SIDE: u32 = GlyphAtlasPolicy::page_size();

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    page: u32,
    rect: [u32; 4],
}

#[derive(Default)]
pub(super) struct Atlas {
    tiles: HashMap<Key, Tile>,
    bytes: usize,
}

impl Atlas {
    pub(super) fn rasterize_jobs(&mut self, frame: FrameView<'_>, assets: &FrameAssets) -> Result<(), SoftwareError> {
        for job in frame.streams.raster_jobs {
            self.rasterize(Key { page: job.atlas_page, rect: job.rect_px }, Curve::resolve(job.outline, frame, assets)?)?;
        }
        Ok(())
    }

    pub(super) fn glyph<'a>(&'a mut self, glyph: GlyphDraw, frame: FrameView<'_>, assets: &FrameAssets) -> Result<&'a Tile, SoftwareError> {
        let [x0, y0, x1, y1] =
            [glyph.uv_min[0], glyph.uv_min[1], glyph.uv_max[0], glyph.uv_max[1]].map(|uv| f64::from(uv) * f64::from(SIDE));
        if x0 < 0.0 || y0 < 0.0 || x1 > f64::from(SIDE) || y1 > f64::from(SIDE) || x0 >= x1 || y0 >= y1 {
            return Err(SoftwareError::Malformed("glyph UV bounds are outside the atlas page"));
        }
        // Ordinary atlas draws name the cell's inner edges. The surrounding
        // texel is zero, so bilinear samples never depend on neighboring cells.
        let exact = Key {
            page: glyph.atlas_page,
            rect: [
                (x0.round() as u32).saturating_sub(1),
                (y0.round() as u32).saturating_sub(1),
                (x1.round() - x0.round()) as u32 + 2,
                (y1.round() - y0.round()) as u32 + 2,
            ],
        };
        if self.tiles.contains_key(&exact) {
            return Ok(&self.tiles[&exact]);
        }
        let matching = self
            .tiles
            .keys()
            .copied()
            .filter(|key| {
                let [x, y, w, h] = key.rect.map(f64::from);
                key.page == glyph.atlas_page && x0 >= x && y0 >= y && x1 <= x + w && y1 <= y + h
            })
            .min_by_key(|key| key.rect);
        if let Some(key) = matching {
            return Ok(&self.tiles[&key]);
        }
        let space = CurveSpaceId(glyph.outline_ref);
        let chunk = assets.curve(space).ok_or(SoftwareError::MissingAsset("atlas glyph outline"))?;
        let outline = CurveDraw {
            curve_space_id: space,
            first_band: chunk.range.first_band,
            band_count: chunk.range.band_count,
            fill_flags: chunk.range.flags,
            curve_bounds: chunk.range.bounds,
        };
        self.rasterize(exact, Curve::resolve(outline, frame, assets)?)?;
        Ok(&self.tiles[&exact])
    }

    fn rasterize(&mut self, key: Key, curve: Curve<'_>) -> Result<(), SoftwareError> {
        let [x, y, width, height] = key.rect;
        if width <= 2
            || height <= 2
            || u64::from(x) + u64::from(width) > u64::from(SIDE)
            || u64::from(y) + u64::from(height) > u64::from(SIDE)
        {
            return Err(SoftwareError::Malformed("glyph raster cell is outside the atlas page"));
        }
        let bytes = width as usize * height as usize;
        let replaced = self.tiles.get(&key).map_or(0, |tile| tile.coverage.len());
        let used = self.bytes - replaced + bytes;
        if used > MAX_ATLAS_BYTES {
            return Err(SoftwareError::Capacity);
        }
        let mut coverage = Vec::new();
        coverage.try_reserve_exact(bytes).map_err(|_| SoftwareError::Capacity)?;
        coverage.resize(bytes, 0);
        for y in 1..height - 1 {
            for x in 1..width - 1 {
                let covered = samples(x - 1, y - 1, 1.0)
                    .filter(|[x, y]| curve.contains(curve.point_at([x / f64::from(width - 2), y / f64::from(height - 2)])))
                    .count();
                coverage[(y * width + x) as usize] = (covered as f32 * SAMPLE_WEIGHT * 255.0).round() as u8;
            }
        }
        self.tiles.insert(key, Tile { rect: key.rect, coverage });
        self.bytes = used;
        Ok(())
    }
}

pub(super) struct Tile {
    rect: [u32; 4],
    coverage: Vec<u8>,
}

impl Tile {
    pub(super) fn coverage(&self, uv: Point) -> f32 {
        let [x, y, width, height] = self.rect;
        let axis = |uv: f64, origin: u32, size: u32| {
            let pos = (uv * f64::from(SIDE) - f64::from(origin) - 0.5).clamp(0.0, f64::from(size - 1));
            let lo = pos.floor() as u32;
            (lo, (lo + 1).min(size - 1), pos.fract() as f32)
        };
        let (x0, x1, tx) = axis(uv[0], x, width);
        let (y0, y1, ty) = axis(uv[1], y, height);
        let sample = |x: u32, y: u32| f32::from(self.coverage[(y * width + x) as usize]) / 255.0;
        let a = sample(x0, y0) * (1.0 - tx) + sample(x1, y0) * tx;
        let b = sample(x0, y1) * (1.0 - tx) + sample(x1, y1) * tx;
        a * (1.0 - ty) + b * ty
    }
}
