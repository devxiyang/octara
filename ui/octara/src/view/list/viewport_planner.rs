//! Pixel bands and scroll deadbands for a vertical virtual viewport.

use super::extent_index::ExtentIndex;
use octara_core::model::{
    geometry::Vec2,
    scroll::{ScrollState, ScrollWindow},
};
use std::{hash::Hash, ops::Range};

/// Offscreen keys in the viewport's prefetch band, in mounting priority order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrefetchHint<K> {
    pub keys: Vec<K>,
}

#[derive(PartialEq)]
pub(super) struct ViewportPlan<K> {
    pub visible: Range<usize>,
    pub prefetch: Range<usize>,
    pub window: ScrollWindow,
    pub hint: PrefetchHint<K>,
}

pub(super) struct ViewportPlanner;

impl ViewportPlanner {
    pub(super) fn plan<K: Clone + Eq + Hash + 'static>(
        index: &ExtentIndex<K>,
        scroll: ScrollState,
        viewport_height: f32,
        prefetch_viewports: f32,
    ) -> ViewportPlan<K> {
        let summary = index.summary();
        let height = nonnegative(viewport_height);
        let offset = nonnegative(scroll.offset.y).min((summary.total_height - height).max(0.0));
        let velocity = if scroll.velocity.y.is_finite() { f64::from(scroll.velocity.y) } else { 0.0 };
        let end = offset + height;
        let moving_up = velocity < 0.0;
        let visible = if height > 0.0 { band(index, offset, end, moving_up) } else { 0..0 };

        // Scale the directional bias over a quarter second of travel, capped at
        // three times the configured buffer ahead and half of it behind.
        let buffer = height * nonnegative(prefetch_viewports);
        let prefetch = if buffer > 0.0 {
            let bias = (velocity.abs() * 0.25 / height).min(1.0);
            let ahead = buffer * (1.0 + 2.0 * bias);
            let behind = buffer * (1.0 - 0.5 * bias);
            let (above, below) = if moving_up { (ahead, behind) } else { (behind, ahead) };
            band(index, (offset - above).max(0.0), end + below, moving_up)
        } else {
            visible.clone()
        };
        let above = (prefetch.start..visible.start).rev();
        let below = visible.end..prefetch.end;
        let key = |rank| index.key_at(rank).expect("prefetch rank belongs to the extent index").clone();
        let keys = if moving_up { above.chain(below).map(key).collect() } else { below.chain(above).map(key).collect() };
        let window = scroll_window(index, offset, height, &prefetch);
        ViewportPlan { visible, prefetch, window, hint: PrefetchHint { keys } }
    }
}

impl<K: Clone + Eq + Hash + 'static> ViewportPlan<K> {
    /// Restrict the deadband to a run of ready rows when only part of the prefetch band is mounted.
    pub(super) fn window_for_resident(
        &self,
        index: &ExtentIndex<K>,
        scroll: ScrollState,
        viewport_height: f32,
        contiguous: Range<usize>,
    ) -> ScrollWindow {
        let height = nonnegative(viewport_height);
        let offset = nonnegative(scroll.offset.y).min((index.summary().total_height - height).max(0.0));
        let ready = scroll_window(index, offset, height, &contiguous);
        ScrollWindow {
            min: Vec2::new(self.window.min.x, self.window.min.y.max(ready.min.y)),
            max: Vec2::new(self.window.max.x, self.window.max.y.min(ready.max.y)),
        }
    }
}

fn band<K: Clone + Eq + Hash + 'static>(index: &ExtentIndex<K>, start: f64, end: f64, moving_up: bool) -> Range<usize> {
    let mut first = index.rank_at(start);
    // At an exact band edge include the entering row so waking on a deadband
    // boundary can extend coverage even before crossing it.
    if moving_up && first > 0 && index.offset(first) == start {
        first -= 1;
    }
    let last = (index.rank_at(end) + 1).min(index.summary().count);
    first..last
}

fn scroll_window<K: Clone + Eq + Hash + 'static>(index: &ExtentIndex<K>, offset: f64, height: f64, covered: &Range<usize>) -> ScrollWindow {
    let count = index.summary().count;
    let (min, max) = if count == 0 || height == 0.0 {
        (f32::MIN, f32::MAX)
    } else if covered.is_empty() {
        (offset as f32, offset as f32)
    } else {
        // Keep half the available slack in reserve for a replan. A covered
        // document edge needs no wakeup in the outward direction.
        let min = if covered.start == 0 { f32::MIN } else { offset.midpoint(index.offset(covered.start).min(offset)) as f32 };
        let max = if covered.end >= count { f32::MAX } else { offset.midpoint((index.offset(covered.end) - height).max(offset)) as f32 };
        (min, max)
    };
    ScrollWindow { min: Vec2::new(f32::MIN, min), max: Vec2::new(f32::MAX, max) }
}

