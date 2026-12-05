//! Geometry in logical pixels, including overlay placement.

use crate::model::semantics::Orientation;
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

mod fold;
pub use fold::{DisplayFold, FoldState, InsetRect, SizeClass};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// The point at the given logical coordinates.
pub const fn point(x: f32, y: f32) -> Point {
    Point::new(x, y)
}

impl From<(f32, f32)> for Point {
    fn from((x, y): (f32, f32)) -> Self {
        Self::new(x, y)
    }
}

impl From<Point> for (f32, f32) {
    fn from(value: Point) -> Self {
        (value.x, value.y)
    }
}

/// A displacement in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl Vec2 {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

impl From<(f32, f32)> for Vec2 {
    fn from((x, y): (f32, f32)) -> Self {
        Self::new(x, y)
    }
}

impl From<Vec2> for (f32, f32) {
    fn from(value: Vec2) -> Self {
        (value.x, value.y)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Size<T = f32> {
    pub width: T,
    pub height: T,
}

impl<T> Size<T> {
    pub const fn new(width: T, height: T) -> Self {
        Self { width, height }
    }
}

impl<T> From<(T, T)> for Size<T> {
    fn from((width, height): (T, T)) -> Self {
        Self::new(width, height)
    }
}

/// The complete logical content size of a sparse scrollport.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct VirtualExtent {
    pub content_size: Size,
}

/// Position of a resident slot's border box in the scrollport's content coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SlotOrigin(pub Point);

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Edges<T = f32> {
    pub top: T,
    pub right: T,
    pub bottom: T,
    pub left: T,
}

impl<T> From<[T; 4]> for Edges<T> {
    fn from([top, right, bottom, left]: [T; 4]) -> Self {
        Self { top, right, bottom, left }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LayoutBox {
    /// Border box in parent coordinates, before the parent's scroll offset.
    /// A virtual resident's border box is relative to its slot origin.
    pub rect: Rect,
    pub padding: Edges,
    pub border: Edges,
}

/// An axis-aligned rectangle in logical pixels.
#[derive(Clone, Copy, PartialEq, Debug, Default, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn intersect(&self, o: &Rect) -> Rect {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        let (r, b) = (self.right().min(o.right()), self.bottom().min(o.bottom()));
        Rect { x, y, w: (r - x).max(0.0), h: (b - y).max(0.0) }
    }
    pub fn contains(&self, at: Point) -> bool {
        !self.is_empty() && at.x >= self.x && at.x < self.right() && at.y >= self.y && at.y < self.bottom()
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }

    /// Fits circular radii (top-left clockwise) without letting adjacent corners overlap.
    pub fn corner_radii(&self, radii: [f32; 4]) -> [f32; 4] {
        let limit = self.w.max(self.h).max(1.0) * 1.0e6;
        let radii = radii.map(|radius| radius.max(0.0).min(limit));
        let [tl, tr, br, bl] = radii;
        let mut scale: f32 = 1.0;
        for (side, sum) in [(self.w, tl + tr), (self.w, bl + br), (self.h, tl + bl), (self.h, tr + br)] {
            if sum > side && sum > 0.0 {
                scale = scale.min(side.max(0.0) / sum);
            }
        }
        radii.map(|radius| radius * scale)
    }

    /// Tests a point against the rounded border box.
    pub fn contains_rounded(&self, at: Point, radii: [f32; 4]) -> bool {
        if !self.contains(at) {
            return false;
        }
        if radii == [0.0; 4] {
            return true;
        }
        let (left, top) = (at.x - self.x, at.y - self.y);
        let (right, bottom) = (self.w - left, self.h - top);
        [(left, top), (right, top), (right, bottom), (left, bottom)]
            .into_iter()
            .zip(self.corner_radii(radii))
            .all(|((x, y), radius)| x >= radius || y >= radius || (radius - x).hypot(radius - y) <= radius)
    }
}

/// A host window's layout extent and usable area in logical coordinates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowViewport {
    pub size: Size,
    /// Device pixels per logical pixel.
    pub scale: f32,
    pub safe_area: Option<Rect>,
    /// Logical pixels occluded by a keyboard at the bottom of the window.
    #[serde(default)]
    pub keyboard_inset: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub horizontal_size_class: Option<SizeClass>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vertical_size_class: Option<SizeClass>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fold: Option<DisplayFold>,
    /// Active system reservations in window coordinates.
    #[serde(default, skip_serializing_if = "SmallVec::is_empty")]
    pub occlusions: SmallVec<[Rect; 2]>,
}

