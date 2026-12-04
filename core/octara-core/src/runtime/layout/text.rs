use super::LayoutKernel;
use crate::model::geometry::{Rect, Size};
use crate::tree::{DirtyBitmap, NodeId, Tree, TreeDelta};
use std::ops::Range;

#[cfg(feature = "layout-workers")]
use super::work::SubtreeWork;

/// Intrinsic text sizing supplied by a host, in the same units as its viewport.
///
/// The tree provides the text or editor contents and resolved style. A known
/// width comes from layout; the available width is zero for min-content and
/// absent for max-content. Return `None` for nodes this measurer does not handle.
pub trait TextMeasure {
    fn measure(&mut self, tree: &Tree, node: NodeId, known_width: Option<f32>, available_width: Option<f32>) -> Option<Size>;

    /// Measure with the node's available content width after box insets.
    ///
    /// The known width is the border-box width. Existing measurers keep the
    /// same arguments they received before this hook was added.
    fn measure_content(&mut self, tree: &Tree, node: NodeId, known_width: Option<f32>, content_width: Option<f32>) -> Option<Size> {
        self.measure(tree, node, known_width, known_width.or(content_width))
    }

    /// A measurer may retain layout when all previously cached leaf queries
    /// would return the same measurements for changed text at this node.
    fn measurements_unchanged(&mut self, _tree: &Tree, _node: NodeId) -> bool {
        false
    }

    /// Vertical overflow of the editor contents in viewport units.
    fn editor_scroll_range(&mut self, _tree: &Tree, _node: NodeId, _width: f32, _height: f32) -> f32 {
        0.0
    }

    /// Caret bounds relative to the editor content before scrolling.
    fn editor_caret(&mut self, _tree: &Tree, _node: NodeId, _width: f32) -> Option<Rect> {
        None
    }

    /// Resolves a link range in the supplied text content rectangle.
    fn link_bounds(&mut self, _tree: &Tree, _node: NodeId, _range: &Range<usize>, _content: Rect) -> Option<Rect> {
        None
    }

    /// Change this revision when cached measurements need to be recomputed.
    fn revision(&self) -> u64 {
        0
    }
}

pub trait LayoutText: TextMeasure {
    fn project(&mut self, _tree: &Tree, _delta: &TreeDelta, _layout: &LayoutKernel) {}

    fn caret_anchor(&mut self, _tree: &Tree, _layout: &LayoutKernel, _node: NodeId) -> Option<Rect> {
        None
    }

    fn selection_anchor(&mut self, _tree: &Tree, _layout: &LayoutKernel, _node: NodeId) -> Option<Rect> {
        None
    }

    fn changed_links(&self) -> Option<&DirtyBitmap> {
        None
    }

    fn link_local_bounds(&self, _node: NodeId) -> Option<Rect> {
        None
    }

    #[cfg(feature = "layout-workers")]
    fn compute_parallel_subtrees(&mut self, _kernel: &mut LayoutKernel, _tree: &Tree, _jobs: &[SubtreeWork]) -> bool {
        false
    }
}

impl<T: TextMeasure + ?Sized> TextMeasure for &mut T {
    fn measure(&mut self, tree: &Tree, node: NodeId, known_width: Option<f32>, available_width: Option<f32>) -> Option<Size> {
        (**self).measure(tree, node, known_width, available_width)
    }

    fn measure_content(&mut self, tree: &Tree, node: NodeId, known_width: Option<f32>, content_width: Option<f32>) -> Option<Size> {
        (**self).measure_content(tree, node, known_width, content_width)
    }

    fn measurements_unchanged(&mut self, tree: &Tree, node: NodeId) -> bool {
        (**self).measurements_unchanged(tree, node)
    }

    fn editor_scroll_range(&mut self, tree: &Tree, node: NodeId, width: f32, height: f32) -> f32 {
        (**self).editor_scroll_range(tree, node, width, height)
    }

    fn editor_caret(&mut self, tree: &Tree, node: NodeId, width: f32) -> Option<Rect> {
        (**self).editor_caret(tree, node, width)
    }

    fn link_bounds(&mut self, tree: &Tree, node: NodeId, range: &Range<usize>, content: Rect) -> Option<Rect> {
        (**self).link_bounds(tree, node, range, content)
    }

    fn revision(&self) -> u64 {
        (**self).revision()
    }
}

impl<T: TextMeasure + ?Sized> LayoutText for &mut T {
    fn caret_anchor(&mut self, tree: &Tree, layout: &LayoutKernel, node: NodeId) -> Option<Rect> {
        let content = layout.content_bounds(node)?;
        let caret = self.editor_caret(tree, node, content.w)?;
        let offset = layout.scroll_offset(node);
        Some(Rect::new(content.x + caret.x - offset.x, content.y + caret.y - offset.y, caret.w, caret.h))
    }
}