fn nonnegative(value: f32) -> f64 {
    if value.is_finite() { f64::from(value.max(0.0)) } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VirtualOptions;
    use octara_core::runtime::ReactiveWorld;

    fn extent(count: usize) -> ExtentIndex<usize> {
        let mut world = ReactiveWorld::new();
        let list = world.build(world.root_scope(), None).list_from((0..count).map(|key| (key, ())));
        let mut index = ExtentIndex::new(20.0);
        index.topology(&mut world.read(), list.read_only(), 100.0, false, &VirtualOptions::default());
        index
    }

    #[test]
    fn prefetch_bias_follows_velocity_and_prioritizes_rows_in_that_direction() {
        let index = extent(200);
        let mut scroll = ScrollState { offset: Vec2::new(0.0, 401.0), ..Default::default() };
        let resting = ViewportPlanner::plan(&index, scroll, 100.0, 0.5);
        assert_eq!(resting.visible, 20..26);
        assert_eq!(resting.prefetch, 17..28);

        scroll.velocity.y = 500.0;
        let down = ViewportPlanner::plan(&index, scroll, 100.0, 0.5);
        assert_eq!(down.visible, resting.visible);
        assert_eq!(down.prefetch, 18..33);
        assert_eq!(down.hint.keys, [26, 27, 28, 29, 30, 31, 32, 19, 18]);

        scroll.velocity.y = -500.0;
        let up = ViewportPlanner::plan(&index, scroll, 100.0, 0.5);
        assert_eq!(up.visible, resting.visible);
        assert_eq!(up.prefetch, 12..27);
        assert_eq!(up.hint.keys, [19, 18, 17, 16, 15, 14, 13, 12, 26]);
    }

    #[test]
    fn deferred_prefetch_restricts_the_deadband_to_ready_rows() {
        let index = extent(200);
        let scroll = ScrollState { offset: Vec2::new(0.0, 401.0), ..Default::default() };
        let plan = ViewportPlanner::plan(&index, scroll, 100.0, 0.5);
        let restricted = plan.window_for_resident(&index, scroll, 100.0, 20..26);
        assert!(restricted.contains(scroll.offset));
        assert_eq!(restricted.min.y, 400.5);
        assert_eq!(restricted.max.y, 410.5);
        assert!(restricted.min.y > plan.window.min.y);
        assert!(restricted.max.y < plan.window.max.y);
    }

    #[test]
    fn pixel_bands_inside_one_tall_row_do_not_prefetch_neighboring_keys() {
        let mut world = ReactiveWorld::new();
        let list = world.build(world.root_scope(), None).list_from([(0, 20.0), (1, 1_000.0), (2, 20.0)]);
        let mut index = ExtentIndex::new(32.0);
        index.topology(
            &mut world.read(),
            list.read_only(),
            100.0,
            false,
            &VirtualOptions::default().measure_height(|_, height, _| *height),
        );
        let scroll = ScrollState { offset: Vec2::new(0.0, 500.0), velocity: Vec2::new(0.0, 500.0), ..Default::default() };
        let plan = ViewportPlanner::plan(&index, scroll, 100.0, 0.5);
        assert_eq!(plan.visible, 1..2);
        assert_eq!(plan.prefetch, 1..2);
        assert!(plan.hint.keys.is_empty());
        assert!(plan.window.contains(Vec2::new(0.0, 650.0)));
    }

    #[test]
    fn zero_prefetch_keeps_the_entering_row_at_an_exact_boundary() {
        let index = extent(200);
        let mut scroll = ScrollState { offset: Vec2::new(0.0, 400.0), ..Default::default() };
        let down = ViewportPlanner::plan(&index, scroll, 100.0, 0.0);
        assert_eq!(down.visible, 20..26);
        assert_eq!(down.prefetch, down.visible);
        assert!(down.window.max.y > 400.0);
        scroll.velocity.y = -100.0;
        let up = ViewportPlanner::plan(&index, scroll, 100.0, 0.0);
        assert_eq!(up.visible, 19..26);
        assert!(up.window.min.y < 400.0);
        assert!(up.hint.keys.is_empty());
    }
}