impl Default for WindowViewport {
    fn default() -> Self {
        Self::new(Size::default(), 1.0)
    }
}

impl WindowViewport {
    pub const fn new(size: Size, scale: f32) -> Self {
        Self {
            size,
            scale,
            safe_area: None,
            keyboard_inset: 0.0,
            horizontal_size_class: None,
            vertical_size_class: None,
            fold: None,
            occlusions: SmallVec::new_const(),
        }
    }

    /// The usable area clipped to the viewport's logical extent.
    pub fn safe_bounds(&self) -> Rect {
        let bounds = Rect::new(0.0, 0.0, self.size.width, self.size.height);
        self.safe_area.map_or(bounds, |safe_area| bounds.intersect(&safe_area))
    }

    /// Layout extent above the keyboard, including the system safe-area margins.
    pub fn unobscured_size(&self) -> Size {
        Size::new(self.size.width, (self.size.height - self.keyboard_inset.max(0.0)).max(0.0))
    }

    /// The intersection of the window's safe area and the area above the keyboard.
    pub fn visible_bounds(&self) -> Rect {
        let size = self.unobscured_size();
        Rect::new(0.0, 0.0, size.width, size.height).intersect(&self.safe_bounds())
    }
}

/// Which side of its anchor an overlay opens on.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Side {
    Top,
    Bottom,
    Left,
    Right,
}

impl Side {
    fn opposite(self) -> Side {
        match self {
            Side::Top => Side::Bottom,
            Side::Bottom => Side::Top,
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        }
    }
}

/// How an overlay lines up with its anchor along the other axis.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Align {
    Start,
    Center,
    End,
    Stretch,
}

/// How a stack distributes spare space along its main axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Distribute {
    Start,
    Center,
    End,
    Between,
    Evenly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    Horizontal,
    Vertical,
}

/// Logical edges shared by scroll separation and transitions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Top,
    Bottom,
    Leading,
    Trailing,
}

/// An overlay opens beside its anchor and flips to the opposite side if needed.
/// It stays at least `viewport_inset` inside the usable area. Enable `fit` to limit the
/// overlay's size so it can scroll its content.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub struct Placement {
    pub side: Side,
    pub align: Align,
    /// Distance from the anchor.
    pub gap: f32,
    /// Minimum distance from the window's edges, typically 8 logical pixels.
    pub viewport_inset: f32,
    /// Limit the size to the room available and scroll the content.
    pub fit: bool,
}

/// Where the last layout put an overlay.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub struct Placed {
    pub x: f32,
    pub y: f32,
    pub side: Side,
    /// The size limit along the side's axis (with `fit`).
    pub limit: Option<f32>,
    /// It fits neither side and was pushed into the window (without `fit`).
    pub clamped: bool,
}

impl Placement {
    /// Below the anchor, left edges aligned, limited to the room below or above (menus, selects).
    pub const BELOW: Placement = Placement { side: Side::Bottom, align: Align::Start, gap: 4.0, viewport_inset: 8.0, fit: true };
    /// Above the anchor, centered (tooltips).
    pub const ABOVE: Placement = Placement { side: Side::Top, align: Align::Center, gap: 4.0, viewport_inset: 8.0, fit: false };
    /// To the right, top edges aligned (submenus).
    pub const RIGHT: Placement = Placement { side: Side::Right, align: Align::Start, gap: 0.0, viewport_inset: 8.0, fit: true };

    pub const fn side(self, side: Side) -> Self {
        Placement { side, ..self }
    }
    pub const fn align(self, align: Align) -> Self {
        Placement { align, ..self }
    }
    pub const fn gap(self, gap: f32) -> Self {
        Placement { gap, ..self }
    }
    pub const fn viewport_inset(self, viewport_inset: f32) -> Self {
        Placement { viewport_inset, ..self }
    }
    pub const fn fit(self, fit: bool) -> Self {
        Placement { fit, ..self }
    }

