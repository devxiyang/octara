//! Stable, dense texture indices for retained native draw payloads.

use super::{ArrayId, Draw};
use rustc_hash::FxHashMap;
use std::num::NonZeroU64;

/// Native atlas arrays currently use at most two layers. The GPU payload
/// stores the texture index alongside that layer without increasing its stride.
pub const MAX_TEXTURE_INDICES: usize = 1 << 15;
pub(crate) const TEXTURE_SHIFT: u32 = 1;
pub const BINDLESS_ARRAY: ArrayId = ArrayId(NonZeroU64::MAX);

pub struct TextureIndices {
    limit: usize,
    by_array: FxHashMap<ArrayId, u32>,
    slots: Vec<Option<ArrayId>>,
    free: Vec<u32>,
}

impl Default for TextureIndices {
    fn default() -> Self {
        Self::with_limit(MAX_TEXTURE_INDICES)
    }
}

impl TextureIndices {
    pub fn with_limit(limit: usize) -> Self {
        Self { limit: limit.min(MAX_TEXTURE_INDICES), by_array: FxHashMap::default(), slots: Vec::new(), free: Vec::new() }
    }

    /// Keep a slot stable from allocation through retirement. In-flight
    /// descriptor tables are snapshots and may still reference the old array.
    pub fn insert(&mut self, array: ArrayId) -> Option<u32> {
        if let Some(&index) = self.by_array.get(&array) {
            return Some(index);
        }
        if self.free.is_empty() && self.slots.len() == self.limit {
            return None;
        }
        let index = self.free.pop().unwrap_or_else(|| {
            let index = u32::try_from(self.slots.len()).expect("texture index exhausted");
            self.slots.push(None);
            index
        });
        self.slots[index as usize] = Some(array);
        self.by_array.insert(array, index);
        Some(index)
    }

    pub fn remove(&mut self, array: ArrayId) {
        if let Some(index) = self.by_array.remove(&array) {
            self.slots[index as usize] = None;
            self.free.push(index);
        }
    }

    pub fn get(&self, array: ArrayId) -> Option<u32> {
        self.by_array.get(&array).copied()
    }

    pub fn slots(&self) -> &[Option<ArrayId>] {
        &self.slots
    }

    pub fn clear(&mut self) {
        self.by_array.clear();
        self.slots.clear();
        self.free.clear();
    }
}

static IMAGE: Draw = Draw::Image(BINDLESS_ARRAY);
static GLYPH: Draw = Draw::Glyph(BINDLESS_ARRAY);

pub(crate) fn draw_state<'a>(draw: &'a Draw, indices: Option<&TextureIndices>) -> &'a Draw {
    let index = |array| indices.and_then(|indices| indices.get(array)).is_some();
    match *draw {
        Draw::Image(array) if index(array) => &IMAGE,
        Draw::Glyph(array) if index(array) => &GLYPH,
        _ => draw,
    }
}
