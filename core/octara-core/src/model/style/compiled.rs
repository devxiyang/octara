//! Typed static style presets.

use super::{StyleCondition, StyleProp};

/// A typed reusable preset with separate declarations for geometry, paint and text.
///
/// Compile-time producers can supply a fingerprint for each declaration slice.
/// Fingerprints accelerate lookup. The tree also verifies preset identity and its
/// resolution context, so hash collisions cannot change the resulting style.
#[derive(Debug)]
pub struct CompiledStyle {
    pub layout_hash: u64,
    pub visual_hash: u64,
    pub text_hash: u64,
    pub layout: &'static [StyleProp],
    pub visual: &'static [StyleProp],
    pub text: &'static [StyleProp],
    pub overrides: &'static [(StyleCondition, &'static [StyleProp])],
}

impl CompiledStyle {
    pub const fn new(
        hashes: [u64; 3],
        layout: &'static [StyleProp],
        visual: &'static [StyleProp],
        text: &'static [StyleProp],
        overrides: &'static [(StyleCondition, &'static [StyleProp])],
    ) -> Self {
        Self { layout_hash: hashes[0], visual_hash: hashes[1], text_hash: hashes[2], layout, visual, text, overrides }
    }

    /// Supplies a stable const fingerprint for a preset's declaration category.
    pub const fn fingerprint(label: &str) -> u64 {
        let mut hash = 0xcbf29ce484222325_u64;
        let mut index = 0;
        while index < label.len() {
            hash = (hash ^ label.as_bytes()[index] as u64).wrapping_mul(0x100000001b3);
            index += 1;
        }
        hash
    }
}

const _: () = assert!(size_of::<Option<&'static CompiledStyle>>() == size_of::<usize>());
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<&'static CompiledStyle>() == 8);
