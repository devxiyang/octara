use super::*;
use crate::runtime::graph::delta::DEFAULT_DELTA_LOG_CAP;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn flat_map_streaming_tail_emits_one_block_and_keeps_other_observers_stable() {
    const TURNS: usize = 100;
    const BLOCKS: usize = 8;
    const TICKS: usize = 100;
    let last_turn = TURNS - 1;
    let tail = (last_turn, BLOCKS - 1);

    let mut world = ReactiveWorld::new();
    let scope = world.root_scope();
    let projects = Arc::new(AtomicUsize::new(0));
    let stable_reads = Arc::new(AtomicUsize::new(0));
    let topology_reads = Arc::new(AtomicUsize::new(0));
    let join_projects = Arc::new(AtomicUsize::new(0));
    let (turns, flat, joined, stable, topology, observed_tail) = {
        let mut build = world.build(scope, None);
        let turns = build.list_from((0..TURNS).map(|turn| (turn, [0; BLOCKS])));
        let flat = turns.read_only().flat_map(&mut build, {
            let projects = Arc::clone(&projects);
            move |blocks| {
                projects.fetch_add(1, Ordering::Relaxed);
                blocks.iter().copied().enumerate().collect::<Vec<_>>()
            }
        });
        let right = build.list_from([(0, 7), (1, 9)]);
        let joined = flat.join(&mut build, right, |value| value % 2, {
            let join_projects = Arc::clone(&join_projects);
            move |value, offset| {
                join_projects.fetch_add(1, Ordering::Relaxed);
                value + offset.unwrap()
            }
        });
        let stable = [(0, 0), (last_turn, 0)].map(|key| {
            let stable_reads = Arc::clone(&stable_reads);
            build.memo(move |read| {
                stable_reads.fetch_add(1, Ordering::Relaxed);
                read.get_row(joined, &key)
            })
        });
        let topology = build.memo({
            let topology_reads = Arc::clone(&topology_reads);
            move |read| {
                topology_reads.fetch_add(1, Ordering::Relaxed);
                read.len(flat)
            }
        });
        let live = build.row_signal(flat, tail);
        let observed_tail = build.memo(move |read| read.get(live));
        (turns, flat, joined, stable, topology, observed_tail)
    };

    assert_eq!(world.read().get(stable[0]), Some(7));
    assert_eq!(world.read().get(stable[1]), Some(7));
    assert_eq!(world.read().get(topology), TURNS * BLOCKS);
    assert_eq!(world.read().get(observed_tail), 0);
    let first_row = flat.data(&world).row_nodes[&(0, 0)];
    let mut cursor = world.read().list_cursor(flat);
    let mut join_cursor = world.read().list_cursor(joined);
    let mut topology_cursor = world.read().list_topology_cursor(flat);

    for tick in 1..=TICKS {
        world.write(scope, None).update_row(turns, &last_turn, |blocks| blocks[tail.1] += 1);
        assert_eq!(world.hot(first_row).state, crate::runtime::arena::NodeState::Clean);
        let mut read = world.read();
        assert_eq!(read.get(observed_tail), tick);
        assert_eq!(read.get(stable[0]), Some(7));
        assert_eq!(read.get(stable[1]), Some(7));
        assert_eq!(read.get(topology), TURNS * BLOCKS);
        assert_eq!(read.list_changes(flat, &mut cursor), Changes::Delta(vec![ListDelta::Update(tail)]));
        assert_eq!(read.list_changes(joined, &mut join_cursor), Changes::Delta(vec![ListDelta::Update(tail)]));
        assert_eq!(read.list_topology_changes(flat, &mut topology_cursor), Changes::Delta(vec![]));
    }
    assert_eq!(projects.load(Ordering::Relaxed), TURNS + TICKS);
    assert_eq!(join_projects.load(Ordering::Relaxed), TURNS * BLOCKS + TICKS);
    assert_eq!(stable_reads.load(Ordering::Relaxed), 2);
    assert_eq!(topology_reads.load(Ordering::Relaxed), 1);
    assert!(world.validate_integrity());
}

