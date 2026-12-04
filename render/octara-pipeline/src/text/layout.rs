use super::TextEngine;
use crate::layout::{LayoutKernel, LayoutText, SubtreeWork, TextMeasure};
use octara_core::model::geometry::{Rect, Size, WindowViewport};
use octara_core::tree::{DirtyBitmap, NodeId, RuntimeOp, Tree, TreeDelta};
use std::ops::Range;

impl LayoutKernel {
    /// Stage geometry and shape text with the native shaping engine.
    ///
    /// Begin a text stage before calling this and commit or roll back both
    /// stages together.
    pub fn project_with_shaping(
        &mut self,
        tree: &Tree,
        delta: &TreeDelta,
        viewport: WindowViewport,
        text: &mut TextEngine,
    ) -> Vec<RuntimeOp> {
        self.project_with_text(tree, delta, viewport, text)
    }
}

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