    /// Places an overlay next to its anchor inside the usable viewport.
    pub fn place(self, anchor: Rect, size: Size, bounds: Rect) -> Placed {
        let opposite = self.side.opposite();
        let room = |side| match side {
            Side::Bottom => bounds.bottom() - anchor.bottom() - self.gap - self.viewport_inset,
            Side::Top => anchor.y - bounds.y - self.gap - self.viewport_inset,
            Side::Right => bounds.right() - anchor.right() - self.gap - self.viewport_inset,
            Side::Left => anchor.x - bounds.x - self.gap - self.viewport_inset,
        };
        let extent = match self.side {
            Side::Top | Side::Bottom => size.height,
            Side::Left | Side::Right => size.width,
        };
        let preferred_room = room(self.side);
        let opposite_room = room(opposite);
        let neither_fits = preferred_room < extent && opposite_room < extent;
        let side = if preferred_room >= extent || (neither_fits && preferred_room >= opposite_room) { self.side } else { opposite };
        let limit = (self.fit && neither_fits).then_some(room(side).max(0.0));
        let size = match (side, limit) {
            (Side::Top | Side::Bottom, Some(limit)) => Size { height: limit, ..size },
            (Side::Left | Side::Right, Some(limit)) => Size { width: limit, ..size },
            (_, None) => size,
        };
        let Point { x, y } = self.position(side, anchor, size, bounds);
        Placed { x, y, side, limit, clamped: neither_fits && !self.fit }
    }

    /// Fits both axes inside a reserved segment, including when the anchor is obscured.
    #[doc(hidden)]
    pub fn place_within(self, anchor: Rect, natural: Size, bounds: Rect) -> Placed {
        let placement = self.fit(true).viewport_inset(self.viewport_inset.min(bounds.w.min(bounds.h) * 0.25));
        let usable = Size::new((bounds.w - 2.0 * placement.viewport_inset).max(0.0), (bounds.h - 2.0 * placement.viewport_inset).max(0.0));
        let mut placed = placement.place(anchor, natural, bounds);
        let mut size = Size::new(natural.width.min(usable.width), natural.height.min(usable.height));
        let (actual, authored) = match placed.side {
            Side::Top | Side::Bottom => (&mut size.height, natural.height),
            Side::Left | Side::Right => (&mut size.width, natural.width),
        };
        if let Some(limit) = placed.limit {
            *actual = actual.min(limit);
        }
        placed.limit = (authored > *actual).then_some(*actual);
        let position = placement.position(placed.side, anchor, size, bounds);
        Placed { x: position.x, y: position.y, ..placed }
    }

    /// Positions an already measured overlay on its chosen side of the anchor.
    pub fn position(self, side: Side, anchor: Rect, size: Size, bounds: Rect) -> Point {
        let Size { width, height } = size;
        let (x, y) = match side {
            Side::Top => (self.aligned(anchor.x, anchor.w, width), anchor.y - self.gap - height),
            Side::Bottom => (self.aligned(anchor.x, anchor.w, width), anchor.bottom() + self.gap),
            Side::Left => (anchor.x - self.gap - width, self.aligned(anchor.y, anchor.h, height)),
            Side::Right => (anchor.right() + self.gap, self.aligned(anchor.y, anchor.h, height)),
        };
        Point::new(
            x.min(bounds.right() - self.viewport_inset - width).max(bounds.x + self.viewport_inset),
            y.min(bounds.bottom() - self.viewport_inset - height).max(bounds.y + self.viewport_inset),
        )
    }

    fn aligned(self, start: f32, available: f32, extent: f32) -> f32 {
        match self.align {
            Align::Start | Align::Stretch => start,
            Align::Center => start + (available - extent) / 2.0,
            Align::End => start + available - extent,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_anchor_inside_an_occlusion_cannot_expand_the_usable_popup_extent() {
        let bounds = Rect::new(0.0, 0.0, 120.0, 38.0);
        let anchor = Rect::new(30.0, 100.0, 20.0, 10.0);
        let placed = Placement::BELOW.place_within(anchor, Size::new(90.0, 80.0), bounds);
        assert_eq!(placed.limit, Some(22.0));
        assert!(placed.y + placed.limit.unwrap() <= bounds.bottom());
    }

    #[test]
    fn placement_flips_and_fits_inside_an_offset_safe_area() {
        let bounds = Rect::new(16.0, 32.0, 160.0, 100.0);
        let anchor = Rect::new(150.0, 104.0, 20.0, 12.0);
        let placed = Placement::BELOW.place(anchor, Size::new(70.0, 80.0), bounds);
        assert_eq!(placed, Placed { x: 98.0, y: 40.0, side: Side::Top, limit: Some(60.0), clamped: false });
    }
}
