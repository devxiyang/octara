//! Dirty subtree batches and resize reconciliation.

use super::compute::Compute;
use super::kernel::{LayoutFlags, LayoutKernel, Projection};
#[cfg(feature = "text")]
use super::parallel;
use super::slots::SlotConstraints;
use super::text::LayoutText;
#[cfg(feature = "text")]
use crate::text::{LayoutTextResult, LayoutTextSource, TextEngine};
use octara_core::tree::{NodeId, Tree};
use std::time::Duration;

#[cfg(feature = "text")]
const PARALLEL_MIN: usize = 4;
const IDLE_RESIZE_BUDGET: usize = 8;

#[derive(Clone, Copy)]
pub(super) enum SubtreeInput {
    Slot(SlotConstraints),
    Boundary(taffy::LayoutInput),
}

pub(crate) struct SubtreeWork {
    pub(super) node: NodeId,
    pub(super) input: SubtreeInput,
}

#[cfg(feature = "text")]
#[derive(Clone, Copy)]
struct WorkRow {
    node: NodeId,
    layout: Option<taffy::Layout>,
    deferred: bool,
    touched: bool,
}

#[cfg(feature = "text")]
#[derive(Default)]
pub(super) struct WorkerJournal {
    rows: Vec<WorkRow>,
    scratch: LayoutKernel,
}

#[cfg(feature = "text")]
struct SubtreeBatch {
    journal: WorkerJournal,
    text: LayoutTextResult,
}

// Each worker owns an output journal keyed by the retained node ID.
#[cfg(feature = "text")]
macro_rules! layout_tables {
    ($action:ident) => {
        $action!(meta, caches, boundary_states, boundary_probes, hoisted_oof, hoisted_by, grid_info);
    };
}

impl LayoutKernel {
    pub fn set_live_resize(&mut self, active: bool) {
        self.live_resize = active;
        if active {
            self.resize_deadline = None;
        }
    }

    pub fn begin_resize_reconciliation(&mut self, now: Duration) {
        self.resize_budget =
            if !self.live_resize && self.resize_deadline.is_some_and(|deadline| deadline <= now) { IDLE_RESIZE_BUDGET } else { 0 };
    }

    pub fn resize_reconciliation_deadline(&mut self, now: Duration, interval: Duration) -> Option<Duration> {
        self.resize_deadline = if self.live_resize || self.deferred_resize.is_empty() {
            None
        } else {
            self.resize_deadline.filter(|&deadline| deadline > now).or_else(|| now.checked_add(interval))
        };
        self.resize_deadline
    }

    #[cfg(feature = "paint")]
    pub(crate) fn allows_cold_layout_check(&self) -> bool {
        !self.live_resize && self.deferred_resize.is_empty()
    }

    #[cfg(feature = "text")]
    pub(crate) fn text_resize_deferred(&self, tree: &Tree, node: NodeId) -> bool {
        !self.deferred_resize.is_empty()
            && std::iter::successors(Some(node), |&at| tree.physical_parent(at)).any(|at| self.deferred_resize.contains(&at))
    }

    pub(super) fn clear_deferred_resize(&mut self, node: NodeId) {
        self.deferred_resize.remove(&node);
        if let Some(meta) = self.meta.get_mut(node) {
            meta.flags.remove(LayoutFlags::DEFERRED_RESIZE_DIRTY);
        }
    }

    pub(super) fn finish_subtrees(&mut self, tree: &Tree, text: &mut impl LayoutText, projection: &mut Projection) {
        let mut jobs = std::mem::take(&mut projection.active_subtrees);
        while !projection.subtrees.is_empty() {
            std::mem::swap(&mut jobs, &mut projection.subtrees);
            for work in &jobs {
                self.pending_boundaries.remove(work.node);
                self.clear_deferred_resize(work.node);
                if let SubtreeInput::Slot(constraints) = work.input
                    && self.virtual_slots.insert(work.node, constraints) != Some(constraints)
                {
                    self.caches.remove(work.node);
                }
            }
            #[cfg(feature = "text")]
            let projected = text.compute_parallel_subtrees(self, tree, &jobs);
            #[cfg(not(feature = "text"))]
            let projected = false;
            if !projected {
                let split_boundaries = std::mem::replace(&mut self.split_boundaries, false);
                let mut compute = Compute::new(self, tree, text);
                for work in &jobs {
                    compute.independent(work.node, work.input);
                }
                drop(compute);
                self.split_boundaries = split_boundaries;
            }
            for work in jobs.drain(..) {
                projection.awaiting_subtrees.remove(work.node);
                self.collect_frames(tree, text, work.node, projection);
            }
        }
        projection.active_subtrees = jobs;
    }

