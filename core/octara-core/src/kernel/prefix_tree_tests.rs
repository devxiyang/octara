use alloc::{vec, vec::Vec};

use super::B32PrefixTree;
use crate::kernel::test_support::{OracleRng, STEPS};

fn linear_rank(rows: &[f64], y: f64) -> usize {
    let mut sum = 0.0;
    rows.iter()
        .position(|height| {
            sum += height;
            sum > y
        })
        .unwrap_or(rows.len())
}

#[test]
fn extents_match_vec_for_one_hundred_thousand_edits() {
    let mut tree = B32PrefixTree::default();
    let mut rows = vec![0.0; 1049];
    for rank in 0..rows.len() {
        tree.insert(rank, 0.0);
    }
    let mut random = OracleRng::new(0xB32_DD0_417);
    for step in 0..STEPS {
        let height = random.index(513) as f64 * 0.0625;
        match random.index(8) {
            0 if rows.len() < 1300 => {
                let rank = random.index(rows.len() + 1);
                tree.insert(rank, height);
                rows.insert(rank, height);
            }
            1 if rows.len() > 300 => {
                let rank = random.index(rows.len());
                assert_eq!(tree.remove(rank), Some(rows.remove(rank)));
            }
            2 => {
                let from = random.index(rows.len());
                let to = random.index(rows.len());
                let height = rows.remove(from);
                assert_eq!(tree.remove(from), Some(height));
                rows.insert(to, height);
                tree.insert(to, height);
            }
            3..=5 => {
                let rank = random.index(rows.len());
                assert_eq!(tree.set(rank, height), Some(rows[rank]));
                rows[rank] = height;
            }
            6 if step % 13 == 0 => {
                for row in &mut rows {
                    *row = random.index(512) as f64 * 0.0625;
                }
                tree.rebuild(&rows);
            }
            _ => {
                let rank = random.index(rows.len());
                assert_eq!(tree.get(rank), Some(rows[rank]));
            }
        }
        assert_eq!(tree.len(), rows.len());
        let rank = random.index(rows.len() + 1);
        let offset = rows[..rank].iter().fold(0.0, |sum, height| sum + height);
        assert_eq!(tree.prefix(rank).to_bits(), offset.to_bits());
        let y = offset + [0.0, 0.03125, -0.03125][random.index(3)];
        assert_eq!(tree.rank_at(y), linear_rank(&rows, y));
        if step % 117 == 0 {
            assert_eq!(tree.total(), rows.iter().sum::<f64>());
            assert_eq!(tree.rank_at(tree.total()), rows.len());
        }
    }
    while let Some(row) = rows.pop() {
        assert_eq!(tree.remove(rows.len()), Some(row));
    }
    assert!(tree.is_empty());
    assert_eq!(tree.remove(0), None);
    tree.insert(0, 6.0);
    assert_eq!(tree.prefix(1), 6.0);
}

#[test]
fn rank_uses_f64_to_resolve_colliding_lanes() {
    let mut tree = B32PrefixTree::default();
    for i in 0..1600 {
        let height = match i % 57 {
            0 => 33_554_432.0,
            1 => 0.0,
            _ => 0.125,
        };
        tree.insert(i, height);
    }
    let ends = (1..=tree.len()).map(|i| tree.prefix(i)).collect::<Vec<_>>();
    assert!(ends.windows(2).all(|ends| ends[0] <= ends[1]));
    for &y in &ends {
        for offset in [y, y.next_down(), y.next_up()] {
            assert_eq!(tree.rank_at(offset), ends.partition_point(|&end| end <= offset));
        }
    }
    assert_eq!(tree.rank_at(f64::NAN), tree.len());
    assert_eq!(tree.rank_at(f64::NEG_INFINITY), 0);

    for (rank, exponent) in (0..tree.len()).zip((0..1023).cycle()) {
        tree.set(rank, f64::from_bits((1023 + exponent as u64) << 52));
    }
    let ends = (1..=tree.len()).map(|i| tree.prefix(i)).collect::<Vec<_>>();
    assert!(ends.windows(2).all(|ends| ends[0] <= ends[1]));
    for &end in &ends {
        assert_eq!(tree.rank_at(end), ends.partition_point(|&candidate| candidate <= end));
    }
}

#[test]
#[ignore = "release microbenchmark, run with --ignored --nocapture"]
fn prefix_tree_100k_rows() {
    use std::hint::black_box;
    use std::time::Instant;

    const ROWS: usize = 100_000;
    const SAMPLES: usize = 20_000;
    let mut rows: Vec<f64> = (0..ROWS).map(|i| (i % 80 + 12) as f64).collect();
    let mut tree = B32PrefixTree::default();
    for (rank, &height) in rows.iter().enumerate() {
        tree.insert(rank, height);
    }
    let mut random = OracleRng::new(0xB32_FA53);
    let ops: Vec<_> = (0..SAMPLES)
        .map(|_| (random.index(ROWS), (random.index(80) + 12) as f64, random.index(ROWS), random.index(5_000_000) as f64))
        .collect();
    let start = Instant::now();
    for &(rank, height, prefix, y) in black_box(&ops) {
        tree.set(rank, height);
        black_box((tree.prefix(prefix), tree.rank_at(y)));
    }
    let b32 = start.elapsed() / SAMPLES as u32;
    let start = Instant::now();
    for &(rank, height, prefix, y) in black_box(&ops) {
        rows[rank] = height;
        black_box((rows[..prefix].iter().sum::<f64>(), linear_rank(&rows, y)));
    }
    let linear = start.elapsed() / SAMPLES as u32;
    assert_eq!(tree.total(), rows.iter().sum::<f64>());
    std::eprintln!(
        "B32PrefixTree, update + prefix + rank at 100k rows: {b32:?} vs Vec {linear:?} ({:.1}x)",
        linear.as_secs_f64() / b32.as_secs_f64()
    );
}
