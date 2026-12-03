use super::node::{BuildNode, Writer, edges, packed, radius};
use super::{BuildOptions, GpuProjection, SceneNode};
use crate::layout::LayoutKernel;
use crate::text::TextEngine;
use octara_core::model::geometry::{Point, Rect, Side, Vec2};
use octara_core::model::motion::{Curve, PropClass, Spring, TextRevealKind};
use octara_core::model::scroll::{ScrollActivity, ScrollTrack};
use octara_core::model::style::{Position, ScrollbarVisibility};
use octara_core::model::theme::ColorToken;
use octara_core::tree::arbiter::{ScrollbarAxis, ScrollbarHit, ScrollbarKey, ScrollbarPart};
use octara_core::tree::{NodeFlags, NodeId, Tree};
use octara_render::abi::*;
use octara_render::pages::PageId;
use std::f32::consts::TAU;

const INSET: f32 = 2.0;
const THICKNESS: f32 = 5.0;
const EDGE: f32 = 12.0;
const MIN_THUMB: f32 = 18.0;
const HELD: f64 = 1.0e15;
const INACTIVE: f64 = -1.0e15;
const AXES: [ScrollbarAxis; 2] = [ScrollbarAxis::Vertical, ScrollbarAxis::Horizontal];

pub(super) fn update(
    draft: &mut BuildNode,
    tree: &Tree,
    layout: &LayoutKernel,
    text: &TextEngine,
    node: NodeId,
    options: &BuildOptions,
    previous: Option<(SpatialNode, Option<MotionTrack>)>,
) {
    let old_opacity_track = previous.and_then(|(_, track)| track);
    let previous = previous.map(|(spatial, _)| spatial);
    let bounds = layout.paint_bounds(node).unwrap_or_default();
    let parent = spatial_parent(tree, layout, node);
    let parent_bounds = parent.and_then(|parent| layout.paint_bounds(parent)).unwrap_or_default();
    let depth = std::iter::successors(parent, |&parent| tree.physical_parent(parent)).count().min(u16::MAX as usize) as u16;
    let mut origin = [bounds.x - parent_bounds.x, bounds.y - parent_bounds.y];
    let (scale, transform) = axis_transform(tree, node, bounds, options.now);
    origin[0] += transform[0];
    origin[1] += transform[1];

    let visual = tree.visual(node);
    let rect = Rect::new(0.0, 0.0, bounds.w, bounds.h);
    let axes = layout.clip_axes(node);
    let mut flags = 0;
    let mut clip = layout.local_client(node).filter(|_| axes != [false; 2]).unwrap_or(rect);
    let radii = if axes == [true; 2] { radius(visual, clip) } else { [0.0; 4] };
    if axes != [false; 2] || node == tree.root() {
        flags |= SPATIAL_HAS_CLIP;
        if node == tree.root() {
            clip = Rect::new(0.0, 0.0, options.viewport.size.width, options.viewport.size.height);
        } else if !axes[0] {
            clip.x = -1.0e8;
            clip.w = 2.0e8;
        } else if !axes[1] {
            clip.y = -1.0e8;
            clip.h = 2.0e8;
        }
    }
    if radii != [0.0; 4] {
        flags |= SPATIAL_ROUNDED_CLIP;
    }
    if scale != [1.0; 2] {
        flags |= SPATIAL_TRANSFORM_2D;
    }
    let mut sticky_limits = [-1.0e8, -1.0e8, 1.0e8, 1.0e8];
    if tree.layout_style_ref(node).position == Position::Sticky
        && let Some(port) = layout.scroll_ancestor(node).and_then(|parent| layout.scroll_client(parent))
    {
        flags |= SPATIAL_STICKY;
        sticky_limits = [port.x, port.y, (port.right() - rect.w).max(port.x), (port.bottom() - rect.h).max(port.y)];
    }

    let scroll = layout.visual_scroll_offset(node);
    draft.tracks = [None, None];
    draft.reveal = text_reveal(tree, node, options);
    if layout.scroll_range(node).is_some() {
        flags |= SPATIAL_SCROLL;
        if !options.reduced_motion {
            draft.tracks[0] =
                tree.scroll(node).and_then(|slot| slot.track).map(|active| scroll_track(active.track, active.horizon_time, scroll));
        }
    } else if let Some(previous) = previous
        && previous.local_origin != origin
        && !options.reduced_motion
    {
        draft.tracks[0] = motion(
            visual.motion.layout,
            options.now,
            [previous.local_origin[0] - origin[0], previous.local_origin[1] - origin[1], 0.0, 0.0],
            [0.0; 4],
            PropClass::Spatial,
        );
    }
    let opacity = if tree.is_shown(node) { visual.opacity } else { 0.0 };
    if let Some(previous) = previous {
        let previous = old_opacity_track.map_or_else(|| previous.base_opacity(), |track| track.to[0]);
        if previous != opacity && (old_opacity_track.is_some() || pack_half2([previous, 0.0]) != pack_half2([opacity, 0.0])) {
            let curve = if options.reduced_motion { PropClass::Opacity.reduced(visual.motion.opacity) } else { visual.motion.opacity };
            draft.tracks[1] = motion(curve, options.now, [previous, 0.0, 0.0, 0.0], [opacity, 0.0, 0.0, 0.0], PropClass::Opacity);
        } else {
            draft.tracks[1] = old_opacity_track;
        }
    }

    draft.anchor = tree.overlay(node).and_then(|overlay| {
        let (anchor, placement) = overlay.target?;
        let anchor = anchor.node()?;
        Some(AnchorConstraint {
            target_spatial_id: node.index(),
            anchor_spatial_id: anchor.index(),
            preferred_side: match placement.side {
                Side::Top => ANCHOR_TOP,
                Side::Right => ANCHOR_RIGHT,
                Side::Bottom => ANCHOR_BOTTOM,
                Side::Left => ANCHOR_LEFT,
            },
            flags: ANCHOR_AUTO_FLIP | ANCHOR_CLAMP_VIEWPORT,
            floating_size: [rect.w, rect.h],
            margin_px: placement.margin.max(placement.gap),
            arrow_page_prim_ref: u32::MAX,
        })
    });
    if draft.anchor.is_some() {
        flags |= SPATIAL_ANCHORED;
    }
    draft.spatial_extra = (flags & (SPATIAL_ROUNDED_CLIP | SPATIAL_TRANSFORM_2D | SPATIAL_STICKY) != 0).then(|| SpatialExtra {
        sticky_limits,
        local_scale: scale,
        clip_radii: pack_half4(radii),
    });
    draft.spatial = SpatialNode {
        parent: parent.map_or(NO_SPATIAL_NODE, NodeId::index),
        depth,
        flags,
        track_offset_id: NO_TRACK,
        track_opacity_id: NO_TRACK,
        local_origin: origin,
        local_scroll: [scroll.x, scroll.y],
        local_clip: edges(clip),
        opacity_elevation: pack_half2([if draft.tracks[1].is_some() { 1.0 } else { opacity }, 0.0]),
        ..SpatialNode::default()
    };
    if let Some(clip) = text.scroll_clip(node) {
        draft.spatial.local_clip = edges(clip);
        draft.spatial.flags |= SPATIAL_HAS_CLIP;
    }
    draft.bars = scrollbar_descriptors(tree, layout, node, options);
    if previous.is_some_and(|old| old.local_scroll != draft.spatial.local_scroll) {
        for bar in draft.bars.iter_mut().flatten() {
            if bar.last_active_time_s == INACTIVE {
                bar.last_active_time_s = options.now;
            }
        }
    }
}

