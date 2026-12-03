//! Pass-local expressions returned to Taffy as opaque integer handles.

use smallvec::SmallVec;
use std::cell::RefCell;
use taffy::CalcHandle;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct CalcTerm {
    pct: f32,
    px: f32,
}

pub(super) type CalcTerms = SmallVec<[CalcTerm; 16]>;

#[derive(Default)]
pub(super) struct CalcArena(RefCell<CalcTerms>);

impl CalcArena {
    pub(super) fn new(mut terms: CalcTerms) -> Self {
        terms.clear();
        Self(RefCell::new(terms))
    }

    pub(super) fn take(&mut self) -> CalcTerms {
        std::mem::take(self.0.get_mut())
    }

    pub(super) fn length(&self, pct: f32, px: f32) -> taffy::LengthPercentage {
        let mut terms = self.0.borrow_mut();
        let term = CalcTerm { pct, px };
        if terms.last() != Some(&term) {
            terms.push(term);
        }
        // Taffy reserves the low three bits as a tag. Integer handles are supported
        // on both pointer widths, and stay valid when the backing store grows.
        taffy::LengthPercentage::calc(CalcHandle::from_bits((terms.len() as u64) << 3))
    }

    pub(super) fn resolve(&self, value: CalcHandle, basis: f32) -> f32 {
        let slot = (value.to_bits() >> 3) as usize - 1;
        let CalcTerm { pct, px } = self.0.borrow()[slot];
        pct * basis + px
    }
}
