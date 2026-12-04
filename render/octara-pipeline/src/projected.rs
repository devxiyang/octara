//! Retained projection tables with separate cycle undo and per-round diff journals.

use octara_core::model::identity::EntityMap;
use octara_core::tree::{DirtyBitmap, NodeId};

/// Each slot has one active generation, with all displaced values retained for rollback.
pub(crate) struct DenseProjected<T> {
    entries: EntityMap<T>,
    undo_log: Vec<(NodeId, Option<T>)>,
    undo_recorded: DirtyBitmap,
    stage_log: Vec<(NodeId, Option<T>)>,
    stage_recorded: DirtyBitmap,
    recording: bool,
    recording_stage: bool,
}

impl<T> Default for DenseProjected<T> {
    fn default() -> Self {
        Self {
            entries: EntityMap::new(),
            undo_log: Vec::new(),
            undo_recorded: DirtyBitmap::default(),
            stage_log: Vec::new(),
            stage_recorded: DirtyBitmap::default(),
            recording: false,
            recording_stage: false,
        }
    }
}

impl<T> DenseProjected<T> {
    pub(crate) fn begin(&mut self) {
        self.recording = true;
    }

    pub(crate) fn begin_stage(&mut self) {
        self.begin();
        self.recording_stage = true;
        self.stage_log.clear();
        self.stage_recorded.clear();
    }

    #[cfg(feature = "paint")]
    pub(crate) fn is_recording(&self) -> bool {
        self.recording
    }

    pub(crate) fn get(&self, node: NodeId) -> Option<&T> {
        self.entries.get(node)
    }

    pub(crate) fn contains_key(&self, node: NodeId) -> bool {
        self.entries.contains_key(node)
    }

    #[cfg(feature = "a11y")]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(any(feature = "a11y", all(test, feature = "text")))]
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[cfg(any(feature = "text", test))]
    pub(crate) fn iter(&self) -> impl Iterator<Item = (NodeId, &T)> {
        self.entries.iter()
    }

    #[cfg(feature = "text")]
    pub(crate) fn keys(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.entries.keys()
    }

    pub(crate) fn undo_keys(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.undo_log.iter().map(|&(node, _)| node)
    }

    pub(crate) fn before_stage(&self, node: NodeId) -> Option<&T> {
        if self.undo_recorded.contains(&node) {
            return self.undo_log.iter().find(|(candidate, _)| *candidate == node)?.1.as_ref();
        }
        self.entries.get(node)
    }

    pub(crate) fn stage_changes(&self) -> impl Iterator<Item = (NodeId, Option<&T>)> {
        self.stage_log.iter().map(|(node, old)| (*node, old.as_ref()))
    }

    fn insert_unlogged(&mut self, node: NodeId, value: T) -> Option<T> {
        self.entries.insert(node, value)
    }

    fn remove_unlogged(&mut self, node: NodeId) -> Option<T> {
        self.entries.remove(node)
    }

    pub(crate) fn commit(&mut self) {
        self.undo_log.clear();
        self.undo_recorded.clear();
        self.stage_log.clear();
        self.stage_recorded.clear();
        self.recording = false;
        self.recording_stage = false;
    }

    pub(crate) fn rollback(&mut self) {
        while let Some((node, old)) = self.undo_log.pop() {
            match old {
                Some(value) => self.insert_unlogged(node, value),
                None => self.remove_unlogged(node),
            };
        }
        self.commit();
    }
}

impl<T: Clone> DenseProjected<T> {
    pub(crate) fn insert(&mut self, node: NodeId, value: T) {
        if node.is_synthetic() {
            return;
        }
        if let Some((previous, _)) = self.entries.get_at(node.index())
            && previous != node
        {
            if previous.generation() > node.generation() {
                return;
            }
            self.remove(previous);
        }
        let old = self.insert_unlogged(node, value);
        self.record(node, old);
    }

    pub(crate) fn remove(&mut self, node: NodeId) -> bool {
        let Some(old) = self.remove_unlogged(node) else { return false };
        self.record(node, Some(old));
        true
    }

    #[cfg(any(feature = "text", test))]
    pub(crate) fn get_mut(&mut self, node: NodeId) -> Option<&mut T> {
        if (self.recording && !self.undo_recorded.contains(&node)) || (self.recording_stage && !self.stage_recorded.contains(&node)) {
            let old = self.entries.get(node)?.clone();
            self.record(node, Some(old));
        }
        self.entries.get_mut(node)
    }

    fn record(&mut self, node: NodeId, old: Option<T>) {
        let undo = self.recording && self.undo_recorded.insert(node);
        let stage = self.recording_stage && self.stage_recorded.insert(node);
        match (undo, stage) {
            (true, true) => {
                self.stage_log.push((node, old.clone()));
                self.undo_log.push((node, old));
            }
            (true, false) => self.undo_log.push((node, old)),
            (false, true) => self.stage_log.push((node, old)),
            (false, false) => {}
        }
    }
}

impl<T: Clone + PartialEq> DenseProjected<T> {
    pub(crate) fn set(&mut self, node: NodeId, value: Option<T>) -> bool {
        if self.entries.get(node) == value.as_ref() {
            return false;
        }
        match value {
            Some(value) => {
                self.insert(node, value);
                self.entries.contains_key(node)
            }
            None => self.remove(node),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacing_a_live_generation_preserves_its_value_for_rollback() {
        let first = NodeId::new(1, 1).unwrap();
        let mut table = DenseProjected::default();
        table.insert(first, 10);
        let second = first.next_generation().unwrap();
        table.begin_stage();
        table.insert(second, 20);
        assert!(!table.set(first, Some(30)), "a stale key must not replace a newer generation");
        assert_eq!(table.stage_changes().collect::<Vec<_>>(), [(first, Some(&10)), (second, None)]);
        table.rollback();
        assert_eq!(table.get(first), Some(&10));
        assert!(!table.contains_key(second));

        table.begin();
        table.insert(second, 40);
        table.commit();
        assert_eq!(table.get(second), Some(&40));
        assert!(!table.contains_key(first));
    }

    #[test]
    fn journal_restores_the_cycle_start_across_rounds_and_slot_reuse() {
        let a = NodeId::new(1, 1).unwrap();
        let mut table = DenseProjected::default();
        table.insert(a, 10);
        table.begin_stage();
        assert_eq!(table.get_mut(a), Some(&mut 10));
        table.insert(a, 20);
        assert_eq!(table.stage_changes().collect::<Vec<_>>(), [(a, Some(&10))]);
        table.begin_stage();
        table.remove(a);
        let b = a.next_generation().unwrap();
        table.insert(b, 30);
        assert_eq!(table.stage_changes().collect::<Vec<_>>(), [(a, Some(&20)), (b, None)]);
        table.rollback();
        assert_eq!(table.iter().collect::<Vec<_>>(), [(a, &10)]);
        assert!(table.stage_changes().next().is_none());
    }
}
