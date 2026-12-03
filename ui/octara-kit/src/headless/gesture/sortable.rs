//! Keyed row reordering with compositor layout motion.

use std::{collections::HashMap, hash::Hash};

use octara::prelude::{
    BuildCx, DragPayload, DragPreview, DropAxis, DropPosition, El, FlipMode, ReadSignal, ScopedState, StateList, Styled, WriteCx,
};

use super::drag::Droppable;
use crate::headless::core::id::Id;

#[derive(Clone, Debug, PartialEq)]
pub struct SortablePreview<K> {
    pub key: K,
    pub drag: DragPreview,
}

struct ItemKeys<K> {
    next: u64,
    keys: HashMap<u64, K>,
}

/// A drag-to-reorder controller for a mutable keyed list.
///
/// Bind the sibling row elements produced by `each` so a move retains their
/// scopes, focus, and compositor identity.
pub struct Sortable<K, T = ()> {
    id: Id,
    rows: StateList<K, T>,
    axis: DropAxis,
    items: ScopedState<ItemKeys<K>>,
}

impl<K, T> Copy for Sortable<K, T> {}

impl<K, T> Clone for Sortable<K, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<K: Clone + Eq + Hash + 'static, T: 'static> Sortable<K, T> {
    pub fn new(build: &mut BuildCx<'_>, rows: StateList<K, T>, axis: DropAxis) -> Self {
        let items = build.alloc_scoped_state(ItemKeys { next: 0, keys: HashMap::new() });
        Self { id: Id::new(), rows, axis, items }
    }

    /// Attaches pointer and keyboard reordering to an existing row.
    ///
    /// The compositor animates retained rows to their settled positions using clipped FLIP.
    /// Apply a different motion token after this call to customize its timing.
    pub fn item<C>(self, build: &mut BuildCx<'_>, el: El<C>, key: &K) -> El<C> {
        let token = build.read(|read| {
            let items = read.scoped_state_mut(self.items).expect("live sortable");
            let token = items.next;
            items.next = token.checked_add(1).expect("sortable item tokens exhausted");
            items.keys.insert(token, key.clone());
            token
        });
        build.on_cleanup(move |cleanup| {
            cleanup.read(|read| {
                if let Some(items) = read.scoped_state_mut(self.items) {
                    items.keys.remove(&token);
                }
            });
        });

        let kind = self.id.part("sortable");
        let el = el.draggable(DragPayload::new(kind.as_str(), token)).reorder_keys().motion_smooth().flip_mode(FlipMode::Clip);
        let key = key.clone();
        Droppable::new(&[&kind], self.axis).attach(el, move |write, drop| {
            let source = drop.data.as_u64().and_then(|token| write.scoped_state(self.items)?.keys.get(&token)).cloned();
            if let Some(source) = source {
                self.move_item(write, &source, &key, drop.position);
            }
        })
    }

    /// Moves a live key relative to another live key. An inside drop takes the target's prior rank.
    pub fn move_item(self, write: &mut WriteCx<'_>, source: &K, target: &K, position: DropPosition) -> bool {
        let (Some(from), Some(anchor)) = write.read(|read| (read.rank(self.rows, source), read.rank(self.rows, target))) else {
            return false;
        };
        if from == anchor {
            return false;
        }
        let after = position == DropPosition::After || (position == DropPosition::Inside && from < anchor);
        let to = anchor - usize::from(from < anchor) + usize::from(after);
        if from == to {
            return false;
        }
        write.move_row(self.rows, source, to);
        true
    }

    /// Observes the dragged item's business key and preview coordinates inside a window.
    pub fn preview(self, build: &mut BuildCx<'_>) -> ReadSignal<Option<SortablePreview<K>>> {
        let active = build.drag_preview();
        let kind = self.id.part("sortable");
        build.memo(move |read| {
            let drag = read.with(active, |preview| preview.as_ref().filter(|drag| drag.payload.kind.as_ref() == kind).cloned())?;
            let key = read.scoped_state(self.items)?.keys.get(&drag.payload.data.as_u64()?)?.clone();
            Some(SortablePreview { key, drag })
        })
    }
}
