use std::collections::{BTreeMap, BTreeSet};

use crate::kernel::TopoSignalSlab;

use crate::runtime::graph::FlushTier;

use super::{NodeKind, ReactiveId, ReactiveWorld};

const TIERS: usize = 4;
const OVERFLOW: u8 = u8::MAX;

#[derive(Default)]
pub(crate) struct SignalTopology {
    slab: TopoSignalSlab<TIERS>,
    deep_depths: BTreeMap<u32, u32>,
    deep_pending: [BTreeSet<(u32, u32)>; TIERS],
}

impl SignalTopology {
    pub(super) fn push(&mut self, kind: NodeKind) -> u32 {
        self.slab.push_node_in(0, kind.tier().map_or(0, |tier| tier as u8))
    }

    pub(super) fn reset(&mut self, index: u32, kind: NodeKind) {
        self.slab.reset_node(index, 0, kind.tier().map_or(0, |tier| tier as u8));
    }

    pub(crate) fn subscribers(&self, index: u32) -> &[u32] {
        self.slab.subscribers(index)
    }

    pub(crate) fn link(&mut self, source: u32, observer: u32) {
        self.slab.add_subscriber(source, observer);
    }

    pub(crate) fn unlink(&mut self, source: u32, observer: u32) {
        let removed = self.slab.remove_subscriber(source, observer);
        debug_assert!(removed);
    }

    pub(crate) fn pop_subscriber(&mut self, source: u32) -> Option<u32> {
        self.slab.pop_subscriber(source)
    }

    pub(crate) fn depth(&self, index: u32) -> u32 {
        match self.slab.depth(index) {
            OVERFLOW => self.deep_depths[&index],
            depth => u32::from(depth),
        }
    }

    // The caller removes the slot from its old queue before changing depth.
    pub(crate) fn set_depth(&mut self, index: u32, depth: u32) {
        let was_deep = self.slab.depth(index) == OVERFLOW;
        if depth >= u32::from(OVERFLOW) {
            self.deep_depths.insert(index, depth);
            self.slab.set_depth(index, OVERFLOW);
        } else {
            if was_deep {
                self.deep_depths.remove(&index);
            }
            self.slab.set_depth(index, depth as u8);
        }
    }

    fn schedule(&mut self, index: u32, tier: FlushTier) {
        if self.slab.depth(index) == OVERFLOW {
            self.deep_pending[tier as usize].insert((self.deep_depths[&index], index));
        } else {
            self.slab.mark_dirty(index);
        }
    }

    fn unschedule(&mut self, index: u32, tier: FlushTier) {
        if self.slab.depth(index) == OVERFLOW {
            self.deep_pending[tier as usize].remove(&(self.deep_depths[&index], index));
        } else {
            self.slab.cancel_dirty(index);
        }
    }

    fn pop(&mut self, tier: FlushTier) -> Option<u32> {
        self.slab.pop_dirty_in(tier as u8).or_else(|| self.deep_pending[tier as usize].pop_first().map(|(_, index)| index))
    }

    fn is_idle(&self) -> bool {
        self.slab.is_idle() && self.deep_pending.iter().all(BTreeSet::is_empty)
    }
}

impl ReactiveWorld {
    /// Removes the next observer in depth order, breaking ties by node slot.
    /// Its owner should evaluate or retire it.
    pub fn next_observer(&mut self, tier: FlushTier) -> Option<ReactiveId> {
        let index = self.topology.pop(tier)?;
        Some(self.id_at(index))
    }

    pub(crate) fn has_pending_observers(&self) -> bool {
        !self.topology.is_idle()
    }

    pub(crate) fn schedule(&mut self, id: ReactiveId) {
        let node = self.hot(id);
        if !node.computing()
            && let Some(tier) = node.kind.tier()
        {
            self.topology.schedule(id.node(), tier);
        }
    }

    pub(crate) fn unschedule(&mut self, id: ReactiveId) {
        if let Some(tier) = self.hot(id).kind.tier() {
            self.topology.unschedule(id.node(), tier);
        }
    }
}