fn spatial_parent(tree: &Tree, layout: &LayoutKernel, node: NodeId) -> Option<NodeId> {
    let scroll = layout.scroll_ancestor(node);
    let clip = layout.clip_ancestor(node);
    std::iter::successors(tree.physical_parent(node), |&parent| tree.physical_parent(parent)).find(|&parent| {
        let parent_scroll = if layout.scroll_range(parent).is_some() { Some(parent) } else { layout.scroll_ancestor(parent) };
        let parent_clip = if layout.clip_axes(parent) != [false; 2] { Some(parent) } else { layout.clip_ancestor(parent) };
        parent_scroll == scroll && parent_clip == clip
    })
}

fn text_reveal(tree: &Tree, node: NodeId, options: &BuildOptions) -> Option<MotionTrack> {
    let reveal = tree.text_reveal(node).copied().filter(|reveal| !reveal.finished && reveal.enabled(options.reduced_motion))?;
    let limit = reveal.revealed_bytes as f32;
    let opaque = reveal.visible_bytes.min(reveal.revealed_bytes) as f32;
    let mut track = MotionTrack { kind: MOTION_TEXT_REVEAL, start_time_s: options.now, ..MotionTrack::default() };
    match reveal.kind {
        TextRevealKind::Fade { duration_secs } => {
            track.flags = MOTION_REVEAL_FADE;
            track.duration_s = duration_secs.max(0.0);
            track.from = [0.0, limit, opaque, 0.0];
            track.to = [1.0, limit, opaque, 0.0];
        }
        TextRevealKind::Gradient { trail_bytes, glide_bytes_per_sec, .. } => {
            let trail = trail_bytes as f32;
            track.duration_s = if glide_bytes_per_sec > 0.0 { (limit + trail - opaque) / glide_bytes_per_sec } else { 0.0 };
            track.from = [opaque, limit, opaque, trail];
            track.to = [limit + trail, limit, opaque, trail];
        }
    }
    Some(track)
}

