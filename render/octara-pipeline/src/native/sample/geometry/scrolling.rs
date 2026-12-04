//! Placement of ordinary and pinned scroll content.

use super::{NodeGeometry, offset};
use octara_core::runtime::layout::LayoutKernel;
use octara_core::{
    model::{
        geometry::{Point, Rect, Vec2},
        style::Position,
    },
    tree::{NodeId, Tree},
};

pub(super) struct ScrollPlacement {
    pub(super) base: Point,
    pub(super) shift: Vec2,
    pub(super) sticky_shift: Vec2,
    pub(super) pinned_to: Option<NodeId>,
    pub(super) in_motion: bool,
}

pub(super) fn place(
    node: NodeId,
    tree: &Tree,
    layout: &LayoutKernel,
    bounds: Rect,
    scroll_owner: Option<NodeId>,
    scroll_parent: Option<&NodeGeometry>,
    parent: Option<&NodeGeometry>,
) -> ScrollPlacement {
    let mut sticky_shift = parent.map_or_else(Vec2::default, |parent| parent.sticky_shift);
    let mut pinned_to = parent.and_then(|parent| parent.pinned_to);
    let mut inherited_scroll_in_motion = pinned_to != scroll_owner && scroll_parent.is_some_and(|parent| parent.moving_scroll_contents);
    let shift = scroll_parent
        .map_or_else(Vec2::default, |parent| Vec2::new(parent.shift.x - parent.scroll_offset.x, parent.shift.y - parent.scroll_offset.y));
    let mut base = Point::new(bounds.x + shift.x + sticky_shift.x, bounds.y + layout.scroll_aligned_y(shift.y) + sticky_shift.y);
    if tree.layout_style_ref(node).position == Position::Sticky
        && let Some(port) = layout.scroll_ancestor(node).and_then(|id| layout.local_client(id))
        && let Some(owner) = scroll_parent
    {
        let port = offset(port, owner.base.x, owner.base.y);
        let pinned = Point::new(
            base.x.clamp(port.x, (port.right() - bounds.w).max(port.x)),
            base.y.clamp(port.y, (port.bottom() - bounds.h).max(port.y)),
        );
        if pinned != base {
            inherited_scroll_in_motion = false;
            sticky_shift.x += pinned.x - base.x;
            sticky_shift.y += pinned.y - base.y;
            pinned_to = scroll_owner;
        }
        base = pinned;
    }
    ScrollPlacement { base, shift, sticky_shift, pinned_to, in_motion: inherited_scroll_in_motion }
}
