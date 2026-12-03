use super::{
    AssetError, AssetResolver, AtlasSlot, CurveBinding, CurveChunk, CurveStore, FontInstanceKey, FrameAssetBindings, FrameAssets,
    FrameReservation, GlyphAtlasPolicy, GlyphBinding, GlyphKey, GlyphReservation, GpuCompletionToken, ImageBindingSource, OutlineBatch,
    OutlineRequest, ResolutionTier, TextureStore,
    outlines::{CachedGlyph, Face, MissingGlyphs, OutlineCache, PreparedGlyph},
};
use crate::frame::{
    abi::CurveSpaceId,
    ops::{CustomPassBinding, GlyphRasterJob},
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
}

pub(super) type DeviceOwner = Weak<Mutex<State>>;

impl DeviceAssets {
    pub fn new(device_gen: u64, max_atlas_pages: u32) -> Self {
        Self {
            atlas: GlyphAtlasPolicy::new(device_gen, max_atlas_pages),
            state: Arc::new(Mutex::new(State { device_gen, outlines: OutlineCache::default(), curves: CurveStore::new(MAX_CURVE_SPACES) })),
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
            missing: MissingGlyphs::new(),
            missing_count: 0,
            synchronous,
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

type GlyphBindings = HashMap<(u32, Option<ResolutionTier>), GlyphBinding>;

/// Resolves a frame against the current device and writes no GPU resources.
pub struct DeviceAssetResolver {
    assets: FrameAssetBindings,
    device: DeviceAssets,
    device_gen: u64,
    reservation: FrameReservation,
    textures: TextureStore,
    glyphs: HashMap<FontInstanceKey, GlyphBindings>,
    missing: MissingGlyphs,
    missing_count: usize,
    synchronous: bool,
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

    fn lookup_glyph(&mut self, font: &FontInstanceKey, glyph: u32) -> Result<PreparedGlyph, AssetError> {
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
        let synchronous = self.synchronous
            || cached.is_some()
            || state.outlines.near_capacity()
            || !OutlineCache::accepts_font(font)
            || self.missing_count >= MAX_PENDING_GLYPHS;
        drop(state);
        if !synchronous {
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
        let prepared = Face::new(font).glyph(glyph);
        let mut state = self.device.state.lock().unwrap();
        if state.device_gen != self.device_gen {
            return Err(AssetError::StaleDevice);
        }
        state.outlines.insert(font, glyph, prepared.clone());
        Ok(prepared)
    }

    fn resolve_outline(
        &mut self,
        font: &FontInstanceKey,
        glyph: u32,
        tier: Option<ResolutionTier>,
        chunk: Arc<CurveChunk>,
    ) -> Result<GlyphBinding, AssetError> {
        let outline = self.resolve_curve(chunk)?;
        let Some(tier) = tier else { return Ok(GlyphBinding::Outline(outline)) };
        let (slot, raster_job) = match self.reservation.reserve_glyph(GlyphKey { font: font.clone(), glyph_id: glyph, tier })? {
            GlyphReservation::Rasterize(slot) => (slot, Some(raster_job(slot, outline))),
            GlyphReservation::Sample(slot) => (slot, None),
            GlyphReservation::Outline => return Ok(GlyphBinding::Outline(outline)),
        };
        let [x, y, w, h] = slot.rect_px;
        let page_size = GlyphAtlasPolicy::page_size() as f32;
        let uv = [x + 1, y + 1, x + w - 1, y + h - 1].map(|texel| texel as f32 / page_size);
        self.assets.atlas_pages.insert(slot.page);
        Ok(GlyphBinding::Atlas { page: slot.page, uv, bounds: outline.bounds, outline_ref: outline.space_id.0, raster_job })
    }
}

fn raster_job(slot: AtlasSlot, outline: CurveBinding) -> GlyphRasterJob {
    GlyphRasterJob { atlas_page: slot.page, rect_px: slot.rect_px, outline: outline.into() }
}

fn resolution_tier(physical_size: f32) -> Option<ResolutionTier> {
    if (0.0..=30.0).contains(&physical_size) {
        Some(ResolutionTier::Px32)
    } else if (30.0..=62.0).contains(&physical_size) {
        Some(ResolutionTier::Px64)
    } else {
        None
    }
}

impl AssetResolver for DeviceAssetResolver {
    fn resolve_glyph(&mut self, font: &FontInstanceKey, glyph: u32, physical_size: f32) -> Result<GlyphBinding, AssetError> {
        let tier = resolution_tier(physical_size);
        let key = (glyph, tier);
        if let Some(&binding) = self.glyphs.get(font).and_then(|glyphs| glyphs.get(&key)) {
            return Ok(binding);
        }
        let binding = match self.lookup_glyph(font, glyph)? {
            PreparedGlyph::Missing => GlyphBinding::Missing,
            PreparedGlyph::Outline(chunk) => self.resolve_outline(font, glyph, tier, chunk)?,
            PreparedGlyph::Image { image, bounds } => {
                let texture_slot = self.textures.bind(&ImageBindingSource::Pixels(image))?;
                GlyphBinding::Image { texture_slot, bounds }
            }
        };
        let cached = match binding {
            GlyphBinding::Atlas { page, uv, bounds, outline_ref, .. } => {
                GlyphBinding::Atlas { page, uv, bounds, outline_ref, raster_job: None }
            }
            _ => binding,
        };
        match self.glyphs.get_mut(font) {
            Some(glyphs) => {
                glyphs.insert(key, cached);
            }
            None => {
                self.glyphs.insert(font.clone(), HashMap::from([(key, cached)]));
            }
        }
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
