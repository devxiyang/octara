use octara_model::style::{LayoutStyle, Visual};
use octara_model::text::TextStyle;
use rustc_hash::FxHashMap;
use smallvec::SmallVec;

mod fingerprint;

use fingerprint::Fingerprint;

/// The layout shared by live nodes in this tree.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LayoutStyleId(u32);

/// The appearance shared by live nodes in this tree.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VisualStyleId(u32);

/// The typography shared by live nodes in this tree.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextStyleId(u32);

/// Independent style identities within a tree. A slot can be reused once its last owner releases it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StyleIds {
    pub layout: LayoutStyleId,
    pub visual: VisualStyleId,
    pub text: TextStyleId,
}

const _: () = assert!(std::mem::size_of::<StyleIds>() == 12);

#[derive(Default)]
pub(crate) struct StyleInterner {
    layout: Pool<LayoutStyle>,
    visual: Pool<Visual>,
    text: Pool<TextStyle>,
}

impl StyleInterner {
    pub(crate) fn intern(&mut self, layout: LayoutStyle, visual: Visual, text: TextStyle) -> StyleIds {
        StyleIds {
            layout: LayoutStyleId(self.layout.intern(layout)),
            visual: VisualStyleId(self.visual.intern(visual)),
            text: TextStyleId(self.text.intern(text)),
        }
    }

    pub(crate) fn retain(&mut self, ids: StyleIds) {
        self.layout.retain(ids.layout.0);
        self.visual.retain(ids.visual.0);
        self.text.retain(ids.text.0);
    }

    pub(crate) fn release(&mut self, ids: StyleIds) {
        self.layout.release(ids.layout.0);
        self.visual.release(ids.visual.0);
        self.text.release(ids.text.0);
    }

    /// Transfers ownership of the old handles and skips hashing unchanged categories.
    pub(crate) fn replace(&mut self, ids: StyleIds, layout: LayoutStyle, visual: Visual, text: TextStyle) -> StyleIds {
        StyleIds {
            layout: LayoutStyleId(self.layout.replace(ids.layout.0, layout)),
            visual: VisualStyleId(self.visual.replace(ids.visual.0, visual)),
            text: TextStyleId(self.text.replace(ids.text.0, text)),
        }
    }

    pub(crate) fn layout(&self, id: LayoutStyleId) -> &LayoutStyle {
        self.layout.get(id.0)
    }

    pub(crate) fn visual(&self, id: VisualStyleId) -> &Visual {
        self.visual.get(id.0)
    }

    pub(crate) fn text(&self, id: TextStyleId) -> &TextStyle {
        self.text.get(id.0)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> (usize, usize, usize) {
        (self.layout.len(), self.visual.len(), self.text.len())
    }
}

struct Pool<T> {
    slots: Vec<Slot<T>>,
    free: Option<u32>,
    buckets: FxHashMap<u64, SmallVec<[u32; 1]>>,
}

enum Slot<T> {
    Occupied(Entry<T>),
    Vacant { next: Option<u32> },
}

struct Entry<T> {
    value: T,
    fingerprint: u64,
    refs: u32,
}

impl<T> Default for Pool<T> {
    fn default() -> Self {
        Self { slots: Vec::new(), free: None, buckets: FxHashMap::default() }
    }
}

impl<T: Fingerprint + PartialEq> Pool<T> {
    fn intern(&mut self, value: T) -> u32 {
        let fingerprint = value.fingerprint();
        if let Some(index) = self.buckets.get(&fingerprint).and_then(|bucket| bucket.iter().copied().find(|&i| self.get(i) == &value)) {
            self.retain(index);
            return index;
        }
        let entry = Slot::Occupied(Entry { value, fingerprint, refs: 1 });
        let index = if let Some(index) = self.free {
            let Slot::Vacant { next } = std::mem::replace(&mut self.slots[index as usize], entry) else {
                unreachable!("style free list points to an occupied slot");
            };
            self.free = next;
            index
        } else {
            let index = u32::try_from(self.slots.len()).expect("too many interned styles");
            self.slots.push(entry);
            index
        };
        self.buckets.entry(fingerprint).or_default().push(index);
        index
    }

    fn retain(&mut self, index: u32) {
        let Slot::Occupied(entry) = &mut self.slots[index as usize] else {
            unreachable!("retaining a released style");
        };
        entry.refs = entry.refs.checked_add(1).expect("too many references to an interned style");
    }

    fn release(&mut self, index: u32) {
        let slot = &mut self.slots[index as usize];
        let Slot::Occupied(entry) = slot else {
            unreachable!("releasing a released style");
        };
        entry.refs -= 1;
        if entry.refs == 0 {
            let fingerprint = entry.fingerprint;
            let bucket = self.buckets.get_mut(&fingerprint).expect("missing interned style");
            bucket.retain(|id| *id != index);
            if bucket.is_empty() {
                self.buckets.remove(&fingerprint);
            }
            *slot = Slot::Vacant { next: self.free.replace(index) };
        }
    }

    fn replace(&mut self, index: u32, value: T) -> u32 {
        if self.get(index) == &value {
            return index;
        }
        // A changed value must get a different index while the old index is still live.
        let replacement = self.intern(value);
        self.release(index);
        replacement
    }

    fn get(&self, index: u32) -> &T {
        let Slot::Occupied(entry) = &self.slots[index as usize] else {
            unreachable!("reading a released style");
        };
        &entry.value
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.buckets.values().map(|bucket| bucket.len()).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq)]
    struct Collision(u8);

    impl Fingerprint for Collision {
        fn fingerprint(&self) -> u64 {
            0
        }
    }

    #[test]
    fn collisions_keep_distinct_values_and_release_each_independently() {
        let mut pool = Pool::default();
        let first = pool.intern(Collision(1));
        let second = pool.intern(Collision(2));
        assert_ne!(first, second);
        assert_eq!(pool.intern(Collision(1)), first);
        pool.release(first);
        assert_eq!(pool.get(first), &Collision(1));

        pool.release(first);
        assert_eq!(pool.intern(Collision(3)), first);
        assert_eq!(pool.get(second), &Collision(2));
    }

    #[test]
    fn changed_styles_reuse_slots_without_reusing_the_replaced_identity() {
        let mut pool = Pool::default();
        let mut previous = pool.intern(Collision(0));
        for value in 1..=100 {
            let next = pool.replace(previous, Collision(value));
            assert_ne!(previous, next);
            assert_eq!(pool.get(next), &Collision(value));
            previous = next;
        }
        assert_eq!(pool.replace(previous, Collision(100)), previous);
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.slots.len(), 2);
    }

    #[test]
    fn deduplication_matches_text_float_equality() {
        let mut pool = Pool::default();
        let text = TextStyle::default();
        let initial = pool.intern(text);
        assert_eq!(pool.intern(TextStyle { letter_spacing: -0.0, ..text }), initial);

        let nan = TextStyle { letter_spacing: f32::NAN, ..text };
        assert_ne!(pool.intern(nan), pool.intern(nan));
    }
}
