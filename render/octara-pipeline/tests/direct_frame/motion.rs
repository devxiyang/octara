use super::*;

#[test]
fn retiring_paint_freezes_submitted_geometry_until_the_authored_track_finishes() {
    use octara_core::model::{
        capture::PaintSample,
        identity::FrameStamp,
        input::HostReply,
        motion::{Animation, Transition, TransitionOffset, TransitionPhase},
    };
    use octara_core::tree::Retirement;

    let mut tree = Tree::new(TreeId::new([17, 25], 11), Default::default());
    let mut tx = tree.transaction();
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(
        child,
        style(rectangle(5, 7, 15, 20).into_iter().chain([
            fill(Color::WHITE),
            StyleProp::Transition(std::sync::Arc::new(Transition::asymmetric(
                Transition::fade().insert,
                TransitionPhase::new(Animation::EaseInOut(0.5), 1.0, TransitionOffset::None),
            ))),
        ])),
    );
    tx.place(tree.node_ref(tree.root()), 0, child);
    let following = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(following, style(rectangle(10, 8, 12, 18).into_iter().chain([fill(rgb(0x0000ff))])));
    tx.place(tree.node_ref(tree.root()), 1, following);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let child = receipt.node(child).unwrap();
    delta.merge(tree.initial_delta());
    let mut engine = NativeEngine::new(NativeEngineConfig { transparent_window: true, ..Default::default() });
    project(&mut engine, &mut tree, &delta, Duration::ZERO);
    let publication = engine.sample(&tree, viewport(), Duration::ZERO).unwrap().into_publication();
    let sample = publication.stamp;
    let stamp = FrameStamp {
        tree: sample.tree,
        frame: 1,
        surface_generation: 1,
        device_generation: 1,
        native_rev: sample.native_revision,
        epoch: sample.epoch,
        sample: PaintSample { revision: sample.native_revision, sampled_at: sample.sampled_at },
    };
    assert!(engine.install_submitted(stamp, publication));

    let mut tx = tree.transaction();
    tx.retire(tree.node_ref(child), Retirement::VisibleExit);
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    let start = Duration::from_millis(100);
    let staged = engine.project(&tree, &delta, viewport(), start.as_secs_f64()).unwrap();
    assert!(staged.replies.is_empty());
    engine.rollback();
    let staged = engine.project(&tree, &delta, viewport(), start.as_secs_f64()).unwrap();
    assert!(staged.replies.is_empty());
    assert_eq!(staged.next_deadline, Some(Duration::from_millis(600)));
    engine.commit(&mut tree, viewport(), start);
    let half = Duration::from_millis(350);
    let sample = engine.sample(&tree, viewport(), half).unwrap();
    assert_ne!(sample.hit_test(Point::new(6.0, 8.0)).and_then(|hit| hit.hit.node()), Some(child));
    let frame = emit(&sample);
    let view = frame.view();
    assert_eq!(view.streams.draws.len(), 2);
    assert_eq!([view.streams.draws[0].color, view.streams.draws[1].color], [rgba(Color::WHITE), rgba(rgb(0x0000ff))]);
    let transform = view.streams.transforms[view.streams.draws[0].transform_id as usize];
    assert_eq!(transform.m[4..6], [5.0, 7.0]);
    assert!((transform.opacity - 0.5).abs() < 1.0e-5);

    let ticket = tree.pending_exit(child).unwrap();
    let end = engine.project(&tree, &TreeDelta::default(), viewport(), 0.61).unwrap();
    assert!(matches!(end.replies.as_slice(), [HostReply::ExitFinished(ticket_done)] if *ticket_done == ticket));
}

#[test]
fn periodic_samples_only_request_frames_when_the_element_intersects_its_clip() {
    use octara_core::model::motion::PeriodicMotion;
    use std::sync::Arc;

    for periodic in
        [PeriodicMotion::Spin { period: Duration::from_millis(850) }, PeriodicMotion::pulse(0.5..=1.0, Duration::from_millis(850))]
    {
        let mut tree = Tree::new(TreeId::new([17, 25], 19), Default::default());
        let mut tx = tree.transaction();
        let child = tx.create(NodeSpec::new(NodeContent::Box));
        let spinner = Arc::new(periodic);
        let position =
            |x| style(rectangle(x, 10, 25, 25).into_iter().chain([fill(Color::WHITE), StyleProp::PeriodicMotion(spinner.clone())]));
        tx.change(child, position(400));
        tx.place(tree.node_ref(tree.root()), 0, child);
        let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
        let child = receipt.node(child).unwrap();
        delta.merge(tree.initial_delta());
        let mut engine = engine();
        project(&mut engine, &mut tree, &delta, Duration::ZERO);
        assert!(engine.sample(&tree, viewport(), Duration::from_millis(220)).unwrap().next_deadline().is_none());

        let mut tx = tree.transaction();
        tx.change(tree.node_ref(child), position(40));
        let (_, delta) = tree.apply(tx.finish()).unwrap();
        let now = Duration::from_millis(230);
        project(&mut engine, &mut tree, &delta, now);
        let sample = engine.sample(&tree, viewport(), now).unwrap();
        assert!(sample.next_deadline().is_some_and(|deadline| deadline > now));
        let frame = emit(&sample);
        assert_eq!(frame.view().streams.draws.len(), 1);
        assert!(matches!(frame.view().streams.pass_ops, [PassOp::DrawSpan(_)]));
    }
}

