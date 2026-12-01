//! Dirty subtree batches and resize reconciliation.

use super::compute::Compute;
use super::kernel::{LayoutFlags, LayoutKernel, Projection};
#[cfg(feature = "text")]
use super::parallel;
use super::slots::SlotConstraints;
use super::text::LayoutText;
#[cfg(feature = "text")]
use crate::text::{LayoutTextResult, LayoutTextSource, TextEngine};
#[cfg(feature = "text")]
use octara_kernel::{BlockFlatTree, BlockRangeMut};
#[cfg(feature = "text")]
use octara_model::identity::EntityMap;
use octara_tree::{NodeId, Tree};
#[cfg(feature = "text")]
use smallvec::SmallVec;
#[cfg(feature = "text")]
use std::ops::Range;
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
struct SubtreeBatch {
    ranks: Range<usize>,
    scratch: LayoutKernel,
    text: LayoutTextResult,
}

// Algorithm caches and ancillary results move back by entity ID. Final
// geometry travels in the worker's exclusive block range.
#[cfg(feature = "text")]
macro_rules! layout_tables {
    ($action:ident) => {
        $action!(meta, caches, boundary_states, boundary_probes, hoisted_oof, hoisted_by, grid_info);
    };
}

#[cfg(feature = "text")]
fn copy_node<T: Clone>(source: &EntityMap<T>, destination: &mut EntityMap<T>, node: NodeId) {
    if let Some(value) = source.get(node) {
        destination.insert(node, value.clone());
    }
}

#[cfg(feature = "text")]
fn merge_node<T>(target: &mut EntityMap<T>, scratch: &mut EntityMap<T>, node: NodeId) {
    if let Some(value) = scratch.remove(node) {
        target.insert(node, value);
    } else {
        target.remove(node);
    }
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
        while !projection.subtrees.is_empty() {
            let jobs = std::mem::take(&mut projection.subtrees);
            for work in &jobs {
                self.pending_boundaries.remove(&work.node);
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
                self.split_boundaries = split_boundaries;
            }
            for work in jobs {
                projection.awaiting_subtrees.remove(work.node);
                self.collect_frames(tree, text, work.node, projection);
            }
        }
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

        let mut forest = self.worker_forest(tree, jobs);
        let mut end = 0;
        let mut job_end = 0;
        let ends: SmallVec<[(usize, usize); 8]> = (0..parts)
            .map(|part| {
                let count = jobs.len() / parts + usize::from(part < jobs.len() % parts);
                for _ in 0..count {
                    end = forest.subtree_range(end).expect("independent layout root").end;
                }
                job_end += count;
                (end, job_end)
            })
            .collect();

        let source = text.layout_source();
        let mut rest = Some(forest.values_mut());
        let mut start = 0;
        let mut job_start = 0;
        let batches = ends.into_iter().map(move |(end, job_end)| {
            let (rows, tail) = rest.take().expect("layout partitions").split_at(end - start);
            rest = Some(tail);
            let ranks = start..end;
            let work = &jobs[job_start..job_end];
            start = end;
            job_start = job_end;
            (ranks, rows, work)
        });
        let results = parallel::map(batches, |(ranks, rows, work)| self.compute_batch(tree, source, ranks, rows, work));
        #[cfg(test)]
        {
            self.parallel_batches += 1;
        }
        for result in results {
            self.merge_batch(text, &forest, result);
        }
        true
    }

    #[cfg(feature = "text")]
    fn worker_forest(&self, tree: &Tree, jobs: &[SubtreeWork]) -> BlockFlatTree<WorkRow> {
        let mut jobs = jobs.iter();
        let mut pending = SmallVec::<[(NodeId, u32); 16]>::new();
        BlockFlatTree::from_preorder(std::iter::from_fn(|| {
            loop {
                let (node, depth) = pending.pop().or_else(|| jobs.next().map(|work| (work.node, 0)))?;
                let include = self.meta.contains_key(node);
                debug_assert!(depth != 0 || include, "scheduled layout root has metadata");
                pending.extend(tree.children(node).iter().rev().map(|&child| (child, depth + u32::from(include))));
                if include {
                    return Some((depth, WorkRow { node, layout: None, deferred: false, touched: false }));
                }
            }
        }))
        .expect("independent layout preorder")
    }

    #[cfg(feature = "text")]
    fn compute_batch(
        &self,
        tree: &Tree,
        source: LayoutTextSource<'_>,
        ranks: Range<usize>,
        mut rows: BlockRangeMut<'_, WorkRow>,
        work: &[SubtreeWork],
    ) -> SubtreeBatch {
        let mut scratch = self.worker_scratch();
        let mut text = source.fork();
        let mut work = work.iter().peekable();
        let mut root: Option<&SubtreeWork> = None;
        for row in rows.chunks_mut().flatten() {
            let node = row.node;
            if work.peek().is_some_and(|next| next.node == node)
                && let Some(previous) = std::mem::replace(&mut root, work.next())
            {
                Compute::new(&mut scratch, tree, &mut text).independent(previous.node, previous.input);
            }
            macro_rules! copy {
                ($($field:ident),*) => { $(copy_node(&self.$field, &mut scratch.$field, node);)* };
            }
            layout_tables!(copy);
            copy_node(&self.layouts, &mut scratch.layouts, node);
            copy_node(&self.excluded_children, &mut scratch.excluded_children, node);
            copy_node(&self.virtual_ports, &mut scratch.virtual_ports, node);
            copy_node(&self.fits, &mut scratch.fits, node);
            copy_node(&self.native_sizes, &mut scratch.native_sizes, node);
            if self.deferred_resize.contains(&node) || self.pending_boundaries.contains_key(&node) {
                scratch.deferred_resize.insert(node);
            }
            source.copy_node(node, &mut text);
        }
        debug_assert!(work.next().is_none(), "all scheduled roots have worker rows");
        if let Some(root) = root {
            Compute::new(&mut scratch, tree, &mut text).independent(root.node, root.input);
        }
        for row in rows.into_chunks().flatten() {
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
        SubtreeBatch { ranks, scratch, text: source.collect(&text) }
    }

    #[cfg(feature = "text")]
    fn merge_batch(&mut self, text: &mut TextEngine, forest: &BlockFlatTree<WorkRow>, batch: SubtreeBatch) {
        let SubtreeBatch { ranks, mut scratch, text: result } = batch;
        for (_, row) in forest.preorder(ranks) {
            let node = row.node;
            if !row.deferred {
                self.clear_deferred_resize(node);
                self.pending_boundaries.remove(&node);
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
                ($($field:ident),*) => { $(merge_node(&mut self.$field, &mut scratch.$field, node);)* };
            }
            layout_tables!(merge);
        }
        self.work.computes += scratch.work.computes;
        text.merge_layout_result(result);
    }
}
