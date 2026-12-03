//! Optional provenance collected from the same writes a renderer consumes.

use super::geometry::rect_bounds;
use octara_core::model::{
    geometry::{Point, Rect},
    paint::FontId,
};
use octara_core::tree::{NodeId, arbiter::ScrollbarAxis};
use octara_render::frame::{DrawItem, FrameView, RamFrame, assets::FrameAssets};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DrawRole {
    Background,
    Quad,
    Gradient,
    Shadow,
    Outline,
    Glyph { font: FontId, glyph: u32, baseline: Point, size: f32, source_end: usize },
    Image,
    Cutout,
    Scrollbar(ScrollbarAxis),
}

/// Provenance in CPU memory. This record is not part of the native GPU ABI.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrawObservation {
    pub index: u32,
    pub node: Option<NodeId>,
    pub role: DrawRole,
    pub item: DrawItem,
    /// The logical local-to-window affine, independent of device scale.
    pub transform: [f32; 6],
    /// Conservative logical world bounds of the active clip chain.
    pub clip_bounds: Rect,
    /// Effective opacity inherited from the sampled node and any enclosing group.
    pub node_opacity: f32,
}

impl DrawObservation {
    pub fn local_bounds(&self) -> Rect {
        let [x, y, right, bottom] = self.item.bounds;
        Rect::new(x, y, right - x, bottom - y)
    }

    pub fn bounds(&self) -> Rect {
        rect_bounds(self.transform, self.local_bounds())
    }

    pub fn clipped_bounds(&self) -> Rect {
        self.bounds().intersect(&self.clip_bounds)
    }

    pub fn glyph_baseline(&self) -> Option<Point> {
        let DrawRole::Glyph { baseline, .. } = self.role else { return None };
        Some(self.project_point(baseline))
    }

    pub fn project_point(&self, point: Point) -> Point {
        let [xx, yx, xy, yy, x, y] = self.transform;
        Point::new(xx * point.x + xy * point.y + x, yx * point.x + yy * point.y + y)
    }
}

/// A validated RAM frame, its CPU assets, and one provenance entry per draw.
pub struct ObservedFrame {
    pub frame: RamFrame,
    pub assets: FrameAssets,
    pub draws: Vec<DrawObservation>,
}

impl ObservedFrame {
    pub fn view(&self) -> FrameView<'_> {
        self.frame.view()
    }

    pub fn draws_for(&self, node: NodeId) -> impl Iterator<Item = &DrawObservation> + '_ {
        self.draws.iter().filter(move |draw| draw.node == Some(node))
    }
}

pub(super) struct Observer<'a> {
    record: &'a mut dyn FnMut(DrawObservation),
    node: Option<NodeId>,
    role: DrawRole,
    transform: [f32; 6],
    clip_bounds: Rect,
    opacity: f32,
}

impl<'a> Observer<'a> {
    pub(super) fn new(record: &'a mut dyn FnMut(DrawObservation), viewport: Rect) -> Self {
        Self {
            record,
            node: None,
            role: DrawRole::Background,
            transform: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            clip_bounds: viewport,
            opacity: 1.0,
        }
    }

    pub(super) fn node(&mut self, node: NodeId, opacity: f32) {
        self.node = Some(node);
        self.opacity = opacity;
    }

    pub(super) fn paint(&mut self, role: DrawRole, transform: [f32; 6], clip_bounds: Rect) {
        self.role = role;
        self.transform = transform;
        self.clip_bounds = clip_bounds;
    }

    pub(super) fn glyph(&mut self, role: DrawRole) {
        self.role = role;
    }

    pub(super) fn draw(&mut self, index: u32, item: DrawItem) {
        (self.record)(DrawObservation {
            index,
            node: self.node,
            role: self.role,
            item,
            transform: self.transform,
            clip_bounds: self.clip_bounds,
            node_opacity: self.opacity,
        });
    }
}