fn axis_transform(tree: &Tree, node: NodeId, bounds: Rect, now: f64) -> ([f32; 2], [f32; 2]) {
    let visual = tree.visual(node);
    let mut scale = [1.0; 2];
    let mut translation = [0.0; 2];
    if let Some(transform) = visual.transform
        && transform.rotation == [0.0; 3]
        && transform.perspective.is_none()
    {
        let matrix = transform.device_matrix(Rect::new(0.0, 0.0, bounds.w, bounds.h), 1.0);
        scale = [matrix[0][0], matrix[1][1]];
        translation = [matrix[3][0], matrix[3][1]];
    }
    if let Some(track) = visual.translation {
        let shift = track.offset(now);
        translation[0] += shift.x;
        translation[1] += shift.y;
    }
    (scale, translation)
}

pub(super) fn motion(curve: Curve, now: f64, from: [f32; 4], to: [f32; 4], class: PropClass) -> Option<MotionTrack> {
    let mut track = MotionTrack { start_time_s: now, from, to, rest_epsilon: class.epsilon() as f32, ..MotionTrack::default() };
    match curve {
        Curve::Instant => return None,
        Curve::Spring(spring) => apply_spring(&mut track, spring),
        Curve::Fade(duration) => {
            track.kind = MOTION_CUBIC_BEZIER;
            track.duration_s = duration;
            track.velocity = [0.42, 0.0, 0.58, 1.0];
        }
        Curve::EaseOut(duration) => {
            track.kind = MOTION_CUBIC_BEZIER;
            track.duration_s = duration;
            track.velocity = [0.0, 0.0, 0.58, 1.0];
        }
    }
    Some(track)
}

fn scroll_track(track: ScrollTrack, horizon: f64, base: Vec2) -> MotionTrack {
    let vector = |v: Vec2| [v.x, v.y, 0.0, 0.0];
    let relative = |v: Vec2| [v.x - base.x, v.y - base.y, 0.0, 0.0];
    let mut descriptor = MotionTrack {
        start_time_s: track.start_time(),
        duration_s: (horizon - track.start_time()).max(0.0) as f32,
        rest_epsilon: PropClass::Spatial.epsilon() as f32,
        ..MotionTrack::default()
    };
    match track {
        ScrollTrack::Spring { origin, target, velocity, params, .. } => {
            descriptor.from = relative(origin);
            descriptor.to = relative(target);
            descriptor.velocity = vector(velocity);
            apply_spring(&mut descriptor, params);
        }
        ScrollTrack::Decay { origin, velocity, rate_per_ms, .. } => {
            descriptor.kind = MOTION_MOMENTUM;
            descriptor.from = relative(origin);
            descriptor.to = relative(track.sample(horizon).0);
            descriptor.velocity = vector(velocity);
            descriptor.stiffness = (-rate_per_ms.ln() * 1000.0) as f32;
        }
    }
    descriptor
}

fn apply_spring(track: &mut MotionTrack, spring: Spring) {
    let omega = TAU / spring.duration;
    let damping = if spring.bounce >= 0.0 { 1.0 - spring.bounce } else { 1.0 / (1.0 + spring.bounce) };
    track.kind = MOTION_SPRING;
    track.stiffness = omega * omega;
    track.damping = 2.0 * omega * damping;
}