#[test]
fn flat_map_keeps_composite_identity_through_moves_removals_and_rejected_slices() {
    let mut world = ReactiveWorld::new();
    let scope = world.root_scope();
    let projects = Arc::new(AtomicUsize::new(0));
    let (source, flat, stable) = {
        let mut build = world.build(scope, None);
        let source = build.list_from([(1, vec![(0, 10), (1, 11)]), (2, vec![]), (3, vec![(0, 30), (1, 31)]), (4, vec![(0, 40)])]);
        let flat = source.read_only().flat_map(&mut build, {
            let projects = Arc::clone(&projects);
            move |blocks| {
                projects.fetch_add(1, Ordering::Relaxed);
                blocks.clone()
            }
        });
        let stable = build.row_signal(flat, (1, 0));
        (source, flat, stable)
    };

    assert_eq!(world.read().keys(flat), [(1, 0), (1, 1), (3, 0), (3, 1), (4, 0)]);
    let mut cursor = world.read().list_cursor(flat);
    world.write(scope, None).move_row(source, &1, 3);
    let mut read = world.read();
    assert_eq!(read.keys(flat), [(3, 0), (3, 1), (4, 0), (1, 0), (1, 1)]);
    assert_eq!(read.get(stable), 10);
    assert_eq!(projects.load(Ordering::Relaxed), 4);
    assert_eq!(
        read.list_changes(flat, &mut cursor),
        Changes::Delta(vec![ListDelta::Move { key: (1, 1), to: 4 }, ListDelta::Move { key: (1, 0), to: 3 }])
    );

    world.write(scope, None).update_row(source, &3, |blocks| *blocks = vec![(1, 31), (0, 300), (2, 32)]);
    let mut read = world.read();
    assert_eq!(read.keys(flat), [(3, 1), (3, 0), (3, 2), (4, 0), (1, 0), (1, 1)]);
    assert_eq!(
        read.list_changes(flat, &mut cursor),
        Changes::Delta(vec![ListDelta::Move { key: (3, 1), to: 0 }, ListDelta::Update((3, 0)), ListDelta::Insert((3, 2))])
    );

    let mut write = world.write(scope, None);
    write.update_row(source, &3, |blocks| *blocks = vec![(1, 310), (1, 311)]);
    write.update_row(source, &2, |blocks| blocks.push((1, 20)));
    assert_eq!(world.read().keys(flat), [(2, 1), (3, 1), (3, 0), (3, 2), (4, 0), (1, 0), (1, 1)]);
    assert_eq!(world.read().get_row(flat, &(3, 1)), Some(31));
    assert_eq!(world.read().list_changes(flat, &mut cursor), Changes::Delta(vec![ListDelta::Insert((2, 1))]));
    let diagnostics = world.take_diagnostics();
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].code, &codes::DUPLICATE_ROW_KEY);

    let mut write = world.write(scope, None);
    write.remove_row(source, &1);
    write.update_row(source, &3, |blocks| *blocks = vec![(1, 310), (2, 32)]);
    assert_eq!(world.read().try_get(stable), None);
    assert_eq!(
        world.read().list_changes(flat, &mut cursor),
        Changes::Delta(vec![ListDelta::Remove((1, 0)), ListDelta::Remove((1, 1)), ListDelta::Remove((3, 0)), ListDelta::Update((3, 1))])
    );
    world.write(scope, None).insert_row(source, 1, 1, vec![(0, 100)]);
    assert_eq!(world.read().keys(flat), [(2, 1), (1, 0), (3, 1), (3, 2), (4, 0)]);
    assert_eq!(world.read().get(stable), 100);
    assert_eq!(world.read().list_changes(flat, &mut cursor), Changes::Delta(vec![ListDelta::Insert((1, 0))]));
    assert!(world.validate_integrity());
}