    #[cfg(feature = "text")]
    pub(crate) fn compute_parallel_subtrees(&mut self, tree: &Tree, text: &mut TextEngine, jobs: &[SubtreeWork]) -> bool {
        if !self.parallel || jobs.len() < PARALLEL_MIN {
            return false;
        }
        let parts = jobs.len().min(parallel::worker_count());
        if parts < 2 {
            return false;
        }

        let mut start = 0;
        let work = (0..parts).map(|part| {
            let end = start + jobs.len() / parts + usize::from(part < jobs.len() % parts);
            let batch = &jobs[start..end];
            start = end;
            batch
        });
        let source = text.layout_source();
        let mut journals = std::mem::take(&mut self.worker_journals);
        journals.resize_with(journals.len().max(parts), WorkerJournal::default);
        let results = parallel::map(work.zip(journals.drain(..parts)), |(work, journal)| self.compute_batch(tree, source, work, journal));
        #[cfg(test)]
        {
            self.parallel_batches += 1;
        }
        for result in results {
            journals.push(self.merge_batch(text, result));
        }
        self.worker_journals = journals;
        true
    }

    #[cfg(feature = "text")]
    fn compute_batch(&self, tree: &Tree, source: LayoutTextSource<'_>, work: &[SubtreeWork], mut journal: WorkerJournal) -> SubtreeBatch {
        let WorkerJournal { rows, scratch } = &mut journal;
        scratch.reset_worker_scratch(self);
        let mut text = source.fork();
        for root in work {
            for node in tree.subtree(root.node).filter(|&node| self.meta.contains_key(node)) {
                macro_rules! copy {
                    ($($field:ident),*) => {
                        $(if let Some(value) = self.$field.get(node).cloned() {
                            scratch.$field.insert(node, value);
                        })*
                    };
                }
                layout_tables!(copy);
                copy!(layouts, fits, native_sizes);
                if self.deferred_resize.contains(&node) || self.pending_boundaries.contains_key(node) {
                    scratch.deferred_resize.insert(node);
                }
                source.copy_node(node, &mut text);
                rows.push(WorkRow { node, layout: None, deferred: false, touched: false });
            }
            Compute::new(scratch, tree, &mut text).independent(root.node, root.input);
        }
        for row in rows {
            let node = row.node;
            row.deferred = scratch.deferred_resize.contains(&node);
            row.touched = scratch.layout_was_touched(node);
            row.layout = scratch.layouts.remove(node);
            if row.touched
                && tree.is_shown(node)
                && (tree.text(node).is_some() || tree.editor(node).is_some())
                && let Some(layout) = row.layout
            {
                let client = (layout.size.width - layout.border.left - (layout.border.right + layout.scrollbar_size.width)).max(0.0);
                let content = (client - layout.padding.left - layout.padding.right).max(0.0);
                text.warm_layout_presentation(tree, node, content);
            }
        }
        SubtreeBatch { journal, text: source.collect(&text) }
    }

    #[cfg(feature = "text")]
    fn merge_batch(&mut self, text: &mut TextEngine, batch: SubtreeBatch) -> WorkerJournal {
        let SubtreeBatch { mut journal, text: result } = batch;
        let WorkerJournal { rows, scratch } = &mut journal;
        for row in rows.drain(..) {
            let node = row.node;
            if !row.deferred {
                self.clear_deferred_resize(node);
                self.pending_boundaries.remove(node);
            }
            if row.touched {
                self.stamp(node);
            }
            if let Some(layout) = row.layout {
                self.layouts.insert(node, layout);
            } else {
                self.layouts.remove(node);
            }
            macro_rules! merge {
                ($($field:ident),*) => {
                    $(if let Some(value) = scratch.$field.remove(node) {
                        self.$field.insert(node, value);
                    } else {
                        self.$field.remove(node);
                    })*
                };
            }
            layout_tables!(merge);
        }
        self.work.computes += scratch.work.computes;
        text.merge_layout_result(result);
        journal
    }
}
