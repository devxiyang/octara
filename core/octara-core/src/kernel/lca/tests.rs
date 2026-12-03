use super::*;
use crate::kernel::test_support::{OracleRng, STEPS};
use std::hint::black_box;
use std::time::{Duration, Instant};

fn ancestor_path(parents: &[Option<u32>], mut node: u32) -> Vec<u32> {
    let mut path = vec![node];
    while let Some(parent) = parents[node as usize] {
        path.push(parent);
        node = parent;
    }
    path
}

fn common_suffix(a: &[u32], b: &[u32]) -> Option<u32> {
    a.iter().rev().zip(b.iter().rev()).take_while(|(left, right)| left == right).last().map(|(&id, _)| id)
}

fn reference(parents: &[Option<u32>], a: u32, b: u32) -> Option<u32> {
    common_suffix(&ancestor_path(parents, a), &ancestor_path(parents, b))
}

fn random_forest(rng: &mut OracleRng, count: usize, shape: usize) -> Vec<Option<u32>> {
    let mut permutation: Vec<_> = (0..count as u32).collect();
    for i in (1..count).rev() {
        permutation.swap(i, rng.index(i + 1));
    }
    let mut parents = vec![None; count];
    for i in 1..count {
        if rng.index(32) == 0 {
            continue;
        }
        let parent = match shape {
            0 => i - 1,
            1 => 0,
            2 => rng.index(i),
            _ => i.saturating_sub(rng.index(16) + 1),
        };
        parents[permutation[i] as usize] = Some(permutation[parent]);
    }
    parents
}

#[test]
fn differential_oracle() {
    const QUERIES_PER_FOREST: usize = 1000;
    let mut rng = OracleRng::new(0xf456_b012_a71c_5ded);
    for forest in 0..STEPS.div_ceil(QUERIES_PER_FOREST) {
        let count = rng.index(1500) + 1;
        let parents = random_forest(&mut rng, count, forest % 4);
        let index = Lca::from_parents(&parents).unwrap();
        for query in 0..QUERIES_PER_FOREST {
            let a = rng.index(count) as u32;
            let b = rng.index(count) as u32;
            assert_eq!(index.query(a, b), reference(&parents, a, b), "forest {forest}, query {query}, pair ({a}, {b})");
        }
    }
}

#[test]
fn every_euler_interval_matches_a_linear_scan() {
    let mut rng = OracleRng::new(0xe634_2d04_bca1_a359);
    for shape in 0..4 {
        let parents = random_forest(&mut rng, 137, shape);
        let index = Lca::from_parents(&parents).unwrap();
        for start in 0..index.tour.len() {
            let mut minimum = start;
            for end in start..index.tour.len() {
                if index.tour[end].depth < index.tour[minimum].depth {
                    minimum = end;
                }
                assert_eq!(index.range_min(start as u32, end as u32), minimum as u32, "shape {shape}, interval {start}..={end}");
            }
        }
    }
}

#[test]
fn invalid_forests_and_out_of_range_queries() {
    for parents in [&[Some(1)][..], &[Some(0)], &[Some(1), Some(0), None]] {
        assert!(Lca::from_parents(parents).is_none());
    }
    assert_eq!(Lca::from_parents(&[]).unwrap().query(0, 0), None);
    let index = Lca::from_parents(&[None, Some(0), None, Some(2)]).unwrap();
    assert_eq!(index.query(4, 3), None);
    assert_eq!(index.query(3, u32::MAX), None);
    assert_eq!(index.query(1, 3), None);
    assert_eq!(index.query(1, 1), Some(1));
    assert_eq!(index.query(0, 1), Some(0));
}

#[test]
fn deep_forest_uses_no_recursion() {
    let parents: Vec<_> = (0..100_000u32).map(|node| node.checked_sub(1)).collect();
    let index = Lca::from_parents(&parents).unwrap();
    assert_eq!(index.query(101, 99_999), Some(101));
}

#[test]
#[ignore = "microbenchmark, run in release mode with --ignored --nocapture"]
fn comparison() {
    const NODES: u32 = 4096;
    const ROUNDS: usize = 21;
    let parents: Vec<_> = (0..NODES).map(|node| node.checked_sub(1).map(|parent| parent / 2)).collect();
    let index = Lca::from_parents(&parents).unwrap();
    let mut rng = OracleRng::new(0x7654_3210_fade_3d4e);
    let nodes: Vec<_> = (0..NODES).map(|_| rng.index(NODES as usize) as u32).collect();
    let mut indexed = [Duration::ZERO; ROUNDS];
    let mut walked = [Duration::ZERO; ROUNDS];
    for (indexed, walked) in indexed.iter_mut().zip(&mut walked) {
        let start = Instant::now();
        for pair in black_box(&nodes).windows(2) {
            black_box(index.query(pair[0], pair[1]));
        }
        *indexed = start.elapsed();
        let start = Instant::now();
        let mut previous = ancestor_path(&parents, nodes[0]);
        for &node in black_box(&nodes[1..]) {
            let next = ancestor_path(&parents, node);
            black_box(common_suffix(&previous, &next));
            previous = next;
        }
        *walked = start.elapsed();
    }
    indexed.sort_unstable();
    walked.sort_unstable();
    let (indexed, walked) = (indexed[ROUNDS / 2], walked[ROUNDS / 2]);
    std::eprintln!(
        "{} LCA queries took a median of {indexed:?} with the Euler index and {walked:?} with cached ancestor paths ({:.2}x)",
        NODES - 1,
        walked.as_secs_f64() / indexed.as_secs_f64()
    );
}
