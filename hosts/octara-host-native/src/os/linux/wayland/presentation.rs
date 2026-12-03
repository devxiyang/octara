//! Compositor-paced drawing and observed Wayland presentation timing.

use super::{
    Protocol, Shared,
    window::{WaylandWindow, WindowState},
};
use crate::os::{Drawable, DrawableAcquisition, FrameClockActivity, FrameTick, NativeSurfaceSession, PlatformEvent, WindowPresentation};
use octara_core::model::identity::FrameStamp;
use octara_render::OutputColor;
use octara_render::presentation::DrawablePresent;
use rustix::time::{ClockId, clock_gettime};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use wayland_client::protocol::{wl_callback, wl_surface};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::wp::presentation_time::client::{wp_presentation, wp_presentation_feedback};

const MAX_PENDING_FEEDBACK: usize = 4;

#[derive(Default)]
pub(super) struct Clock {
    working: Cell<bool>,
    frame_pending: Cell<Option<FrameStamp>>,
    feedback_pending: RefCell<VecDeque<FrameStamp>>,
    queued_tick: Cell<bool>,
    redraw_requested_during_tick: Cell<bool>,
    latest_observed_frame: Cell<u64>,
    refresh_ns: Cell<u32>,
    last_scanout: Cell<Option<Instant>>,
}

impl Clock {
    fn interval(&self) -> Duration {
        let ns = match self.refresh_ns.get() {
            0 => 16_666_667,
            ns => ns,
        };
        Duration::from_nanos(ns.into())
    }

    fn pending(&self) -> bool {
        self.frame_pending.get().is_some()
    }

    fn queue_tick(&self, now: Instant) -> Option<FrameTick> {
        if !self.working.get() || self.pending() {
            return None;
        }
        if self.queued_tick.replace(true) {
            self.redraw_requested_during_tick.set(true);
            return None;
        }
        let interval = self.interval();
        let target = self.last_scanout.get().and_then(|time| time.checked_add(interval)).unwrap_or(now + interval).max(now);
        Some(FrameTick { target, interval })
    }

    fn finish_tick(&self) -> bool {
        self.queued_tick.set(false);
        self.redraw_requested_during_tick.replace(false)
    }

    pub(super) fn request(&self, shared: &Shared, window: &WindowState) {
        if window.configured.get()
            && !window.closed.get()
            && let Some(tick) = self.queue_tick(Instant::now())
        {
            shared.emit(PlatformEvent::FrameClockTick { window: window.id, tick });
        }
    }

    pub(super) fn before_present(&self, shared: &Shared, surface: &wl_surface::WlSurface, stamp: FrameStamp) {
        let cookie = PresentCookie { surface: surface.clone(), stamp };
        self.frame_pending.set(Some(stamp));
        if let Some(expired) = self.track_feedback(stamp)
            && let Some(window) = shared.window(surface)
        {
            window.underlays.resume(expired);
            shared.emit(PlatformEvent::WindowScanout { window: window.id, stamp: expired, timestamp_ns: None });
        }
        surface.frame(&shared.queue, cookie.clone());
        shared.scanout.feedback(surface, &shared.queue, cookie);
    }

    fn track_feedback(&self, stamp: FrameStamp) -> Option<FrameStamp> {
        let mut pending = self.feedback_pending.borrow_mut();
        let expired = (pending.len() == MAX_PENDING_FEEDBACK).then(|| pending.pop_front()).flatten();
        pending.push_back(stamp);
        expired
    }

    fn finish_feedback(&self, stamp: FrameStamp) -> bool {
        let mut pending = self.feedback_pending.borrow_mut();
        let index = pending.iter().position(|&current| current == stamp);
        index.and_then(|index| pending.remove(index)).is_some()
    }

    fn finish_callback(&self, stamp: FrameStamp) -> bool {
        if self.frame_pending.get() == Some(stamp) {
            self.frame_pending.set(None);
            return true;
        }
        false
    }
}

#[derive(Clone)]
pub(super) struct PresentCookie {
    surface: wl_surface::WlSurface,
    stamp: FrameStamp,
}

impl Dispatch<wp_presentation::WpPresentation, ()> for Protocol {
    fn event(
        state: &mut Self,
        _: &wp_presentation::WpPresentation,
        event: wp_presentation::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_presentation::Event::ClockId { clk_id } = event {
            state.shared.scanout_clock.set(ClockId::try_from(clk_id as i32).ok());
        }
    }
}

