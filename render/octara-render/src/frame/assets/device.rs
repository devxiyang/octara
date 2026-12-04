use super::{
    AssetError, AssetResolver, CurveBinding, CurveChunk, CurveStore, FontInstanceKey, FrameAssetBindings, FrameAssets, FrameReservation,
    GlyphAtlasPolicy, GlyphBinding, GlyphKey, GlyphMask, GlyphPixels, GlyphRequest, GlyphReservation, GpuCompletionToken,
    ImageBindingSource, OutlineBatch, OutlineRequest, ResolutionTier, TextureStore,
    outlines::{CachedGlyph, Face, GlyphCacheKey, MissingGlyphs, OutlineCache, PreparedGlyph},
};
use crate::{
    curves::SharedGlyphStyles,
    frame::{abi::CurveSpaceId, ops::CustomPassBinding},
};
use octara_core::model::memory::MemoryPressure;
use std::{
    collections::{HashMap, hash_map::Entry},
    sync::{Arc, Mutex, Weak, atomic::Ordering},
};

const MAX_CURVE_SPACES: usize = 131_072;
const MAX_PENDING_GLYPHS: usize = 4096;

/// CPU asset policy shared by all windows and offscreen sessions using one device.
#[derive(Clone)]
pub struct DeviceAssets {
    atlas: GlyphAtlasPolicy,
    state: Arc<Mutex<State>>,
}

pub(super) struct State {
    device_gen: u64,
    outlines: OutlineCache,
    curves: CurveStore,
    glyph_styles: HashMap<FontInstanceKey, SharedGlyphStyles>,
    glyph_style_font_bytes: usize,
}

impl State {
    pub(super) fn styles(&mut self, font: &FontInstanceKey) -> SharedGlyphStyles {
        if let Some(styles) = self.glyph_styles.get(font) {
            return styles.clone();
        }
        let styles = SharedGlyphStyles::default();
        let bytes = self.glyph_style_font_bytes.saturating_add(font.face.data.as_ref().len());
        if self.glyph_styles.len() < 128 && bytes <= 32 * 1024 * 1024 {
            self.glyph_styles.insert(font.clone(), styles.clone());
            self.glyph_style_font_bytes = bytes;
        }
        styles
    }
}

pub(super) type DeviceOwner = Weak<Mutex<State>>;

impl DeviceAssets {
    pub fn new(device_gen: u64, max_atlas_pages: u32) -> Self {
        Self {
            atlas: GlyphAtlasPolicy::new(device_gen, max_atlas_pages),
            state: Arc::new(Mutex::new(State {
                device_gen,
                outlines: OutlineCache::default(),
                curves: CurveStore::new(MAX_CURVE_SPACES),
                glyph_styles: HashMap::new(),
                glyph_style_font_bytes: 0,
            })),
        }
    }

    pub fn device_generation(&self) -> u64 {
        self.state.lock().unwrap().device_gen
    }

    /// Whether this reservation belongs to the current device policy.
    pub fn owns(&self, reservation: &FrameReservation) -> bool {
        self.atlas.owns(reservation) && self.device_generation() == reservation.device_generation()
    }

    /// Whether these bindings were sealed against this policy's current generation.
    pub fn owns_frame(&self, assets: &FrameAssets) -> bool {
        assets.0.device_owner.as_ref().is_some_and(|owner| owner.as_ptr() == Arc::as_ptr(&self.state))
            && assets.device_generation() == Some(self.device_generation())
    }

    /// Begin an interactive frame. Cold glyphs are returned as a utility work request at finish.
    pub fn begin(&self) -> Result<DeviceAssetResolver, AssetError> {
        self.begin_frame(false)
    }

    /// Begin an offscreen frame with synchronous extraction of cold outlines.
    pub fn begin_sync(&self) -> Result<DeviceAssetResolver, AssetError> {
        self.begin_frame(true)
    }

    fn begin_frame(&self, synchronous: bool) -> Result<DeviceAssetResolver, AssetError> {
        let state = self.state.lock().unwrap();
        let reservation = self.atlas.begin()?;
        if reservation.device_generation() != state.device_gen {
            return Err(AssetError::StaleDevice);
        }
        Ok(DeviceAssetResolver {
            assets: FrameAssetBindings {
                device_generation: Some(state.device_gen),
                device_owner: Some(Arc::downgrade(&self.state)),
                ..FrameAssetBindings::default()
            },
            device: self.clone(),
            device_gen: state.device_gen,
            reservation,
            textures: TextureStore::default(),
            glyphs: HashMap::new(),
            color_fonts: HashMap::new(),
            missing: MissingGlyphs::new(),
            missing_count: 0,
            synchronous,
            pressure: self.atlas.pressure(),
        })
    }