fn scrollbar_descriptors(tree: &Tree, layout: &LayoutKernel, node: NodeId, options: &BuildOptions) -> [Option<ScrollbarDesc>; 2] {
    let visibility = tree.visual(node).scrollbar;
    let Some((range, client)) = layout
        .scroll_range(node)
        .zip(layout.local_client(node))
        .filter(|(_, client)| !client.is_empty() && visibility != ScrollbarVisibility::Hidden)
    else {
        return [None; 2];
    };
    let scroll = tree.scroll(node);
    AXES.map(|axis| {
        let max = axis.offset(range.max);
        if max <= 0.0 {
            return None;
        }
        let (axis_id, extent, other) = match axis {
            ScrollbarAxis::Vertical => (SCROLLBAR_VERTICAL, client.h, range.max.x),
            ScrollbarAxis::Horizontal => (SCROLLBAR_HORIZONTAL, client.w, range.max.y),
        };
        let extra = if other > 0.0 { EDGE } else { 0.0 };
        let key = ScrollbarKey { node, axis };
        let engaged = options.hovered == Some(key) || options.dragged == Some(key);
        let active = if visibility == ScrollbarVisibility::Always || engaged {
            HELD
        } else if scroll.is_some_and(|scroll| scroll.activity != ScrollActivity::Idle) {
            options.now
        } else {
            INACTIVE
        };
        let insets =
            if axis == ScrollbarAxis::Vertical { [INSET, INSET, INSET + extra, INSET] } else { [INSET, INSET + extra, INSET, INSET] };
        Some(ScrollbarDesc {
            scroll_spatial_id: node.index(),
            target_page_prim_ref: u32::MAX,
            axis: axis_id | if engaged { SCROLLBAR_ENGAGED } else { 0 },
            min_thumb_px: MIN_THUMB.min(((extent - 2.0 * INSET - extra) * 0.5).max(0.0)),
            content_extent: extent + max,
            viewport_extent: extent,
            last_active_time_s: active,
            track_insets: insets,
            ..ScrollbarDesc::default()
        })
    })
}

pub(super) fn reserve_scrollbars(writer: &mut Writer<'_>, tree: &Tree, layout: &LayoutKernel, _options: &BuildOptions) {
    let Some(client) = layout.local_client(writer.node) else { return };
    if writer.draft.bars.iter().all(Option::is_none) {
        return;
    }
    writer.new_page();
    for (axis, bar) in writer.draft.bars.into_iter().enumerate() {
        let Some(bar) = bar else { continue };
        let offset = if bar.axis & 1 == SCROLLBAR_VERTICAL {
            [client.right() - INSET - THICKNESS, client.y + INSET]
        } else {
            [client.x + INSET, client.bottom() - INSET - THICKNESS]
        };
        let (width, height) = if bar.axis & 1 == SCROLLBAR_VERTICAL {
            (THICKNESS, bar.min_thumb_px.max(1.0))
        } else {
            (bar.min_thumb_px.max(1.0), THICKNESS)
        };
        let rect = Rect::new(offset[0], offset[1], width, height);
        let color = ColorToken::TextSubtle.alpha(0.55).resolve(tree.theme_at(writer.node)).0;
        let payload = QuadPayload {
            rect: edges(rect),
            radius_and_border: pack_half2([THICKNESS * 0.5, 0.0]),
            color: packed(color),
            ..QuadPayload::default()
        };
        writer.draft.bar_lanes[axis] = writer.emit(PrimKind::RoundedQuad, 0, payload.into(), client);
    }
}

pub(super) fn scrollbar_hit(
    tree: &Tree,
    layout: &LayoutKernel,
    node: NodeId,
    point: Point,
    _hovered: Option<ScrollbarKey>,
    _dragged: Option<ScrollbarKey>,
) -> Option<ScrollbarHit> {
    if tree.visual(node).scrollbar == ScrollbarVisibility::Hidden
        || !tree.is_interactive(node)
        || tree.node(node).is_some_and(|node| node.flags.contains(NodeFlags::POINTER_EVENTS_NONE))
    {
        return None;
    }
    let (range, client) = layout.scroll_range(node).zip(layout.scroll_client(node))?;
    AXES.into_iter().find_map(|axis| {
        let limit = axis.offset(range.max);
        let (start, cross, extent, other) = match axis {
            ScrollbarAxis::Vertical => (client.y, client.right(), client.h, range.max.x),
            ScrollbarAxis::Horizontal => (client.x, client.bottom(), client.w, range.max.y),
        };
        let extra = if other > 0.0 { EDGE } else { 0.0 };
        let track = match axis {
            ScrollbarAxis::Vertical => Rect::new(cross - EDGE, start, EDGE, extent - extra),
            ScrollbarAxis::Horizontal => Rect::new(start, cross - EDGE, extent - extra, EDGE),
        };
        let length = extent - 2.0 * INSET - extra;
        if limit <= 0.0 || length <= 0.0 || !track.contains(point) {
            return None;
        }
        let size = (length * extent / (extent + limit)).max(MIN_THUMB.min(length * 0.5));
        let travel = (length - size).max(0.0);
        let first = start + INSET + travel * axis.offset(layout.scroll_offset(node)) / limit;
        let position = axis.position(point);
        let part = if (first..=first + size).contains(&position) {
            ScrollbarPart::Thumb { travel }
        } else {
            ScrollbarPart::Track { page_delta: if position < first { -extent } else { extent } }
        };
        Some(ScrollbarHit { key: ScrollbarKey { node, axis }, part })
    })
}

