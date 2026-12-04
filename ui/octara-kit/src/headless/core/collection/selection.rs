use octara::prelude::*;

use crate::headless::core::control::Control;

/// A controlled or scope-owned selection containing business keys.
pub enum SelectionModel<K> {
    Single(Binding<Option<K>>),
    Multiple(Binding<Vec<K>>),
}

impl<K> Copy for SelectionModel<K> {}

impl<K> Clone for SelectionModel<K> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<K: Clone + PartialEq + 'static> SelectionModel<K> {
    pub fn single(b: &mut BuildCx<'_>, value: impl Into<Control<Option<K>>>) -> Self {
        Self::Single(value.into().bind(b))
    }

    pub fn multiple(b: &mut BuildCx<'_>, value: impl Into<Control<Vec<K>>>) -> Self {
        Self::Multiple(value.into().bind(b))
    }

    pub fn is_multiple(self) -> bool {
        matches!(self, Self::Multiple(_))
    }

    pub fn contains(self, r: &mut ReadCx<'_>, key: &K) -> bool {
        match self {
            Self::Single(value) => r.with(value, |value| value.as_ref() == Some(key)),
            Self::Multiple(value) => r.with(value, |value| value.contains(key)),
        }
    }

    pub fn keys(self, r: &mut ReadCx<'_>) -> Vec<K> {
        match self {
            Self::Single(value) => r.get(value).into_iter().collect(),
            Self::Multiple(value) => r.get(value),
        }
    }

    /// Proposes a single selection or toggles a key in a multiple selection.
    pub fn select(self, w: &mut WriteCx<'_>, key: K) {
        match self {
            Self::Single(value) => {
                if !w.read(|r| self.contains(r, &key)) {
                    w.set(value, Some(key));
                }
            }
            Self::Multiple(value) => {
                let mut selected = w.get(value);
                if selected.contains(&key) {
                    selected.retain(|selected| selected != &key);
                } else {
                    selected.push(key);
                }
                w.set(value, selected);
            }
        }
    }
}
