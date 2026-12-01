use super::*;

#[test]
fn binding_a_subrange_preserves_expanded_depth_ranks_and_backdrop_boundaries() {
    let target = Rect::new(0.0, 0.0, 64.0, 64.0);
    let mut pass = Pass::default();
    for (index, draw) in [Draw::Quad, Draw::Quad, Draw::Sample(0), Draw::Sample(1), Draw::Backdrop(0), Draw::Quad].into_iter().enumerate() {
        let mut paint = Paint { rect: [index as f32 * 8.0, 0.0, 8.0, 8.0], ..Paint::default() };
        if matches!(draw, Draw::Backdrop(_)) {
            paint.shape = Shape::CustomPass { opacity: 1.0 };
        }
        pass.push(paint, draw);
    }
    let mut instances = Instances::default();
    let mut batches = Vec::new();
    let mut segments = Vec::new();
    let ranks = DrawScheduler::with_optimizations(false, crate::RenderOptFlags::NONE).schedule_bound_range_into(
        &pass,
        1..5,
        target,
        &ClipStack::default(),
        &mut instances,
        &mut batches,
        None,
        &mut segments,
        |paint, draw, emit| match draw {
            Draw::Sample(0) => {
                emit(paint, Draw::Quad);
                emit(Paint { rect: [20.0, 0.0, 4.0, 8.0], ..paint }, Draw::Quad);
                true
            }
            Draw::Sample(1) => true,
            Draw::Backdrop(index) => {
                emit(paint, Draw::Backdrop(*index));
                emit(Paint { shape: Shape::default(), ..paint }, Draw::Quad);
                true
            }
            _ => false,
        },
    );
    assert_eq!(ranks, 5);
    assert_eq!(segments.len(), 2);
    assert_eq!(segments[0].blended, 0..2);
    assert_eq!(segments[1].blended, 2..3);
    assert_eq!(batches[0].instances, 0..3);
    assert_eq!(batches[1].draw, Draw::Backdrop(0));
    assert_eq!(batches[2].draw, Draw::Quad);
    assert_eq!(instances.draws.iter().map(|draw| draw.depth).collect::<Vec<_>>(), [0.2, 0.4, 0.6, 0.8, 0.5]);
    assert_eq!(pass.paints.len(), 6);
    assert_eq!(pass.batches[1].draw, Draw::Sample(0));
}

#[test]
fn the_front_to_back_core_pass_leaves_four_disjoint_shadow_strips() {
    use octara_model::theme::Color;

    let target = Rect::new(0.0, 0.0, 500.0, 320.0);
    let mut pass = Pass::default();
    let card = Paint {
        rect: xywh(target),
        radius: [16.0; 4],
        shape: Shape::Quad { fill: Some(Color::WHITE), gradient: None, border_widths: [0.0; 4], border_color: Color::TRANSPARENT },
        ..Paint::default()
    };
    pass.push(Paint { shape: Shape::Shadow { color: Color::BLACK, sigma: 4.0 }, ..card }, Draw::Shadow);
    pass.push(card, Draw::Quad);
    pass.push(Paint { rect: [120.0, 80.0, 80.0, 80.0], ..card }, Draw::Quad);
    let mut instances = Instances::default();
    let mut batches = Vec::new();
    let mut segments = Vec::new();
    DrawScheduler::default().schedule_bound_into(
        &pass,
        target,
        &ClipStack::default(),
        &mut instances,
        &mut batches,
        None,
        &mut segments,
        |_, _, _| false,
    );
    let [segment] = &segments[..] else { panic!("one depth segment") };
    let [core] = &batches[segment.cores.clone()] else { panic!("one opaque quad batch") };
    let core_draws = &instances.draws[core.instances.start as usize..core.instances.end as usize];
    assert_eq!(core_draws.len(), 2);
    assert!(core_draws[0].depth > core_draws[1].depth);
    let hole = rect(core_draws[1].core);
    assert_eq!(hole, Rect::new(16.0, 16.0, 468.0, 288.0));

    let strips: Vec<_> = batches[segment.blended.clone()]
        .iter()
        .filter(|batch| batch.draw == Draw::Shadow)
        .flat_map(|batch| batch.instances.clone())
        .map(|id| rect(instances.draws[id as usize].bounds))
        .collect();
    assert_eq!(strips.len(), 4);
    let full = target.w * target.h;
    let area: f32 = strips.iter().map(|r| r.w * r.h).sum();
    assert_eq!(area, full - hole.w * hole.h);
    assert!(area < full * 0.2);
    for (i, a) in strips.iter().enumerate() {
        assert!(a.intersect(&hole).is_empty());
        assert!(strips[i + 1..].iter().all(|b| a.intersect(b).is_empty()));
    }
}

