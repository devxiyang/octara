//! Device-free texture placement, sample residency, and dirty upload planning.

use super::packing::{ArrayId, Box2, Region, ShelfAtlas, Skyline, glyph_atlas_edge};
use super::{Draw, DrawSample, Paint, Shape};
use crate::glyphs::{GlyphImage, GlyphKey};
use crate::image_mips::{IMAGE_ATLAS_EDGE, ImageLevel, ImageMips, PACKED_IMAGE_MAX_LOD, full_lod, opaque, packed_image_layout};
use crate::paths::{self, MaskKey};
use octara_kernel::BandAtlas;
use octara_model::image::Sample;
use octara_model::memory::{CacheBudget, CacheTrim, MemoryPressure};
use octara_model::paint::PathPaint;
use placement::checked_bytes;
use rustc_hash::FxHashMap;
use std::{fmt, num::NonZeroU64, sync::Arc};

const CACHE_BYTES: u64 = 64 * 1024 * 1024;
const FRAME_BYTES: u64 = 256 * 1024 * 1024;
const PATH_TILE: u32 = 1024;

#[derive(Clone, Copy)]
pub struct AtlasLimits {
    pub max_dimension: u32,
    pub max_layers: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtlasError {
    TextureSize { width: u32, height: u32, limit: u32 },
    TextureBudget { bytes: u64, limit: u64 },
    UploadSource,
}

impl fmt::Display for AtlasError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TextureSize { width, height, limit } => write!(f, "texture {width}×{height} exceeds the GPU dimension limit of {limit}"),
            Self::TextureBudget { bytes, limit } => write!(f, "scene textures need {bytes} bytes, exceeding the {limit}-byte frame budget"),
            Self::UploadSource => f.write_str("atlas upload exceeded its source bytes"),
        }
    }
}

impl std::error::Error for AtlasError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtlasFamily {
    Mask,
    Glyph,
    GlyphOutline,
    Image,
}

impl AtlasFamily {
    fn edge(self, limit: u32) -> u32 {
        let edge = match self {
            Self::Mask => 2048,
            Self::Glyph | Self::GlyphOutline => return glyph_atlas_edge(limit),
            Self::Image => IMAGE_ATLAS_EDGE,
        };
        1 << edge.min(limit).ilog2()
    }

    fn bytes_per_pixel(self) -> u32 {
        match self {
            Self::Mask => 1,
            Self::Glyph | Self::GlyphOutline | Self::Image => 4,
        }
    }

    fn layer_bytes(self, [w, h]: [u32; 2], lod: u8) -> u64 {
        (0..=lod).map(|mip| u64::from((w >> mip).max(1)) * u64::from((h >> mip).max(1))).sum::<u64>() * u64::from(self.bytes_per_pixel())
    }
}

/// A texture array that needs a backing GPU resource.
#[derive(Clone, Copy)]
pub struct AtlasArray {
    pub id: ArrayId,
    pub family: AtlasFamily,
    pub size: [u32; 2],
    pub layers: u32,
    pub max_lod: u8,
}

/// A dirty rectangle within a mip level, and its byte range in the source pixels.
pub struct AtlasUpload {
    pub array: ArrayId,
    pub layer: u16,
    pub level: u8,
    pub origin: [u32; 2],
    pub size: [u32; 2],
    pub pixels: Arc<[u8]>,
    pub stride: u32,
    pub offset: usize,
    pub row_bytes: u32,
}

/// A piece of a path's mask and its offset within the full raster.
#[derive(Clone, Copy)]
pub struct PathTile {
    pub region: Region,
    pub offset: [u32; 2],
}

/// Identifies a resident sample within the allocator that issued it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtlasHandle {
    pub slot: u32,
    pub epoch: u32,
}

/// The allocator namespace in which sample handles are valid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtlasIdentity(u64);