impl Dispatch<wp_presentation_feedback::WpPresentationFeedback, PresentCookie> for Protocol {
    fn event(
        state: &mut Self,
        _: &wp_presentation_feedback::WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        cookie: &PresentCookie,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(window) = state.shared.window(&cookie.surface) else { return };
        if !matches!(event, wp_presentation_feedback::Event::Presented { .. } | wp_presentation_feedback::Event::Discarded)
            || !window.clock.finish_feedback(cookie.stamp)
        {
            return;
        }
        let timestamp_ns = match event {
            wp_presentation_feedback::Event::Presented { tv_sec_hi, tv_sec_lo, tv_nsec, refresh, .. } => {
                let seconds = (u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo);
                let timestamp = Duration::new(seconds, tv_nsec);
                if cookie.stamp.frame > window.clock.latest_observed_frame.get() {
                    window.clock.latest_observed_frame.set(cookie.stamp.frame);
                    window.clock.refresh_ns.set(refresh);
                    let clock = state.shared.scanout_clock.get();
                    window.clock.last_scanout.set(clock.and_then(|clock| instant_from_clock(clock, timestamp)));
                }
                u64::try_from(timestamp.as_nanos()).ok()
            }
            _ => None,
        };
        window.underlays.resume(cookie.stamp);
        state.shared.emit(PlatformEvent::WindowScanout { window: window.id, stamp: cookie.stamp, timestamp_ns });
    }
}

impl Dispatch<wl_callback::WlCallback, PresentCookie> for Protocol {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        cookie: &PresentCookie,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let Some(window) = state.shared.window(&cookie.surface)
            && window.clock.finish_callback(cookie.stamp)
        {
            window.clock.request(&state.shared, &window);
        }
    }
}

fn instant_from_clock(clock: ClockId, timestamp: Duration) -> Option<Instant> {
    let now = Instant::now();
    let clock_now = clock_gettime(clock);
    let clock_now = Duration::new(u64::try_from(clock_now.tv_sec).ok()?, u32::try_from(clock_now.tv_nsec).ok()?);
    if let Some(delay) = clock_now.checked_sub(timestamp) { now.checked_sub(delay) } else { now.checked_add(timestamp - clock_now) }
}

impl WindowPresentation for WaylandWindow {
    fn externally_paced(&self) -> bool {
        true
    }

    fn set_frame_clock_activity(&mut self, activity: FrameClockActivity) {
        let working = !matches!(activity, FrameClockActivity::Idle | FrameClockActivity::Paused);
        self.native.clock.working.set(working);
        self.native.clock.request(&self.shared, &self.native);
    }

    fn surface_will_reconfigure(&mut self) -> bool {
        !self.native.clock.pending()
    }

    fn set_transactional_presentation(&mut self, _: u64, transactional: bool, _: bool) {
        self.transactional = transactional;
    }

    fn update_native_input(&mut self, size: octara_core::model::geometry::Size, hits: &octara_pipeline::NativeHitRegions) {
        self.native.underlays.update_input(size, hits);
    }

    fn reset_surface_pacing(&mut self) {
        let clock = &self.native.clock;
        clock.frame_pending.take();
        for stamp in clock.feedback_pending.take() {
            self.native.underlays.resume(stamp);
            self.shared.emit(PlatformEvent::WindowScanout { window: self.native.id, stamp, timestamp_ns: None });
        }
    }

    fn end_frame_tick(&mut self) {
        if self.native.clock.finish_tick()
            && self.native.configured.get()
            && !self.native.closed.get()
            && let Some(tick) = self.native.clock.queue_tick(Instant::now())
        {
            // Yield to calloop so the compositor, workers, and retry timers can run.
            self.shared.sender.send_event(PlatformEvent::FrameClockTick { window: self.native.id, tick });
        }
    }

    fn try_acquire_drawable(
        &mut self,
        surface: &NativeSurfaceSession,
        color: OutputColor,
        display_target: Option<Instant>,
    ) -> DrawableAcquisition {
        if display_target.is_none() || self.native.clock.pending() {
            return DrawableAcquisition::WaitingForClock;
        }
        match surface.acquire(color) {
            DrawableAcquisition::Retry => DrawableAcquisition::RetryAfter(self.native.clock.interval()),
            acquired => acquired,
        }
    }

