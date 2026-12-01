use super::{BlockFlatTree, MAX, MIN};
use crate::test_support::{OracleRng, STEPS};
use alloc::vec::Vec;
use core::ops::Range;

// The reference keeps depths in a single Vec and finds boundaries by scanning.
fn subtree(rows: &[(u32, usize)], rank: usize) -> Range<usize> {
    let depth = rows[rank].0;
    let end = rows[rank + 1..].iter().position(|&(other, _)| other <= depth).map_or(rows.len(), |distance| rank + 1 + distance);
    rank..end
}

fn ancestors(rows: &[(u32, usize)], rank: usize) -> Vec<usize> {
    let mut depth = rows[rank].0;
    let mut path = Vec::new();
    for (index, &(candidate, _)) in rows[..rank].iter().enumerate().rev() {
        if candidate < depth {
            path.push(index);
            depth = candidate;
        }
        if depth == 0 {
            break;
        }
    }
    path.reverse();
    path
}

fn check(tree: &BlockFlatTree<usize>, rows: &[(u32, usize)]) {
    assert_eq!(tree.len(), rows.len());
    assert_eq!(tree.get(rows.len()), None);
    assert_eq!(tree.subtree_range(rows.len()), None);
    assert!(tree.chunks().flatten().copied().eq(rows.iter().map(|&(_, value)| value)));
    assert!(tree.preorder(0..rows.len()).map(|(depth, &value)| (depth, value)).eq(rows.iter().copied()));
    for block in tree.chunks() {
        assert!(block.len() <= MAX);
        assert!(rows.len() < MIN || block.len() >= MIN);
    }
    for (rank, &(_, value)) in rows.iter().enumerate() {
        assert_eq!(tree.get(rank), Some(&value));
        assert_eq!(tree.subtree_range(rank), Some(subtree(rows, rank)));
        let (depth, &value_at_rank, end) = tree.entry(rank).unwrap();
        assert_eq!((depth, value_at_rank, end), (rows[rank].0, value, subtree(rows, rank).end));
    }
}

#[test]
fn randomized_preorder_edits_match_reference() {
    let mut rng = OracleRng::new(0x6f63_7461_7261_6274);
    let mut rows: Vec<_> = (0..500).map(|i| (if i % 8 == 0 { 0 } else { 1 }, i)).collect();
    let mut tree = BlockFlatTree::from_preorder(rows.iter().copied()).unwrap();
    check(&tree, &rows);

    for step in 0..STEPS {
        let rank = rng.index(rows.len());
        let path = ancestors(&rows, rank);
        let action = if rows.len() < 300 {
            0
        } else if rows.len() > 1500 {
            3
        } else {
            rng.index(6)
        };
        match action {
            0 => {
                let child_rank = rank + 1;
                let mut path = path;
                path.push(rank);
                assert!(tree.insert_leaf(child_rank, &path, step));
                rows.insert(child_rank, (rows[rank].0 + 1, step));
            }
            1 => {
                let end = subtree(&rows, rank).end;
                assert!(tree.insert_leaf(end, &path, step));
                rows.insert(end, (rows[rank].0, step));
            }
            2 => {
                assert!(tree.insert_leaf(rank, &path, step));
                rows.insert(rank, (rows[rank].0, step));
            }
            3 => {
                let range = subtree(&rows, rank);
                // Keep a root for the next randomized edit.
                if range.len() < rows.len() {
                    assert_eq!(tree.remove_subtree(rank, &path), Some(range.len()));
                    rows.drain(range);
                }
            }
            4 => {
                let end = rank + rng.index(rows.len() - rank + 1);
                assert!(tree.preorder(rank..end).map(|(depth, &value)| (depth, value)).eq(rows[rank..end].iter().copied()));
                let (before, remaining) = tree.values_mut().split_at(rank);
                let (selected, after) = remaining.split_at(end - rank);
                for (range, mask) in [(before, 1), (selected, 2), (after, 4)] {
                    for value in range.into_chunks().flatten() {
                        *value ^= mask;
                    }
                }
                for (_, value) in &mut rows[..rank] {
                    *value ^= 1;
                }
                for (_, value) in &mut rows[rank..end] {
                    *value ^= 2;
                }
                for (_, value) in &mut rows[end..] {
                    *value ^= 4;
                }
            }
            _ => assert_eq!(tree.subtree_range(rank), Some(subtree(&rows, rank))),
        }
        let sample = rng.index(rows.len());
        assert_eq!(tree.len(), rows.len());
        assert_eq!(tree.get(sample), Some(&rows[sample].1));
        assert_eq!(tree.subtree_range(sample), Some(subtree(&rows, sample)));
        if step % 64 == 0 {
            check(&tree, &rows);
        }
    }
    check(&tree, &rows);
}

#[test]
fn subtree_removals_merge_and_reuse_blocks() {
    let mut tree = BlockFlatTree::from_preorder((0..512).map(|index| (u32::from(index != 0), index))).unwrap();
    assert_eq!(tree.subtree_range(0), Some(0..512));
    assert_eq!(tree.remove_subtree(0, &[]), Some(512));
    assert!(tree.is_empty());
    assert_eq!(tree.chunks().count(), 0);
    assert_eq!(tree.spare.len(), 4);

    assert!(tree.insert_leaf(0, &[], 0));
    for index in 1..=MAX {
        assert!(tree.insert_leaf(index, &[0], index));
    }
    assert_eq!(tree.chunks().map(<[_]>::len).collect::<Vec<_>>(), [128, 129]);
    for _ in 0..66 {
        assert_eq!(tree.remove_subtree(128, &[0]), Some(1));
    }
    assert_eq!(tree.chunks().map(<[_]>::len).collect::<Vec<_>>(), [191]);
    assert_eq!(tree.subtree_range(0), Some(0..191));
    assert_eq!(tree.spare.len(), 3);
}

#[test]
fn invalid_paths_do_not_change_topology() {
    assert!(BlockFlatTree::from_preorder([(1, 0)]).is_none());
    assert!(BlockFlatTree::from_preorder([(0, 0), (2, 1)]).is_none());
    let rows = [(0, 0), (1, 1), (2, 2), (1, 3), (0, 4)];
    let mut tree = BlockFlatTree::from_preorder(rows).unwrap();
    assert!(!tree.insert_leaf(2, &[1], 5));
    assert!(!tree.insert_leaf(2, &[0], 5));
    assert!(!tree.insert_leaf(1, &[0, 3], 5));
    assert!(!tree.insert_leaf(6, &[], 5));
    assert_eq!(tree.remove_subtree(2, &[0]), None);
    assert_eq!(tree.remove_subtree(4, &[0]), None);
    check(&tree, &rows);
}