    /// Check after registering a window wake, including when another window installed the data.
    pub fn outlines_ready(&self, request: &OutlineRequest) -> bool {
        let state = self.state.lock().unwrap();
        request.owner.as_ptr() == Arc::as_ptr(&self.state)
            && request.device_gen == state.device_gen
            && (request.is_installed()
                || request.glyphs.iter().all(|(font, glyphs)| glyphs.iter().all(|&glyph| state.outlines.get(font, glyph).is_some())))
    }

    pub fn install_outlines(&self, batch: OutlineBatch) -> Result<(), AssetError> {
        let mut state = self.state.lock().unwrap();
        if batch.owner.as_ptr() != Arc::as_ptr(&self.state) || state.device_gen != batch.device_gen {
            return Err(AssetError::StaleDevice);
        }
        state.outlines.extend(batch.cache);
        batch.installed.store(true, Ordering::Release);
        Ok(())
    }

    /// Retire this submission using GPU execution status, independently of presentation.
    pub fn complete(&self, token: GpuCompletionToken, success: bool) {
        self.atlas.complete_result(token, success);
        self.state.lock().unwrap().curves.reclaim();
    }

    pub fn set_memory_pressure(&self, pressure: MemoryPressure) {
        self.atlas.set_memory_pressure(pressure);
        self.state.lock().unwrap().curves.reclaim();
    }

    /// Invalidate device-bound state while retaining reusable CPU outline data.
    pub fn replace_device(&self, device_gen: u64) {
        let mut state = self.state.lock().unwrap();
        if device_gen > state.device_gen {
            state.device_gen = device_gen;
            state.curves = CurveStore::new(MAX_CURVE_SPACES);
            drop(state);
            self.atlas.replace_device(device_gen);
        }
    }

    pub fn resident_pages(&self) -> Vec<u32> {
        self.atlas.resident_pages()
    }

    pub fn resident_curves(&self) -> Vec<CurveSpaceId> {
        self.state.lock().unwrap().curves.resident_ids()
    }
}

/// Owns the assets and rollback guard for a prepared frame.
pub struct PreparedFrameAssets {
    pub assets: FrameAssets,
    pub reservation: FrameReservation,
    pub missing: Option<OutlineRequest>,
}

type GlyphBindings = HashMap<GlyphCacheKey, GlyphBinding>;

/// Resolves a frame against the current device and writes no GPU resources.
pub struct DeviceAssetResolver {
    assets: FrameAssetBindings,
    device: DeviceAssets,
    device_gen: u64,
    reservation: FrameReservation,
    textures: TextureStore,
    glyphs: HashMap<FontInstanceKey, GlyphBindings>,
    color_fonts: HashMap<FontInstanceKey, super::ColorFont>,
    missing: MissingGlyphs,
    missing_count: usize,
    synchronous: bool,
    pressure: MemoryPressure,
}

impl DeviceAssetResolver {
    pub fn finish(mut self) -> PreparedFrameAssets {
        self.assets.images = self.textures.into_images();
        let assets = FrameAssets(Arc::new(self.assets));
        self.reservation.retain_assets(assets.clone());
        PreparedFrameAssets {
            assets,
            reservation: self.reservation,
            missing: (!self.missing.is_empty())
                .then(|| OutlineRequest::new(self.device_gen, Arc::downgrade(&self.device.state), self.missing)),
        }
    }

    fn lookup_glyph(&mut self, font: &FontInstanceKey, glyph: GlyphCacheKey) -> Result<PreparedGlyph, AssetError> {
        let state = self.device.state.lock().unwrap();
        if state.device_gen != self.device_gen {
            return Err(AssetError::StaleDevice);
        }
        let cached = state.outlines.get(font, glyph);
        if let Some(CachedGlyph::Prepared(glyph)) = cached {
            return Ok(glyph.clone());
        }
        // An unusually large working set may exceed the cache. Resolve that overflow
        // directly so repeated worker installs cannot keep displacing a pending glyph.
        let request_full = !OutlineCache::accepts_font(font) || self.missing_count >= MAX_PENDING_GLYPHS;
        let outline_pressure = glyph.spec.is_none() && state.outlines.near_capacity();
        let synchronous = self.synchronous || (glyph.spec.is_none() && (cached.is_some() || request_full || outline_pressure));
        let queue = !request_full && !outline_pressure && cached.is_none();
        drop(state);
        if !synchronous {
            if !queue {
                return Ok(PreparedGlyph::Missing);
            }
            match self.missing.get_mut(font) {
                Some(missing) => {
                    self.missing_count += usize::from(missing.insert(glyph));
                }
                None => {
                    self.missing.insert(font.clone(), [glyph].into());
                    self.missing_count += 1;
                }
            }
            return Ok(PreparedGlyph::Missing);
        }
        let mut face = Face::new(font);
        if glyph.spec.is_some_and(|spec| spec.mode != super::GlyphHintMode::None) {
            face = face.with_styles(self.device.state.lock().unwrap().styles(font));
        }
        let prepared = face.glyph(glyph);
        let mut state = self.device.state.lock().unwrap();
        if state.device_gen != self.device_gen {
            return Err(AssetError::StaleDevice);
        }
        state.outlines.insert(font, glyph, prepared.clone());
        Ok(prepared)
    }