    fn present_with_native_views(
        &mut self,
        drawable: Drawable,
        _: u64,
        commit_native_views: &mut dyn FnMut(),
    ) -> Result<DrawablePresent, String> {
        let stamp = self.native.clock.frame_pending.get();
        if let Some(stamp) = stamp {
            self.native.underlays.synchronize(stamp, self.transactional);
        }
        commit_native_views();
        let result = drawable.present();
        if !result.as_ref().is_ok_and(|presented| presented.is_presented())
            && let Some(stamp) = stamp
        {
            self.native.clock.finish_callback(stamp);
            self.native.clock.finish_feedback(stamp);
            self.native.underlays.resume(stamp);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use octara_core::model::{
        capture::PaintSample,
        identity::{FencingEpoch, TreeId},
    };

    fn stamp(frame: u64) -> FrameStamp {
        FrameStamp {
            tree: TreeId::new([0; 2], 1),
            frame,
            surface_generation: 1,
            device_generation: 1,
            native_rev: frame,
            epoch: FencingEpoch::default(),
            sample: PaintSample { revision: frame, sampled_at: Duration::ZERO },
        }
    }

    #[test]
    fn frame_callbacks_can_arm_the_clock_while_scanout_feedback_is_delayed_or_discarded() {
        let clock = Clock::default();
        clock.working.set(true);
        let now = Instant::now();
        assert!(clock.queue_tick(now).is_some());
        let first = stamp(1);
        clock.frame_pending.set(Some(first));
        assert!(clock.track_feedback(first).is_none());
        assert!(!clock.finish_tick());
        assert!(clock.queue_tick(now).is_none());
        assert!(clock.finish_callback(first));
        assert!(clock.queue_tick(now).is_some());
        assert!(!clock.finish_tick());

        let second = stamp(2);
        clock.frame_pending.set(Some(second));
        assert!(clock.track_feedback(second).is_none());
        // Discarding earlier feedback has no effect on the newer frame callback.
        assert!(clock.finish_feedback(first));
        assert!(clock.queue_tick(now).is_none());
        assert!(clock.finish_callback(second));
        assert!(clock.queue_tick(now).is_some());
        assert!(clock.finish_feedback(second));
    }

    #[test]
    fn a_cold_glyph_wakes_a_static_window_after_the_original_tick() {
        use crate::window::{WakeRegistration, outline_test_fixture::*};

        let clock = Clock::default();
        clock.working.set(true);
        let now = Instant::now();
        assert!(clock.queue_tick(now).is_some());

        let (mut outlines, assets, registration, events) = cold_batch();
        let finish_job = start_worker(&mut outlines);
        assert!(!clock.finish_tick());
        assert!(events.try_recv().is_err());

        // Neither a timer, a user event, nor scanout feedback is needed to run the next tick.
        finish_job();
        let PlatformEvent::GlyphOutlinesReady { window, device_generation, surface_generation, request_seq } = events.try_recv().unwrap()
        else {
            panic!("expected an outline wake");
        };
        let wake = WakeRegistration { window, device_generation, surface_generation, request_seq };
        assert_eq!(wake, registration);
        assert!(!outlines.accepts_wake(WakeRegistration { request_seq: request_seq + 1, ..wake }));
        assert!(outlines.accepts_wake(wake));
        assert!(clock.queue_tick(now + Duration::from_millis(2)).is_some());

        let binding = glyph_after_wake(&mut outlines, &assets);
        assert_ne!(binding, octara_render::frame::assets::GlyphBinding::Missing);
        let submitted = stamp(1);
        assert!(clock.track_feedback(submitted).is_none());
        clock.frame_pending.set(Some(submitted));
        assert!(!clock.finish_tick());
        assert!(!outlines.accepts_wake(wake));
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn a_redraw_during_an_active_tick_arms_another_tick() {
        let clock = Clock::default();
        clock.working.set(true);
        let now = Instant::now();
        assert!(clock.queue_tick(now).is_some());
        assert!(clock.queue_tick(now).is_none());
        assert!(clock.finish_tick());
        assert!(clock.queue_tick(now).is_some());
        assert!(!clock.finish_tick());
    }
}
