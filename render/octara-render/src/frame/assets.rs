//! Logical frame assets and transactional device atlas residency.

mod atlas;

pub use atlas::{
    AtlasSlot, ExternalConsumerToken, FrameReservation, GlyphAtlasPolicy, GlyphKey, GlyphReservation, GpuCompletionToken, ResolutionTier,
};

use super::{
    abi::{CurveDraw, CurveSpaceId},
    ops::GlyphRasterJob,
};
use crate::curves::{CurveBuf, CurveRange, OutlineFont};
use octara_core::model::{
    image::{ExternalTextureHandle, Sample},
    paint::FontFace,
};
use std::{
    collections::HashMap,
    hash::{Hash, Hasher},
    sync::{Arc, Weak},
};

#[derive(Clone, Debug)]
pub struct FontInstanceKey {
    pub face: FontFace,
    pub coords: Vec<i16>,
    pub embolden: bool,
    pub skew: f32,
}

impl PartialEq for FontInstanceKey {
    fn eq(&self, other: &Self) -> bool {
        self.face == other.face
            && self.coords == other.coords
            && self.embolden == other.embolden
            && self.skew.to_bits() == other.skew.to_bits()
    }
}

impl Eq for FontInstanceKey {}

impl Hash for FontInstanceKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // Font bytes are compared on a collision, including when a producer reuses a face ID.
        self.face.id.hash(state);
        self.face.index.hash(state);
        self.coords.hash(state);
        self.embolden.hash(state);
        self.skew.to_bits().hash(state);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ImageBindingSource {
    Pixels(Sample),
    External(ExternalTextureHandle),
}

#[derive(Debug)]
pub struct CurveChunk {
    pub curves: CurveBuf,
    pub range: CurveRange,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CurveBinding {
    pub space_id: CurveSpaceId,
    pub first_band: u32,
    pub band_count: u32,
    pub bounds: [f32; 4],
    pub flags: u32,
}

impl CurveBinding {
    fn new(space_id: CurveSpaceId, range: CurveRange) -> Self {
        Self { space_id, first_band: range.first_band, band_count: range.band_count, bounds: range.bounds, flags: range.flags }
    }
}

impl From<CurveBinding> for CurveDraw {
    fn from(binding: CurveBinding) -> Self {
        Self {
            curve_space_id: binding.space_id,
            first_band: binding.first_band,
            band_count: binding.band_count,
            fill_flags: binding.flags,
            curve_bounds: binding.bounds,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum GlyphBinding {
    Missing,
    Outline(CurveBinding),
    Atlas { page: u32, uv: [f32; 4], bounds: [f32; 4], outline_ref: u32, raster_job: Option<GlyphRasterJob> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetError {
    Capacity,
    StaleDevice,
    DuplicateCompletion,
}

impl std::fmt::Display for AssetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Capacity => "the frame asset capacity was exceeded",
            Self::StaleDevice => "the frame reservation belongs to a stale device generation",
            Self::DuplicateCompletion => "a completion token has already been registered",
        })
    }
}

impl std::error::Error for AssetError {}

/// Translates paint-time logical references into the bindings for one frame.
pub trait AssetResolver {
    fn resolve_glyph(&mut self, font: &FontInstanceKey, glyph_id: u32, physical_size: f32) -> Result<GlyphBinding, AssetError>;
    fn resolve_image(&mut self, image: &ImageBindingSource) -> Result<Option<u32>, AssetError>;
    fn resolve_curve(&mut self, chunk: Arc<CurveChunk>) -> Result<CurveBinding, AssetError>;
}

/// Associations for interpreting an immutable frame's asset references.
#[derive(Default)]
pub struct FrameAssets {
    curves: HashMap<CurveSpaceId, Arc<CurveChunk>>,
    images: Vec<ImageBindingSource>,
}

impl FrameAssets {
    pub fn curve(&self, id: CurveSpaceId) -> Option<&Arc<CurveChunk>> {
        self.curves.get(&id)
    }