#[test]
fn flat_map_recovers_from_source_history_loss_with_exact_output_deltas() {
    let mut world = ReactiveWorld::new();
    let scope = world.root_scope();
    let (source, flat, mapped) = {
        let mut build = world.build(scope, None);
        let source = build.list_from([(1, vec![(0, 10), (1, 11)]), (2, vec![(0, 20)]), (3, vec![(0, 30)])]);
        let flat = source.read_only().flat_map(&mut build, Vec::clone);
        let mapped = flat.map(&mut build, |value| value * 2);
        (source, flat, mapped)
    };
    assert_eq!(world.read().keys(mapped), [(1, 0), (1, 1), (2, 0), (3, 0)]);
    let mut cursor = world.read().list_cursor(flat);
    let mut source_cursor = world.read().list_cursor(source);
    let mut write = world.write(scope, None);
    write.remove_row(source, &2);
    write.move_row(source, &3, 0);
    for _ in 0..=DEFAULT_DELTA_LOG_CAP {
        write.update_row(source, &3, |blocks| blocks[0].1 += 1);
    }
    let mut read = world.read();
    assert_eq!(read.list_changes(source, &mut source_cursor), Changes::Reset);
    assert_eq!(read.keys(mapped), [(3, 0), (1, 0), (1, 1)]);
    assert_eq!(read.get_row(mapped, &(3, 0)), Some(2 * (31 + DEFAULT_DELTA_LOG_CAP)));
    assert_eq!(
        read.list_changes(flat, &mut cursor),
        Changes::Delta(vec![
            ListDelta::Remove((2, 0)),
            ListDelta::Update((3, 0)),
            ListDelta::Move { key: (1, 1), to: 2 },
            ListDelta::Move { key: (1, 0), to: 1 },
        ])
    );
    assert!(world.validate_integrity());
}

#[test]
fn derived_reads_are_fresh_and_only_changed_key_observers_run() {
    struct Row(i64);
    #[derive(PartialEq)]
    struct Projected(i64);

    let mut world = ReactiveWorld::new();
    let scope = world.root_scope();
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = Arc::new(AtomicUsize::new(0));
    let (list, mapped, first, second, positive) = {
        let mut build = world.build(scope, None);
        let list = build.list::<u32, Row>();
        let mapped = list.read_only().map(&mut build, {
            let calls = Arc::clone(&calls);
            move |row| {
                calls.fetch_add(1, Ordering::Relaxed);
                Projected(row.0 * 2)
            }
        });
        let positive = mapped.filter(&mut build, |row| row.0 > 0);
        let first = build.memo(move |read| read.with_row(positive, &1, |row| row.map(|r| r.0)));
        let second = build.memo({
            let observed = Arc::clone(&observed);
            move |read| {
                observed.fetch_add(1, Ordering::Relaxed);
                read.with_row(positive, &2, |row| row.map(|r| r.0))
            }
        });
        (list, mapped, first, second, positive)
    };

    let mut write = world.write(scope, None);
    for i in 0..200 {
        write.push_row(list, i, Row(i.into()));
    }
    assert_eq!(write.get(first), Some(2));
    assert_eq!(write.get(second), Some(4));
    assert_eq!(calls.load(Ordering::Relaxed), 200);
    assert_eq!(observed.load(Ordering::Relaxed), 1);

    for i in 1..=100 {
        write.update_row(list, &1, |row| row.0 = -i);
    }
    assert_eq!(calls.load(Ordering::Relaxed), 200);
    assert_eq!(write.get(first), None);
    assert_eq!(write.with_row(mapped, &1, |row| row.map(|r| r.0)), Some(-200));
    assert_eq!(write.len(positive), 198);
    assert_eq!(write.get(second), Some(4));
    assert_eq!(calls.load(Ordering::Relaxed), 201);
    assert_eq!(observed.load(Ordering::Relaxed), 1);

    let copied = list;
    write.update_row(copied, &1, |row| row.0 = 3);
    assert_eq!(write.get(first), Some(6));
    assert_eq!(write.keys(positive).first(), Some(&1));
}

