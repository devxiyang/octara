use super::{CurveChunk, FontInstanceKey, device::DeviceOwner};
use crate::{
    bitmap::ColorStrikes,
    curves::{CurveBuf, OutlineFont},
    frame::{CurveBand, QuadraticBezier},
};
use octara_core::model::image::Sample;
use skrifa::FontRef;
use std::{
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
    Image { image: Sample, bounds: [f32; 4] },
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
            Self::Image { image, .. } => image.frame().rgba.len(),
        }
    }
}

pub(super) struct Face<'a> {
    outline: Option<OutlineFont<'a>>,
    color: Option<ColorStrikes<'a>>,
}

impl<'a> Face<'a> {
    pub(super) fn new(font: &'a FontInstanceKey) -> Self {
        Self {
            outline: OutlineFont::from_face(&font.face, &font.coords, font.embolden, font.skew),
            color: FontRef::from_index(font.face.data.as_ref(), font.face.index).ok().and_then(|font| ColorStrikes::new(&font)),
        }
    }

    pub(super) fn glyph(&self, glyph_id: u32) -> PreparedGlyph {
        if let Some(bitmap) = self.color.as_ref().and_then(|color| color.read(glyph_id)) {
            return PreparedGlyph::Image { image: bitmap.image.sample(), bounds: bitmap.bounds };
        }
        let mut curves = CurveBuf::default();
        let Some(range) = self.outline.as_ref().and_then(|outline| curves.add_glyph(outline, glyph_id)) else {
            return PreparedGlyph::Missing;
        };
        PreparedGlyph::Outline(Arc::new(CurveChunk { curves, range }))
    }
}

pub(super) type MissingGlyphs = HashMap<FontInstanceKey, BTreeSet<u32>>;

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
            let face = Face::new(font);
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
    fonts: HashMap<Arc<FontInstanceKey>, HashMap<u32, CachedGlyph>>,
    order: VecDeque<(Arc<FontInstanceKey>, u32)>,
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

    pub(super) fn get(&self, font: &FontInstanceKey, glyph: u32) -> Option<&CachedGlyph> {
        self.fonts.get(font)?.get(&glyph)
    }

    pub(super) fn insert(&mut self, font: &FontInstanceKey, glyph: u32, value: PreparedGlyph) {
        self.insert_cached(font, glyph, CachedGlyph::Prepared(value));
    }

    fn insert_cached(&mut self, font: &FontInstanceKey, glyph: u32, mut value: CachedGlyph) {
        if self.get(font, glyph).is_some() || !Self::accepts_font(font) {
            return;
        }
        let font_bytes = font_bytes(font);
        let mut bytes = value.bytes();
        if bytes > MAX_OUTLINE_BYTES - font_bytes {
            value = CachedGlyph::Uncached;
            bytes = 0;
        }
        loop {
            let new_font = !self.fonts.contains_key(font);
            let added = bytes + if new_font { font_bytes } else { 0 };
            if self.order.len() < MAX_OUTLINES && self.bytes <= MAX_OUTLINE_BYTES - added {
                self.bytes += added;
                break;
            }
            self.evict_oldest();
        }
        let font = self.fonts.get_key_value(font).map_or_else(|| Arc::new(font.clone()), |(font, _)| font.clone());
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
            self.bytes -= font_bytes(&font);
        }
    }

    pub(super) fn extend(&mut self, batch: Self) {
        self.evicted |= batch.evicted;
        for (font, glyph) in batch.order {
            self.insert_cached(&font, glyph, batch.fonts[&font][&glyph].clone());
        }
    }
}

fn font_bytes(font: &FontInstanceKey) -> usize {
    font.face.data.len().saturating_add(font.coords.len() * size_of::<i16>()).saturating_add(size_of::<FontInstanceKey>())
}