#[test]
fn clip_fast_paths_keep_the_vertex_clamp_and_elide_safe_rounded_chains() {
    let target = Rect::new(0.0, 0.0, 100.0, 100.0);
    let mut clips = ClipStack::default();
    clips.push(Rect::new(5.0, 5.0, 60.0, 60.0), [0.0; 4], 1.0);
    clips.push(Rect::new(10.0, 0.0, 40.0, 80.0), [0.0; 4], 1.0);

    let state = clips.current();
    let paint = Paint { rect: [6.0, 8.0, 64.0, 64.0], clip: xywh(state.bounds.unwrap()), clip_head: state.head, ..Paint::default() };
    let clip = geometry(paint, &clips, target);
    assert_eq!((clip.head, clip.flags), (0, 0));
    assert_eq!(clip.vertex_bounds, Rect::new(6.0, 8.0, 64.0, 64.0));
    assert_eq!(clip.bounds, Rect::new(10.0, 8.0, 40.0, 57.0));

    clips.push(Rect::new(8.0, 6.0, 41.0, 50.0), [10.0; 4], 1.0);
    let state = clips.current();
    let paint = Paint { clip: xywh(state.bounds.unwrap()), clip_head: state.head, ..paint };
    assert_ne!(geometry(paint, &clips, target).head, 0);
    let inside = geometry(Paint { rect: [25.0, 21.0, 10.0, 11.0], ..paint }, &clips, target);
    assert_eq!((inside.head, inside.flags), (0, 0));
    assert_eq!(inside.bounds, inside.vertex_bounds);
}

#[test]
fn sort_keys_group_disjoint_draws_and_preserve_overlapping_transparency() {
    let quad = Draw::Quad;
    let shadow = Draw::Shadow;
    let mut order = DrawOrder::default();
    order.reset(Rect::new(0.0, 0.0, 80.0, 80.0));
    let a = order.key(&quad, Rect::new(1.0, 2.0, 5.0, 5.0));
    let b = order.key(&shadow, Rect::new(4.0, 2.0, 8.0, 5.0));
    let c = order.key(&quad, Rect::new(16.0, 2.0, 5.0, 5.0));
    let d = order.key(&quad, Rect::new(7.0, 2.0, 5.0, 5.0));
    assert_eq!(a, c);
    assert!(a < b && b < d);
}

#[test]
fn indexed_atlas_state_compacts_without_reordering_translucent_instances() {
    use crate::plan::{ArrayId, BINDLESS_ARRAY, Region};
    use std::num::NonZeroU64;

    let target = Rect::new(0.0, 0.0, 50.0, 50.0);
    let mut pass = Pass::default();
    let mut indices = TextureIndices::default();
    for array in (1..=4).map(|id| ArrayId(NonZeroU64::new(id).unwrap())) {
        assert!(indices.insert(array).is_some());
        let region = Region::new(array, 0, [0; 2], [12, 12], 0, false);
        let rect = [1.0, 1.0, 12.0, 12.0];
        pass.push(
            Paint { rect, shape: Shape::Image { bounds: rect, opacity: 0.5, region: Some(region), slices: None }, ..Paint::default() },
            Draw::Image(array),
        );
    }
    let mut scheduler = DrawScheduler::default();
    let clips = ClipStack::default();
    let mut bound = Vec::new();
    let mut segments = Vec::new();
    scheduler.schedule_bound_into(&pass, target, &clips, &mut Instances::default(), &mut bound, None, &mut segments, |_, _, _| false);
    assert_eq!(bound.len(), 4);

    let mut instances = Instances::default();
    let mut indexed = Vec::new();
    scheduler.schedule_bound_into(&pass, target, &clips, &mut instances, &mut indexed, Some(&indices), &mut segments, |_, _, _| false);
    assert_eq!(indexed.len(), 1);
    assert_eq!(indexed[0].draw, Draw::Image(BINDLESS_ARRAY));
    assert_eq!(indexed[0].instances, 0..4);
    assert!(instances.draws.windows(2).all(|pair| pair[0].depth < pair[1].depth));
}
