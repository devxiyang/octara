use std::ops::Range;

use octara_core::model::geometry::{Rect, Size, VirtualExtent};
use octara_core::tree::external::{ExtentAxis, ExternalExtentSource, external_extent_range};

/// Visible rows and columns of an external extent snapshot.
#[derive(Clone, Debug, PartialEq)]
pub struct ExternalExtentWindow {
    pub revision: u64,
    pub extent: VirtualExtent,
    pub rows: Range<usize>,
    pub columns: Range<usize>,
}

/// Resolves a grid window by rank. The provider retains ownership of every
/// row, column and document chunk, including slices outside this window.
pub fn external_extent_window(source: &(impl ExternalExtentSource + ?Sized), viewport: Rect) -> ExternalExtentWindow {
    let axis_range = |axis, start, end| external_extent_range(source, axis, f64::from(start)..f64::from(end));
    let extent = |axis| source.offset(axis, source.len(axis)) as f32;
    ExternalExtentWindow {
        revision: source.revision(),
        extent: VirtualExtent { content_size: Size::new(extent(ExtentAxis::Column), extent(ExtentAxis::Row)) },
        rows: axis_range(ExtentAxis::Row, viewport.y, viewport.bottom()),
        columns: axis_range(ExtentAxis::Column, viewport.x, viewport.right()),
    }
}
