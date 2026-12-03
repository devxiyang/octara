//! Scope-owned state for pull-to-refresh on a vertical scrollport.

use octara::prelude::*;

#[derive(Clone, Copy)]
pub struct PullToRefresh {
    threshold: f32,
    scroll: Signal<ScrollState>,
    armed: Signal<bool>,
    refreshing: Signal<bool>,
}

impl PullToRefresh {
    /// Creates a controller with a threshold in logical pixels of resisted pull.
    pub fn new(build: &mut BuildCx<'_>, threshold: f32) -> Self {
        assert!(threshold.is_finite() && threshold > 0.0, "refresh threshold must be finite and positive");
        Self { threshold, scroll: build.signal(ScrollState::default()), armed: build.signal(false), refreshing: build.signal(false) }
    }

    /// The visible pull distance, including the rebound after release.
    pub fn distance(self, read: &mut ReadCx<'_>) -> f32 {
        (-read.get(self.scroll).overscroll.y).max(0.0)
    }

    pub fn threshold(self) -> f32 {
        self.threshold
    }

    pub fn is_refreshing(self, read: &mut ReadCx<'_>) -> bool {
        read.get(self.refreshing)
    }

    /// Ends the loading state when the caller's refresh work completes.
    pub fn finish(self, write: &mut WriteCx<'_>) {
        write.set_if_changed(self.refreshing, false);
    }

    pub fn attach<C>(self, scrollport: El<C>, refresh: impl Fn(&mut WriteCx<'_>) + 'static) -> El<C> {
        self.attach_with_haptic(scrollport, refresh, |_| {})
    }

    /// Calls `threshold_haptic` when a pull crosses the threshold upward.
    /// The caller can issue a platform haptics command from this hook.
    pub fn attach_with_haptic<C>(
        self,
        scrollport: El<C>,
        refresh: impl Fn(&mut WriteCx<'_>) + 'static,
        threshold_haptic: impl Fn(&mut WriteCx<'_>) + 'static,
    ) -> El<C> {
        scrollport.observe_scroll_state(self.scroll).on_overscroll(move |write, event| {
            let reached = !write.get(self.refreshing) && -event.displacement.y >= self.threshold;
            match event.phase {
                GesturePhase::Started | GesturePhase::Changed => {
                    // A new pull can catch a rebound above the threshold. Arm only on
                    // a fresh upward crossing, without snapping the visible distance.
                    let armed = reached && (write.get(self.armed) || -write.get(self.scroll).overscroll.y < self.threshold);
                    if write.set_if_changed(self.armed, armed) && armed {
                        threshold_haptic(write);
                    }
                }
                GesturePhase::Ended => {
                    let armed = write.get(self.armed);
                    write.set_if_changed(self.armed, false);
                    if reached && armed {
                        write.set(self.refreshing, true);
                        refresh(write);
                    }
                }
                GesturePhase::Cancelled => {
                    write.set_if_changed(self.armed, false);
                }
            }
        })
    }
}
