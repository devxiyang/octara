//! Display-link timing and refresh-rate policy shared by AppKit and UIKit.

use super::{FrameClockActivity, FrameTick, PlatformEvent, PlatformSender};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, Sel};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
#[cfg(target_os = "macos")]
use objc2_app_kit::{NSView as DisplayView, NSWindowOcclusionState};
use objc2_foundation::{NSRunLoop, NSRunLoopCommonModes};
use objc2_quartz_core::{CACurrentMediaTime, CADisplayLink, CAFrameRateRange};
#[cfg(target_os = "ios")]
use objc2_ui_kit::UIView as DisplayView;
use octara::runtime::WindowId;
use std::cell::Cell;
use std::time::{Duration, Instant};

const IDLE_GRACE: Duration = Duration::from_millis(120);

#[derive(Clone, Copy)]
enum ClockState {
    Paused,
    Idle(Instant),
    Low,
    Standard,
    Interactive,
}

struct ClockIvars {
    view: Retained<DisplayView>,
    window: WindowId,
    proxy: PlatformSender,
    state: Cell<ClockState>,
    range: Cell<Option<CAFrameRateRange>>,
}

define_class!(
    // SAFETY: NSObject has no extra subclass invariants. The display link confines
    // callbacks that access the target's ivars to the main run loop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OctaraDisplayClockTarget"]
    #[ivars = ClockIvars]
    struct Target;

    // SAFETY: NSObject provides its protocol methods.
    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        #[unsafe(method(displayTick:))]
        fn display_tick(&self, link: &CADisplayLink) {
            let clock = self.ivars();
            let now = Instant::now();
            match clock.state.get() {
                ClockState::Paused => return,
                ClockState::Idle(deadline) if now >= deadline => {
                    clock.state.set(ClockState::Paused);
                    link.setPaused(true);
                    return;
                }
                _ => {}
            }
            #[cfg(target_os = "macos")]
            if !is_visible(&clock.view) {
                link.setPaused(true);
                return;
            }

            let target_time = link.targetTimestamp();
            let target = instant_from_media_time(now, target_time);
            let interval = Duration::try_from_secs_f64(target_time - link.timestamp())
                .ok()
                .filter(|interval| !interval.is_zero())
                .unwrap_or_else(|| Duration::from_secs_f64(1.0 / f64::from(maximum_frames_per_second(&clock.view))));
            // Read the current display capability for the requested range.
            clock.update_rate(link);
            clock.proxy.send_event(PlatformEvent::FrameClockTick { window: clock.window, tick: FrameTick { target, interval } });
        }
    }
);

impl ClockIvars {
    fn update_rate(&self, link: &CADisplayLink) {
        if matches!(self.state.get(), ClockState::Paused) {
            return;
        }
        let next = self.requested_range();
        if self.range.get() != Some(next) {
            link.setPreferredFrameRateRange(next);
            self.range.set(Some(next));
        }
    }

    fn requested_range(&self) -> CAFrameRateRange {
        let maximum = maximum_frames_per_second(&self.view);
        let (minimum, preferred) = match self.state.get() {
            ClockState::Interactive => (60.0_f32, maximum),
            ClockState::Standard => (30.0, 60.0_f32.min(maximum)),
            _ => (10.0, 24.0_f32.min(maximum)),
        };
        CAFrameRateRange { minimum: minimum.min(preferred), maximum: preferred, preferred }
    }
}

fn instant_from_media_time(now: Instant, time: f64) -> Instant {
    let delta = time - CACurrentMediaTime();
    Duration::try_from_secs_f64(delta.abs())
        .ok()
        .and_then(|offset| if delta >= 0.0 { now.checked_add(offset) } else { now.checked_sub(offset) })
        .unwrap_or(now)
}

pub(super) struct DisplayClock {
    link: Retained<CADisplayLink>,
    target: Retained<Target>,
    shown: Cell<bool>,
    activity: Cell<FrameClockActivity>,
}