impl AtlasIdentity {
    fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

#[derive(Clone)]
pub enum SampleBinding {
    Missing,
    Glyph(Region),
    Image(Region),
    Path(Arc<[PathTile]>),
}

impl SampleBinding {
    /// Expands a raster sample into the draws that read its atlas regions.
    pub fn for_each_draw(&self, sample: &DrawSample, paint: Paint, emit: &mut dyn FnMut(Paint, Draw)) {
        match self {
            Self::Missing => {}
            Self::Glyph(region) => {
                let DrawSample::Glyph(glyph) = sample else { unreachable!("glyph sample") };
                let shape = Shape::Glyph(Some(glyph.instance(*region)));
                emit(Paint { shape, ..paint }, Draw::Glyph(region.array));
            }
            Self::Image(region) => {
                let Shape::Image { bounds, opacity, slices, .. } = paint.shape else { unreachable!("image sample") };
                let shape = Shape::Image { bounds, opacity, region: Some(*region), slices };
                emit(Paint { shape, ..paint }, Draw::Image(region.array));
            }
            Self::Path(tiles) => {
                let Shape::Path { bounds, color, gradient, .. } = paint.shape else { unreachable!("path sample") };
                for tile in tiles.iter() {
                    let [dx, dy] = tile.offset;
                    let [w, h] = tile.region.size;
                    let tile_paint = Paint {
                        rect: [paint.rect[0] + dx as f32, paint.rect[1] + dy as f32, w as f32, h as f32],
                        shape: Shape::Path { bounds, color, gradient, region: Some(tile.region) },
                        ..paint
                    };
                    emit(tile_paint, Draw::Image(tile.region.array));
                }
            }
        }
    }

    pub fn draw_count(&self) -> usize {
        match self {
            Self::Missing => 0,
            Self::Glyph(_) | Self::Image(_) => 1,
            Self::Path(tiles) => tiles.len(),
        }
    }

    fn regions(&self) -> impl Iterator<Item = Region> + '_ {
        let (one, tiles): (_, &[PathTile]) = match self {
            Self::Glyph(region) | Self::Image(region) => (Some(*region), &[]),
            Self::Path(tiles) => (None, tiles),
            Self::Missing => (None, &[]),
        };
        one.into_iter().chain(tiles.iter().map(|tile| tile.region))
    }
}

struct CachedSample {
    binding: SampleBinding,
    used: u64,
    key: SampleKey,
    arrays: SampleArrays,
}

enum SampleKey {
    Glyph(GlyphKey),
    Path(MaskKey),
    Image((u64, u64)),
}

enum SampleArrays {
    One(usize),
    Many(Box<[usize]>),
}

impl SampleArrays {
    fn as_slice(&self) -> &[usize] {
        match self {
            Self::One(index) => std::slice::from_ref(index),
            Self::Many(indices) => indices,
        }
    }
}

struct SampleSlot {
    epoch: u32,
    resident: Option<CachedSample>,
}

#[derive(Default)]
struct SampleCache {
    glyphs: FxHashMap<GlyphKey, AtlasHandle>,
    paths: FxHashMap<MaskKey, AtlasHandle>,
    images: FxHashMap<(u64, u64), AtlasHandle>,
    slots: Vec<SampleSlot>,
    free: Vec<u32>,
}

fn image_key(sample: &Sample) -> (u64, u64) {
    (sample.source().id(), sample.frame().version)
}

impl SampleCache {
    fn lookup(&self, sample: &DrawSample) -> Option<AtlasHandle> {
        match sample {
            DrawSample::Glyph(glyph) => self.glyphs.get(&glyph.key),
            DrawSample::Path(_, at) => self.paths.get(&at.key),
            DrawSample::Image(image) => self.images.get(&image_key(&image.image)),
        }
        .copied()
    }

