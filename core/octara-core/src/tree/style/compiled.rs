//! Retained resolutions of authored presets in a specific cascade context.

use super::{StyleIds, StyleInterner, sensitivity};
use crate::model::style::{CompiledStyle, Inherited, State};
use crate::model::theme::{Breakpoint, ResponsiveBreakpoint};
use crate::tree::NodeId;
use rustc_hash::FxHashMap;
use smallvec::SmallVec;

const CACHE_CAPACITY: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct CompiledKey {
    preset: usize,
    hashes: [u64; 3],
    pub(super) theme_revision: u64,
    pub(super) parent: StyleIds,
    pub(super) state: State,
    pub(super) viewport: (Breakpoint, Option<ResponsiveBreakpoint>, bool),
    pub(super) hairline_scale_bits: u32,
    pub(super) preferences: (bool, bool),
    pub(super) appears_active: bool,
    pub(super) group: Option<(Option<NodeId>, u64)>,
}

impl CompiledKey {
    pub(super) fn new(preset: &'static CompiledStyle, context: CompiledContext) -> Self {
        let CompiledContext { theme_revision, parent, state, viewport, hairline_scale_bits, preferences, appears_active, group } = context;
        Self {
            preset: std::ptr::from_ref(preset).addr(),
            hashes: [preset.layout_hash, preset.visual_hash, preset.text_hash],
            theme_revision,
            parent,
            state,
            viewport,
            hairline_scale_bits,
            preferences,
            appears_active,
            group,
        }
    }
}

pub(super) struct CompiledContext {
    pub(super) theme_revision: u64,
    pub(super) parent: StyleIds,
    pub(super) state: State,
    pub(super) viewport: (Breakpoint, Option<ResponsiveBreakpoint>, bool),
    pub(super) hairline_scale_bits: u32,
    pub(super) preferences: (bool, bool),
    pub(super) appears_active: bool,
    pub(super) group: Option<(Option<NodeId>, u64)>,
}

#[derive(Clone)]
pub(super) struct CachedStyle {
    pub(super) ids: StyleIds,
    pub(super) inherited: Inherited,
    pub(super) missing: SmallVec<[&'static str; 4]>,
    pub(super) scroll_policy: Option<crate::model::scroll::ScrollPolicy>,
}

#[derive(Default)]
pub(crate) struct CompiledCache {
    styles: FxHashMap<CompiledKey, (Inherited, CachedStyle)>,
    sensitivity: FxHashMap<usize, u64>,
    #[cfg(test)]
    pub(super) hits: usize,
}

impl CompiledCache {
    pub(crate) fn sensitivity(&mut self, preset: &'static CompiledStyle) -> u64 {
        let key = std::ptr::from_ref(preset).addr();
        if let Some(&mask) = self.sensitivity.get(&key) {
            return mask;
        }
        if self.sensitivity.len() == CACHE_CAPACITY {
            self.sensitivity.clear();
        }
        let mask = sensitivity::preset(preset);
        self.sensitivity.insert(key, mask);
        mask
    }

    pub(super) fn get(&mut self, key: CompiledKey, from: Inherited) -> Option<CachedStyle> {
        let (cached_from, style) = self.styles.get(&key)?;
        if *cached_from != from {
            return None;
        }
        #[cfg(test)]
        {
            self.hits += 1;
        }
        Some(style.clone())
    }

    pub(super) fn insert(&mut self, key: CompiledKey, from: Inherited, style: &CachedStyle, interner: &mut StyleInterner) {
        if self.styles.len() == CACHE_CAPACITY {
            for (_, (_, cached)) in self.styles.drain() {
                interner.release(cached.ids);
            }
        }
        interner.retain(style.ids);
        if let Some((_, old)) = self.styles.insert(key, (from, style.clone())) {
            interner.release(old.ids);
        }
    }
}
