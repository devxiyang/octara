use super::{CurveChunk, FontInstanceKey, GlyphHintMode, GlyphPixels, HintSpec, device::DeviceOwner};
use crate::{
    bitmap::ColorStrikes,
    color_glyph::{self, ColorRequest},
    curves::{CurveBuf, OutlineFont, SharedGlyphStyles},
    frame::{CurveBand, QuadraticBezier},
};
use octara_core::model::image::Sample;
use skrifa::{
    FontRef,
    instance::{LocationRef, NormalizedCoord},
    outline::HintingInstance,
};
use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const MAX_OUTLINES: usize = 65_536;
const MAX_OUTLINE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone)]
pub(super) enum PreparedGlyph {
    Missing,
    Outline(Arc<CurveChunk>),
    Mask { pixels: Arc<[u8]>, pixel: GlyphPixels, bounds: [f32; 4] },
    Image { image: Sample, bounds: [f32; 4], uses_foreground: bool, color_glyph: bool },
}

#[derive(Clone)]
pub(super) enum CachedGlyph {
    Prepared(PreparedGlyph),
    Uncached,
}

impl CachedGlyph {
    fn bytes(&self) -> usize {
        match self {
            Self::Prepared(glyph) => glyph.bytes(),
            Self::Uncached => 0,
        }
    }
}

impl PreparedGlyph {
    pub(super) fn uses_foreground(&self) -> bool {
        matches!(self, Self::Image { uses_foreground: true, .. })
    }

    fn bytes(&self) -> usize {
        // Include reserved storage, since the cache retains the allocations and their unused capacity.
        match self {
            Self::Missing => 0,
            Self::Outline(chunk) => {
                let curves = &chunk.curves;
                size_of::<CurveChunk>()
                    + curves.curves.capacity() * size_of::<QuadraticBezier>()
                    + curves.bands.capacity() * size_of::<CurveBand>()
                    + curves.indices.capacity() * size_of::<u32>()
            }
            Self::Mask { pixels, .. } => pixels.len(),
            Self::Image { image, .. } => image.frame().rgba.len(),
        }
    }
}

pub(super) struct Face<'a> {
    outline: Option<OutlineFont<'a>>,
    color: Option<ColorStrikes<'a>>,
    face: Option<FontRef<'a>>,
    coords: &'a [i16],
    hinters: RefCell<HintCache>,
}

type HintCache = HashMap<(u16, GlyphHintMode), Option<HintingInstance>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct GlyphCacheKey {
    pub glyph: u32,
    pub spec: Option<HintSpec>,
    pub color: Option<ColorRequest>,
}

impl GlyphCacheKey {
    pub(super) fn shared_color(self) -> Self {
        Self { color: self.color.map(|color| ColorRequest { foreground: None, ..color }), ..self }
    }
}

impl<'a> Face<'a> {
    pub(super) fn new(font: &'a FontInstanceKey) -> Self {
        let face = FontRef::from_index(font.face.data.as_ref(), font.face.index).ok();
        Self {
            outline: OutlineFont::from_face(&font.face, &font.coords, font.embolden, font.skew),
            color: face.as_ref().and_then(ColorStrikes::new),
            face,
            coords: &font.coords,
            hinters: RefCell::default(),
        }
    }

    pub(super) fn with_styles(mut self, styles: SharedGlyphStyles) -> Self {
        if let Some(outline) = &mut self.outline {
            outline.use_styles(styles);
        }
        self
    }

