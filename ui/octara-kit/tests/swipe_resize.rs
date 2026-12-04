#![cfg(not(target_arch = "wasm32"))]

use std::time::Duration;

use octara::{HostReply, Input, InteractionEvent, PointerId, PointerKind, WindowRuntime, prelude::*};
use octara_inspect::HeadlessDriver;
use octara_kit::headless::{
    core::control::Control,
    gesture::{Resizable, SwipeDirection, Swipeable},
};

const POINTER: PointerId = PointerId(1);

struct Mounted {
    driver: HeadlessDriver,
    window: WindowId,
}

impl Mounted {
    fn new(mut driver: HeadlessDriver, view: impl FnOnce(&mut BuildCx<'_>) -> El + 'static) -> Self {
        let window = driver.app_mut().open_window(WindowOptions::default(), view).unwrap();
        Self { driver, window }
    }

    fn runtime(&self) -> &WindowRuntime {
        self.driver.app().runtime().window(self.window).unwrap()
    }

    fn send(&mut self, event: InteractionEvent) {
        assert!(self.driver.dispatch(self.window, Input::Interaction(event)).unwrap().delivered);
    }

    fn advance(&mut self, ms: u64) {
        self.driver.advance_to(Duration::from_millis(ms)).unwrap();
    }

    fn down(&mut self, pos: Point) {
        let target = self.runtime().hit_test(pos).expect("gesture starts on the handle");
        self.send(InteractionEvent::PointerDown {
            id: POINTER,
            kind: PointerKind::Mouse,
            target,
            pos,
            button: Button::Primary,
            mods: Modifiers::empty(),
        });
    }

    fn moved(&mut self, pos: Point) {
        self.send(InteractionEvent::PointerMove { id: POINTER, pos, mods: Modifiers::empty() });
    }

    fn up(&mut self, pos: Point) {
        let target = self.runtime().hit_test(pos);
        self.send(InteractionEvent::PointerUp { id: POINTER, target, pos, mods: Modifiers::empty() });
    }

    fn cancel(&mut self) {
        self.send(InteractionEvent::PointerCancel { id: POINTER });
    }

    fn key(&mut self, key: Key, mods: Modifiers) {
        self.send(InteractionEvent::Key(KeyEvent::new(key, mods)));
    }

    fn swipe_track(&self) -> Track {
        let tree = self.runtime().tree();
        let [surface] = tree.test_ids("swipe") else { panic!("expected one swipe surface") };
        tree.visual(*surface).translation.unwrap().distance
    }
}

#[test]
fn swipe_resists_underflow_and_release_velocity_selects_a_detent() {
    let mut driver = HeadlessDriver::default();
    let swipe = driver.app_mut().build(|b| Swipeable::new(b, SwipeDirection::Right, [-60.0, 0.0, 120.0], 1)).unwrap();
    let mut mounted = Mounted::new(driver, move |_| swipe.surface(swipe.handle(hstack().size(160).test_id("swipe"))));
    let start = point(110.0, 20.0);
    mounted.down(start);
    mounted.advance(20);
    mounted.moved(point(65.0, 20.0));
    assert_eq!(mounted.swipe_track().value(0.02), -45.0);
    mounted.advance(50);
    mounted.moved(point(20.0, 20.0));
    let resisted = mounted.swipe_track().value(0.05);
    assert!((-90.0..-60.0).contains(&resisted));
    mounted.cancel();
    assert_eq!(mounted.swipe_track().sample(0.05), (resisted, 0.0));
    assert_eq!(mounted.swipe_track().target(), 0.0);

    // The same offset snaps back after a pause and advances when released at speed.
    let end = point(128.0, 20.0);
    mounted.advance(1000);
    mounted.down(start);
    mounted.advance(1100);
    mounted.moved(end);
    mounted.advance(1300);
    mounted.up(end);
    assert_eq!(mounted.swipe_track().target(), 0.0);

    mounted.advance(2000);
    mounted.down(start);
    mounted.advance(2010);
    mounted.moved(end);
    mounted.advance(2015);
    mounted.up(end);
    let track = mounted.swipe_track();
    let (offset, velocity) = track.sample(2.015);
    assert_eq!(offset, 18.0);
    assert!(velocity > 0.0);
    assert_eq!(track.target(), 120.0);
    assert_eq!(mounted.driver.app_mut().update(|w| w.read(|r| swipe.detent(r))).unwrap(), 2);

    let preferences = SystemPreferences { reduced_motion: true, ..Default::default() };
    mounted.driver.dispatch(mounted.window, Input::Host(HostReply::SystemPreferencesChanged(preferences))).unwrap();
    assert_eq!(mounted.swipe_track().sample(2.015), (120.0, 0.0));
}

#[test]
fn planar_resize_clamps_both_axes_and_supports_cancel_collapse_and_reset() {
    let mut driver = HeadlessDriver::default();
    let initial = Size::new(90.0, 60.0);
    let collapsed = Size::new(0.0, 0.0);
    let resize = driver
        .app_mut()
        .build(|b| {
            Resizable::two_dimensional(b, Control::Uncontrolled(initial))
                .bounds(Size::new(50.0, 40.0), Size::new(130.0, 100.0))
                .reset_on_double_press(initial)
                .collapsible(b, collapsed)
        })
        .unwrap();
    let mut mounted = Mounted::new(driver, move |_| resize.handle(hstack().size(160).test_id("resize")));
    let value = |mounted: &mut Mounted| mounted.driver.app_mut().update(|w| w.get(resize.value())).unwrap();
    let start = point(55.0, 55.0);
    let end = point(125.0, 12.0);

    mounted.down(start);
    mounted.moved(end);
    assert_eq!(value(&mut mounted), Size::new(130.0, 40.0));
    mounted.cancel();
    assert_eq!(value(&mut mounted), initial);

    mounted.down(start);
    mounted.moved(end);
    mounted.up(end);
    assert_eq!(value(&mut mounted), Size::new(130.0, 40.0));
    mounted.driver.app_mut().update_window(mounted.window, |w| w.focus("resize")).unwrap();
    mounted.key(Key::Left, Modifiers::empty());
    mounted.key(Key::Down, Modifiers::SHIFT);
    assert_eq!(value(&mut mounted), Size::new(122.0, 80.0));

    mounted.key(Key::Enter, Modifiers::empty());
    assert_eq!(value(&mut mounted), collapsed);
    mounted.key(Key::Right, Modifiers::empty());
    assert_eq!(value(&mut mounted), collapsed);
    mounted.key(Key::Enter, Modifiers::empty());
    assert_eq!(value(&mut mounted), Size::new(122.0, 80.0));

    mounted.advance(500);
    mounted.down(start);
    mounted.up(start);
    mounted.advance(590);
    mounted.down(start);
    mounted.up(start);
    assert_eq!(value(&mut mounted), initial);
}