#[test]
fn operators_settle_mixed_batches_in_final_order() {
    use FlatKey::{Header, Item};

    let mut world = ReactiveWorld::new();
    let scope = world.root_scope();
    let (list, right, sorted, filtered, map, grouped, joined, param) = {
        let mut build = world.build(scope, None);
        let list = build.list::<u32, i32>();
        let right = build.list::<i32, i32>();
        let param = build.signal(1);
        let data = list.read_only();
        let sorted = data.sort_by_with(&mut build, param, |row, direction| row * direction);
        let filtered = data.filter_with(&mut build, param, |row, direction| row * direction > 0);
        let mapped = data.map_with(&mut build, param, |row, direction| row * direction);
        let grouped = data.group_by(&mut build, |row| row % 2);
        let joined = data.join(&mut build, right, |row| row % 2, |row, matched| *row + matched.copied().unwrap_or_default());
        (list, right, sorted, filtered, mapped, grouped, joined, param)
    };

    let mut write = world.write(scope, None);
    for (key, value) in [(0, 1), (1, 3), (2, 2), (3, 2)] {
        write.push_row(list, key, value);
    }
    assert_eq!(write.keys(sorted), [0, 2, 3, 1]);
    assert_eq!(write.keys(filtered), [0, 1, 2, 3]);
    assert_eq!(write.keys(map), [0, 1, 2, 3]);
    assert_eq!(write.keys(joined), [0, 1, 2, 3]);
    assert_eq!(write.keys(grouped.flatten()), [Header(0), Item(2), Item(3), Header(1), Item(0), Item(1)]);

    write.move_row(list, &3, 0);
    write.update_row(list, &0, |row| *row = 4);
    write.insert_row(list, 1, 4, -2);
    write.remove_row(list, &1);
    write.move_row(list, &2, 0);
    write.push_row(right, 0, 20);

    assert_eq!(write.keys(list), [2, 3, 4, 0]);
    assert_eq!(write.keys(sorted), [4, 2, 3, 0]);
    assert_eq!(write.keys(filtered), [2, 3, 0]);
    assert_eq!(write.keys(map), [2, 3, 4, 0]);
    assert_eq!(write.keys(joined), [2, 3, 4, 0]);
    assert_eq!(write.keys(grouped.flatten()), [Header(0), Item(2), Item(3), Item(4), Item(0)]);
    assert_eq!(write.get_row(grouped.read_only(), &0).unwrap().size, 4);
    assert_eq!(write.get_row(joined, &0), Some(24));
    assert_eq!(write.get_row(joined, &4), Some(18));

    write.set(param, -1);
    assert_eq!(write.keys(sorted), [0, 2, 3, 4]);
    assert_eq!(write.keys(filtered), [4]);
    assert_eq!(write.get_row(map, &0), Some(-4));
}

#[test]
fn overflow_rebuilds_derived_views_without_losing_authoritative_values() {
    let mut world = ReactiveWorld::new();
    let scope = world.root_scope();
    let (list, mapped) = {
        let mut build = world.build(scope, None);
        let list = build.list();
        let map = list.read_only().map(&mut build, |value: &usize| value * 2);
        (list, map)
    };

    world.write(scope, None).push_row(list, 1, 0);
    assert_eq!(world.read().get_row(mapped, &1), Some(0));
    let mut cursor = world.read().list_cursor(list);
    let mut topology = world.read().list_topology_cursor(list);
    let mut write = world.write(scope, None);
    for _ in 0..=DEFAULT_DELTA_LOG_CAP {
        write.update_row(list, &1, |value| *value += 1);
    }
    assert_eq!(write.get_row(mapped, &1), Some((DEFAULT_DELTA_LOG_CAP + 1) * 2));
    assert_eq!(world.read().list_changes(list, &mut cursor), Changes::Reset);
    assert_eq!(world.read().list_topology_changes(list, &mut topology), Changes::Delta(vec![]));
}

#[test]
fn a_missing_source_key_tracks_only_its_presence() {
    let mut world = ReactiveWorld::new();
    let scope = world.root_scope();
    let calls = Arc::new(AtomicUsize::new(0));
    let (list, row) = {
        let mut build = world.build(scope, None);
        let list = build.list();
        let row = build.memo({
            let calls = Arc::clone(&calls);
            move |read| {
                calls.fetch_add(1, Ordering::Relaxed);
                read.get_row(list, &0)
            }
        });
        (list, row)
    };

    let mut write = world.write(scope, None);
    assert_eq!(write.get(row), None);
    write.push_row(list, 1, "other row");
    assert_eq!(write.get(row), None);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    write.insert_row(list, 0, 0, "present");
    assert_eq!(write.get(row), Some("present"));
    write.move_row(list, &0, 1);
    assert_eq!(write.get(row), Some("present"));
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    write.remove_row(list, &0);
    assert_eq!(write.get(row), None);
    assert_eq!(calls.load(Ordering::Relaxed), 3);
}