    pub(super) fn glyph(&self, key: GlyphCacheKey) -> PreparedGlyph {
        if let (Some(color), Some(face)) = (key.color, &self.face) {
            let coords: Vec<_> = self.coords.iter().copied().map(NormalizedCoord::from_bits).collect();
            if let Some((glyph, uses_foreground)) = color_glyph::render(face, key.glyph, LocationRef::new(&coords), color) {
                return PreparedGlyph::Image { image: glyph.image.sample(), bounds: glyph.bounds, uses_foreground, color_glyph: true };
            }
        }
        if let Some(bitmap) = self.color.as_ref().and_then(|color| color.read(key.glyph)) {
            return PreparedGlyph::Image {
                image: bitmap.image.sample(),
                bounds: bitmap.bounds,
                uses_foreground: false,
                color_glyph: false,
            };
        }
        let Some(outline) = &self.outline else { return PreparedGlyph::Missing };
        if let Some(spec) = key.spec {
            let mut hinters = self.hinters.borrow_mut();
            let hinter = hinters.entry((spec.ppem_px, spec.mode)).or_insert_with(|| outline.hinter(spec.ppem_px, spec.mode));
            if let Some((pixels, pixel, bounds)) = outline.mask(key.glyph, spec, hinter.as_ref()) {
                return PreparedGlyph::Mask { pixels: pixels.into(), pixel, bounds };
            }
        }
        let mut curves = CurveBuf::default();
        let Some(range) = curves.add_glyph(outline, key.glyph) else { return PreparedGlyph::Missing };
        PreparedGlyph::Outline(Arc::new(CurveChunk { curves, range }))
    }
}

pub(super) type MissingGlyphs = HashMap<FontInstanceKey, BTreeSet<GlyphCacheKey>>;

/// Pure outline work that a host can run on a utility worker.
#[derive(Clone)]
pub struct OutlineRequest {
    pub(super) device_gen: u64,
    pub(super) owner: DeviceOwner,
    pub(super) glyphs: Arc<MissingGlyphs>,
    installed: Arc<AtomicBool>,
}

impl OutlineRequest {
    pub fn device_generation(&self) -> u64 {
        self.device_gen
    }

    pub(super) fn new(device_gen: u64, owner: DeviceOwner, glyphs: MissingGlyphs) -> Self {
        Self { device_gen, owner, glyphs: Arc::new(glyphs), installed: Arc::new(AtomicBool::new(false)) }
    }

    pub(super) fn is_installed(&self) -> bool {
        self.installed.load(Ordering::Acquire)
    }

    pub fn prepare(&self) -> OutlineBatch {
        let mut cache = OutlineCache::default();
        for (font, glyphs) in self.glyphs.iter() {
            let mut face = Face::new(font);
            if glyphs.iter().any(|key| key.spec.is_some_and(|spec| spec.mode != GlyphHintMode::None))
                && let Some(owner) = self.owner.upgrade()
            {
                face = face.with_styles(owner.lock().unwrap().styles(font));
            }
            for &glyph in glyphs {
                cache.insert(font, glyph, face.glyph(glyph));
            }
        }
        OutlineBatch { device_gen: self.device_gen, owner: self.owner.clone(), cache, installed: self.installed.clone() }
    }
}

/// Bounded CPU contours or embedded bitmaps produced by one extraction job.
pub struct OutlineBatch {
    pub(super) device_gen: u64,
    pub(super) owner: DeviceOwner,
    pub(super) cache: OutlineCache,
    pub(super) installed: Arc<AtomicBool>,
}

#[derive(Default)]
pub(super) struct OutlineCache {
    fonts: HashMap<Arc<FontInstanceKey>, HashMap<GlyphCacheKey, CachedGlyph>>,
    font_blobs: HashMap<(usize, usize), usize>,
    order: VecDeque<(Arc<FontInstanceKey>, GlyphCacheKey)>,
    bytes: usize,
    evicted: bool,
}

impl OutlineCache {
    pub(super) fn near_capacity(&self) -> bool {
        self.evicted || self.order.len() >= MAX_OUTLINES * 3 / 4 || self.bytes >= MAX_OUTLINE_BYTES * 3 / 4
    }

    pub(super) fn accepts_font(font: &FontInstanceKey) -> bool {
        font_bytes(font) <= MAX_OUTLINE_BYTES
    }

    pub(super) fn get(&self, font: &FontInstanceKey, glyph: GlyphCacheKey) -> Option<&CachedGlyph> {
        let entries = self.fonts.get(font)?;
        entries.get(&glyph).or_else(|| entries.get(&glyph.shared_color()))
    }

    pub(super) fn insert(&mut self, font: &FontInstanceKey, glyph: GlyphCacheKey, value: PreparedGlyph) {
        self.insert_cached(font, glyph, CachedGlyph::Prepared(value));
    }