    fn remember_glyph(&mut self, font: &FontInstanceKey, key: GlyphCacheKey, binding: GlyphBinding) {
        if let Some(glyphs) = self.glyphs.get_mut(font) {
            glyphs.insert(key, binding);
        } else {
            self.glyphs.insert(font.clone(), HashMap::from([(key, binding)]));
        }
    }

    fn resident_phase(&mut self, font: &FontInstanceKey, key: GlyphCacheKey, position: f32) -> Result<Option<GlyphBinding>, AssetError> {
        let Some(spec) = key.spec else { return Ok(None) };
        let width = if spec.ppem_px <= 20 {
            1
        } else if spec.ppem_px <= 36 {
            2
        } else {
            4
        };
        let phase = position.rem_euclid(1.0);
        let mut candidates = [0, width % 4, (width * 2) % 4, (width * 3) % 4];
        let candidates = &mut candidates[..4 / usize::from(width)];
        candidates.sort_unstable_by(|&a, &b| {
            let distance = |candidate| {
                let gap = (phase - f32::from(candidate) * 0.25).abs();
                gap.min(1.0 - gap)
            };
            distance(a).total_cmp(&distance(b)).then_with(|| (a != spec.subpixel_x).cmp(&(b != spec.subpixel_x)))
        });
        for &subpixel_x in candidates.iter() {
            let candidate = super::HintSpec { subpixel_x, ..spec };
            let key = GlyphCacheKey { spec: Some(candidate), ..key };
            let cached = {
                let state = self.device.state.lock().unwrap();
                if state.device_gen != self.device_gen {
                    return Err(AssetError::StaleDevice);
                }
                state.outlines.get(font, key).cloned()
            };
            let Some(CachedGlyph::Prepared(PreparedGlyph::Mask { pixels, pixel, bounds })) = cached else { continue };
            let index = GlyphKey { font: font.clone(), glyph_id: key.glyph, spec: candidate, tier: pixel_tier(pixel) };
            if let Some(slot) = self.reservation.sample_resident_glyph(&index)? {
                return Ok(Some(bind_mask(&mut self.assets, slot, pixels, pixel, bounds, false)));
            }
        }
        Ok(None)
    }

    fn resolve_scalable(&mut self, font: &FontInstanceKey, glyph: u32) -> Result<GlyphBinding, AssetError> {
        match self.lookup_glyph(font, GlyphCacheKey { glyph, spec: None, color: None })? {
            PreparedGlyph::Missing => Ok(GlyphBinding::Missing),
            PreparedGlyph::Outline(chunk) => self.resolve_curve(chunk).map(GlyphBinding::Outline),
            PreparedGlyph::Mask { .. } => unreachable!("a scalable glyph has no pixel grid"),
            PreparedGlyph::Image { image, bounds, color_glyph, .. } => {
                let texture_slot = self.textures.bind(&ImageBindingSource::Pixels(image))?;
                Ok(GlyphBinding::Image { texture_slot, bounds, color_glyph })
            }
        }
    }
}

pub(super) fn reserve_mask(
    assets: &mut FrameAssetBindings,
    reservation: &mut FrameReservation,
    key: GlyphKey,
    pixels: Arc<[u8]>,
    pixel: GlyphPixels,
    bounds: [f32; 4],
) -> Result<Option<GlyphBinding>, AssetError> {
    let reserved = reservation.reserve_glyph(key)?;
    let (GlyphReservation::Upload(slot) | GlyphReservation::Sample(slot)) = reserved else {
        return Ok(None);
    };
    Ok(Some(bind_mask(assets, slot, pixels, pixel, bounds, matches!(reserved, GlyphReservation::Upload(_)))))
}