#[test]
fn affected_join_rows_rewire_when_their_projected_value_stays_equal() {
    let mut world = ReactiveWorld::new();
    let scope = world.root_scope();
    let (left, right, joined, first, second) = {
        let mut build = world.build(scope, None);
        let left = build.list::<u32, u32>();
        let right = build.list::<u32, u32>();
        let joined = left.read_only().join(&mut build, right, |row| *row, |_, matched| matched.copied());
        let first = build.memo(move |read| read.get_row(joined, &1).flatten());
        let second = build.memo(move |read| read.get_row(joined, &2).flatten());
        (left, right, joined, first, second)
    };

    let mut write = world.write(scope, None);
    write.push_row(left, 1, 10);
    write.push_row(left, 2, 20);
    write.push_row(right, 10, 0);
    write.push_row(right, 11, 0);
    write.push_row(right, 20, 2);
    assert_eq!(write.get(first), Some(0));
    assert_eq!(write.get(second), Some(2));

    write.update_row(left, &1, |row| *row = 11);
    assert_eq!(write.get(first), Some(0));
    write.update_row(right, &11, |row| *row = 1);
    assert_eq!(write.get(first), Some(1));

    let other_row = joined.data(&world).row_nodes[&2];
    assert_eq!(world.hot(other_row).state, crate::runtime::arena::NodeState::Clean);
    world.write(scope, None).update_row(right, &10, |row| *row = 5);
    assert_eq!(world.hot(first.id()).state, crate::runtime::arena::NodeState::Clean);
    assert_eq!(world.hot(second.id()).state, crate::runtime::arena::NodeState::Clean);
}

#[test]
fn batched_operators_match_vector_reference() {
    use FlatKey::{Header, Item};
    use std::collections::BTreeMap;

    fn blocks(value: usize) -> impl Iterator<Item = (usize, usize)> + Clone {
        (0..value % 5).map(move |index| ((index + value) % 5, value + index))
    }

    let mut world = ReactiveWorld::new();
    let scope = world.root_scope();
    let (source, filter, sort, map, group, flat_groups, flat, mapped_blocks) = {
        let mut build = world.build(scope, None);
        let source = build.list::<usize, usize>();
        let read = source.read_only();
        let filter = read.filter(&mut build, |value| value.is_multiple_of(2));
        let sort = read.sort_by(&mut build, |value| *value);
        let map = filter.map(&mut build, |value| *value * 2);
        let group = read.group_by(&mut build, |value| value % 3);
        let flat_groups = group.flatten().map(&mut build, |value| value.header().map(|info| info.size));
        let flat = read.flat_map(&mut build, |&value| blocks(value));
        let mapped_blocks = flat.map(&mut build, |value| value * 2);
        (source, filter, sort, map, group, flat_groups, flat, mapped_blocks)
    };

    let mut rows = Vec::<(usize, usize)>::new();
    let mut random = 42_u64;
    let mut pick = |n: usize| {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        random as usize % n.max(1)
    };
    let mut write = world.write(scope, None);
    for i in 0..3_500 {
        let index = pick(rows.len());
        match pick(5) {
            0 | 1 => {
                let value = pick(10);
                let at = pick(rows.len() + 1);
                rows.insert(at, (i, value));
                write.insert_row(source, at, i, value);
            }
            2 if !rows.is_empty() => {
                let (key, value) = rows.remove(index);
                assert_eq!(write.remove_row(source, &key), Some(value));
            }
            3 if !rows.is_empty() => {
                let old = rows[index].1;
                let value = if pick(2) == 0 { old + 3 } else { (old + 1) % 10 };
                rows[index].1 = value;
                write.update_row(source, &rows[index].0, |row| *row = value);
            }
            4 if !rows.is_empty() => {
                let to = pick(rows.len());
                let row = rows.remove(index);
                write.move_row(source, &row.0, to);
                rows.insert(to, row);
            }
            _ => {}
        }
        if i % 7 != 6 {
            continue;
        }

        let even = rows.iter().filter(|(_, value)| value.is_multiple_of(2)).map(|&(key, _)| key).collect::<Vec<_>>();
        assert_eq!(write.keys(filter), even, "filter at {i}");
        assert_eq!(write.keys(map), even, "map at {i}");
        let mut sorted = rows.clone();
        sorted.sort_unstable_by_key(|&(key, value)| (value, key));
        assert_eq!(write.keys(sort), sorted.into_iter().map(|(key, _)| key).collect::<Vec<_>>(), "sort at {i}");

        let mut groups = BTreeMap::<_, Vec<_>>::new();
        for &(key, value) in &rows {
            groups.entry(value % 3).or_default().push(key);
        }
        let grouped_order = groups
            .iter()
            .flat_map(|(&group, keys)| std::iter::once(Header(group)).chain(keys.iter().copied().map(Item)))
            .collect::<Vec<_>>();
        assert_eq!(write.keys(group.flatten()), grouped_order, "flatten at {i}");
        assert_eq!(write.keys(flat_groups), grouped_order, "flatten projection at {i}");
        for (key, rows) in groups {
            assert_eq!(write.get_row(flat_groups, &Header(key)), Some(Some(rows.len())));
        }

        let expected_blocks = rows.iter().flat_map(|&(outer, value)| blocks(value).map(move |(inner, block)| ((outer, inner), block)));
        let block_keys = expected_blocks.clone().map(|(key, _)| key).collect::<Vec<_>>();
        assert_eq!(write.keys(flat), block_keys, "flat map at {i}");
        assert_eq!(write.keys(mapped_blocks), block_keys, "mapped blocks at {i}");
        for (key, block) in expected_blocks {
            assert_eq!(write.get_row(mapped_blocks, &key), Some(block * 2), "block {key:?} at {i}");
        }
    }
}

