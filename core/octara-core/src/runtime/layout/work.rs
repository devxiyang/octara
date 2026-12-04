//! Dirty subtree batches and resize reconciliation.

use super::compute::Compute;
use super::kernel::{LayoutFlags, LayoutKernel, Projection};
#[cfg(feature = "layout-workers")]
use super::parallel;
use super::slots::SlotConstraints;
use super::text::LayoutText;
#[cfg(feature = "layout-workers")]
use super::text::TextMeasure;
use crate::tree::{NodeId, Tree};
use std::time::Duration;

#[cfg(feature = "layout-workers")]
const PARALLEL_MIN: usize = 4;
const IDLE_RESIZE_BUDGET: usize = 8;

#[derive(Clone, Copy)]
pub(super) enum SubtreeInput {
    Slot(SlotConstraints),
    Boundary(taffy::LayoutInput),
}

pub struct SubtreeWork {
    pub(super) node: NodeId,
    pub(super) input: SubtreeInput,
}

#[cfg(feature = "layout-workers")]
#[derive(Clone, Copy)]
struct WorkRow {
    node: NodeId,
    layout: Option<taffy::Layout>,
    deferred: bool,
    touched: bool,
}

#[cfg(feature = "layout-workers")]
#[derive(Default)]
pub(super) struct WorkerJournal {
    rows: Vec<WorkRow>,
    scratch: LayoutKernel,
}

#[cfg(feature = "layout-workers")]
struct SubtreeBatch<T> {
    journal: WorkerJournal,
    text: T,
}

#[doc(hidden)]
#[cfg(feature = "layout-workers")]
pub trait ParallelLayoutText: LayoutText + Sized {
    type Worker<'a>: LayoutWorker<Text = Self, Result = Self::Result> + 'a
    where
        Self: 'a;
    type Result: Send + 'static;

    fn layout_source(&self) -> Self::Worker<'_>;
    fn merge_layout_result(&mut self, result: Self::Result);
    fn warm_layout_presentation(&mut self, tree: &Tree, node: NodeId, content_width: f32);
}

#[doc(hidden)]
#[cfg(feature = "layout-workers")]
pub trait LayoutWorker: Copy + Sync {
    type Text: TextMeasure;
    type Result;

    fn fork(self) -> Self::Text;
    fn copy_node(self, node: NodeId, target: &mut Self::Text);
    fn collect(self, fork: &Self::Text) -> Self::Result;
}

// Each worker owns an output journal keyed by the retained node ID.
#[cfg(feature = "layout-workers")]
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

    #[doc(hidden)]
    pub fn allows_cold_layout_check(&self) -> bool {
        !self.live_resize && self.deferred_resize.is_empty()
    }

    #[cfg(feature = "layout-workers")]
    #[doc(hidden)]
    pub fn text_resize_deferred(&self, tree: &Tree, node: NodeId) -> bool {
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
            #[cfg(feature = "layout-workers")]
            let projected = text.compute_parallel_subtrees(self, tree, &jobs);
            #[cfg(not(feature = "layout-workers"))]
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

    #[cfg(feature = "layout-workers")]
    #[doc(hidden)]
    pub fn compute_parallel_subtrees<T: ParallelLayoutText>(&mut self, tree: &Tree, text: &mut T, jobs: &[SubtreeWork]) -> bool {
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
        let results =
            parallel::map(work.zip(journals.drain(..parts)), |(work, journal)| self.compute_batch::<T>(tree, source, work, journal));
        self.parallel_batches += 1;
        for result in results {
            journals.push(self.merge_batch(text, result));
        }
        self.worker_journals = journals;
        true
    }

    #[cfg(feature = "layout-workers")]
    fn compute_batch<T: ParallelLayoutText>(
        &self,
        tree: &Tree,
        source: T::Worker<'_>,
        work: &[SubtreeWork],
        mut journal: WorkerJournal,
    ) -> SubtreeBatch<T::Result> {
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

    #[cfg(feature = "layout-workers")]
    fn merge_batch<T: ParallelLayoutText>(&mut self, text: &mut T, batch: SubtreeBatch<T::Result>) -> WorkerJournal {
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
