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
    ops::CustomPassBinding,
    writer::{FrameError, FrameWriter, NullFrameWriter},
};
use crate::curves::{CurveBuf, CurveRange};
pub use crate::curves::{GlyphHintMode, GlyphPixels, HintSpec};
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
        pixel: GlyphPixels,
    },
    /// An embedded straight RGBA bitmap with baseline-relative bounds in ems.
    Image {
        texture_slot: u32,
        bounds: [f32; 4],
        color_glyph: bool,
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

/// The raster size and optional pixel grid selected for one positioned glyph.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphRequest {
    pub glyph_id: u32,
    pub physical_size: f32,
    pub pixel: Option<HintSpec>,
    /// Physical x position for a scrolling glyph that can use a nearby resident phase.
    pub resident_phase_position: Option<f32>,
    /// Straight RGB ink and opacity for COLR foreground paint.
    pub foreground: [u8; 4],
}

impl GlyphRequest {
    pub const fn new(glyph_id: u32, physical_size: f32) -> Self {
        Self { glyph_id, physical_size, pixel: None, resident_phase_position: None, foreground: [0, 0, 0, 255] }
    }

    pub const fn pixel_aligned(glyph_id: u32, spec: HintSpec) -> Self {
        Self { pixel: Some(spec), ..Self::new(glyph_id, spec.ppem_px as f32) }
    }
}

/// An immutable R8 atlas tile, including its zero-coverage border.
#[derive(Clone, Debug)]
pub struct GlyphMask {
    pub atlas_page: u32,
    pub rect_px: [u32; 4],
    pub pixels: Arc<[u8]>,
}

/// Translates paint-time logical references into the bindings for one frame.
pub trait AssetResolver {
    fn resolve_glyph(&mut self, font: &FontInstanceKey, request: GlyphRequest) -> Result<GlyphBinding, AssetError>;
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
    masks: HashMap<(u32, [u32; 4]), GlyphMask>,
    mask_uploads: Vec<GlyphMask>,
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

    pub fn glyph_mask(&self, page: u32, rect: [u32; 4]) -> Option<&GlyphMask> {
        self.0.masks.get(&(page, rect))
    }

    pub fn glyph_uploads(&self) -> &[GlyphMask] {
        &self.0.mask_uploads
    }

    pub fn device_generation(&self) -> Option<u64> {
        self.0.device_generation
    }

    /// Returns the physical atlas namespace. Standalone captures generate every cell
    /// they read in the same frame and use a namespace separate from live reservations.
    pub fn atlas_storage_generation(&self) -> Option<u64> {
        self.0.device_generation.or_else(|| (!self.0.atlas_pages.is_empty()).then_some(0))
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

enum ColorFont {
    Monochrome,
    Colr(HashMap<u32, bool>),
}

fn outline_color_request(
    fonts: &mut HashMap<FontInstanceKey, ColorFont>,
    font: &FontInstanceKey,
    request: GlyphRequest,
) -> Option<crate::color_glyph::ColorRequest> {
    let available = |glyph| {
        skrifa::FontRef::from_index(font.face.data.as_ref(), font.face.index).is_ok_and(|face| crate::color_glyph::available(&face, glyph))
    };
    let font_colors = match fonts.get_mut(font) {
        Some(cache) => cache,
        None => fonts
            .entry(font.clone())
            .or_insert_with(|| if available(None) { ColorFont::Colr(HashMap::new()) } else { ColorFont::Monochrome }),
    };
    match font_colors {
        ColorFont::Monochrome => None,
        ColorFont::Colr(cache) => (*cache.entry(request.glyph_id).or_insert_with(|| available(Some(request.glyph_id))))
            .then(|| crate::color_glyph::ColorRequest::new(request.physical_size, request.foreground)),
    }
}

/// Resolves frames independently of a GPU device using immutable outline and image assets.
pub struct CpuAssetResolver {
    assets: FrameAssetBindings,
    curves: CurveStore,
    glyphs: HashMap<FontInstanceKey, HashMap<outlines::GlyphCacheKey, GlyphBinding>>,
    atlas: Option<FrameReservation>,
    color_fonts: HashMap<FontInstanceKey, ColorFont>,
    glyph_styles: HashMap<FontInstanceKey, crate::curves::SharedGlyphStyles>,
    textures: TextureStore,
}

impl Default for CpuAssetResolver {
    fn default() -> Self {
        Self {
            assets: FrameAssetBindings::default(),
            curves: CurveStore::new(65_536),
            glyphs: HashMap::new(),
            atlas: None,
            color_fonts: HashMap::new(),
            glyph_styles: HashMap::new(),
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
    fn resolve_glyph(&mut self, font: &FontInstanceKey, request: GlyphRequest) -> Result<GlyphBinding, AssetError> {
        let spec = request.pixel.filter(|spec| (6..=48).contains(&spec.ppem_px) && spec.subpixel_x <= 3);
        let color = outline_color_request(&mut self.color_fonts, font, request);
        let mut key = outlines::GlyphCacheKey { glyph: request.glyph_id, spec: if color.is_some() { None } else { spec }, color };
        if let Some(&binding) = self.glyphs.get(font).and_then(|glyphs| glyphs.get(&key.shared_color()).or_else(|| glyphs.get(&key))) {
            return Ok(binding);
        }
        let mut face = outlines::Face::new(font);
        if spec.is_some_and(|spec| spec.mode != GlyphHintMode::None) {
            face = face.with_styles(self.glyph_styles.entry(font.clone()).or_default().clone());
        }
        let prepared = face.glyph(key);
        if !prepared.uses_foreground() {
            key = key.shared_color();
        }
        let binding = match prepared {
            outlines::PreparedGlyph::Missing => GlyphBinding::Missing,
            outlines::PreparedGlyph::Outline(chunk) => GlyphBinding::Outline(self.resolve_curve(chunk)?),
            outlines::PreparedGlyph::Mask { pixels, pixel, bounds } => {
                if self.atlas.is_none() {
                    self.atlas = Some(GlyphAtlasPolicy::new(0, 16).begin()?);
                }
                let spec = spec.expect("a mask has a pixel grid");
                let atlas_key = GlyphKey { font: font.clone(), glyph_id: request.glyph_id, spec, tier: device::pixel_tier(pixel) };
                let reservation = self.atlas.as_mut().expect("the capture reserved an atlas");
                let Some(binding) = device::reserve_mask(&mut self.assets, reservation, atlas_key, pixels, pixel, bounds)? else {
                    return self.resolve_glyph(font, GlyphRequest { pixel: None, ..request });
                };
                binding
            }
            outlines::PreparedGlyph::Image { image, bounds, color_glyph, .. } => {
                let texture_slot = self.textures.bind(&ImageBindingSource::Pixels(image))?;
                GlyphBinding::Image { texture_slot, bounds, color_glyph }
            }
        };
        self.glyphs.entry(font.clone()).or_default().insert(key, binding);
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