    fn insert_cached(&mut self, font: &FontInstanceKey, glyph: GlyphCacheKey, mut value: CachedGlyph) {
        let glyph = if matches!(&value, CachedGlyph::Prepared(glyph) if glyph.uses_foreground()) { glyph } else { glyph.shared_color() };
        if self.get(font, glyph).is_some() || !Self::accepts_font(font) {
            return;
        }
        let blob = font_blob(font);
        let instance_bytes = font_instance_bytes(font);
        let mut bytes = value.bytes();
        if bytes > MAX_OUTLINE_BYTES - font_bytes(font) {
            value = CachedGlyph::Uncached;
            bytes = 0;
        }
        loop {
            let new_font = !self.fonts.contains_key(font);
            let font_added = if new_font { instance_bytes + if self.font_blobs.contains_key(&blob) { 0 } else { blob.1 } } else { 0 };
            let added = bytes + font_added;
            if self.order.len() < MAX_OUTLINES && self.bytes <= MAX_OUTLINE_BYTES - added {
                self.bytes += added;
                break;
            }
            self.evict_oldest();
        }
        let font = if let Some((font, _)) = self.fonts.get_key_value(font) {
            font.clone()
        } else {
            *self.font_blobs.entry(blob).or_default() += 1;
            Arc::new(font.clone())
        };
        self.fonts.entry(font.clone()).or_default().insert(glyph, value);
        self.order.push_back((font, glyph));
    }

    fn evict_oldest(&mut self) {
        self.evicted = true;
        let (font, glyph) = self.order.pop_front().expect("the outline cache contains a resident glyph");
        let glyphs = self.fonts.get_mut(&font).expect("the outline cache contains the ordered font");
        self.bytes -= glyphs.remove(&glyph).expect("the outline cache contains the ordered glyph").bytes();
        if glyphs.is_empty() {
            self.fonts.remove(&font);
            self.bytes -= font_instance_bytes(&font);
            let blob = font_blob(&font);
            let references = self.font_blobs.get_mut(&blob).expect("font blob retained by the outline cache");
            *references -= 1;
            if *references == 0 {
                self.font_blobs.remove(&blob);
                self.bytes -= blob.1;
            }
        }
    }

    pub(super) fn extend(&mut self, batch: Self) {
        self.evicted |= batch.evicted;
        for (font, glyph) in batch.order {
            self.insert_cached(&font, glyph, batch.fonts[&font][&glyph].clone());
        }
    }
}

fn font_blob(font: &FontInstanceKey) -> (usize, usize) {
    let data = font.face.data.as_ref();
    (data.as_ptr().addr(), data.len())
}

fn font_instance_bytes(font: &FontInstanceKey) -> usize {
    font.coords.capacity() * size_of::<i16>() + size_of::<FontInstanceKey>()
}

fn font_bytes(font: &FontInstanceKey) -> usize {
    font.face.data.len().saturating_add(font_instance_bytes(font))
}

#[cfg(test)]
mod tests {
    use super::*;
    use octara_core::model::paint::{FontFace, FontId};

    #[test]
    fn variations_share_the_font_blob_budget_until_the_last_instance_is_evicted() {
        let font = FontInstanceKey {
            face: FontFace { id: FontId(1), data: Arc::<[u8]>::from(vec![0; 8 * 1024 * 1024]).into(), index: 0 },
            coords: Vec::new(),
            embolden: false,
            skew: 0.0,
        };
        let mut cache = OutlineCache::default();
        let key = GlyphCacheKey { glyph: 1, spec: None, color: None };
        for coordinate in 0..10 {
            let mut instance = font.clone();
            instance.coords = vec![coordinate];
            cache.insert(&instance, key, PreparedGlyph::Missing);
        }
        assert_eq!(cache.font_blobs.len(), 1);
        assert_eq!(cache.order.len(), 10);
        assert!(!cache.near_capacity());
        for _ in 0..9 {
            cache.evict_oldest();
        }
        assert!(cache.bytes > 8 * 1024 * 1024);
        cache.evict_oldest();
        assert!(cache.font_blobs.is_empty());
        assert_eq!(cache.bytes, 0);
    }
}
