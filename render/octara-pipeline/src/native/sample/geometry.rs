//! Sampled logical transforms and clip chains shared by paint and input.
use super::scrollbar::{self, Bar, BarActivity};
use crate::interaction::{InteractionGeometry, receives_pointer};
use crate::layout::LayoutKernel;
use crate::text::TextEngine;
use octara_core::model::geometry::{Point, Rect, Size, Vec2, WindowViewport};
use octara_core::model::identity::EntityMap;
use octara_core::model::input::ContactTarget;
use octara_core::model::motion::{PropClass, TextRevealSample, TextRevealTrack, Track};
use octara_core::model::overlay::AnchorTarget;
use octara_core::model::style::{Display, Mat4, Position};
use octara_core::tree::arbiter::ScrollbarHit;
use octara_core::tree::{NodeId, NodeKind, Tree};
use octara_render::frame::abi::{CLIP_ROOT, CLIP_X_ONLY, CLIP_Y_ONLY, ClipShape, Transform2D};
use std::time::Duration;

const IDENTITY: [f32; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

pub(super) fn edges(rect: Rect) -> [f32; 4] {
    [rect.x, rect.y, rect.right(), rect.bottom()]
}

pub(super) fn offset(rect: Rect, x: f32, y: f32) -> Rect {
    Rect::new(rect.x + x, rect.y + y, rect.w, rect.h)
}

fn matrix(m: Mat4) -> Option<[f32; 6]> {
    if m[0][3] != 0.0 || m[1][3] != 0.0 || !m[3][3].is_finite() || m[3][3] <= 0.0 {
        return None;
    }
    let w = m[3][3];
    Some([m[0][0] / w, m[0][1] / w, m[1][0] / w, m[1][1] / w, m[3][0] / w, m[3][1] / w])
}

fn lift([xx, yx, xy, yy, x, y]: [f32; 6]) -> Mat4 {
    [[xx, yx, 0.0, 0.0], [xy, yy, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [x, y, 0.0, 1.0]]
}

fn compose_3d(parent: Mat4, local: Mat4) -> Mat4 {
    local.map(|column| std::array::from_fn(|row| parent.iter().zip(column).map(|(basis, value)| basis[row] * value).sum()))
}

fn compose(p: [f32; 6], l: [f32; 6]) -> [f32; 6] {
    [
        p[0] * l[0] + p[2] * l[1],
        p[1] * l[0] + p[3] * l[1],
        p[0] * l[2] + p[2] * l[3],
        p[1] * l[2] + p[3] * l[3],
        p[0] * l[4] + p[2] * l[5] + p[4],
        p[1] * l[4] + p[3] * l[5] + p[5],
    ]
}

fn inverse(m: [f32; 6]) -> Option<[f32; 6]> {
    let det = f64::from(m[0]) * f64::from(m[3]) - f64::from(m[2]) * f64::from(m[1]);
    if det.abs() < 1.0e-12 || !m.into_iter().all(f32::is_finite) {
        return None;
    }
    let [a, b, c, d, x, y] = m.map(f64::from);
    let result = [d / det, -b / det, -c / det, a / det, (c * y - d * x) / det, (b * x - a * y) / det].map(|v| v as f32);
    result.into_iter().all(f32::is_finite).then_some(result)
}

fn point(m: [f32; 6], pos: Point) -> Point {
    Point::new(m[0] * pos.x + m[2] * pos.y + m[4], m[1] * pos.x + m[3] * pos.y + m[5])
}

pub(super) fn rect_bounds(m: [f32; 6], rect: Rect) -> Rect {
    let mut bounds = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
    for pos in [
        Point::new(rect.x, rect.y),
        Point::new(rect.right(), rect.y),
        Point::new(rect.right(), rect.bottom()),
        Point::new(rect.x, rect.bottom()),
    ] {
        let pos = point(m, pos);
        bounds[0] = bounds[0].min(pos.x);
        bounds[1] = bounds[1].min(pos.y);
        bounds[2] = bounds[2].max(pos.x);
        bounds[3] = bounds[3].max(pos.y);
    }
    Rect::new(bounds[0], bounds[1], bounds[2] - bounds[0], bounds[3] - bounds[1])
}

pub(super) fn union(left: Rect, right: Rect) -> Rect {
    if left.is_empty() {
        return right;
    }
    if right.is_empty() {
        return left;
    }
    let x = left.x.min(right.x);
    let y = left.y.min(right.y);
    Rect::new(x, y, left.right().max(right.right()) - x, left.bottom().max(right.bottom()) - y)
}

fn tighten_clip(bounds: Rect, rect: Rect, m: [f32; 6], axes: [bool; 2]) -> Rect {
    let clipped = rect_bounds(m, rect);
    let x_axis_aligned = m[2] == 0.0;
    let y_axis_aligned = m[1] == 0.0;
    match axes {
        [true, true] => bounds.intersect(&clipped),
        [true, false] if x_axis_aligned => bounds.intersect(&Rect::new(clipped.x, bounds.y, clipped.w, bounds.h)),
        [false, true] if y_axis_aligned => bounds.intersect(&Rect::new(bounds.x, clipped.y, bounds.w, clipped.h)),
        _ => bounds,
    }
}

#[derive(Clone, Copy)]
pub(super) struct LogicalClip {
    pub(super) parent: u32,
    pub(super) transform: NodeId,
    pub(super) rect: Rect,
    pub(super) radii: [f32; 4],
    pub(super) axes: [bool; 2],
}

impl LogicalClip {
    pub(super) fn shape(self) -> ClipShape {
        ClipShape { rect: edges(self.rect), radii: self.radii }
    }

    pub(super) fn flags(self) -> u32 {
        match self.axes {
            [true, false] => CLIP_X_ONLY,
            [false, true] => CLIP_Y_ONLY,
            _ => 0,
        }
    }

    fn contains(self, pos: Point) -> bool {
        match self.axes {
            [true, true] => self.rect.contains_rounded(pos, self.radii),
            [true, false] => pos.x >= self.rect.x && pos.x < self.rect.right(),
            [false, true] => pos.y >= self.rect.y && pos.y < self.rect.bottom(),
            [false, false] => true,
        }
    }
}

#[derive(Clone)]
struct HitEntry {
    contact: ContactTarget,
    radii: [f32; 4],
    fragments: Option<Box<[Rect]>>,
}

#[derive(Clone)]
pub(super) struct NodeGeometry {
    parent: Option<NodeId>,
    hit: Option<HitEntry>,
    world_3d: Option<Box<Mat4>>,
    interactive: bool,
    pub(super) transform: Transform2D,
    pub(super) local: Rect,
    pub(super) bounds: Rect,
    pub(super) clip: u32,
    pub(super) child_clip: u32,
    pub(super) clip_bounds: Rect,
    pub(super) child_clip_bounds: Rect,
    pub(super) opacity: f32,
    pub(super) total_opacity: f32,
    pub(super) bars: [Option<Bar>; 2],
    pub(super) reveal: Option<TextRevealSample>,
    pub(super) scroll_offset: Vec2,
    pub(super) scrolling_text: bool,
    pub(super) animated_transform: bool,
    base: Point,
    shift: Vec2,
    pub(super) inverse: [f32; 6],
}

impl NodeGeometry {
    pub(super) fn text_transform(&self) -> Transform2D {
        let delta = [1.0, 0.0, 0.0, 1.0, -self.scroll_offset.x, -self.scroll_offset.y];
        Transform2D { m: compose(self.transform.m, delta), ..self.transform }
    }

    pub(super) fn frozen(&self) -> Self {
        Self { hit: None, parent: None, world_3d: None, interactive: false, bars: [None; 2], ..self.clone() }
    }
}

pub(in crate::native) struct Geometry {
    pub(super) nodes: EntityMap<NodeGeometry>,
    pub(super) clips: Vec<LogicalClip>,
    pub(super) order: Vec<(NodeId, bool)>,
    pub(super) visited: usize,
    pub(super) next_deadline: Option<Duration>,
    pub(super) viewport: Rect,
    pub(super) unsupported_projection: Vec<NodeId>,
    pub(super) has_translucency: bool,
}

#[derive(Clone, Default)]
pub(super) struct Motion {
    opacity: EntityMap<Track>,
    reveal: EntityMap<TextRevealTrack>,
    pub(super) bars: EntityMap<BarActivity>,
}

impl Motion {
    pub(super) fn retire(&mut self, node: NodeId) {
        self.opacity.remove(node);
        self.reveal.remove(node);
        self.bars.remove(node);
    }
}

pub(super) struct GeometryInputs<'a> {
    pub(super) tree: &'a Tree,
    pub(super) layout: &'a LayoutKernel,
    pub(super) text: &'a TextEngine,
    pub(super) interaction: &'a InteractionGeometry,
    pub(super) viewport: WindowViewport,
    pub(super) now: Duration,
    pub(super) committed_at: Duration,
    pub(super) interval: Duration,
    pub(super) reduced_motion: bool,
    pub(super) scrollbar_focus: scrollbar::Focus,
}

impl Geometry {
    pub(super) fn sample(input: GeometryInputs<'_>, motion: &mut Motion) -> Self {
        let viewport = Rect::new(0.0, 0.0, input.viewport.size.width, input.viewport.size.height);
        let mut geometry = Self {
            nodes: EntityMap::new(),
            clips: Vec::new(),
            order: Vec::new(),
            visited: 0,
            next_deadline: None,
            viewport,
            unsupported_projection: Vec::new(),
            has_translucency: false,
        };
        // Tree paint order contains physical rows only. Virtual list cardinality is not traversed.
        // Absent transforms prune the physical branch, including descendants of singular matrices.
        let mut hidden = None;
        for (node, leaving) in input.tree.paint_walk(input.tree.root()) {
            if let Some(pruned) = hidden {
                if node == pruned && leaving {
                    hidden = None;
                }
                continue;
            }
            if leaving {
                geometry.order.push((node, true));
            } else {
                geometry.visited += 1;
                if let Some(sample) = geometry.sample_node(&input, motion, node) {
                    geometry.nodes.insert(node, sample);
                    geometry.order.push((node, false));
                } else {
                    hidden = Some(node);
                }
            }
        }
        geometry
    }

    fn sample_node(&mut self, input: &GeometryInputs<'_>, motion: &mut Motion, node: NodeId) -> Option<NodeGeometry> {
        let GeometryInputs { tree, layout, text, interaction, viewport, now, committed_at, interval, reduced_motion, scrollbar_focus: _ } =
            *input;
        if !tree.is_live(node)
            || tree.layout_style_ref(node).display == Display::None
            || (tree.overlay(node).is_some() && !tree.is_shown(node))
        {
            return None;
        }
        let visual = tree.visual(node);
        let bounds = layout.paint_bounds(node)?;
        let rect = Rect::new(0.0, 0.0, bounds.w, bounds.h);
        let now_s = now.as_secs_f64();
        let scroll_parent = layout.scroll_ancestor(node).and_then(|id| self.nodes.get(id));
        let physical_parent = tree.physical_parent(node);
        let parent = physical_parent.and_then(|id| self.nodes.get(id));
        let shift = scroll_parent.map_or_else(Vec2::default, |parent| {
            Vec2::new(parent.shift.x - parent.scroll_offset.x, parent.shift.y - parent.scroll_offset.y)
        });
        let mut base = Point::new(bounds.x + shift.x, bounds.y + layout.scroll_aligned_y(shift.y));
        if tree.layout_style_ref(node).position == Position::Sticky
            && let Some(port) = layout.scroll_ancestor(node).and_then(|id| layout.local_client(id))
            && let Some(owner) = scroll_parent
        {
            let port = offset(port, owner.base.x, owner.base.y);
            base.x = base.x.clamp(port.x, (port.right() - rect.w).max(port.x));
            base.y = base.y.clamp(port.y, (port.bottom() - rect.h).max(port.y));
        }
        if let Some((target, placement)) = tree.overlay(node).and_then(|slot| slot.target)
            && let Some(target) = self.anchor(input, target)
        {
            let placed = placement.place(target, Size::new(rect.w, rect.h), viewport.visible_bounds());
            base = Point::new(placed.x, placed.y);
        }
        let parent_base = parent.map_or(Point::new(0.0, 0.0), |parent| parent.base);
        let translation = visual.translation.filter(|_| !reduced_motion).map_or_else(Vec2::default, |track| track.offset(now_s));
        let mut local_transform = [1.0, 0.0, 0.0, 1.0, base.x - parent_base.x + translation.x, base.y - parent_base.y + translation.y];
        let flip = interaction.sample_flip(node, rect, now_s);
        let animated_transform = flip.is_some() || parent.is_some_and(|parent| parent.animated_transform);
        if let Some(flip) = flip {
            local_transform = compose(local_transform, matrix(flip.transform.device_matrix(rect, 1.0))?);
        }
        let authored = visual.transform.map(|transform| transform.device_matrix(rect, 1.0));
        if authored.is_some_and(|matrix| !matrix.into_iter().flatten().all(f32::is_finite)) {
            return None;
        }
        let parent_plane = parent.map_or(IDENTITY, |parent| parent.transform.m);
        let parent_3d = parent.and_then(|parent| parent.world_3d.as_deref()).copied();
        let compose_depth = parent_3d.is_some() || authored.is_some_and(|m| m != lift(matrix(m).unwrap_or(IDENTITY)));
        let (transform, world_3d) = if compose_depth {
            let parent = parent_3d.unwrap_or_else(|| lift(parent_plane));
            let local = lift(local_transform);
            let world = compose_3d(parent, authored.map_or(local, |authored| compose_3d(local, authored)));
            if !world.into_iter().flatten().all(f32::is_finite) {
                return None;
            }
            if let Some(affine) = matrix(world) {
                (affine, Some(Box::new(world)))
            } else {
                self.unsupported_projection.push(node);
                (compose(parent_plane, local_transform), None)
            }
        } else {
            let local = authored.and_then(matrix).map_or(local_transform, |affine| compose(local_transform, affine));
            (compose(parent_plane, local), None)
        };
        let inverse = inverse(transform)?;
        let scroll = tree.scroll(node);
        let active_scroll = scroll.and_then(|slot| slot.track).filter(|_| !reduced_motion);
        let scroll_offset =
            active_scroll.map_or_else(|| layout.visual_scroll_offset(node), |track| track.track.sample(now_s.min(track.horizon_time)).0);

        let authored_opacity = if visual.opacity.is_finite() { visual.opacity.clamp(0.0, 1.0) } else { 0.0 };
        let opacity_track = motion.opacity.entry(node).expect("valid node").or_insert_with(|| Track::new(f64::from(authored_opacity)));
        if opacity_track.target() != f64::from(authored_opacity) {
            let mut curve = visual.motion.opacity;
            if reduced_motion {
                curve = PropClass::Opacity.reduced(curve);
            }
            opacity_track.retarget(f64::from(authored_opacity), committed_at.as_secs_f64(), curve, PropClass::Opacity);
        }
        let opacity = (opacity_track.value(now_s) as f32).clamp(0.0, 1.0);
        let fade_active = opacity_track.moving(now_s);
        let total_opacity = opacity * parent.map_or(1.0, |parent| parent.total_opacity);
        self.has_translucency |= total_opacity > 0.0 && opacity < 1.0;
        let clip_ancestor = layout.clip_ancestor(node);
        let inherits_parent_clip = node == tree.overlay_root()
            || physical_parent == Some(tree.overlay_root())
            || physical_parent.is_some_and(|parent| {
                let effective = if layout.clip_axes(parent) == [false; 2] { layout.clip_ancestor(parent) } else { Some(parent) };
                effective == clip_ancestor
            });
        let clip_owner = if inherits_parent_clip { parent } else { clip_ancestor.and_then(|owner| self.nodes.get(owner)) };
        let (mut clip, clip_bounds) = clip_owner.map_or((CLIP_ROOT, self.viewport), |owner| (owner.child_clip, owner.child_clip_bounds));
        let mut clip_bounds = clip_bounds;
        if let Some(clipped) = flip.and_then(|flip| flip.clip) {
            clip = self.add_clip(LogicalClip {
                parent: clip,
                transform: node,
                rect: clipped,
                radii: clipped.corner_radii(visual.radius),
                axes: [true; 2],
            });
            clip_bounds = clip_bounds.intersect(&rect_bounds(transform, clipped));
        }
        let text_clip = text.scroll_clip(node);
        let axes = if text_clip.is_some() { [true; 2] } else { layout.clip_axes(node) };
        let mut child_clip = clip;
        let mut child_clip_bounds = clip_bounds;
        if let Some(client) = text_clip.or_else(|| (axes != [false; 2]).then(|| layout.local_client(node)).flatten()) {
            let radii = if axes == [true; 2] { client.corner_radii(visual.radius) } else { [0.0; 4] };
            child_clip = self.add_clip(LogicalClip { parent: clip, transform: node, rect: client, radii, axes });
            child_clip_bounds = tighten_clip(child_clip_bounds, client, transform, axes);
        }
        let reveal = tree.text_reveal(node).copied().filter(|reveal| reveal.enabled(reduced_motion)).map(|reveal| {
            let track = TextRevealTrack::update(motion.reveal.get(node).copied(), reveal, committed_at.as_secs_f64());
            motion.reveal.insert(node, track);
            if track.rest_at().is_some_and(|rest| now_s < rest) {
                self.schedule(now.saturating_add(interval));
            }
            track.sample(now_s, track.tint().map(|tint| tint.resolve(tree.theme_at(node)).0))
        });
        let (bars, bar_deadline) = scrollbar::sample(input, motion, node, scroll_offset);
        if let Some(deadline) = bar_deadline {
            self.schedule(deadline);
        }
        if active_scroll.is_some_and(|track| track.horizon_time > now_s)
            || (!reduced_motion && visual.translation.is_some_and(|track| track.distance.moving(now_s)))
            || flip.is_some()
            || fade_active
        {
            self.schedule(now.saturating_add(interval));
        }
        let hit = receives_pointer(tree, node).then(|| {
            let action = std::iter::successors(Some(node), |&candidate| tree.logical_parent(candidate)).find(|&candidate| {
                let kind = tree.node(candidate).map(|core| core.kind);
                matches!(kind, Some(NodeKind::TextInput | NodeKind::Link))
                    || tree.has_activation_handler(candidate)
                    || tree.is_focusable(candidate)
            });
            let fragments = tree.link(node).map(|_| {
                let base = layout.bounds(node).unwrap_or_default();
                text.link_window_rects(node, layout).map(|rect| offset(rect, -base.x, -base.y)).collect()
            });
            HitEntry {
                contact: ContactTarget { hit: tree.guard(node), action: action.map(|action| tree.guard(action)) },
                radii: rect.corner_radii(visual.radius),
                fragments,
            }
        });
        Some(NodeGeometry {
            parent: physical_parent,
            hit,
            world_3d,
            interactive: !bars.iter().all(Option::is_none) && tree.is_interactive(node),
            transform: Transform2D { m: transform, opacity: 1.0, _pad: 0 },
            local: rect,
            bounds: rect_bounds(transform, rect),
            clip,
            child_clip,
            clip_bounds,
            opacity,
            total_opacity,
            bars,
            reveal,
            scroll_offset,
            scrolling_text: text_clip.is_some(),
            animated_transform,
            base,
            shift,
            inverse,
            child_clip_bounds,
        })
    }

    fn add_clip(&mut self, clip: LogicalClip) -> u32 {
        let index = u32::try_from(self.clips.len()).expect("clip chain exhausted");
        self.clips.push(clip);
        index
    }

    pub(super) fn schedule(&mut self, deadline: Duration) {
        self.next_deadline = Some(self.next_deadline.map_or(deadline, |current| current.min(deadline)));
    }

    fn anchor(&self, input: &GeometryInputs<'_>, target: AnchorTarget) -> Option<Rect> {
        match target {
            AnchorTarget::Node(node) => self.nodes.get(node).map(|sample| sample.bounds).or_else(|| input.layout.bounds(node)),
            AnchorTarget::EditorCaret(node) => self.editor_caret(node, input.layout, input.text),
            AnchorTarget::TextSelection(node) => self.selection(node, input.tree, input.layout, input.text),
            AnchorTarget::Point(_) | AnchorTarget::Rect(_) => target.fixed_rect(),
        }
    }

    pub(in crate::native) fn editor_caret(&self, node: NodeId, layout: &LayoutKernel, text: &TextEngine) -> Option<Rect> {
        if text.scroll_clip(node).is_some() {
            let sample = self.nodes.get(node)?;
            let rect = rect_bounds(sample.text_transform().m, text.local_caret(node)?).intersect(&sample.child_clip_bounds);
            return (!rect.is_empty()).then_some(rect);
        }
        self.project_rect(node, layout, text.caret(node, layout)?)
    }

    pub(in crate::native) fn selection(&self, node: NodeId, tree: &Tree, layout: &LayoutKernel, text: &TextEngine) -> Option<Rect> {
        self.text_rect(node, layout, text.selection_rect(tree, layout, node)?)
    }

    pub(in crate::native) fn text_rect(&self, node: NodeId, layout: &LayoutKernel, mut rect: Rect) -> Option<Rect> {
        let sampled = self.nodes.get(node)?;
        if sampled.scrolling_text {
            let settled = layout.visual_scroll_offset(node);
            rect = offset(rect, settled.x - sampled.scroll_offset.x, settled.y - sampled.scroll_offset.y);
        }
        self.project_rect(node, layout, rect)
    }

    pub(in crate::native) fn project_rect(&self, node: NodeId, layout: &LayoutKernel, rect: Rect) -> Option<Rect> {
        let sample = self.nodes.get(node)?;
        let base = layout.bounds(node)?;
        let rect = rect_bounds(sample.transform.m, offset(rect, -base.x, -base.y)).intersect(&sample.child_clip_bounds);
        (!rect.is_empty()).then_some(rect)
    }

    pub(super) fn clip_contains(&self, mut clip: u32, pos: Point) -> bool {
        while clip != CLIP_ROOT {
            let entry = self.clips[clip as usize];
            let sample = &self.nodes[entry.transform];
            if !entry.contains(point(sample.inverse, pos)) {
                return false;
            }
            clip = entry.parent;
        }
        true
    }

    pub(in crate::native) fn hit(&self, pos: Point) -> Option<ContactTarget> {
        if !self.viewport.contains(pos) {
            return None;
        }
        self.order.iter().rev().filter(|(_, leaving)| !leaving).find_map(|&(node, _)| {
            let sample = &self.nodes[node];
            let hit = sample.hit.as_ref()?;
            if sample.total_opacity <= 0.0 || !sample.clip_bounds.contains(pos) || !self.clip_contains(sample.clip, pos) {
                return None;
            }
            let local = point(sample.inverse, pos);
            let contains = hit.fragments.as_ref().map_or_else(
                || sample.local.contains_rounded(local, hit.radii),
                |fragments| sample.local.contains(local) && fragments.iter().any(|rect| rect.contains(local)),
            );
            contains.then_some(hit.contact)
        })
    }

    pub(in crate::native) fn scrollbar_hit(&self, position: Point) -> Option<ScrollbarHit> {
        let hit = self.hit(position)?.hit.node()?;
        std::iter::successors(Some(hit), |&node| self.nodes.get(node)?.parent)
            .filter_map(|node| {
                let sampled = self.nodes.get(node)?;
                if !sampled.interactive || !self.clip_contains(sampled.child_clip, position) {
                    return None;
                }
                let local = self.local_point(node, position)?;
                sampled.bars.into_iter().flatten().find_map(|bar| bar.hit(local))
            })
            .last()
    }

    pub(in crate::native) fn bounds(&self, node: NodeId) -> Option<Rect> {
        Some(self.nodes.get(node)?.bounds)
    }

    pub(in crate::native) fn text_source_point(&self, node: NodeId, pos: Point, layout: &LayoutKernel, visible: bool) -> Option<Point> {
        let sample = self.nodes.get(node)?;
        if visible && (!self.viewport.contains(pos) || !self.clip_contains(sample.child_clip, pos)) {
            return None;
        }
        let local = point(sample.inverse, pos);
        let bounds = layout.bounds(node)?;
        let correction = if sample.scrolling_text {
            let offset = layout.visual_scroll_offset(node);
            Vec2::new(sample.scroll_offset.x - offset.x, sample.scroll_offset.y - offset.y)
        } else {
            Vec2::default()
        };
        Some(Point::new(bounds.x + local.x + correction.x, bounds.y + local.y + correction.y))
    }

    pub(in crate::native) fn local_point(&self, node: NodeId, pos: Point) -> Option<Point> {
        let sample = self.nodes.get(node)?;
        Some(point(sample.inverse, pos))
    }
}