pub(super) fn inactive_spatial() -> SpatialNode {
    SpatialNode { parent: NO_SPATIAL_NODE, track_offset_id: NO_TRACK, track_opacity_id: NO_TRACK, ..SpatialNode::default() }
}

pub(super) fn commit(projection: &mut GpuProjection, node: NodeId, draft: &mut BuildNode, record: &mut SceneNode) -> bool {
    let scene = &mut projection.scene;
    let spatial = node.index() as usize;
    if scene.spatial_nodes.len() <= spatial {
        scene.spatial_nodes.resize(spatial + 1, inactive_spatial());
    }
    let mut changed = false;
    for index in 0..2 {
        if draft.tracks[index].is_none() && !draft.has_geometry {
            let previous = scene.spatial_nodes[spatial];
            let previous = if index == 0 { previous.track_offset_id } else { previous.track_opacity_id };
            if index == 1 || draft.spatial.flags & SPATIAL_SCROLL == 0 {
                if index == 0 {
                    draft.spatial.track_offset_id = previous;
                } else {
                    draft.spatial.track_opacity_id = previous;
                }
                continue;
            }
        }
        changed |= slot(
            &mut scene.tracks,
            &mut record.motion[index],
            draft.tracks[index],
            MotionTrack { kind: u32::MAX, ..MotionTrack::default() },
        );
        if draft.tracks[index].is_some()
            && let Some(slot) = record.motion[index]
        {
            if index == 0 {
                draft.spatial.track_offset_id = slot as u32;
            } else {
                draft.spatial.track_opacity_id = slot as u32;
            }
        }
    }
    let previous_extra = scene.spatial_nodes[spatial].extra_id;
    if let Some(extra) = draft.spatial_extra {
        draft.spatial.extra_id = if previous_extra != NO_SPATIAL_EXTRA {
            previous_extra
        } else if let Some(index) = projection.free_spatial_extras.pop() {
            index
        } else {
            let index = scene.spatial_extras.len() as u32;
            scene.spatial_extras.push(SpatialExtra::default());
            index
        };
        changed |= replace_if_different(&mut scene.spatial_extras[draft.spatial.extra_id as usize], extra);
    } else if previous_extra != NO_SPATIAL_EXTRA {
        projection.free_spatial_extras.push(previous_extra);
    }
    changed |= replace_if_different(&mut scene.spatial_nodes[spatial], draft.spatial);
    let invalid_anchor =
        AnchorConstraint { target_spatial_id: NO_SPATIAL_NODE, anchor_spatial_id: NO_SPATIAL_NODE, ..AnchorConstraint::default() };
    changed |= slot(&mut scene.anchors, &mut record.anchor, draft.anchor, invalid_anchor);
    for index in 0..2 {
        let bar = draft.bars[index].and_then(|mut bar| {
            if draft.has_geometry {
                let (page, lane) = draft.bar_lanes[index]?;
                bar.target_page_prim_ref = pack(record.pages[page], lane);
            } else {
                let previous = record.scrollbars[index].and_then(|index| scene.scrollbars.get(index))?;
                bar.target_page_prim_ref = previous.target_page_prim_ref;
                if bar.last_active_time_s == INACTIVE && previous.last_active_time_s >= 0.0 {
                    bar.last_active_time_s = previous.last_active_time_s.min(projection.sampled_at);
                }
            }
            Some(bar)
        });
        let invalid_bar = ScrollbarDesc { target_page_prim_ref: u32::MAX, scroll_spatial_id: NO_SPATIAL_NODE, ..ScrollbarDesc::default() };
        changed |= slot(&mut scene.scrollbars, &mut record.scrollbars[index], bar, invalid_bar);
    }
    changed |=
        slot(&mut projection.scene.tracks, &mut record.reveal, draft.reveal, MotionTrack { kind: u32::MAX, ..MotionTrack::default() });
    if draft.has_geometry {
        changed |= paragraph(projection, draft, record);
    } else if let Some(paragraph) = record.paragraph {
        projection.scene.paragraphs[paragraph].reveal_track_id =
            record.reveal.filter(|_| draft.reveal.is_some()).map_or(NO_TRACK, |slot| slot as u32);
    }
    changed
}

