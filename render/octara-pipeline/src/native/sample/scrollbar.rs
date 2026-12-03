//! Shared CPU scrollbar placement, fade timing, and pointer regions.
use super::geometry::{GeometryInputs, Motion};
use octara_core::model::geometry::{Point, Rect, Vec2};
use octara_core::model::scroll::ScrollActivity;
use octara_core::model::style::ScrollbarVisibility;
use octara_core::tree::NodeId;
use octara_core::tree::arbiter::{ScrollbarAxis, ScrollbarHit, ScrollbarKey, ScrollbarPart};
use std::time::Duration;

const INSET: f32 = 2.0;
const THICKNESS: f32 = 5.0;
const EDGE: f32 = 12.0;
const MIN_THUMB: f32 = 18.0;
const FADE_DELAY: Duration = Duration::from_millis(700);
const FADE_DURATION: Duration = Duration::from_millis(230);

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::native) struct Focus {
    pub(in crate::native) hovered: Option<ScrollbarKey>,
    pub(in crate::native) dragged: Option<ScrollbarKey>,
}

#[derive(Clone, Default)]
pub(super) struct BarActivity {
    last_scroll: Option<Duration>,
    released: [Option<Duration>; 2],
    previous_offset: Option<Vec2>,
    held: [bool; 2],
}

#[derive(Clone, Copy)]
pub(super) struct Bar {
    pub(super) key: ScrollbarKey,
    pub(super) thumb: Rect,
    pub(super) alpha: f32,
    pub(super) engaged: bool,
    track: Rect,
    page: f32,
    travel: f32,
}

impl Bar {
    pub(super) fn hit(self, point: Point) -> Option<ScrollbarHit> {
        if !self.track.contains(point) {
            return None;
        }
        let axis = self.key.axis;
        let first = axis.position(Point::new(self.thumb.x, self.thumb.y));
        let end = axis.position(Point::new(self.thumb.right(), self.thumb.bottom()));
        let position = axis.position(point);
        let part = if (first..=end).contains(&position) {
            ScrollbarPart::Thumb { travel: self.travel }
        } else {
            ScrollbarPart::Track { page_delta: if position < first { -self.page } else { self.page } }
        };
        Some(ScrollbarHit { key: self.key, part })
    }
}

pub(super) fn sample(input: &GeometryInputs<'_>, motion: &mut Motion, node: NodeId, offset: Vec2) -> ([Option<Bar>; 2], Option<Duration>) {
    let visibility = input.tree.visual(node).scrollbar;
    let Some((range, client)) = input
        .layout
        .scroll_range(node)
        .zip(input.layout.local_client(node))
        .filter(|(_, client)| !client.is_empty() && visibility != ScrollbarVisibility::Hidden)
    else {
        return ([None; 2], None);
    };
    let activity = motion.bars.entry(node).expect("valid scrollbar node").or_default();
    if input.tree.scroll(node).is_some_and(|scroll| scroll.activity != ScrollActivity::Idle)
        || activity.previous_offset.is_some_and(|previous| previous != offset)
    {
        activity.last_scroll = Some(input.now);
    }
    activity.previous_offset = Some(offset);

    let mut next = None;
    let bars = [ScrollbarAxis::Vertical, ScrollbarAxis::Horizontal].map(|axis| {
        let index = usize::from(axis == ScrollbarAxis::Horizontal);
        let key = ScrollbarKey { node, axis };
        let limit = axis.offset(range.max);
        if limit <= 0.0 {
            return None;
        }
        let held = input.scrollbar_focus.hovered == Some(key) || input.scrollbar_focus.dragged == Some(key);
        if activity.held[index] && !held {
            activity.released[index] = Some(input.now);
        }
        activity.held[index] = held;
        let (alpha, deadline) = fade(
            visibility == ScrollbarVisibility::Always || held,
            activity.last_scroll.max(activity.released[index]),
            input.now,
            input.interval,
        );
        next = match (next, deadline) {
            (Some(current), Some(deadline)) => Some(std::cmp::min(current, deadline)),
            (current, deadline) => current.or(deadline),
        };

        let (start, cross, extent, other) = match axis {
            ScrollbarAxis::Vertical => (client.y, client.right(), client.h, range.max.x),
            ScrollbarAxis::Horizontal => (client.x, client.bottom(), client.w, range.max.y),
        };
        let extra = if other > 0.0 { EDGE } else { 0.0 };
        let length = extent - 2.0 * INSET - extra;
        if length <= 0.0 {
            return None;
        }
        let size = (length * extent / (extent + limit)).max(MIN_THUMB.min(length * 0.5));
        let travel = length - size;
        let first = start + INSET + travel * (axis.offset(offset) / limit).clamp(0.0, 1.0);
        let cross_start = cross - INSET - THICKNESS;
        let (thumb, track) = match axis {
            ScrollbarAxis::Vertical => {
                (Rect::new(cross_start, first, THICKNESS, size), Rect::new(cross - EDGE, start, EDGE, extent - extra))
            }
            ScrollbarAxis::Horizontal => {
                (Rect::new(first, cross_start, size, THICKNESS), Rect::new(start, cross - EDGE, extent - extra, EDGE))
            }
        };
        Some(Bar { key, thumb, alpha, engaged: held, track, page: extent, travel })
    });
    (bars, next)
}

fn fade(pinned: bool, last_activity: Option<Duration>, now: Duration, interval: Duration) -> (f32, Option<Duration>) {
    if pinned {
        return (1.0, None);
    }
    let Some(last_activity) = last_activity else { return (0.0, None) };
    let start = last_activity.saturating_add(FADE_DELAY);
    let end = start.saturating_add(FADE_DURATION);
    if now < start {
        (1.0, Some(start))
    } else if now < end {
        ((end - now).as_secs_f32() / FADE_DURATION.as_secs_f32(), Some(now.saturating_add(interval).min(end)))
    } else {
        (0.0, None)
    }
}