    pub fn image(&self, id: u32) -> Option<&ImageBindingSource> {
        self.images.get(id as usize)
    }
}

/// Assigns device-independent curve spaces without extending the lifetime of their CPU assets.
pub struct CurveStore {
    capacity: usize,
    next_space: u32,
    by_chunk: HashMap<usize, (CurveSpaceId, Weak<CurveChunk>)>,
}

impl CurveStore {
    pub fn new(capacity: usize) -> Self {
        Self { capacity, next_space: 1, by_chunk: HashMap::new() }
    }

    pub fn bind(&mut self, chunk: &Arc<CurveChunk>) -> Result<CurveBinding, AssetError> {
        let key = Arc::as_ptr(chunk) as usize;
        if let Some((id, weak)) = self.by_chunk.get(&key)
            && weak.strong_count() != 0
        {
            return Ok(CurveBinding::new(*id, chunk.range));
        }
        if self.by_chunk.len() >= self.capacity {
            self.reclaim();
            if self.by_chunk.len() >= self.capacity {
                return Err(AssetError::Capacity);
            }
        }
        let id = CurveSpaceId(self.next_space);
        self.next_space = self.next_space.checked_add(1).ok_or(AssetError::Capacity)?;
        self.by_chunk.insert(key, (id, Arc::downgrade(chunk)));
        Ok(CurveBinding::new(id, chunk.range))
    }

    /// Removes entries whose last CPU reader has released the chunk.
    pub fn reclaim(&mut self) {
        self.by_chunk.retain(|_, (_, chunk)| chunk.strong_count() != 0);
    }
}

/// Resolves frames independently of a GPU device using immutable outline and image assets.
pub struct CpuAssetResolver {
    assets: FrameAssets,
    curves: CurveStore,
    glyphs: HashMap<FontInstanceKey, HashMap<u32, Option<CurveBinding>>>,
}

impl Default for CpuAssetResolver {
    fn default() -> Self {
        Self { assets: FrameAssets::default(), curves: CurveStore::new(65_536), glyphs: HashMap::new() }
    }
}

impl CpuAssetResolver {
    pub fn finish(self) -> FrameAssets {
        self.assets
    }
}

impl AssetResolver for CpuAssetResolver {
    fn resolve_glyph(&mut self, font: &FontInstanceKey, glyph_id: u32, _physical_size: f32) -> Result<GlyphBinding, AssetError> {
        if let Some(&binding) = self.glyphs.get(font).and_then(|glyphs| glyphs.get(&glyph_id)) {
            return Ok(binding.map_or(GlyphBinding::Missing, GlyphBinding::Outline));
        }
        let mut curves = CurveBuf::default();
        let binding = OutlineFont::from_face(&font.face, &font.coords, font.embolden, font.skew)
            .and_then(|outline| curves.add_glyph(&outline, glyph_id))
            .map(|range| self.resolve_curve(Arc::new(CurveChunk { curves, range })))
            .transpose()?;
        self.glyphs.entry(font.clone()).or_default().insert(glyph_id, binding);
        Ok(binding.map_or(GlyphBinding::Missing, GlyphBinding::Outline))
    }

    fn resolve_image(&mut self, image: &ImageBindingSource) -> Result<Option<u32>, AssetError> {
        if let Some(index) = self.assets.images.iter().position(|source| source == image) {
            return Ok(Some(index as u32));
        }
        let slot = u32::try_from(self.assets.images.len()).map_err(|_| AssetError::Capacity)?;
        self.assets.images.push(image.clone());
        Ok(Some(slot))
    }

    fn resolve_curve(&mut self, chunk: Arc<CurveChunk>) -> Result<CurveBinding, AssetError> {
        let binding = self.curves.bind(&chunk)?;
        self.assets.curves.entry(binding.space_id).or_insert(chunk);
        Ok(binding)
    }
}
