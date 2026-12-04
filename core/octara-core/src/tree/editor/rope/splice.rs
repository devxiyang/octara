use super::*;

impl EditorRope {
    pub(in super::super) fn replace_authored(&self, mut value: EditorText, removed: Range<usize>, inserted_end: usize) -> Self {
        let inserted = inserted_end - removed.start;
        if self.len() <= CHUNK_BYTES && value.0.len() <= CHUNK_BYTES {
            // The authored binding already supplied the complete leaf. Move
            // its buffer into the rope and keep exactly the same splice metadata.
            let root = (!value.0.is_empty()).then(|| Node::leaf(std::mem::take(&mut value.0)));
            return self.with_splice(root, removed, inserted);
        }
        let replacement = &value.0[removed.start..inserted_end];
        self.replaced(removed, replacement).expect("diff uses valid UTF-8 ranges")
    }

    pub(in super::super) fn replaced(&self, range: Range<usize>, insert: &str) -> Option<Self> {
        if range.start > range.end || !self.is_char_boundary(range.start) || !self.is_char_boundary(range.end) {
            return None;
        }
        if self.range_eq(range.clone(), insert) {
            return Some(self.clone());
        }
        let (before, rest) = split(self.buffer.root.clone(), range.start);
        let (_, after) = split(rest, range.len());
        let middle = (!insert.is_empty()).then(|| build(insert));
        let root = concat(concat(before, middle), after);
        Some(self.with_splice(root, range, insert.len()))
    }

    fn with_splice(&self, root: Link, removed: Range<usize>, inserted: usize) -> Self {
        let edit = RopeEdit { previous: Arc::downgrade(&self.buffer), removed, inserted };
        Self { buffer: Arc::new(Buffer { root, edit: Some(edit), ..Buffer::default() }) }
    }
}