impl DisplayClock {
    pub(super) fn new(view: &Retained<DisplayView>, window: WindowId, proxy: PlatformSender) -> Self {
        let this = Target::alloc(view.mtm()).set_ivars(ClockIvars {
            view: view.clone(),
            window,
            proxy,
            state: Cell::new(ClockState::Paused),
            range: Cell::default(),
        });
        // SAFETY: The allocated target has initialized ivars and NSObject as its superclass.
        let target: Retained<Target> = unsafe { msg_send![super(this), init] };
        let link = create_link(view, &target, sel!(displayTick:));
        link.setPaused(true);
        // SAFETY: The link and target are registered on their owning main run loop.
        unsafe { link.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes) };
        Self { link, target, shown: Cell::default(), activity: Cell::new(FrameClockActivity::Paused) }
    }

    pub(super) fn externally_paced(&self) -> bool {
        self.shown.get()
    }

    pub(super) fn did_show(&self) {
        self.shown.set(true);
        self.apply_activity(self.activity.get());
    }

    pub(super) fn set_activity(&self, activity: FrameClockActivity) {
        if self.activity.replace(activity) == activity {
            return;
        }
        if self.shown.get() {
            self.apply_activity(activity);
        }
    }

    fn apply_activity(&self, activity: FrameClockActivity) {
        let clock = self.target.ivars();
        let previous = clock.state.get();
        let next = match activity {
            FrameClockActivity::Paused => ClockState::Paused,
            FrameClockActivity::Idle => match previous {
                state @ (ClockState::Paused | ClockState::Idle(_)) => state,
                _ => ClockState::Idle(Instant::now() + IDLE_GRACE),
            },
            FrameClockActivity::Low => ClockState::Low,
            FrameClockActivity::Standard => ClockState::Standard,
            FrameClockActivity::Interactive => ClockState::Interactive,
        };
        clock.state.set(next);
        self.update_driver();
    }

    pub(super) fn update_driver(&self) {
        if !self.shown.get() {
            return;
        }
        let clock = self.target.ivars();
        clock.update_rate(&self.link);
        #[cfg(target_os = "macos")]
        let visible = is_visible(&clock.view);
        #[cfg(target_os = "ios")]
        let visible = true;
        let paused = !visible || matches!(clock.state.get(), ClockState::Paused);
        if self.link.isPaused() != paused {
            self.link.setPaused(paused);
        }
    }
}

impl Drop for DisplayClock {
    fn drop(&mut self) {
        self.link.invalidate();
    }
}

#[cfg(target_os = "macos")]
fn is_visible(view: &DisplayView) -> bool {
    view.window().is_some_and(|window| window.occlusionState().contains(NSWindowOcclusionState::Visible))
}

#[cfg(target_os = "macos")]
fn create_link(view: &DisplayView, target: &Target, selector: Sel) -> Retained<CADisplayLink> {
    // SAFETY: The selector takes the display link and is implemented by Target.
    unsafe { view.displayLinkWithTarget_selector(target, selector) }
}

#[cfg(target_os = "ios")]
fn create_link(_: &DisplayView, target: &Target, selector: Sel) -> Retained<CADisplayLink> {
    // SAFETY: The selector takes the display link and is implemented by Target.
    unsafe { CADisplayLink::displayLinkWithTarget_selector(target, selector) }
}

#[cfg(target_os = "macos")]
fn maximum_frames_per_second(view: &DisplayView) -> f32 {
    view.window().and_then(|window| window.screen()).map(|screen| screen.maximumFramesPerSecond()).filter(|rate| *rate > 0).unwrap_or(60)
        as f32
}

#[cfg(target_os = "ios")]
fn maximum_frames_per_second(view: &DisplayView) -> f32 {
    view.window()
        .and_then(|window| window.windowScene())
        .map(|scene| scene.screen().maximumFramesPerSecond())
        .filter(|rate| *rate > 0)
        .unwrap_or(60) as f32
}

pub(super) fn retry_on_clock(acquired: super::DrawableAcquisition, externally_paced: bool) -> super::DrawableAcquisition {
    match acquired {
        super::DrawableAcquisition::Retry if externally_paced => super::DrawableAcquisition::WaitingForClock,
        _ => acquired,
    }
}
