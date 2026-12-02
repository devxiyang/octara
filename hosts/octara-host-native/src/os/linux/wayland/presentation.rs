//! Compositor-paced drawing and observed Wayland presentation timing.

use super::{
    Protocol, Shared,
    window::{WaylandWindow, WindowState},
};
use crate::os::{Drawable, DrawableAcquisition, FrameClockActivity, FrameTick, NativeSurfaceSession, PlatformEvent, WindowPresentation};
use octara_gpu::{DrawablePresent, DrawableTarget, SurfaceSession};
use octara_model::identity::FrameStamp;
use octara_render::OutputColor;
use rustix::time::{ClockId, clock_gettime};
use std::cell::Cell;
use std::time::{Duration, Instant};
use wayland_client::protocol::{wl_callback, wl_surface};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::wp::presentation_time::client::{wp_presentation, wp_presentation_feedback};

#[derive(Default)]
pub(super) struct Clock {
    working: Cell<bool>,
    frame_pending: Cell<Option<FrameStamp>>,
    feedback_pending: Cell<Option<FrameStamp>>,
    queued_tick: Cell<bool>,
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
        self.frame_pending.get().is_some() || self.feedback_pending.get().is_some()
    }

    pub(super) fn request(&self, shared: &Shared, window: &WindowState) {
        if !window.configured.get() || window.closed.get() || !self.working.get() || self.pending() || self.queued_tick.replace(true) {
            return;
        }
        let interval = self.interval();
        let now = Instant::now();
        let target = self.last_scanout.get().and_then(|time| time.checked_add(interval)).unwrap_or(now + interval).max(now);
        shared.emit(PlatformEvent::FrameClockTick { window: window.id, tick: FrameTick { target, interval } });
    }

    pub(super) fn before_present(&self, shared: &Shared, surface: &wl_surface::WlSurface, stamp: FrameStamp) {
        let cookie = PresentCookie { surface: surface.clone(), stamp };
        self.frame_pending.set(Some(stamp));
        self.feedback_pending.set(Some(stamp));
        surface.frame(&shared.queue, cookie.clone());
        shared.scanout.feedback(surface, &shared.queue, cookie);
    }

    fn discard_pending(&self) {
        self.frame_pending.set(None);
        self.feedback_pending.set(None);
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
        if window.clock.feedback_pending.get() != Some(cookie.stamp) {
            return;
        }
        let timestamp_ns = match event {
            wp_presentation_feedback::Event::Presented { tv_sec_hi, tv_sec_lo, tv_nsec, refresh, .. } => {
                window.clock.refresh_ns.set(refresh);
                let seconds = (u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo);
                let timestamp = Duration::new(seconds, tv_nsec);
                let clock = state.shared.scanout_clock.get();
                window.clock.last_scanout.set(clock.and_then(|clock| instant_from_clock(clock, timestamp)));
                u64::try_from(timestamp.as_nanos()).ok()
            }
            wp_presentation_feedback::Event::Discarded => None,
            _ => return,
        };
        window.clock.feedback_pending.set(None);
        window.underlays.resume(cookie.stamp);
        state.shared.emit(PlatformEvent::WindowScanout { window: window.id, stamp: cookie.stamp, timestamp_ns });
        window.clock.request(&state.shared, &window);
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
            && window.clock.frame_pending.get() == Some(cookie.stamp)
        {
            window.clock.frame_pending.set(None);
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

    fn update_native_input(&mut self, projection: &octara_pipeline::GpuProjection, world: &[octara_render::abi::WorldSpatial]) {
        self.native.underlays.update_input(projection, world);
    }

    fn abandon_native_view_frame(&mut self) {
        self.native.clock.discard_pending();
    }

    fn end_frame_tick(&mut self) {
        self.native.clock.queued_tick.set(false);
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
        if let Some(stamp) = self.native.clock.feedback_pending.get() {
            self.native.underlays.synchronize(stamp, self.transactional);
        }
        commit_native_views();
        drawable.present()
    }
}
