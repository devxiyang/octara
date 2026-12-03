use super::LayoutKernel;
use octara_core::model::geometry::{Rect, Size};
use octara_core::tree::{DirtyBitmap, NodeId, Tree, TreeDelta};
use std::ops::Range;

#[cfg(feature = "text")]
use super::work::SubtreeWork;

/// Intrinsic text sizing supplied by a host, in the same units as its viewport.
///
/// The tree provides the text or editor contents and resolved style. A known
/// width comes from layout; the available width is zero for min-content and
/// absent for max-content. Return `None` for nodes this measurer does not handle.
pub trait TextMeasure {
    fn measure(&mut self, tree: &Tree, node: NodeId, known_width: Option<f32>, available_width: Option<f32>) -> Option<Size>;

    /// Change this revision when cached measurements need to be recomputed.
    fn revision(&self) -> u64 {
        0
    }
}

pub(crate) trait LayoutText: TextMeasure {
    fn project(&mut self, _tree: &Tree, _delta: &TreeDelta, _layout: &LayoutKernel) {}

    fn editor_scroll_range(&mut self, _tree: &Tree, _node: NodeId, _width: f32, _height: f32) -> f32 {
        0.0
    }

    fn editor_caret(&mut self, _tree: &Tree, _node: NodeId, _width: f32) -> Option<Rect> {
        None
    }

    fn caret_anchor(&mut self, _tree: &Tree, _layout: &LayoutKernel, _node: NodeId) -> Option<Rect> {
        None
    }

    fn selection_anchor(&mut self, _tree: &Tree, _layout: &LayoutKernel, _node: NodeId) -> Option<Rect> {
        None
    }

    fn link_bounds(&mut self, _tree: &Tree, _node: NodeId, _range: &Range<usize>, _content: Rect) -> Option<Rect> {
        None
    }

    fn changed_links(&self) -> Option<&DirtyBitmap> {
        None
    }

    fn link_local_bounds(&self, _node: NodeId) -> Option<Rect> {
        None
    }

    #[cfg(feature = "text")]
    fn compute_parallel_subtrees(&mut self, _kernel: &mut LayoutKernel, _tree: &Tree, _jobs: &[SubtreeWork]) -> bool {
        false
    }
}

impl<T: TextMeasure + ?Sized> TextMeasure for &mut T {
    fn measure(&mut self, tree: &Tree, node: NodeId, known_width: Option<f32>, available_width: Option<f32>) -> Option<Size> {
        (**self).measure(tree, node, known_width, available_width)
    }

    fn revision(&self) -> u64 {
        (**self).revision()
    }
}

impl<T: TextMeasure + ?Sized> LayoutText for &mut T {}