fn paragraph(projection: &mut GpuProjection, draft: &BuildNode, record: &mut SceneNode) -> bool {
    let scene = &mut projection.scene;
    let cpu_words = &draft.words;
    let mut changed = false;
    if !cpu_words.is_empty() {
        if record.words.len() < cpu_words.len() {
            let start = scene.word_spans.len();
            scene.word_spans.resize(start + cpu_words.len(), WordSpan::default());
            record.words.clear();
            record.words.extend(start..start + cpu_words.len());
        }
        for (word, &index) in cpu_words.iter().zip(&record.words) {
            let span = WordSpan { glyph_start: pack(record.pages[word.page], word.lane), ..word.span };
            changed |= replace_if_different(&mut scene.word_spans[index], span);
        }
    }
    let paragraph = draft.paragraph.filter(|_| !cpu_words.is_empty()).map(|paragraph| ParagraphDesc {
        word_offset: record.words[0] as u32,
        reveal_track_id: record.reveal.filter(|_| draft.reveal.is_some()).map_or(NO_TRACK, |slot| slot as u32),
        word_count: cpu_words.len() as u32,
        first_page_id: record.pages[cpu_words[0].page].index(),
        ..paragraph
    });
    changed |= slot(&mut scene.paragraphs, &mut record.paragraph, paragraph, ParagraphDesc::default());
    if let Some(selection) = &draft.selection
        && let Some(paragraph) = record.paragraph
    {
        let selected = selection
            .range
            .as_ref()
            .and_then(|range| {
                let start = cpu_words.iter().position(|word| word.span.source_end as usize > range.start)?;
                let end = cpu_words.iter().rposition(|word| word.span.source_end as usize <= range.end)?;
                (start <= end).then_some((start as u32, end as u32 + 1))
            })
            .unwrap_or_default();
        let descriptor = SelectionRange {
            paragraph_or_grid_id: paragraph as u32,
            start_index: selected.0,
            end_index: selected.1,
            color: selection.color,
            flags: SELECTION_HIGHLIGHT,
            output_lane: selection.lane as u32,
            output_capacity: selection.capacity as u32,
            output_page_order: record.selection.and_then(|index| scene.selections.get(index)).map_or(0, |old| old.output_page_order),
        };
        record.selection_page = Some(record.pages[selection.page]);
        changed |= slot(&mut scene.selections, &mut record.selection, Some(descriptor), SelectionRange::default());
        return changed;
    }
    record.selection_page = None;
    changed | slot(&mut scene.selections, &mut record.selection, None, SelectionRange::default())
}

pub(super) fn retire(projection: &mut GpuProjection, node: NodeId, record: &SceneNode) {
    let scene = &mut projection.scene;
    if let Some(spatial) = scene.spatial_nodes.get_mut(node.index() as usize) {
        if spatial.extra_id != NO_SPATIAL_EXTRA {
            projection.free_spatial_extras.push(spatial.extra_id);
        }
        *spatial = inactive_spatial();
    }
    for index in record.motion.into_iter().flatten().chain(record.reveal) {
        scene.tracks[index] = MotionTrack { kind: u32::MAX, ..MotionTrack::default() };
    }
    for index in record.scrollbars.into_iter().flatten() {
        scene.scrollbars[index].target_page_prim_ref = u32::MAX;
    }
    if let Some(index) = record.anchor {
        scene.anchors[index].target_spatial_id = NO_SPATIAL_NODE;
    }
    if let Some(index) = record.paragraph {
        scene.paragraphs[index].word_count = 0;
    }
    if let Some(index) = record.selection {
        scene.selections[index].output_capacity = 0;
    }
}

fn pack(page: PageId, lane: usize) -> u32 {
    page.index() * PRIMS_PER_PAGE as u32 + lane as u32
}

fn slot<T: Copy + PartialEq>(entries: &mut Vec<T>, index: &mut Option<usize>, value: Option<T>, empty: T) -> bool {
    match (*index, value) {
        (Some(index), value) => replace_if_different(&mut entries[index], value.unwrap_or(empty)),
        (None, Some(value)) => {
            *index = Some(entries.len());
            entries.push(value);
            true
        }
        (None, None) => false,
    }
}

fn replace_if_different<T: PartialEq>(current: &mut T, value: T) -> bool {
    if *current == value {
        return false;
    }
    *current = value;
    true
}
