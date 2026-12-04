use super::{LayoutTextResult, LayoutTextSource, TextEngine};
use octara_core::model::geometry::{Rect, Size};
use octara_core::runtime::layout::{LayoutKernel, LayoutText, LayoutWorker, ParallelLayoutText, SubtreeWork, TextMeasure};
use octara_core::tree::{DirtyBitmap, NodeId, Tree, TreeDelta};
use std::ops::Range;

impl TextMeasure for TextEngine {
    fn measure(&mut self, tree: &Tree, node: NodeId, known_width: Option<f32>, available_width: Option<f32>) -> Option<Size> {
        self.measure_for_layout(tree, node, known_width, available_width)
    }

    fn revision(&self) -> u64 {
        self.font_generation()
    }

    fn editor_scroll_range(&mut self, tree: &Tree, node: NodeId, width: f32, height: f32) -> f32 {
        self.time_layout_work(|text| text.editor_scroll_range(tree, node, width, height))
    }

    fn editor_caret(&mut self, tree: &Tree, node: NodeId, width: f32) -> Option<Rect> {
        self.time_layout_work(|text| text.editor_caret_in_content(tree, node, width))
    }

    fn link_bounds(&mut self, tree: &Tree, node: NodeId, range: &Range<usize>, content: Rect) -> Option<Rect> {
        self.time_layout_work(|text| text.link_bounds_in(tree, node, range, content))
    }
}

impl LayoutText for TextEngine {
    fn project(&mut self, tree: &Tree, delta: &TreeDelta, layout: &LayoutKernel) {
        self.time_layout_work(|text| text.project(tree, delta, layout));
    }

    fn caret_anchor(&mut self, tree: &Tree, layout: &LayoutKernel, node: NodeId) -> Option<Rect> {
        self.time_layout_work(|text| text.caret_in(tree, layout, node))
    }

    fn selection_anchor(&mut self, tree: &Tree, layout: &LayoutKernel, node: NodeId) -> Option<Rect> {
        self.time_layout_work(|text| text.selection_rect_in(tree, layout, node))
    }

    fn changed_links(&self) -> Option<&DirtyBitmap> {
        Some(self.changed_links())
    }

    fn link_local_bounds(&self, node: NodeId) -> Option<Rect> {
        self.link_local_bounds(node)
    }

    fn compute_parallel_subtrees(&mut self, kernel: &mut LayoutKernel, tree: &Tree, jobs: &[SubtreeWork]) -> bool {
        kernel.compute_parallel_subtrees(tree, self, jobs)
    }
}

impl ParallelLayoutText for TextEngine {
    type Worker<'a> = LayoutTextSource<'a>;
    type Result = LayoutTextResult;

    fn layout_source(&self) -> Self::Worker<'_> {
        TextEngine::layout_source(self)
    }

    fn merge_layout_result(&mut self, result: Self::Result) {
        TextEngine::merge_layout_result(self, result);
    }

    fn warm_layout_presentation(&mut self, tree: &Tree, node: NodeId, content_width: f32) {
        TextEngine::warm_layout_presentation(self, tree, node, content_width);
    }
}

impl LayoutWorker for LayoutTextSource<'_> {
    type Text = TextEngine;
    type Result = LayoutTextResult;

    fn fork(self) -> Self::Text {
        LayoutTextSource::fork(self)
    }

    fn copy_node(self, node: NodeId, target: &mut Self::Text) {
        LayoutTextSource::copy_node(self, node, target);
    }

    fn collect(self, fork: &Self::Text) -> Self::Result {
        LayoutTextSource::collect(self, fork)
    }
}
