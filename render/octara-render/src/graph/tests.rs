use super::*;

const STORAGE: Transient = Transient { kind: ResourceKind::Texture, class: 0, bytes: 512 * 1024 };

#[test]
fn baseline_keeps_dead_passes_and_assigns_unique_transient_slots() {
    let mut arena = FrameBump::new();
    let capacity = Capacity { passes: 4, resources: 3, uses: 5 };
    let mut compile = |optimizations| {
        capacity.reset(&mut arena);
        let mut graph = FrameGraph::new(&arena, capacity);
        let dead = graph.transient(STORAGE);
        graph.pass(0, false).write(dead, Access::ColorAttachment);
        let first = graph.transient(STORAGE);
        let first = graph.pass(1, false).write(first, Access::ColorAttachment);
        graph.pass(2, true).read(first, Access::FragmentSample);
        let output = graph.transient(STORAGE);
        let output = graph.pass(3, false).write(output, Access::ColorAttachment);
        let compiled = graph.compile_with_optimizations(&[output], optimizations);
        (compiled.passes().len(), compiled.slots().len())
    };
    assert_eq!(compile(RenderOptFlags::NONE), (4, 3));
    assert_eq!(compile(RenderOptFlags::GRAPH_DCE_ALIASING), (3, 1));
}

#[test]
fn filter_fusion_removes_the_final_intermediate_and_keeps_the_producer_dependency() {
    let mut filters = FilterGraph::default();
    let sizes = [[64, 64], [32, 32], [128, 128]];
    let reference = filters.compile(sizes.into_iter(), 8);
    assert_eq!(reference.graph.passes().len(), 4);
    assert_eq!(reference.graph.slots().len(), 3);
    let intermediate = reference.graph.unaliased_bytes();
    drop(reference);
    let fused = filters.compile_fused_tail(sizes.into_iter(), 8);
    assert_eq!(fused.graph.passes().len(), 3);
    assert_eq!(fused.graph.slots().len(), 2);
    assert_eq!(intermediate - fused.graph.unaliased_bytes(), 128 * 128 * 8);
    let target = fused.prefix();
    let tail = &fused.graph.passes()[2];
    assert!(
        fused
            .graph
            .barriers(tail)
            .iter()
            .any(|barrier| { barrier.resource != target && barrier.source_pass == Some(1) && barrier.hazard == Hazard::ReadAfterWrite })
    );
}

#[test]
fn filters_alias_after_their_last_reader() {
    let mut arena = FrameBump::new();
    let capacity = Capacity { passes: 6, resources: 5, uses: 12 };
    capacity.reset(&mut arena);
    let mut graph = FrameGraph::new(&arena, capacity);
    let target = graph.import(Access::ColorAttachment);
    let scratch = [(); 4].map(|()| graph.transient(STORAGE));
    let mut prefix = target;
    for (index, output) in scratch.into_iter().take(3).enumerate() {
        let mut blur = graph.pass(index * 2, false);
        blur.read(prefix, Access::FragmentSample);
        let result = blur.write(output, Access::ColorAttachment);
        let mut composite = graph.pass(index * 2 + 1, false);
        composite.read(result, Access::FragmentSample);
        composite.read(prefix, Access::ColorAttachment);
        prefix = composite.write(prefix, Access::ColorAttachment);
    }
    let compiled = graph.compile(&[prefix]);
    assert_eq!(compiled.passes().len(), 6);
    assert_eq!(compiled.lifetime(scratch[3].resource()), None);
    assert_eq!(compiled.slots().len(), 1);
    assert_eq!(compiled.unaliased_bytes(), 1536 * 1024);
    assert_eq!(compiled.alias_bytes(), 512 * 1024);
    let next_blur = &compiled.passes()[2];
    assert!(compiled.barriers(next_blur).iter().any(|edge| edge.hazard == Hazard::Alias && edge.source_pass == Some(1)));
    assert!(compiled.barriers(&compiled.passes()[1]).iter().any(|edge| edge.hazard == Hazard::WriteAfterRead));
}

