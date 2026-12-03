use octara_core::model::geometry::{LayoutBox, Point, Rect, Vec2, WindowViewport};
use octara_core::model::identity::WindowId;
use octara_core::model::input::{
    Button, ContactTarget, InteractionEvent, Modifiers, PointerId, PointerKind, TimedPacket, WheelPhase, WheelStage,
};
use octara_core::model::scroll::{OverscrollBehavior, ScrollActivity, ScrollAxes, ScrollPolicy, ScrollState, ScrollTrack, ScrollWindow};
use octara_core::model::style::StyleProp;
use octara_core::runtime::engine::ScrollRange;
use octara_core::runtime::{AppRuntime, CommitOutput, HostEngine, Input, ProjectError, ProjectFeedback, Signal, WindowOptions};
use octara_core::tree::tables::AuthoredStyle;
use octara_core::tree::{NodeChange, NodeContent, NodeId, NodeSpec, RuntimeOp, ScrollUpdate, Tree, TreeDelta};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
};
use std::time::Duration;

const VIEWPORT: f32 = 100.0;

struct ScrollHost {
    samples: bool,
    max: f32,
    projects: Arc<AtomicUsize>,
    frame_interval: Duration,
}

impl HostEngine for ScrollHost {
    fn project(&mut self, tree: &Tree, _: &TreeDelta, _: WindowViewport, _: f64) -> Result<ProjectFeedback, ProjectError> {
        self.projects.fetch_add(1, Relaxed);
        let updates = tree
            .scroll_nodes()
            .filter_map(|node| {
                let (_, request) = tree.scroll(node)?.requested?;
                let offset = self.scroll_range(node)?.clamp(request);
                Some(RuntimeOp::UpdateScroll { node, update: ScrollUpdate::Resolve { offset, clamped: offset != request } })
            })
            .collect();
        Ok(ProjectFeedback { updates, ..Default::default() })
    }

    fn commit(
        &mut self,
        _: &mut octara_core::tree::Tree,
        _: octara_core::model::geometry::WindowViewport,
        _: std::time::Duration,
    ) -> CommitOutput {
        CommitOutput::default()
    }

    fn rollback(&mut self) {}

    fn hit_test(&self, tree: &Tree, _: Point) -> Option<ContactTarget> {
        Some(ContactTarget { hit: tree.guard(*tree.test_ids("port").first()?), action: None })
    }

    fn geometry(&self, _: NodeId) -> Option<LayoutBox> {
        Some(LayoutBox { rect: Rect::new(0.0, 0.0, VIEWPORT, VIEWPORT), ..Default::default() })
    }

    fn scroll_range(&self, _: NodeId) -> Option<ScrollRange> {
        Some(ScrollRange { max: Vec2::new(0.0, self.max) })
    }

    fn samples_scroll_tracks(&self) -> bool {
        self.samples
    }

    fn set_frame_interval(&mut self, interval: Duration) {
        self.frame_interval = interval;
    }
}

fn scroll_app(samples: bool, max: f32) -> (AppRuntime, Arc<AtomicUsize>) {
    let projects = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&projects);
    let app = AppRuntime::with_namespace([1, 2], move |_, _| {
        Box::new(ScrollHost { samples, max, projects: Arc::clone(&counter), frame_interval: Duration::ZERO })
    });
    (app, projects)
}

fn open_scrollport(app: &mut AppRuntime, observer: Option<(Signal<ScrollWindow>, Signal<ScrollState>)>) -> (WindowId, NodeId) {
    let window = app
        .open_window(WindowOptions { touch: true, ..Default::default() }, move |mount| {
            let port = mount.create(NodeSpec::new(NodeContent::Box));
            let policy = ScrollPolicy { axes: ScrollAxes::Y, overscroll: OverscrollBehavior::Bounce, ..Default::default() };
            mount.change(
                port,
                NodeChange::Style(Box::new(AuthoredStyle {
                    base: [StyleProp::scroll_policy(policy)].into_iter().collect(),
                    ..Default::default()
                })),
            );
            mount.change(port, NodeChange::TestId(Some("port".into())));
            mount.place(mount.root(), 0, port);
            if let Some((band, state)) = observer {
                mount.observe_scroll_window(port, band, state);
            }
        })
        .unwrap();
    let port = app.window(window).unwrap().tree().test_ids("port")[0];
    (window, port)
}

