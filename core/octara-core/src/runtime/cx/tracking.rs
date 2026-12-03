use smallvec::SmallVec;

use crate::runtime::arena::{ReactiveHot, ReactiveId, ReactiveWorld, Source, SourcePosition};

/// Saves a source's previous lookup position so nested pulls can track the
/// same slot without overwriting the surrounding computation's lookup.
#[derive(Default)]
pub(crate) struct TrackedSources {
    pub(crate) entries: SmallVec<[Source; 4]>,
    previous: SmallVec<[SourcePosition; 4]>,
}

impl TrackedSources {
    pub(super) fn record(&mut self, id: ReactiveId, node: &mut ReactiveHot, reader: u32, fixed: bool) {
        let position = node.source_position;
        if position.reader == reader {
            let entry = &mut self.entries[position.index as usize];
            *entry = Source::new(id, node.revision, entry.fixed() || fixed);
        } else {
            let index = u32::try_from(self.entries.len()).expect("tracked sources exhausted");
            self.previous.push(position);
            self.entries.push(Source::new(id, node.revision, fixed));
            node.source_position = SourcePosition { reader, index };
        }
    }

    pub(crate) fn restore(&mut self, world: &mut ReactiveWorld) {
        for (source, position) in self.entries.drain(..).zip(self.previous.drain(..)) {
            world.hot_mut(source.id).source_position = position;
        }
    }
}
