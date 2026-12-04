//! Pull-based drawable delivery on the AppKit and UIKit main run loop.

use super::{FrameClockActivity, FrameTick, PlatformEvent, PlatformSender};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AllocAnyThread, DefinedClass, MainThreadOnly, Message, define_class, msg_send};
#[cfg(target_os = "macos")]
use objc2_app_kit::{NSView as DisplayView, NSWindowOcclusionState};
use objc2_foundation::{NSRunLoop, NSRunLoopCommonModes};
use objc2_quartz_core::{
    CACurrentMediaTime, CAFrameRateRange, CAMetalDisplayLink, CAMetalDisplayLinkDelegate, CAMetalDisplayLinkUpdate, CAMetalDrawable,
    CAMetalLayer,
};
#[cfg(target_os = "ios")]
use objc2_ui_kit::UIView as DisplayView;
use octara::runtime::WindowId;
use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

type Drawable = Retained<ProtocolObject<dyn CAMetalDrawable>>;

struct ClockIvars {
    view: Retained<DisplayView>,
    window: WindowId,
    proxy: PlatformSender,
    drawable: Cell<Option<(Instant, Drawable)>>,
    last_timestamp: Cell<Option<f64>>,
}

define_class!(
    // SAFETY: The target only receives updates on its owning main run loop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OctaraMetalDisplayTarget"]
    #[ivars = ClockIvars]
    struct Target;

    // SAFETY: NSObject provides the inherited protocol methods.
    unsafe impl NSObjectProtocol for Target {}

    // SAFETY: The declared callback matches Core Animation's delegate protocol.
    #[allow(non_snake_case)]
    unsafe impl CAMetalDisplayLinkDelegate for Target {
        #[unsafe(method(metalDisplayLink:needsUpdate:))]
        fn metalDisplayLink_needsUpdate(&self, link: &CAMetalDisplayLink, update: &CAMetalDisplayLinkUpdate) {
            let clock = self.ivars();
            if link.isPaused() || !visible(&clock.view) {
                clock.drawable.take();
                link.setPaused(true);
                return;
            }
            let timestamp = update.targetPresentationTimestamp();
            let previous = clock.last_timestamp.replace(Some(timestamp));
            let interval = previous
                .and_then(|previous| Duration::try_from_secs_f64(timestamp - previous).ok())
                .filter(|interval| (Duration::from_millis(2)..=Duration::from_millis(150)).contains(interval))
                .unwrap_or_else(|| Duration::from_secs_f32(1.0 / link.preferredFrameRateRange().preferred.max(1.0)));
            let now = Instant::now();
            let target = instant_from_media_time(now, timestamp);
            // Retain no more than one acquisition and replace an unconsumed update on the next tick.
            clock.drawable.set(Some((target, update.drawable())));
            clock.proxy.send_event(PlatformEvent::FrameClockTick { window: clock.window, tick: FrameTick { target, interval } });
        }
    }
);

fn instant_from_media_time(now: Instant, time: f64) -> Instant {
    let delta = time - CACurrentMediaTime();
    Duration::try_from_secs_f64(delta.abs())
        .ok()
        .and_then(|offset| if delta >= 0.0 { now.checked_add(offset) } else { now.checked_sub(offset) })
        .unwrap_or(now)
}

pub(super) fn input_instant(time: f64) -> Option<Instant> {
    thread_local! {
        static LAST_INPUT: Cell<Option<Instant>> = const { Cell::new(None) };
    }
    if !time.is_finite() || time <= 0.0 {
        return None;
    }
    let now = Instant::now();
    let at = instant_from_media_time(now, time).min(now);
    Some(LAST_INPUT.with(|last| {
        let at = last.get().map_or(at, |previous| previous.max(at));
        last.set(Some(at));
        at
    }))
}

pub(super) struct DisplayClock {
    layer: Retained<CAMetalLayer>,
    link: RefCell<Option<Retained<CAMetalDisplayLink>>>,
    target: Retained<Target>,
    shown: Cell<bool>,
    activity: Cell<FrameClockActivity>,
}

impl DisplayClock {
    pub(super) fn new(view: &Retained<DisplayView>, layer: &CAMetalLayer, window: WindowId, proxy: PlatformSender) -> Self {
        let this = Target::alloc(view.mtm()).set_ivars(ClockIvars {
            view: view.clone(),
            window,
            proxy,
            drawable: Cell::default(),
            last_timestamp: Cell::default(),
        });
        // SAFETY: The allocated target has initialized ivars and NSObject as its superclass.
        let target: Retained<Target> = unsafe { msg_send![super(this), init] };
        Self {
            layer: layer.retain(),
            link: RefCell::default(),
            target,
            shown: Cell::default(),
            activity: Cell::new(FrameClockActivity::Paused),
        }
    }