#[test]
fn replacement_geometry_starts_at_the_presented_pose() {
    use octara_core::model::{
        capture::PaintSample,
        identity::FrameStamp,
        motion::{GeometryMatch, affine},
        style::Transform3D,
    };
    use octara_core::tree::Retirement;
    use std::sync::Arc;

    let mut tree = Tree::new(TreeId::new([17, 25], 20), Default::default());
    let mut tx = tree.transaction();
    let key = Arc::new(GeometryMatch { id: "selection", scope: [1, 2] });
    let indicator = |x, transform| {
        style(rectangle(x, 10, 25, 25).into_iter().chain([
            fill(Color::WHITE),
            StyleProp::MatchedGeometry(key.clone()),
            StyleProp::transform_3d(transform),
        ]))
    };
    let old = tx.create(NodeSpec::new(NodeContent::Box));
    let root = tree.node_ref(tree.root());
    tx.change(old, indicator(20, Some(Transform3D::default().translate(7.0, 9.0, 0.0).rotate_z(20.0).scale(0.8, 1.3, 1.0))));
    tx.place(root, 0, old);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let old = receipt.node(old).unwrap();
    delta.merge(tree.initial_delta());
    let mut engine = engine();
    project(&mut engine, &mut tree, &delta, Duration::ZERO);

    let last = engine.sample(&tree, viewport(), Duration::ZERO).unwrap();
    let frame = emit(&last);
    let view = frame.view();
    let departure = view.streams.transforms[view.streams.draws[0].transform_id as usize].m;
    assert!(departure[1] > 0.0);
    let submit = |engine: &mut NativeEngine, tree: &Tree, frame: u64, now| {
        let publication = engine.sample(tree, viewport(), now).unwrap().into_publication();
        let sample = publication.stamp;
        let stamp = FrameStamp {
            tree: sample.tree,
            frame,
            surface_generation: 1,
            device_generation: 1,
            native_rev: sample.native_revision,
            epoch: sample.epoch,
            sample: PaintSample { revision: sample.native_revision, sampled_at: sample.sampled_at },
        };
        assert!(engine.install_submitted(stamp, publication));
    };
    submit(&mut engine, &tree, 1, Duration::ZERO);

    let mut tx = tree.transaction();
    tx.retire(tree.node_ref(old), Retirement::Destroy);
    let next = tx.create(NodeSpec::new(NodeContent::Box));
    let authored = Transform3D::default().translate(42.0, 24.0, 0.0).rotate_z(-25.0).scale(1.5, 0.7, 1.0);
    tx.change(next, indicator(120, Some(authored)));
    tx.place(root, 0, next);
    let (replacement, delta) = tree.apply(tx.finish()).unwrap();
    let middle = replacement.node(next).unwrap();
    let start = Duration::from_millis(200);
    project(&mut engine, &mut tree, &delta, start);
    let matrix_at = |engine: &mut NativeEngine, tree: &Tree, now| {
        let frame = emit(&engine.sample(tree, viewport(), now).unwrap());
        let view = frame.view();
        assert_eq!(view.streams.draws.len(), 1);
        view.streams.transforms[view.streams.draws[0].transform_id as usize].m
    };
    assert_eq!(matrix_at(&mut engine, &tree, start), departure);
    let handoff = start + Duration::from_millis(50);
    let step = Duration::from_micros(50);
    let previous_pose = matrix_at(&mut engine, &tree, handoff - step);
    let moving = matrix_at(&mut engine, &tree, handoff);
    let components = |matrix: [f32; 6]| affine::decompose(matrix.map(f64::from)).unwrap();
    submit(&mut engine, &tree, 2, handoff);
    let mut tx = tree.transaction();
    tx.retire(tree.node_ref(middle), Retirement::Destroy);
    let final_node = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(final_node, indicator(15, None));
    tx.place(root, 0, final_node);
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    project(&mut engine, &mut tree, &delta, handoff);
    assert_eq!(matrix_at(&mut engine, &tree, handoff), moving);
    let after = components(matrix_at(&mut engine, &tree, handoff + step));
    let before = components(previous_pose);
    let at = components(moving);
    for index in [0, 1, 2, 3, 4] {
        let incoming_speed = (at[index] - before[index]) / step.as_secs_f64();
        let outgoing_speed = (after[index] - at[index]) / step.as_secs_f64();
        assert!(incoming_speed.abs() > 0.1, "fixture did not exercise channel {index}");
        assert!(
            (outgoing_speed - incoming_speed).abs() < 0.02 * incoming_speed.abs() + 0.05,
            "channel {index} changed velocity: {incoming_speed} -> {outgoing_speed}",
        );
    }
    assert_eq!(matrix_at(&mut engine, &tree, handoff + Duration::from_secs(1)), [1.0, 0.0, 0.0, 1.0, 15.0, 10.0]);
}
