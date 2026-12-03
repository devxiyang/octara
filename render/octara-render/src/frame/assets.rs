//! Logical frame assets and transactional device atlas residency.

mod atlas;
mod device;
mod outlines;
mod textures;

pub use atlas::{
    AtlasSlot, ExternalConsumerToken, FrameReservation, GlyphAtlasPolicy, GlyphKey, GlyphReservation, GpuCompletionToken, ResolutionTier,
};
pub use device::{DeviceAssetResolver, DeviceAssets, PreparedFrameAssets};
pub use outlines::{OutlineBatch, OutlineRequest};
pub use textures::TextureStore;

use super::{
    abi::{CurveDraw, CurveSpaceId},
    ops::{CustomPassBinding, GlyphRasterJob},
    writer::{FrameError, FrameWriter, NullFrameWriter},
};
use crate::curves::{CurveBuf, CurveRange};
use octara_core::model::{
    image::{ExternalTextureHandle, Sample},
    paint::FontFace,
};
use std::{
    collections::{BTreeSet, HashMap},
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

impl ImageBindingSource {
    /// Reads the straight RGBA snapshot supplied by an external producer without a native import.
    pub fn pixel_fallback(&self) -> Option<&Sample> {
        let Self::External(handle) = self else { return None };
        let sample = handle.downcast_ref::<Sample>()?;
        let frame = sample.frame();
        (handle.size() == (frame.width, frame.height)).then_some(sample)
    }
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GlyphBinding {
    Missing,
    Outline(CurveBinding),
    Atlas {
        page: u32,
        uv: [f32; 4],
        bounds: [f32; 4],
        outline_ref: u32,
        raster_job: Option<GlyphRasterJob>,
    },
    /// An embedded straight RGBA bitmap with baseline-relative bounds in ems.
    Image {
        texture_slot: u32,
        bounds: [f32; 4],
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetError {
    Capacity,
    StaleDevice,
    DuplicateCompletion,
    InvalidCurve(FrameError),
}

impl std::fmt::Display for AssetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Capacity => "the frame asset capacity was exceeded",
            Self::StaleDevice => "the frame reservation belongs to a stale device generation",
            Self::DuplicateCompletion => "a completion token has already been registered",
            Self::InvalidCurve(error) => return std::fmt::Display::fmt(error, f),
        })
    }
}

impl std::error::Error for AssetError {}

/// Translates paint-time logical references into the bindings for one frame.
pub trait AssetResolver {
    fn resolve_glyph(&mut self, font: &FontInstanceKey, glyph_id: u32, physical_size: f32) -> Result<GlyphBinding, AssetError>;
    fn resolve_image(&mut self, image: &ImageBindingSource) -> Result<Option<u32>, AssetError>;
    fn resolve_curve(&mut self, chunk: Arc<CurveChunk>) -> Result<CurveBinding, AssetError>;

    fn resolve_custom_pass(&mut self, _binding: CustomPassBinding) -> Result<Option<u32>, AssetError> {
        Ok(None)
    }
}

/// Associations for interpreting an immutable frame's asset references.
#[derive(Clone, Default)]
pub struct FrameAssets(Arc<FrameAssetBindings>);

#[derive(Default)]
struct FrameAssetBindings {
    curves: HashMap<CurveSpaceId, Arc<CurveChunk>>,
    images: Vec<ImageBindingSource>,
    atlas_pages: BTreeSet<u32>,
    device_generation: Option<u64>,
    device_owner: Option<device::DeviceOwner>,
    custom_passes: Vec<CustomPassBinding>,
}

impl FrameAssetBindings {
    fn bind_custom_pass(&mut self, binding: CustomPassBinding) -> Result<Option<u32>, AssetError> {
        let id = u32::try_from(self.custom_passes.len()).map_err(|_| AssetError::Capacity)?;
        self.custom_passes.push(binding);
        Ok(Some(id))
    }
}

impl FrameAssets {
    pub fn curve(&self, id: CurveSpaceId) -> Option<&Arc<CurveChunk>> {
        self.0.curves.get(&id)
    }

    pub fn image(&self, id: u32) -> Option<&ImageBindingSource> {
        self.0.images.get(id as usize)
    }

    pub fn curves(&self) -> impl Iterator<Item = (CurveSpaceId, &Arc<CurveChunk>)> {
        self.0.curves.iter().map(|(&id, chunk)| (id, chunk))
    }

