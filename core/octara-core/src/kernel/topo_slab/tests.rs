use super::*;
use crate::kernel::test_support::{OracleRng, STEPS};

#[derive(Default)]
struct Reference(Vec<u32>);

impl Reference {
    fn mark(&mut self, node: u32) -> bool {
        if self.0.contains(&node) {
            return false;
        }
        self.0.push(node);
        true
    }

    fn cancel(&mut self, node: u32) -> bool {
        if let Some(index) = self.0.iter().position(|&pending| pending == node) {
            self.0.remove(index);
            return true;
        }
        false
    }

    fn pop(&mut self, depths: &[u8]) -> Option<u32> {
        let (index, _) = self.0.iter().enumerate().min_by_key(|&(_, &node)| (depths[node as usize], node))?;
        Some(self.0.remove(index))
    }
}

#[test]
fn differential_oracle() {
    const GROUPS: usize = 128;
    const SLOTS: usize = GROUPS * 2;
    let mut rng = OracleRng::new(0x7942_89d2_91f5_7ca1);
    let mut depths: [u8; SLOTS] = core::array::from_fn(|slot| ((slot % GROUPS) * 2 + slot / GROUPS) as u8);
    let mut slab = TopoSignalSlab::new(&depths);
    let mut edges: [Vec<u32>; SLOTS] = core::array::from_fn(|_| Vec::new());
    let mut reference = Reference::default();
    let mut actual = Vec::new();

    for _ in 0..STEPS {
        let index = rng.index(SLOTS);
        let node = index as u32;
        match rng.index(13) {
            0..=2 => assert_eq!(slab.mark_dirty(node), reference.mark(node)),
            3 => assert_eq!(slab.cancel_dirty(node), reference.cancel(node)),
            4 => assert_eq!(slab.pop_dirty(), reference.pop(&depths)),
            5 => {
                slab.clear_dirty();
                reference.0.clear();
            }
            6 => {
                let group = index % GROUPS;
                let candidates = GROUPS - group - 1;
                let count = if candidates == 0 { 0 } else { rng.index(10) };
                edges[index].clear();
                for _ in 0..count {
                    edges[index].push((group + 1 + rng.index(candidates) + GROUPS * rng.index(2)) as u32);
                }
                slab.replace_subscribers(node, &edges[index]);
                assert_eq!(slab.subscribers(node), edges[index]);
            }
            7 => {
                let depth = depths[index] ^ 1;
                if reference.cancel(node) {
                    reference.mark(node);
                }
                depths[index] = depth;
                slab.set_depth(node, depth);
            }
            8 => {
                for _ in 0..16 {
                    let source = rng.index(SLOTS) as u32;
                    assert_eq!(slab.mark_dirty(source), reference.mark(source));
                }
            }
            9 => {
                let group = index % GROUPS;
                let candidates = GROUPS - group - 1;
                if candidates != 0 {
                    let subscriber = (group + 1 + rng.index(candidates) + GROUPS * rng.index(2)) as u32;
                    edges[index].push(subscriber);
                    slab.add_subscriber(node, subscriber);
                    assert_eq!(slab.subscribers(node), edges[index]);
                }
            }
            10 => {
                let subscriber = rng.index(SLOTS) as u32;
                let expected = edges[index].iter().position(|&slot| slot == subscriber).map(|position| edges[index].remove(position));
                assert_eq!(slab.remove_subscriber(node, subscriber), expected.is_some());
                assert_eq!(slab.subscribers(node), edges[index]);
            }
            11 => {
                assert_eq!(slab.pop_subscriber(node), edges[index].pop());
                assert_eq!(slab.subscribers(node), edges[index]);
            }
            _ => {
                let salt = rng.next() as u32;
                let changed = |node: u32| (salt.rotate_left(node % 32) ^ node).is_multiple_of(3);
                actual.clear();
                slab.drain(|node| {
                    actual.push(node);
                    changed(node)
                });
                for &node in &actual {
                    assert_eq!(reference.pop(&depths), Some(node));
                    if changed(node) {
                        for &subscriber in &edges[node as usize] {
                            reference.mark(subscriber);
                        }
                    }
                }
                assert_eq!(reference.pop(&depths), None);
            }
        }
        assert_eq!(slab.is_idle(), reference.0.is_empty());
    }
}

#[test]
fn a_diamond_flushes_shared_subscribers_once_after_both_inputs() {
    let mut slab = TopoSignalSlab::new(&[0, 63, 64, 191]);
    let join = slab.push_node(255);
    slab.replace_subscribers(0, &[3, 2, 1]);
    for input in 1..=3 {
        slab.replace_subscribers(input, &[join]);
    }
    let mut values = [0; 5];
    let mut evaluations = [0; 5];
    slab.mark_dirty(join);
    slab.mark_dirty(0);
    slab.drain(|node| {
        let index = node as usize;
        evaluations[index] += 1;
        values[index] = match node {
            0 => 19,
            1..=3 => values[0] + node,
            _ => values[1..4].iter().sum(),
        };
        true
    });
    assert_eq!(values, [19, 20, 21, 22, 63]);
    assert_eq!(evaluations, [1; 5]);
}

#[test]
fn clear_survives_epoch_rollover() {
    let mut slab = TopoSignalSlab::new(&[0, 0, 255]);
    slab.mark_dirty(0);
    slab.clear_dirty();
    slab.epoch = u32::MAX;
    slab.mark_dirty(1);
    slab.clear_dirty();
    assert!(slab.is_idle());
    assert!(slab.mark_dirty(0));
    assert!(slab.mark_dirty(1));
    assert!(slab.mark_dirty(2));
    assert_eq!(slab.pop_dirty(), Some(0));
    assert_eq!(slab.pop_dirty(), Some(1));
    assert_eq!(slab.pop_dirty(), Some(2));
    assert_eq!(slab.pop_dirty(), None);
}

#[test]
fn released_subscriber_rows_are_reused_without_shifting_other_rows() {
    let mut slab = TopoSignalSlab::new(&[0, 0, 1, 1, 1, 1]);
    slab.replace_subscribers(0, &[2, 3, 4]);
    slab.replace_subscribers(1, &[5]);
    slab.replace_subscribers(0, &[]);
    let reserved = slab.edges.len();
    slab.replace_subscribers(0, &[4, 3, 2]);
    assert_eq!(slab.edges.len(), reserved);
    assert_eq!(slab.subscribers(0), [4, 3, 2]);
    assert_eq!(slab.subscribers(1), [5]);
}

#[test]
fn tiers_order_slot_ties_and_reuse_cancelled_slots() {
    let mut slab = TopoSignalSlab::<2>::default();
    for index in 0..600 {
        assert_eq!(slab.push_node_in(254, (index & 1) as u8), index);
    }
    for index in (0..600).rev() {
        slab.mark_dirty(index);
    }
    slab.reset_node(448, 0, 1);
    slab.mark_dirty(448);
    assert_eq!(slab.pop_dirty_in(1), Some(448));
    assert!(slab.cancel_dirty(544));
    assert!(slab.cancel_dirty(0));
    for index in (2..600).step_by(2).filter(|index| *index != 448 && *index != 544) {
        assert_eq!(slab.pop_dirty_in(0), Some(index));
    }
    for index in (1..600).step_by(2) {
        assert_eq!(slab.pop_dirty_in(1), Some(index));
    }
    assert!(slab.is_idle());
}