#[test]
fn derived_list_publishes_keyed_deltas_and_keeps_equal_rows() {
    #[derive(PartialEq)]
    struct Entry(u32);

    let mut world = crate::runtime::ReactiveWorld::new();
    let scope = world.root_scope();
    let mut build = world.build(scope, None);
    let changed = build.signal(false);
    let rows = build.derive_list(move |read| {
        if read.get(changed) { vec![(2, Entry(20)), (1, Entry(1)), (3, Entry(3))] } else { vec![(1, Entry(1)), (2, Entry(2))] }
    });
    let value = build.memo(move |read| read.with_row(rows, &1, |row| row.unwrap().0));

    let before = world.live_nodes();
    assert_eq!(world.build(scope, None).read(|r| r.keys(rows)), [1, 2]);
    assert_eq!(world.live_nodes(), before);
    assert_eq!(world.read().get(value), 1);
    let mut cursor = world.read().list_cursor(rows);

    world.write(scope, None).set(changed, true);
    let mut read = world.read();
    assert_eq!(read.keys(rows), [2, 1, 3]);
    assert_eq!(read.get(value), 1);
    assert_eq!(
        read.list_changes(rows, &mut cursor),
        Changes::Delta(vec![ListDelta::Move { key: 2, to: 0 }, ListDelta::Update(2), ListDelta::Insert(3)])
    );
    assert!(world.validate_integrity());
}

#[test]
fn copyable_row_handle_follows_an_owned_key_without_cloning_values() {
    struct Entry(u32);

    fn copy<T: Copy>(value: T) -> (T, T) {
        (value, value)
    }
    let mut world = ReactiveWorld::new();
    let scope = world.root_scope();
    let mut build = world.build(scope, None);
    let list = build.list::<String, Entry>();
    let key = String::from("row");
    let (row, same) = copy(build.row_signal(list, key.clone()));
    let offset = build.signal(100);
    let value = build.memo(move |read| read.try_with(row, |entry| entry.0));
    assert_eq!(world.read().get(value), None);

    let mut write = world.write(scope, None);
    write.push_row(list, key.clone(), Entry(2));
    assert_eq!(write.get(value), Some(2));
    assert_eq!(write.with2(same, offset, |entry, offset| entry.0 + offset), 102);
    write.update_row(list, &key, |entry| entry.0 = 7);
    assert_eq!(write.get(value), Some(7));
    write.remove_row(list, &key);
    assert_eq!(write.get(value), None);
    write.push_row(list, key, Entry(4));
    assert_eq!(write.get(value), Some(4));
}