fn wheel(app: &mut AppRuntime, window: WindowId, at: Duration, phase: WheelPhase, y: f32) {
    let input = Input::Interaction(InteractionEvent::Wheel {
        pos: Point::new(5.0, 5.0),
        delta: Vec2::new(0.0, y),
        phase,
        mods: Modifiers::empty(),
    });
    app.dispatch_frame_inputs(window, [input], Some(at)).unwrap();
}

#[test]
fn momentum_impact_uses_nonlinear_stretch_and_rebounds_once() {
    let (mut app, _) = scroll_app(true, 200.0);
    let (window, port) = open_scrollport(&mut app, None);
    app.update(Some(window), |write| write.scroll_to(port, Vec2::new(0.0, 20.0))).unwrap();
    for (at, phase, delta) in [
        (0, WheelPhase::Direct(WheelStage::Start), 0.0),
        (20, WheelPhase::Direct(WheelStage::Move), -10.0),
        (25, WheelPhase::Direct(WheelStage::End), 0.0),
        (30, WheelPhase::Momentum(WheelStage::Start), -25.0),
    ] {
        wheel(&mut app, window, Duration::from_millis(at), phase, delta);
    }
    let slot = *app.window(window).unwrap().tree().scroll(port).unwrap();
    let expected = -(0.55 * 15.0 * VIEWPORT) / (VIEWPORT + 0.55 * 15.0);
    assert_eq!(slot.offset.y, 0.0);
    assert!((slot.overscroll.y - expected).abs() < 0.0001);
    assert_eq!(slot.activity, ScrollActivity::Rebounding);
    assert!(slot.velocity.y < 0.0);
    let rebound = slot.track.unwrap();
    let later = Duration::from_millis(55);
    wheel(&mut app, window, later, WheelPhase::Momentum(WheelStage::Move), -50.0);
    let slot = app.window(window).unwrap().tree().scroll(port).unwrap();
    assert_eq!(slot.overscroll, rebound.track.sample(later.as_secs_f64()).0);
    assert_eq!(slot.track, Some(rebound));
    app.advance_to(Duration::from_secs(1)).unwrap();
    let slot = app.window(window).unwrap().tree().scroll(port).unwrap();
    assert_eq!(slot.activity, ScrollActivity::Idle);
    assert_eq!(slot.overscroll, Vec2::default());
    assert!(slot.track.is_none());
}

#[test]
fn touch_decay_hands_off_at_the_exact_boundary() {
    let (mut app, _) = scroll_app(true, 140.0);
    let (window, port) = open_scrollport(&mut app, None);
    let input = |event| Input::Interaction(event);
    let id = PointerId(7);
    let mods = Modifiers::empty();
    let start = Point::new(10.0, 90.0);
    let target = app.window(window).unwrap().hit_test(start).unwrap();
    app.dispatch(
        window,
        input(InteractionEvent::PointerDown { id, kind: PointerKind::Touch, target, pos: start, button: Button::Primary, mods }),
    )
    .unwrap();
    for (time, y) in [(20, 70.0), (45, 45.0), (60, 30.0)] {
        app.dispatch_frame_inputs(
            window,
            [input(InteractionEvent::PointerMove { id, pos: Point::new(10.0, y), mods })],
            Some(Duration::from_millis(time)),
        )
        .unwrap();
    }
    app.dispatch(window, input(InteractionEvent::PointerUp { id, target: None, pos: Point::new(10.0, 30.0), mods })).unwrap();
    let track = app.window(window).unwrap().tree().scroll(port).unwrap().track.unwrap();
    let ScrollTrack::Decay { rate_per_ms, velocity, .. } = track.track else { panic!("expected inertial decay") };
    assert_eq!(rate_per_ms, 0.998);
    assert!((velocity.y - 1000.0).abs() < 0.001, "{velocity:?}");
    let crossing = track.horizon_time;
    let deadline = app.next_deadline().unwrap();
    assert!((deadline.as_secs_f64() - crossing).abs() < 0.000_000_002);
    app.advance_to(deadline + Duration::from_millis(5)).unwrap();
    let slot = app.window(window).unwrap().tree().scroll(port).unwrap();
    let ScrollTrack::Spring { origin, start_s, .. } = slot.track.unwrap().track else { panic!("expected boundary rebound") };
    assert_eq!(origin.y, 140.0);
    assert_eq!(start_s, crossing);
    assert_eq!(slot.offset.y, 140.0);
    assert!(slot.overscroll.y > 0.0);
}