    fn insert(&mut self, entry: CachedSample) -> AtlasHandle {
        let slot = self.free.pop().unwrap_or_else(|| {
            let index = u32::try_from(self.slots.len()).expect("atlas sample slots exhausted");
            self.slots.push(SampleSlot { epoch: 0, resident: None });
            index
        });
        let record = &mut self.slots[slot as usize];
        let handle = AtlasHandle { slot, epoch: record.epoch };
        match &entry.key {
            SampleKey::Glyph(key) => self.glyphs.insert(key.clone(), handle),
            SampleKey::Path(key) => self.paths.insert(*key, handle),
            SampleKey::Image(key) => self.images.insert(*key, handle),
        };
        record.resident = Some(entry);
        handle
    }

    fn remove(&mut self, index: u32) -> Option<CachedSample> {
        let slot = &mut self.slots[index as usize];
        let entry = slot.resident.take()?;
        match &entry.key {
            SampleKey::Glyph(key) => self.glyphs.remove(key),
            SampleKey::Path(key) => self.paths.remove(key),
            SampleKey::Image(key) => self.images.remove(key),
        };
        // Never wrap a generation back to a value a chunk might still hold.
        if let Some(epoch) = slot.epoch.checked_add(1) {
            slot.epoch = epoch;
            self.free.push(index);
        }
        Some(entry)
    }