fn bind_mask(
    assets: &mut FrameAssetBindings,
    slot: super::AtlasSlot,
    pixels: Arc<[u8]>,
    pixel: GlyphPixels,
    bounds: [f32; 4],
    upload: bool,
) -> GlyphBinding {
    let [x, y, _, _] = slot.rect_px;
    let [w, h] = pixel.size;
    let rect_px = [x, y, w + 2, h + 2];
    let tile = GlyphMask { atlas_page: slot.page, rect_px, pixels };
    if upload {
        assets.mask_uploads.push(tile.clone());
    }
    assets.masks.insert((slot.page, rect_px), tile);
    assets.atlas_pages.insert(slot.page);
    let side = GlyphAtlasPolicy::page_size() as f32;
    let uv = [x + 1, y + 1, x + 1 + w, y + 1 + h].map(|texel| texel as f32 / side);
    GlyphBinding::Atlas { page: slot.page, uv, bounds, pixel }
}

pub(super) fn pixel_tier(pixel: GlyphPixels) -> ResolutionTier {
    match pixel.size[0].max(pixel.size[1]) {
        ..=14 => ResolutionTier::Px16,
        15..=30 => ResolutionTier::Px32,
        _ => ResolutionTier::Px64,
    }
}

impl AssetResolver for DeviceAssetResolver {
    fn resolve_glyph(&mut self, font: &FontInstanceKey, request: GlyphRequest) -> Result<GlyphBinding, AssetError> {
        let glyph = request.glyph_id;
        let pixel = request.pixel.filter(|spec| (6..=48).contains(&spec.ppem_px) && spec.subpixel_x <= 3);
        let spec = match self.pressure {
            MemoryPressure::Normal => pixel,
            MemoryPressure::Warning => pixel.map(|spec| super::HintSpec { subpixel_x: 0, ..spec }),
            MemoryPressure::Critical => None,
        };
        let color = super::outline_color_request(&mut self.color_fonts, font, request);
        let outline_key = GlyphCacheKey { glyph, spec: if color.is_some() { None } else { spec }, color };
        if let Some(&binding) =
            self.glyphs.get(font).and_then(|glyphs| glyphs.get(&outline_key.shared_color()).or_else(|| glyphs.get(&outline_key)))
        {
            return Ok(binding);
        }
        if self.pressure == MemoryPressure::Normal
            && color.is_none()
            && let Some(position) = request.resident_phase_position.filter(|position| position.is_finite())
            && let Some(binding) = self.resident_phase(font, outline_key, position)?
        {
            if let GlyphBinding::Atlas { pixel, .. } = binding
                && spec.is_some_and(|spec| spec.subpixel_x == pixel.subpixel_x)
            {
                self.remember_glyph(font, outline_key, binding);
            }
            return Ok(binding);
        }
        let prepared = self.lookup_glyph(font, outline_key)?;
        let key = if prepared.uses_foreground() { outline_key } else { outline_key.shared_color() };
        let binding = match prepared {
            PreparedGlyph::Missing if spec.is_some() && !self.missing.get(font).is_some_and(|keys| keys.contains(&outline_key)) => {
                return self.resolve_scalable(font, glyph);
            }
            PreparedGlyph::Missing => return Ok(GlyphBinding::Missing),
            PreparedGlyph::Outline(chunk) => GlyphBinding::Outline(self.resolve_curve(chunk)?),
            PreparedGlyph::Mask { pixels, pixel, bounds } => {
                let spec = spec.expect("a mask has a pixel grid");
                let atlas_key = GlyphKey { font: font.clone(), glyph_id: glyph, spec, tier: pixel_tier(pixel) };
                let Some(binding) = reserve_mask(&mut self.assets, &mut self.reservation, atlas_key, pixels, pixel, bounds)? else {
                    return self.resolve_scalable(font, glyph);
                };
                binding
            }
            PreparedGlyph::Image { image, bounds, color_glyph, .. } => {
                let texture_slot = self.textures.bind(&ImageBindingSource::Pixels(image))?;
                GlyphBinding::Image { texture_slot, bounds, color_glyph }
            }
        };
        self.remember_glyph(font, key, binding);
        Ok(binding)
    }

    fn resolve_image(&mut self, image: &ImageBindingSource) -> Result<Option<u32>, AssetError> {
        let slot = self.textures.bind(image)?;
        if let ImageBindingSource::External(texture) = image {
            self.reservation.lease_texture(texture);
        }
        Ok(Some(slot))
    }

    fn resolve_curve(&mut self, chunk: Arc<CurveChunk>) -> Result<CurveBinding, AssetError> {
        let mut state = self.device.state.lock().unwrap();
        if state.device_gen != self.device_gen {
            return Err(AssetError::StaleDevice);
        }
        let binding = state.curves.bind(&chunk)?;
        if let Entry::Vacant(entry) = self.assets.curves.entry(binding.space_id) {
            entry.insert(chunk);
        }
        Ok(binding)
    }

    fn resolve_custom_pass(&mut self, binding: CustomPassBinding) -> Result<Option<u32>, AssetError> {
        self.assets.bind_custom_pass(binding)
    }
}