    pub fn images(&self) -> impl ExactSizeIterator<Item = (u32, &ImageBindingSource)> {
        self.0.images.iter().enumerate().map(|(id, image)| (id as u32, image))
    }

    pub fn atlas_pages(&self) -> impl ExactSizeIterator<Item = u32> + '_ {
        self.0.atlas_pages.iter().copied()
    }

    pub fn device_generation(&self) -> Option<u64> {
        self.0.device_generation
    }

    /// Obtain a release voucher for a consumer independent of GPU submission.
    pub fn external_consumer(&self, slot: u32) -> Option<ExternalConsumerToken> {
        let ImageBindingSource::External(texture) = self.image(slot)? else { return None };
        Some(ExternalConsumerToken::new(texture))
    }

    pub fn custom_pass(&self, id: u32) -> Option<&CustomPassBinding> {
        self.0.custom_passes.get(id as usize)
    }

    pub fn custom_passes(&self) -> impl ExactSizeIterator<Item = (u32, &CustomPassBinding)> {
        self.0.custom_passes.iter().enumerate().map(|(id, binding)| (id as u32, binding))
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
        let curves = &chunk.curves;
        let range = chunk.range;
        NullFrameWriter::new([1.0; 2], 1.0)
            .push_transient_curves(&curves.curves, &curves.bands, &curves.indices)
            .map_err(AssetError::InvalidCurve)?;
        let end = range.band_count.checked_mul(2).and_then(|count| range.first_band.checked_add(count));
        if end.is_none_or(|end| end as usize > curves.bands.len()) || !range.bounds.into_iter().all(f32::is_finite) {
            return Err(AssetError::InvalidCurve(FrameError::Invalid("persistent curve bounds or band range are invalid")));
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

    fn resident_ids(&self) -> Vec<CurveSpaceId> {
        self.by_chunk.values().filter_map(|(id, chunk)| (chunk.strong_count() != 0).then_some(*id)).collect()
    }
}

/// Resolves frames independently of a GPU device using immutable outline and image assets.
pub struct CpuAssetResolver {
    assets: FrameAssetBindings,
    curves: CurveStore,
    glyphs: HashMap<FontInstanceKey, HashMap<u32, GlyphBinding>>,
    textures: TextureStore,
}

impl Default for CpuAssetResolver {
    fn default() -> Self {
        Self {
            assets: FrameAssetBindings::default(),
            curves: CurveStore::new(65_536),
            glyphs: HashMap::new(),
            textures: TextureStore::default(),
        }
    }
}

impl CpuAssetResolver {
    pub fn finish(mut self) -> FrameAssets {
        self.assets.images = self.textures.into_images();
        FrameAssets(Arc::new(self.assets))
    }
}

impl AssetResolver for CpuAssetResolver {
    fn resolve_glyph(&mut self, font: &FontInstanceKey, glyph_id: u32, _physical_size: f32) -> Result<GlyphBinding, AssetError> {
        if let Some(&binding) = self.glyphs.get(font).and_then(|glyphs| glyphs.get(&glyph_id)) {
            return Ok(binding);
        }
        let binding = match outlines::Face::new(font).glyph(glyph_id) {
            outlines::PreparedGlyph::Missing => GlyphBinding::Missing,
            outlines::PreparedGlyph::Outline(chunk) => GlyphBinding::Outline(self.resolve_curve(chunk)?),
            outlines::PreparedGlyph::Image { image, bounds } => {
                let texture_slot = self.textures.bind(&ImageBindingSource::Pixels(image))?;
                GlyphBinding::Image { texture_slot, bounds }
            }
        };
        self.glyphs.entry(font.clone()).or_default().insert(glyph_id, binding);
        Ok(binding)
    }

    fn resolve_image(&mut self, image: &ImageBindingSource) -> Result<Option<u32>, AssetError> {
        self.textures.bind(image).map(Some)
    }

    fn resolve_curve(&mut self, chunk: Arc<CurveChunk>) -> Result<CurveBinding, AssetError> {
        let binding = self.curves.bind(&chunk)?;
        self.assets.curves.entry(binding.space_id).or_insert(chunk);
        Ok(binding)
    }

    fn resolve_custom_pass(&mut self, binding: CustomPassBinding) -> Result<Option<u32>, AssetError> {
        self.assets.bind_custom_pass(binding)
    }
}
