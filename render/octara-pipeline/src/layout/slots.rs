//! Virtual viewport inputs, slot sizing, and slot-local paint coordinates.

use super::compute::virtual_auto_axes;
use super::kernel::{LayoutFlags, LayoutKernel, Projection};
use super::viewport::{Frame, rect_size};
use octara_core::model::geometry::{Point, Size, Vec2, VirtualExtent};
use octara_core::model::scroll::ScrollAxes;
use octara_core::tree::{NodeId, Tree, TreeDelta};

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum PaintSpace {
    #[default]
    Window,
    Slot(Vec2),
    InSlot(Point),
}

impl PaintSpace {
    pub(super) fn origin(self) -> Option<Point> {
        match self {
            Self::Window => None,
            Self::Slot(_) => Some(Point::default()),
            Self::InSlot(origin) => Some(origin),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct SlotConstraints {
    pub(super) client_size: Size,
    axes: ScrollAxes,
}

pub(super) fn virtual_parent(tree: &Tree, node: NodeId) -> Option<NodeId> {
    tree.slot_origin(node)?;
    tree.physical_parent(node).filter(|&parent| tree.virtual_extent(parent).is_some())
}

pub(super) fn virtual_axes(tree: &Tree, port: NodeId) -> ScrollAxes {
    tree.scroll(port).map_or(ScrollAxes::Both, |slot| slot.policy.axes)
}

pub(super) fn virtual_overflow(extent: VirtualExtent) -> taffy::ScrollableOverflow {
    taffy::ScrollableOverflow::new(
        taffy::Rect { left: 0.0, top: 0.0, right: extent.content_size.width, bottom: extent.content_size.height },
        taffy::Point { x: false, y: false },
    )
}

impl LayoutKernel {
    pub fn resolved_virtual_row_size(&self, node: NodeId) -> Option<Size> {
        if self.meta.get(node)?.flags.contains(LayoutFlags::DEFERRED_RESIZE_DIRTY) {
            return None;
        }
        self.geometry(node).map(|geometry| rect_size(geometry.rect))
    }

    pub(super) fn invalidate_virtual_sizes(&mut self, tree: &Tree, delta: &TreeDelta, projection: &mut Projection) {
        for node in delta.virtual_extents.iter() {
            let extent = tree.virtual_extent(node);
            if let Some(extent) = extent {
                let overflow = virtual_overflow(extent);
                let [auto_width, auto_height] = virtual_auto_axes(tree, node);
                let previous = self.layouts.get_mut(node).map(|layout| std::mem::replace(&mut layout.scrollable_overflow_rect, overflow));
                if (auto_width && previous.is_none_or(|previous| previous.right() != overflow.right()))
                    || (auto_height && previous.is_none_or(|previous| previous.bottom() != overflow.bottom()))
                {
                    self.invalidate(tree, node, false);
                }
            }
            projection.layout_dirty.insert(node);
        }
    }

    pub(super) fn update_virtual_slot(&mut self, tree: &Tree, child: NodeId, projection: &mut Projection) {
        if virtual_parent(tree, child).is_some() {
            if !self.virtual_slots.contains_key(child) {
                projection.layout_dirty.insert(child);
            }
        } else if tree.is_live(child) && self.virtual_slots.remove(child).is_some() {
            // The containing-block claims and root sizing may have changed.
            self.invalidate(tree, child, false);
        }
    }

    pub(super) fn slot_work(&self, tree: &Tree, node: NodeId) -> Option<SlotConstraints> {
        let port = virtual_parent(tree, node)?;
        let frame = self.frames.get(port)?;
        let constraints = SlotConstraints { client_size: rect_size(frame.local_client), axes: virtual_axes(tree, port) };
        (self.virtual_slots.get(node) != Some(&constraints)
            || self.meta[node].flags.intersects(LayoutFlags::DIRTY | LayoutFlags::SUBTREE_DIRTY | LayoutFlags::DEFERRED_RESIZE_DIRTY))
        .then_some(constraints)
    }

    pub(super) fn mark_parked_slots(&mut self, tree: &Tree, port: NodeId) {
        for &node in tree.parked_children(port) {
            if self.virtual_slots.contains_key(node) {
                self.meta[node].flags.insert(LayoutFlags::DEFERRED_RESIZE_DIRTY);
            }
        }
    }

    pub(super) fn virtual_constraints_changed(&mut self, tree: &Tree, node: NodeId, previous: Option<Frame>, next: Option<Frame>) -> bool {
        self.virtual_axes.get_mut(node).is_some_and(|axes| {
            let axes_changed = std::mem::replace(axes, virtual_axes(tree, node)) != *axes;
            axes_changed || previous.map(|frame| frame.local_client) != next.map(|frame| frame.local_client)
        })
    }

    pub(super) fn slot_location(&self, tree: &Tree, node: NodeId) -> Option<Point> {
        virtual_parent(tree, node).and_then(|port| {
            let client = self.frames.get(port)?.local_client;
            let point = tree.slot_origin(node)?.0;
            Some(Point::new(client.x + point.x, client.y + point.y))
        })
    }
}
