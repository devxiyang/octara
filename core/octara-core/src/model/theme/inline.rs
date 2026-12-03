//! Fixed-capacity storage for theme overrides.

use std::fmt;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Inline<T, const N: usize> {
    values: [T; N],
    len: usize,
}

impl<T: Copy, const N: usize> Inline<T, N> {
    pub(super) const fn new(empty: T) -> Self {
        Self { values: [empty; N], len: 0 }
    }

    pub(super) fn as_slice(&self) -> &[T] {
        &self.values[..self.len]
    }

    pub(super) fn as_mut_slice(&mut self) -> &mut [T] {
        &mut self.values[..self.len]
    }

    /// Returns false if all slots are in use.
    pub(super) fn push(&mut self, value: T) -> bool {
        let Some(slot) = self.values.get_mut(self.len) else { return false };
        *slot = value;
        self.len += 1;
        true
    }
}

impl<T: Copy + fmt::Debug, const N: usize> fmt::Debug for Inline<T, N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_slice().fmt(f)
    }
}