#[test]
fn delayed_touch_batch_preserves_the_release_time_and_inertia() {
    let scroll_track = |delayed| {
        let (mut app, _) = scroll_app(true, 800.0);
        let (window, port) = open_scrollport(&mut app, None);
        let id = PointerId(17);
        let mods = Modifiers::empty();
        let start = Point::new(10.0, 90.0);
        let target = app.window(window).unwrap().hit_test(start).unwrap();
        let packets = [
            (10, InteractionEvent::PointerDown { id, kind: PointerKind::Touch, target, pos: start, button: Button::Primary, mods }),
            (27, InteractionEvent::PointerMove { id, pos: Point::new(10.0, 68.0), mods }),
            (49, InteractionEvent::PointerMove { id, pos: Point::new(10.0, 50.0), mods }),
            (63, InteractionEvent::PointerMove { id, pos: Point::new(10.0, 25.0), mods }),
            (71, InteractionEvent::PointerUp { id, target: None, pos: Point::new(10.0, 25.0), mods }),
        ]
        .map(|(ms, event)| TimedPacket::at(Input::Interaction(event), Some(Duration::from_millis(ms))));
        let delivered_at = Duration::from_millis(103);
        if delayed {
            app.dispatch_timed_frame_inputs(window, packets, Some(delivered_at)).unwrap();
        } else {
            for packet in packets {
                let at = packet.timestamps.unwrap().last;
                app.dispatch_timed_frame_inputs(window, [packet], Some(at)).unwrap();
            }
            app.advance_host_to(delivered_at).unwrap();
        }
        app.window(window).unwrap().tree().scroll(port).unwrap().track.unwrap().track
    };

    let immediate = scroll_track(false);
    let ScrollTrack::Decay { start_s, velocity, .. } = immediate else { panic!("expected inertial decay") };
    assert_eq!(start_s, Duration::from_millis(71).as_secs_f64());
    assert!(velocity.y > 600.0);
    assert_eq!(scroll_track(true), immediate);
}

#[test]
fn a_non_sampling_host_advances_at_its_live_frame_interval() {
    let (mut app, _) = scroll_app(false, 200.0);
    let (window, port) = open_scrollport(&mut app, None);
    let interval = Duration::from_nanos(6_944_444);
    app.set_frame_interval(interval);
    wheel(&mut app, window, Duration::ZERO, WheelPhase::Discrete, 40.0);
    assert_eq!(app.next_deadline(), Some(interval));
    app.advance_to(interval).unwrap();
    let slot = app.window(window).unwrap().tree().scroll(port).unwrap();
    assert!(slot.offset.y > 0.0);
    assert_eq!(slot.offset, slot.track.unwrap().track.sample(interval.as_secs_f64()).0);
    assert_eq!(app.next_deadline(), Some(interval * 2));
    let updated = Duration::from_nanos(8_333_333);
    app.set_frame_interval(updated);
    assert_eq!(app.next_deadline(), Some(interval + updated));
}

