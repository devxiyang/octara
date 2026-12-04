use super::*;

fn window(min: (f32, f32), max: (f32, f32)) -> ScrollWindow {
    ScrollWindow { min: min.into(), max: max.into() }
}

fn near(actual: f64, expected: f64, tolerance: f64) {
    assert!((actual - expected).abs() <= tolerance, "{actual} != {expected} within {tolerance}");
}

#[test]
fn discrete_wheel_smoothing_defaults_on_and_can_be_disabled() {
    assert!(ScrollPolicy::default().smooth_wheel);
    let omitted = serde_json::from_str::<ScrollPolicy>(r#"{"axes":"X"}"#).unwrap();
    assert_eq!(omitted.axes, ScrollAxes::X);
    assert!(omitted.smooth_wheel);
    let disabled = serde_json::from_str::<ScrollPolicy>(r#"{"smooth_wheel":false}"#).unwrap();
    assert!(!disabled.smooth_wheel);
}

#[test]
fn decay_crosses_the_first_axis_at_the_analytic_time() {
    let track = ScrollTrack::Decay { origin: Vec2::new(10.0, 20.0), velocity: Vec2::new(100.0, -250.0), rate_per_ms: 0.998, start_s: 7.5 };
    let bounds = window((0.0, 0.0), (30.0, 100.0));
    let rate = -1000.0 * 0.998_f64.ln();
    let time = track.crossing_time(bounds).unwrap();
    near(time, 7.5 - (-rate * 20.0 / 250.0).ln_1p() / rate, 1e-13);
    let (position, velocity) = track.sample(time);
    near(position.y.into(), 0.0, 1e-10);
    near(velocity.y.into(), -250.0 + rate * 20.0, 1e-5);
    assert!((10.0..30.0).contains(&position.x));
    assert_eq!(track.crossing_after(bounds, time + 0.01), Some(time + 0.01));
    assert_eq!(track.crossing_after(bounds, 7.0), Some(time));

    let tolerance = 0.25;
    let rest = track.rest_time(tolerance);
    near(rest, 7.5 + (250.0 / rate / f64::from(tolerance)).ln() / rate, 1e-13);
    assert!(rest > time);
    assert_eq!(track.crossing_time(window((-200.0, -200.0), (200.0, 200.0))), None);
}

#[test]
fn decay_handles_linear_and_near_linear_motion() {
    let bounds = window((0.0, 0.0), (0.0, 1.0));
    for rate_per_ms in [1.0, 1.0_f64.next_down()] {
        let track = ScrollTrack::Decay { origin: Vec2::default(), velocity: Vec2::new(0.0, 1000.0), rate_per_ms, start_s: 0.0 };
        let time = track.crossing_time(bounds).unwrap();
        near(time, 0.001, 1e-15);
        assert_eq!(track.sample(time).0, Vec2::new(0.0, 1.0));
    }
}

#[test]
fn span_covers_turns_on_both_axes_before_the_track_deadline() {
    for bounce in [-0.4, 0.0, 0.6] {
        let track = ScrollTrack::Spring {
            origin: Vec2::new(180.0, 180.0),
            target: Vec2::new(390.0, 390.0),
            velocity: Vec2::new(-3500.0, -3500.0),
            params: Spring { duration: 0.25, bounce },
            start_s: 8.0,
        };
        let (min, max) = track.span(8.45);
        assert!(min.x < 180.0 && min.y < 180.0);
        for tick in 0..=450 {
            let (sample, _) = track.sample(8.0 + f64::from(tick) * 0.001);
            assert!((min.x..=max.x).contains(&sample.x));
            assert!((min.y..=max.y).contains(&sample.y));
        }
    }
}

#[test]
fn a_decay_can_cross_just_before_its_asymptote() {
    let axis = AxisTrack::Decay { origin: 0.0, velocity: 100.0, rate: 4.0 };
    let limit = 25.0_f64;
    assert_eq!(axis.crossing(0.0, limit, 0.0), None);
    let boundary = limit.next_down();
    let time = axis.crossing(0.0, boundary, 0.0).unwrap();
    near(time, (limit / (limit - boundary)).ln() / 4.0, 1e-13);
}

#[test]
fn spring_finds_transient_and_earliest_exits_in_all_damping_regimes() {
    for bounce in [-0.5, 0.0, 0.4] {
        let track = ScrollTrack::Spring {
            origin: Vec2::default(),
            target: Vec2::new(0.0, 50.0),
            velocity: Vec2::new(1000.0, 0.0),
            params: Spring::new(0.4, bounce),
            start_s: 8.0,
        };
        let bounds = window((-100.0, 0.0), (8.0, 25.0));
        let time = track.crossing_time(bounds).unwrap();
        let (position, velocity) = track.sample(time);
        near(position.x.into(), 8.0, 1e-6);
        assert!(velocity.x > 0.0);
        assert!(position.y < 25.0);
        assert!(bounds.contains(track.sample(time - 0.001).0));
        assert!(!bounds.contains(track.sample(time + 0.001).0));

        let x_only = window((-100.0, 0.0), (8.0, 100.0));
        assert_eq!(track.crossing_time(x_only), Some(time));
        assert!(x_only.contains(track.sample(9.0).0));
        assert_eq!(track.crossing_after(x_only, 9.0), None);
    }
}

#[test]
fn a_touch_at_a_turning_point_stays_inside_the_window() {
    let (position, velocity) = SpringDamping::Critical.responses(0.0, 1.0);
    let peak = position.at(1.0);
    assert_eq!(position.exit(velocity, 0.0, peak, 0.0), None);

    let time = position.exit(velocity, 0.0, peak.next_down(), 0.0).unwrap();
    assert!(time < 1.0);
    near(time, 1.0, 1e-6);
    assert_eq!(position.exit(velocity, 0.0, peak.next_down(), 1.0), Some(1.0));
    assert_eq!(position.exit(velocity, 0.0, peak.next_down(), 1.1), None);
}

#[test]
fn spring_can_leave_a_boundary_from_zero_velocity() {
    for (target, expected) in [(10.0, Some(5.0)), (-10.0, None)] {
        let track = ScrollTrack::Spring {
            origin: Vec2::default(),
            target: Vec2::new(0.0, target),
            velocity: Vec2::default(),
            params: Spring::new(0.15, 0.0),
            start_s: 5.0,
        };
        assert_eq!(track.crossing_time(window((0.0, -20.0), (0.0, 0.0))), expected);
    }
}

#[test]
fn spring_continuation_can_find_the_opposite_boundary() {
    let track = ScrollTrack::Spring {
        origin: Vec2::default(),
        target: Vec2::default(),
        velocity: Vec2::new(1000.0, 0.0),
        params: Spring::new(0.4, 0.8),
        start_s: 0.0,
    };
    let bounds = window((-10.0, 0.0), (10.0, 0.0));
    near(track.sample(track.crossing_time(bounds).unwrap()).0.x.into(), 10.0, 1e-6);
    assert!(bounds.contains(track.sample(0.2).0));
    let (position, velocity) = track.sample(track.crossing_after(bounds, 0.2).unwrap());
    near(position.x.into(), -10.0, 1e-6);
    assert!(velocity.x < 0.0);
}

#[test]
fn spring_stays_at_rest_after_the_last_position_or_velocity_crossing() {
    for params in [Spring::new(0.4, -0.9), Spring::new(0.15, 0.0), Spring::new(0.4, 0.9)] {
        let target = Vec2::new(0.0, 22.0);
        let track =
            ScrollTrack::Spring { origin: Vec2::new(0.25, -100.0), target, velocity: Vec2::new(400.0, 1000.0), params, start_s: 12.0 };
        let magnitude = |time| {
            let (position, velocity) = track.sample(time);
            let omega = TAU / f64::from(params.duration);
            [
                f64::from(position.x - target.x).abs(),
                f64::from(position.y - target.y).abs(),
                f64::from(velocity.x).abs() / omega,
                f64::from(velocity.y).abs() / omega,
            ]
            .into_iter()
            .reduce(f64::max)
            .unwrap()
        };
        let rest = track.rest_time(0.25);
        assert!(magnitude(rest - 1e-4) > 0.25, "{params:?}, {rest}");
        near(magnitude(rest), 0.25, 1e-5);
        for index in 0..1000 {
            assert!(magnitude(rest + f64::from(index) * 0.001) <= 0.25001, "{params:?}, {rest}");
        }
        assert_eq!(track.sample(f64::INFINITY), (target, Vec2::default()));
        assert_eq!(track.sample(1e305), (target, Vec2::default()));
    }
}

#[test]
fn spring_track_and_horizon_round_trip() {
    let track = ActiveScrollTrack {
        track: ScrollTrack::Spring {
            origin: Vec2::new(12.0, 0.0),
            target: Vec2::new(5.0, 20.0),
            velocity: Vec2::new(13.0, -18.0),
            params: Spring::new(0.30, 0.16),
            start_s: 8.125,
        },
        horizon_time: 8.25,
    };
    let data = serde_json::to_string(&track).unwrap();
    assert_eq!(serde_json::from_str::<ActiveScrollTrack>(&data).unwrap(), track);
}