    pub(super) fn take_drawable(&self, target: Instant) -> Option<Drawable> {
        let clock = self.target.ivars();
        take_visible_update(&clock.drawable, target, || visible(&clock.view))
    }

    pub(super) fn discard_drawable(&self) {
        self.target.ivars().drawable.take();
    }

    pub(super) fn did_show(&self) {
        self.shown.set(true);
        self.update_driver();
    }

    pub(super) fn set_activity(&self, activity: FrameClockActivity) {
        self.activity.set(activity);
        self.update_driver();
    }

    pub(super) fn update_driver(&self) {
        let clock = self.target.ivars();
        let paused = !self.shown.get()
            || !visible(&clock.view)
            || matches!(self.activity.get(), FrameClockActivity::Paused | FrameClockActivity::Idle);
        if paused {
            clock.drawable.take();
            clock.last_timestamp.take();
            if let Some(link) = self.link.borrow().as_ref() {
                link.setPaused(true);
            }
            return;
        }
        let size = self.layer.drawableSize();
        if size.width <= 0.0 || size.height <= 0.0 || self.layer.device().is_none() {
            return;
        }
        let mut link = self.link.borrow_mut();
        let link = link.get_or_insert_with(|| {
            let link = CAMetalDisplayLink::initWithMetalLayer(CAMetalDisplayLink::alloc(), &self.layer);
            link.setDelegate(Some(ProtocolObject::from_ref(&*self.target)));
            link.setPreferredFrameLatency(1.0);
            link.setPaused(true);
            // SAFETY: The link and target are registered on their owning main run loop.
            unsafe { link.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes) };
            link
        });
        let maximum = maximum_frames_per_second(&clock.view);
        let (minimum, preferred) = match self.activity.get() {
            FrameClockActivity::Interactive => (60.0_f32, maximum),
            FrameClockActivity::Standard => (30.0, 60.0_f32.min(maximum)),
            _ => (10.0, 24.0_f32.min(maximum)),
        };
        let range = CAFrameRateRange { minimum: minimum.min(preferred), maximum: preferred, preferred };
        if link.preferredFrameRateRange() != range {
            link.setPreferredFrameRateRange(range);
        }
        if link.isPaused() {
            link.setPaused(false);
        }
    }
}

impl Drop for DisplayClock {
    fn drop(&mut self) {
        if let Some(link) = self.link.get_mut().take() {
            link.invalidate();
        }
    }
}

fn take_visible_update<T>(queue: &Cell<Option<(Instant, T)>>, target: Instant, visible: impl FnOnce() -> bool) -> Option<T> {
    let (timestamp, drawable) = queue.take()?;
    if !visible() {
        return None;
    }
    if timestamp == target {
        return Some(drawable);
    }
    queue.set(Some((timestamp, drawable)));
    None
}

#[test]
fn becoming_invisible_after_a_tick_discards_the_queued_update() {
    let target = Instant::now();
    let visible = Cell::new(true);
    let queue = Cell::new(Some((target, 1)));
    assert_eq!(take_visible_update(&queue, target, || visible.get()), Some(1));
    queue.set(Some((target, 2)));
    visible.set(false);
    assert_eq!(take_visible_update(&queue, target, || visible.get()), None);
    visible.set(true);
    assert_eq!(take_visible_update(&queue, target, || visible.get()), None);
}

#[cfg(target_os = "macos")]
fn visible(view: &DisplayView) -> bool {
    view.window().is_some_and(|window| {
        visible_window(window.isVisible(), window.isMiniaturized(), window.occlusionState().contains(NSWindowOcclusionState::Visible))
    })
}

#[cfg(target_os = "macos")]
fn visible_window(ordered_in: bool, minimized: bool, unoccluded: bool) -> bool {
    ordered_in && !minimized && unoccluded
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn minimized_occluded_and_ordered_out_windows_pause_display_ticks() {
    assert!(visible_window(true, false, true));
    assert!(!visible_window(true, false, false));
    assert!(!visible_window(true, true, true));
    assert!(!visible_window(false, false, true));
}

#[cfg(target_os = "ios")]
fn visible(_: &DisplayView) -> bool {
    true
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
