//! Bounded visible paint for text with a large shaped presentation.

#[cfg(feature = "paint")]
use super::TextEngine;
#[cfg(feature = "paint")]
use octara_core::model::geometry::Point;
use octara_core::model::geometry::Rect;
use std::ops::Range;

#[cfg(feature = "paint")]
use octara_core::runtime::layout::LayoutKernel;
#[cfg(feature = "paint")]
use octara_core::tree::{NodeId, Tree};

/// A retained, overscanned slice of a large presentation in the text node's local coordinates.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TextBand {
    pub lines: Range<usize>,
    pub bounds: Rect,
}

impl TextBand {
    pub(super) fn contains(&self, rect: Rect) -> bool {
        self.bounds.x < rect.right() && rect.x < self.bounds.right() && self.bounds.y < rect.bottom() && rect.y < self.bounds.bottom()
    }

    #[cfg(feature = "paint")]
    pub(crate) fn contains_glyph(&self, baseline: Point, size: f32) -> bool {
        self.contains(Rect::new(baseline.x - size, baseline.y - 2.0 * size, 3.0 * size, 3.0 * size))
    }
}

#[cfg(feature = "paint")]
impl TextEngine {
    pub(crate) fn visible_band(&self, tree: &Tree, layout: &LayoutKernel, node: NodeId) -> Option<TextBand> {
        const GLYPH_THRESHOLD: usize = 8192;
        const LINE_THRESHOLD: usize = 256;
        let paint = &self.projected.get(node)?.paint;
        let presentation = &paint.presentation;
        if presentation.glyph_count < GLYPH_THRESHOLD && presentation.lines.len() < LINE_THRESHOLD {
            return None;
        }

        let empty = TextBand { lines: 0..0, bounds: Rect::default() };
        let Some(node_bounds) = layout.bounds(node) else { return Some(empty) };
        let clip = layout.clip(node).unwrap_or_default().intersect(&layout.viewport_bounds());
        if clip.is_empty() {
            return Some(empty);
        }

        let viewport_origin = paint.viewport_origin(layout, node);
        let document_origin = Point::new(node_bounds.x + viewport_origin.x, node_bounds.y + viewport_origin.y);
        let (min_shift, max_shift) = super::editor_metrics::scroll_span(tree, layout, node);
        let viewport = layout.viewport_bounds();
        let step_y = viewport.h.max(64.0);
        let step_x = viewport.w.max(64.0);
        let top = ((clip.y - document_origin.y + min_shift.y) / step_y).floor() * step_y - step_y;
        let bottom = ((clip.bottom() - document_origin.y + max_shift.y) / step_y).ceil() * step_y + step_y;
        let left = ((clip.x - document_origin.x + min_shift.x) / step_x).floor() * step_x - step_x;
        let right = ((clip.right() - document_origin.x + max_shift.x) / step_x).ceil() * step_x + step_x;

        let lines = &presentation.lines;
        let first = lines.partition_point(|line| line.rect.bottom() <= top);
        let end = lines.partition_point(|line| line.rect.y < bottom).max(first);
        if first == end {
            return Some(empty);
        }
        let bounds = Rect::new(left + paint.local_origin.x, top + paint.local_origin.y, right - left, bottom - top);
        Some(TextBand { lines: first..end, bounds })
    }
}