    fn clear(&mut self) {
        self.glyphs.clear();
        self.paths.clear();
        self.images.clear();
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if slot.resident.take().is_some()
                && let Some(epoch) = slot.epoch.checked_add(1)
            {
                slot.epoch = epoch;
                self.free.push(index as u32);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Packing {
    Mask,
    Image,
    GlyphBand,
    GlyphShelf,
    GlyphOutline,
}

impl Packing {
    const COUNT: usize = Self::GlyphOutline as usize + 1;

    fn for_sample(family: AtlasFamily, size: [u32; 2]) -> Self {
        match family {
            AtlasFamily::Mask => Self::Mask,
            AtlasFamily::Image => Self::Image,
            AtlasFamily::Glyph if size.into_iter().all(|axis| axis <= 128) => Self::GlyphBand,
            AtlasFamily::Glyph => Self::GlyphShelf,
            AtlasFamily::GlyphOutline => Self::GlyphOutline,
        }
    }
}

enum PackedLayer {
    Skyline(Skyline),
    Band(BandAtlas),
    Shelf(ShelfAtlas),
}

impl PackedLayer {
    fn new(packing: Packing, size: [u32; 2]) -> Self {
        match packing {
            Packing::Mask | Packing::Image | Packing::GlyphOutline => Self::Skyline(Skyline::new(size)),
            Packing::GlyphBand => Self::Band(BandAtlas::new(size[0])),
            Packing::GlyphShelf => Self::Shelf(ShelfAtlas::new(size)),
        }
    }

    fn allocate(&mut self, size: [u32; 2], alignment: u32, id: NonZeroU64, frame: u64) -> Option<Box2> {
        match self {
            Self::Skyline(layer) => layer.allocate(size, alignment),
            Self::Band(layer) => layer.allocate(size, id, frame).map(|origin| Box2 { origin, size }),
            Self::Shelf(layer) => layer.allocate(size),
        }
    }

    fn release(&mut self, rect: Box2, id: NonZeroU64) {
        match self {
            Self::Skyline(layer) => layer.release(rect),
            Self::Band(layer) => {
                // An in-place clock replacement has already released its victims.
                layer.release(rect.origin, id);
            }
            Self::Shelf(layer) => layer.release(rect),
        }
    }
}

struct Array {
    id: ArrayId,
    packing: Option<Packing>,
    // Dedicated textures always use layer zero and have no packer.
    layers: Vec<PackedLayer>,
    bytes: u64,
    used: u64,
    // New regions and cached samples pin an array independently. Discarding a
    // new region must leave any cached sample's pin in effect.
    active: usize,
    slots: usize,
}

impl Array {
    fn pin(&mut self, frame: u64, bytes: &mut u64, limit: u64) -> Result<(), AtlasError> {
        if self.used != frame || self.active == 0 {
            *bytes = checked_bytes(*bytes, self.bytes, limit)?;
            self.used = frame;
            self.active = 0;
        }
        self.active += 1;
        Ok(())
    }

    fn fits_frame(&self, frame: u64, available: u64) -> bool {
        (self.used == frame && self.active != 0) || self.bytes <= available
    }
}

struct Slot {
    array: usize,
    layer: u16,
    footprint: Box2,
    used: u64,
    sample: Option<u32>,
}

struct Placement {
    id: NonZeroU64,
    array: usize,
    layer: u16,
    footprint: Box2,
}

/// Persistent atlas metadata shared by the GPU backends. Backends supply numeric device limits,
/// allocate the requested arrays, encode the dirty uploads, and confirm when writes are usable.
pub struct AtlasAllocator {
    identity: AtlasIdentity,
    // Internal indices are recycled. GPU resources still use monotonic ArrayIds.
    arrays: Vec<Option<Array>>,
    free_arrays: Vec<usize>,
    packed: [Vec<usize>; Packing::COUNT],
    slots: FxHashMap<u64, Slot>,
    samples: SampleCache,
    next_id: u64,
    frame: u64,
    retained_bytes: u64,
    frame_bytes: u64,
    upload_bytes: u64,
    new_arrays: Vec<AtlasArray>,
    retired_arrays: Vec<ArrayId>,
    pending_slots: Vec<u64>,
    pending: Vec<AtlasUpload>,
    invalidated: bool,
    epoch: u64,
    cache_limit: u64,
    frame_limit: u64,
    pressure: MemoryPressure,
    trim_cursor: usize,
}

impl Default for AtlasAllocator {
    fn default() -> Self {
        Self {
            identity: AtlasIdentity::new(),
            arrays: Vec::new(),
            free_arrays: Vec::new(),
            packed: std::array::from_fn(|_| Vec::new()),
            slots: FxHashMap::default(),
            samples: SampleCache::default(),
            next_id: 1,
            frame: 0,
            retained_bytes: 0,
            frame_bytes: 0,
            upload_bytes: 0,
            new_arrays: Vec::new(),
            retired_arrays: Vec::new(),
            pending_slots: Vec::new(),
            pending: Vec::new(),
            invalidated: false,
            epoch: 0,
            cache_limit: CACHE_BYTES,
            frame_limit: FRAME_BYTES,
            pressure: MemoryPressure::Normal,
            trim_cursor: 0,
        }
    }
}

impl AtlasAllocator {
    pub fn identity(&self) -> AtlasIdentity {
        self.identity
    }

    pub fn begin_frame(&mut self) {
        debug_assert!(self.pending_slots.is_empty());
        self.frame = self.frame.checked_add(1).expect("atlas frame identity exhausted");
        self.frame_bytes = 0;
        self.upload_bytes = 0;
    }

    pub fn frame_bytes(&self) -> u64 {
        self.frame_bytes
    }

    /// Logical capacity of all allocated texture arrays.
    pub fn retained_bytes(&self) -> u64 {
        self.retained_bytes
    }

    /// Changes when a previous binding may have been evicted or overwritten.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn upload_bytes(&self) -> u64 {
        self.upload_bytes
    }

    pub fn new_arrays(&self) -> &[AtlasArray] {
        &self.new_arrays
    }

    pub fn uploads(&self) -> &[AtlasUpload] {
        &self.pending
    }

    pub fn retired_arrays(&mut self) -> impl Iterator<Item = ArrayId> + '_ {
        self.retired_arrays.drain(..)
    }

    /// Check that all regions of a handle are still resident without pinning them.
    /// Call `pin_handle` before a frame can allocate new samples.
    pub fn validate_handle(&self, handle: AtlasHandle) -> Option<&SampleBinding> {
        let slot = self.samples.slots.get(handle.slot as usize)?;
        slot.resident.as_ref().filter(|_| slot.epoch == handle.epoch).map(|sample| &sample.binding)
    }

    /// Keep a resident binding and all of its arrays for the current frame. A stale or
    /// out-of-bounds handle returns `None`. A budget error leaves the binding unpinned.
    pub fn pin_handle(&mut self, handle: AtlasHandle) -> Result<Option<&SampleBinding>, AtlasError> {
        let Some(slot) = self.samples.slots.get_mut(handle.slot as usize).filter(|slot| slot.epoch == handle.epoch) else {
            return Ok(None);
        };
        let Some(sample) = &mut slot.resident else {
            return Ok(None);
        };
        if sample.used != self.frame {
            let indices = sample.arrays.as_slice();
            if indices.len() > 1 {
                // Check the entire tiled binding before pinning any of it.
                let mut bytes = self.frame_bytes;
                for &index in indices {
                    let array = self.arrays[index].as_ref().expect("a resident atlas array");
                    if array.used != self.frame || array.active == 0 {
                        bytes = checked_bytes(bytes, array.bytes, self.frame_limit)?;
                    }
                }
            }
            for &index in indices {
                let array = self.arrays[index].as_mut().expect("a resident atlas array");
                array.pin(self.frame, &mut self.frame_bytes, self.frame_limit)?;
                if let SampleBinding::Glyph(region) = sample.binding
                    && let Some(PackedLayer::Band(band)) = array.layers.get_mut(usize::from(region.layer))
                {
                    let pinned = band.pin(region.origin, NonZeroU64::new(region.id).expect("a live region id"), self.frame);
                    debug_assert!(pinned, "a resident glyph has a band placement");
                }
            }
            sample.used = self.frame;
        }
        Ok(Some(&sample.binding))
    }

    pub fn prepare_samples(&mut self, limits: AtlasLimits, requests: &[DrawSample]) -> Result<Vec<SampleBinding>, AtlasError> {
        self.prepare_samples_with_handles(limits, requests, &[]).map(|(bindings, _)| bindings)
    }

    /// Resolve and pin cache hits first, then allocate misses in request order.
    ///
    /// Hints and returned handles correspond to requests by index. Pass an empty slice
    /// when there are no hints. A hint must come from this allocator and the same raster
    /// key. Absent or stale hints fall back to key lookup. Missing samples have no handle.
    /// Newly placed samples remain provisional until their uploads are committed.
    pub fn prepare_samples_with_handles(
        &mut self,
        limits: AtlasLimits,
        requests: &[DrawSample],
        hints: &[Option<AtlasHandle>],
    ) -> Result<(Vec<SampleBinding>, Vec<Option<AtlasHandle>>), AtlasError> {
        self.prepare(limits, requests, hints, true)
    }

    /// Resolve the frame's samples into warm binding, handle, and miss storage.
    pub fn prepare_samples_into(
        &mut self,
        limits: AtlasLimits,
        requests: &[DrawSample],
        hints: &[Option<AtlasHandle>],
        scratch: &mut AtlasSampleScratch,
    ) -> Result<(), AtlasError> {
        self.prepare_into(limits, requests, hints, true, scratch)
    }

    /// Use the GPU allocator's placement rules for text metrics without copying texels.
    pub(crate) fn measure_glyphs(&mut self, limits: AtlasLimits, requests: &[DrawSample]) -> Option<(Vec<SampleBinding>, u64)> {
        if requests.iter().any(|request| !matches!(request, DrawSample::Glyph(_))) {
            return None;
        }
        self.begin_frame();
        let measured = self.prepare(limits, requests, &[], false).ok().map(|(bindings, _)| (bindings, self.upload_bytes));
        if measured.is_some() {
            self.commit_uploads();
        }
        self.finish_frame();
        self.retired_arrays.clear();
        measured
    }
}

mod placement;
pub use placement::AtlasSampleScratch;

#[cfg(test)]
mod tests;
