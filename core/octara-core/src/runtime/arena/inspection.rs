use super::{ALIVE, BTreeMap, BTreeSet, NodeKind, ReactiveId, ReactiveWorld};
use crate::model::identity::WindowId;
use crate::runtime::cycle::CycleReceipt;

#[derive(Clone, Default)]
pub struct ReactiveInspection {
    /// Monotonic identity of this captured cycle within the app.
    pub sequence: u64,
    pub receipt: CycleReceipt,
    pub writes: Vec<ReactiveId>,
    pub early_cutoffs: Vec<ReactiveId>,
    pub bindings: Vec<ReactiveId>,
}

pub struct ReactiveInspectionNode {
    pub id: ReactiveId,
    pub kind: NodeKind,
    pub sources: Vec<ReactiveId>,
}

#[derive(Default)]
pub(crate) struct ReactiveTrace {
    sequence: u64,
    pub writes: Vec<ReactiveId>,
    pub early_cutoffs: Vec<ReactiveId>,
    pub bindings: Vec<ReactiveId>,
    last: Option<ReactiveInspection>,
    last_input: BTreeMap<WindowId, ReactiveInspection>,
    pub window: Option<WindowId>,
}

impl ReactiveId {
    /// Process-local identity suitable for printing the dependency graph.
    pub fn inspection_id(self) -> u64 {
        self.0
    }
}

impl ReactiveWorld {
    pub(crate) fn enable_inspection(&mut self) {
        self.inspection.get_or_insert_with(Box::default);
    }

    pub fn inspection_nodes(&self, window: WindowId) -> impl Iterator<Item = ReactiveInspectionNode> + '_ {
        let mut pending: Vec<_> = self
            .hot
            .iter()
            .zip(&self.cold)
            .enumerate()
            .filter(move |(_, (hot, cold))| hot.has_flag(ALIVE) && cold.window.is_none_or(|owner| owner == window))
            .map(|(index, _)| index as u32)
            .collect();
        let mut included: BTreeSet<_> = pending.iter().copied().collect();
        while let Some(index) = pending.pop() {
            for source in &self.cold[index as usize].sources {
                if included.insert(source.id.node()) {
                    pending.push(source.id.node());
                }
            }
        }
        included.into_iter().map(|index| {
            let hot = &self.hot[index as usize];
            let cold = &self.cold[index as usize];
            ReactiveInspectionNode {
                id: hot.id(self.runtime.slot(), index),
                kind: hot.kind,
                sources: cold.sources.iter().map(|source| source.id).collect(),
            }
        })
    }

    pub fn inspected_cycle(&self, window: WindowId) -> Option<&ReactiveInspection> {
        let trace = self.inspection.as_ref()?;
        trace.last_input.get(&window).or(trace.last.as_ref())
    }

    pub(crate) fn finish_inspected_cycle(&mut self, receipt: CycleReceipt, live: impl Fn(WindowId) -> bool) {
        let Some(trace) = &mut self.inspection else { return };
        let window = trace.window.take().filter(|&window| live(window));
        trace.last_input.retain(|&window, _| live(window));
        if trace.writes.is_empty() && trace.early_cutoffs.is_empty() && trace.bindings.is_empty() {
            return;
        }
        let mut cycle = trace.last.take().unwrap_or_default();
        trace.sequence = trace.sequence.checked_add(1).expect("inspection cycle sequence exhausted");
        cycle.sequence = trace.sequence;
        cycle.receipt = receipt;
        cycle.writes.clear();
        cycle.early_cutoffs.clear();
        cycle.bindings.clear();
        std::mem::swap(&mut cycle.writes, &mut trace.writes);
        std::mem::swap(&mut cycle.early_cutoffs, &mut trace.early_cutoffs);
        std::mem::swap(&mut cycle.bindings, &mut trace.bindings);
        if let Some(window) = window {
            trace.last_input.insert(window, cycle.clone());
        }
        trace.last = Some(cycle);
    }
}