#[test]
fn display_ticks_preserve_60_and_120_hz_scroll_cadence_in_separate_windows() {
    let (mut app, _) = scroll_app(false, 200.0);
    let (slow, slow_port) = open_scrollport(&mut app, None);
    let (fast, fast_port) = open_scrollport(&mut app, None);
    let slow_interval = Duration::from_nanos(1_000_000_000 / 60);
    let fast_interval = Duration::from_nanos(1_000_000_000 / 120);
    app.use_display_frames(slow);
    app.use_display_frames(fast);
    app.set_window_frame_interval(slow, slow_interval);
    app.set_window_frame_interval(fast, fast_interval);
    assert_eq!(app.frame_interval(), fast_interval);

    wheel(&mut app, slow, Duration::ZERO, WheelPhase::Discrete, 40.0);
    wheel(&mut app, fast, Duration::ZERO, WheelPhase::Discrete, 40.0);
    for (id, interval) in [(slow, slow_interval), (fast, fast_interval)] {
        let window = app.window(id).unwrap();
        assert_eq!(window.frame_interval(), interval);
        assert_eq!(window.host_engine::<ScrollHost>().unwrap().frame_interval, interval);
    }

    assert_eq!(app.next_deadline(), Some(fast_interval));
    app.display_frame(fast, fast_interval);
    app.advance_host_to(fast_interval).unwrap();
    let slow_slot = app.window(slow).unwrap().tree().scroll(slow_port).unwrap();
    let fast_slot = app.window(fast).unwrap().tree().scroll(fast_port).unwrap();
    assert_eq!(slow_slot.offset, Vec2::default());
    assert!(fast_slot.offset.y > 0.0);
    assert_eq!(fast_slot.offset, fast_slot.track.unwrap().track.sample(fast_interval.as_secs_f64()).0);

    app.set_window_frame_interval(slow, slow_interval);
    assert_eq!(app.next_deadline(), Some(slow_interval));
    app.display_frame(slow, slow_interval);
    app.display_frame(fast, slow_interval);
    app.advance_host_to(slow_interval).unwrap();
    let slow_slot = app.window(slow).unwrap().tree().scroll(slow_port).unwrap();
    let fast_slot = app.window(fast).unwrap().tree().scroll(fast_port).unwrap();
    assert!(slow_slot.offset.y > 0.0);
    assert_eq!(slow_slot.offset, fast_slot.offset);
    assert_eq!(app.next_deadline(), Some(slow_interval + fast_interval));

    app.close_window(fast).unwrap();
    assert_eq!(app.frame_interval(), slow_interval);
    assert_eq!(app.next_deadline(), Some(slow_interval * 2));
}

#[test]
fn host_ticks_skip_runtime_cycles_until_the_analytic_deadband_crossing() {
    let (mut app, projects) = scroll_app(true, 200.0);
    let band = ScrollWindow { min: Vec2::default(), max: Vec2::new(0.0, 10.0) };
    let (window_signal, observed) = app.build(|build| (build.signal(band), build.signal(ScrollState::default()))).unwrap();
    let (window, port) = open_scrollport(&mut app, Some((window_signal, observed)));
    wheel(&mut app, window, Duration::ZERO, WheelPhase::Discrete, 40.0);
    let track = app.window(window).unwrap().tree().scroll(port).unwrap().track.unwrap();
    assert_eq!(track.horizon_time, track.track.crossing_time(band).unwrap());
    let deadline = app.next_deadline().unwrap();
    let before = projects.load(Relaxed);
    let just_inside = deadline - Duration::from_nanos(1);
    assert_eq!(app.advance_host_to(just_inside).unwrap().rounds, 0);
    assert_eq!(app.now(), just_inside);
    assert_eq!(projects.load(Relaxed), before);
    assert!(app.advance_host_to(deadline).unwrap().rounds > 0);
    let sample = app.update(Some(window), |write| write.get(observed)).unwrap();
    assert!((sample.offset.y - 10.0).abs() < 0.000_01);
    assert!(sample.velocity.y > 0.0);
    assert!(app.next_deadline().unwrap() > deadline);
}

#[test]
fn host_tick_drains_invalidated_projection_and_timer_at_its_deadline() {
    let (mut app, projects) = scroll_app(true, 200.0);
    let (window, _) = open_scrollport(&mut app, None);
    let now = Duration::from_millis(10);
    assert_eq!(app.advance_host_to(now).unwrap().rounds, 0);
    let before = projects.load(Relaxed);
    app.invalidate_projection(window).unwrap();
    assert!(app.advance_host_to(now).unwrap().rounds > 0);
    assert_eq!(projects.load(Relaxed), before + 1);
    let woke = Arc::new(AtomicBool::new(false));
    let timer = Arc::clone(&woke);
    let wait = Duration::from_millis(25);
    app.build(|build| {
        build.spawn("test timer", move |task| async move {
            task.sleep(wait).await;
            timer.store(true, Relaxed);
        });
    })
    .unwrap();
    let due = app.next_deadline().unwrap();
    assert_eq!(due, now + wait);
    assert_eq!(app.advance_host_to(due - Duration::from_nanos(1)).unwrap().rounds, 0);
    assert!(!woke.load(Relaxed));
    assert!(app.advance_host_to(due).unwrap().rounds > 0);
    assert!(woke.load(Relaxed));
}