#[test]
fn differential_oracle_matches_reachable_passes_and_physical_hazards() {
    const N: usize = 40;
    let mut rng = 0x51a7_6453_fa9c_u64;
    let mut random = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng as usize
    };
    let capacity = Capacity { passes: N, resources: N, uses: N * 3 };
    let mut arena = FrameBump::new();
    for _ in 0..512 {
        let mut predecessors = [[None; 2]; N];
        let mut roots = [false; N];
        for index in 0..N {
            roots[index] = random() % 10 == 0;
            if index > 0 {
                for source in &mut predecessors[index] {
                    *source = (random() % 3 != 0).then(|| random() % index);
                }
                if predecessors[index][0] == predecessors[index][1] {
                    predecessors[index][1] = None;
                }
            }
        }

        let mut reachable = roots;
        loop {
            let mut next = reachable;
            for index in 0..N {
                if reachable[index] {
                    for parent in predecessors[index].into_iter().flatten() {
                        next[parent] = true;
                    }
                }
            }
            if next == reachable {
                break;
            }
            reachable = next;
        }

        capacity.reset(&mut arena);
        let mut graph = FrameGraph::new(&arena, capacity);
        let mut versions = [(); N].map(|()| graph.transient(STORAGE));
        for index in 0..N {
            let mut pass = graph.pass(index, roots[index]);
            for parent in predecessors[index].into_iter().flatten() {
                pass.read(versions[parent], Access::FragmentSample);
            }
            versions[index] = pass.write(versions[index], Access::ColorAttachment);
        }
        let compiled = graph.compile(&[]);
        assert!(compiled.passes().iter().map(|pass| pass.index).eq((0..N).filter(|&index| reachable[index])));
        let mut latest = [None; N];
        for pass in compiled.passes() {
            let index = pass.index;
            let barriers = compiled.barriers(pass);
            for parent in predecessors[index].into_iter().flatten() {
                let lifetime = compiled.lifetime(versions[parent].resource()).unwrap();
                let last = &mut latest[lifetime.slot.unwrap()];
                let expected = *last == Some((parent, Access::ColorAttachment));
                assert_eq!(
                    barriers.iter().any(|edge| edge.hazard == Hazard::ReadAfterWrite && edge.resource == versions[parent].resource()),
                    expected
                );
                *last = Some((parent, Access::FragmentSample));
            }
            let resource = versions[index].resource();
            let life = compiled.lifetime(resource).unwrap();
            let last = &mut latest[life.slot.unwrap()];
            let barrier = barriers.iter().find(|edge| edge.resource == resource).unwrap();
            if let Some((previous, access)) = *last {
                let other = compiled.lifetime(versions[previous].resource()).unwrap();
                assert!(other.last < life.first);
                assert_eq!(barrier.hazard, Hazard::Alias);
                assert_eq!(barrier.source_pass, Some(other.last));
                assert_eq!(barrier.before, access);
            } else {
                assert_eq!(barrier.hazard, Hazard::Initial);
            }
            *last = Some((index, Access::ColorAttachment));
        }
    }
}

#[test]
fn independent_nested_layers_reuse_scratch_and_cull_an_occluded_pass() {
    use crate::plan::Draw;

    let draws = [vec![Draw::Layer(1), Draw::Layer(3)], vec![Draw::Layer(2)], vec![], vec![Draw::Layer(4)], vec![], vec![]];
    let extents = [[512, 512], [256, 256], [128, 128], [256, 256], [128, 128], [128, 128]];
    let mut scratch = SceneGraph::default();
    let scene = scratch.compile(&extents, 4, |pass| draws[pass].iter(), |_| false);
    assert!(scene.passes().iter().map(|pass| pass.label).eq([4, 3, 2, 1, 0, 6]));
    assert_eq!(scene.scene_slot(2), scene.scene_slot(4));
    assert_eq!(scene.scene_slot(5), None);
    assert_eq!(scene.unaliased_bytes() - scene.alias_bytes(), 128 * 128 * 8);
}
