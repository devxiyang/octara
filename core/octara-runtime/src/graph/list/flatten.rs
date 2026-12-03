use std::collections::hash_map::Entry;

use super::*;

type BlockKey<K, I> = (K, I);
type BlockData<K, I, U> = ListData<BlockKey<K, I>, U>;

struct FlatIndex<K, I> {
    outer: Seq<K>,
    children: FxHashMap<K, Vec<I>>,
}

enum SliceEdit<I, U> {
    Remove,
    Reject,
    Project(Vec<(I, U)>),
}

impl<K: Clone + Eq + Hash, I: Clone + Eq + Hash> FlatIndex<K, I> {
    fn new() -> Self {
        Self { outer: Seq::with_weights(), children: FxHashMap::default() }
    }

    fn remove<U>(&mut self, data: &mut BlockData<K, I, U>, key: K, deltas: &mut Vec<ListDelta<BlockKey<K, I>>>) {
        if let Some(children) = self.children.remove(&key) {
            self.outer.remove(&key);
            for child in children {
                let key = (key.clone(), child);
                data.seq.remove(&key);
                data.rows.remove(&key);
                deltas.push(ListDelta::Remove(key));
            }
        }
    }

    fn start(&mut self, key: &K) {
        if let Entry::Vacant(children) = self.children.entry(key.clone()) {
            children.insert(Vec::new());
            self.outer.insert_weighted(self.outer.len(), key.clone(), 0.0);
        }
    }

    fn reconcile<U: PartialEq>(
        &mut self,
        data: &mut BlockData<K, I, U>,
        key: &K,
        rows: Vec<(I, U)>,
        deltas: &mut Vec<ListDelta<BlockKey<K, I>>>,
    ) {
        let children = self.children.get_mut(key).expect("outer slice exists");
        let shared_prefix = |children: &[I]| children.iter().zip(&rows).take_while(|(old, (new, _))| *old == new).count();
        let mut prefix = shared_prefix(children);
        if prefix < children.len() {
            let next: FxHashSet<_> = rows.iter().map(|(child, _)| child).collect();
            children.retain(|child| {
                if next.contains(child) {
                    return true;
                }
                let key = (key.clone(), child.clone());
                data.seq.remove(&key);
                data.rows.remove(&key);
                deltas.push(ListDelta::Remove(key));
                false
            });
            prefix = shared_prefix(children);
        }

        // Stable-order edits use only the hash index. Resolve the flattened rank
        // lazily when a child needs to be inserted or reordered.
        let mut start = None;
        let mut rank = |index| {
            *start.get_or_insert_with(|| self.outer.prefix_weight(self.outer.index_of(key).expect("outer slice exists")) as usize) + index
        };
        let mut previous = children.iter().peekable();
        let mut moved_ahead = FxHashSet::default();
        let mut suffix = Vec::new();
        for (index, (child, value)) in rows.into_iter().enumerate() {
            if index >= prefix {
                suffix.push(child.clone());
            }
            let block = (key.clone(), child);
            match data.rows.entry(block) {
                Entry::Occupied(mut row) => {
                    if previous.next_if(|child| *child == &row.key().1).is_some() {
                        // Children already pulled into the prefix can be skipped.
                        while previous.next_if(|child| moved_ahead.remove(*child)).is_some() {}
                    } else {
                        let to = rank(index);
                        data.seq.move_to(row.key(), to);
                        moved_ahead.insert(row.key().1.clone());
                        deltas.push(ListDelta::Move { key: row.key().clone(), to });
                    }
                    if *row.get() != value {
                        deltas.push(ListDelta::Update(row.key().clone()));
                        row.insert(value);
                    }
                }
                Entry::Vacant(row) => {
                    data.seq.insert(rank(index), row.key().clone());
                    deltas.push(ListDelta::Insert(row.key().clone()));
                    row.insert(value);
                }
            }
        }
        children.truncate(prefix);
        children.extend(suffix);
        self.outer.set_weight(key, children.len() as f64);
    }

    fn move_before<U>(&mut self, data: &mut BlockData<K, I, U>, key: &K, next: Option<&K>, deltas: &mut Vec<ListDelta<BlockKey<K, I>>>) {
        let from = self.outer.index_of(key).expect("outer slice exists");
        let anchor = next.map_or(self.outer.len(), |next| self.outer.index_of(next).expect("outer anchor exists"));
        let to = anchor - usize::from(from < anchor);
        if from == to {
            return;
        }
        let old_start = self.outer.prefix_weight(from) as usize;
        self.outer.move_to(key, to);
        let new_start = self.outer.prefix_weight(to) as usize;
        let children = &self.children[key];
        let mut move_block = |(index, child): (usize, &I)| {
            let block = (key.clone(), child.clone());
            let to = new_start + index;
            data.seq.move_to(&block, to);
            deltas.push(ListDelta::Move { key: block, to });
        };
        let blocks = children.iter().enumerate();
        if old_start < new_start {
            blocks.rev().for_each(&mut move_block);
        } else if old_start > new_start {
            blocks.for_each(move_block);
        }
    }
}

fn settle_moves<K: Clone + Eq + Hash>(seq: &Seq<K>, deltas: &mut Vec<ListDelta<K>>) {
    if deltas.iter().any(|delta| matches!(delta, ListDelta::Move { .. })) {
        // A child can move during local reconciliation and again with its outer
        // slice. Publish one final rank, and let new children carry only Insert.
        let mut seen: FxHashSet<_> = deltas
            .iter()
            .filter_map(|delta| match delta {
                ListDelta::Insert(key) => Some(key.clone()),
                _ => None,
            })
            .collect();
        deltas.retain_mut(|delta| {
            if let ListDelta::Move { key, to } = delta {
                if !seen.insert(key.clone()) {
                    return false;
                }
                *to = seq.index_of(key).expect("moved block exists");
            }
            true
        });
    }
}

impl<K: Clone + Eq + Hash + 'static, T: 'static> ReadList<K, T> {
    /// Projects each outer row to an ordered sequence of keyed blocks. Output keys
    /// pair the outer key with the local block key.
    ///
    /// Only changed outer rows are projected again, unless upstream history was
    /// lost. Equal blocks keep their stored values and row identity. Duplicate
    /// local keys reject that outer row's projection and report a diagnostic.
    #[track_caller]
    pub fn flat_map<I: Clone + Eq + Hash + 'static, U: PartialEq + 'static, Items: IntoIterator<Item = (I, U)>>(
        self,
        build: &mut BuildCx<'_>,
        project: impl Fn(&T) -> Items + 'static,
    ) -> ReadList<(K, I), U> {
        let output = build.allocate_list(NodeKind::ListOp, None);
        output.data_mut(build.world).keyed_upstream =
            Some(KeyedUpstream { id: self.id, lookup: |world, id, (outer, _)| Some(Self::new(id).row_node(world, outer)) });
        let mut cursor = Cursor::default();
        let mut index = FlatIndex::new();
        build.world.init_compute(output.id, move |read| {
            let mut next_cursor = cursor;
            let batch = Batch::new(read.list_changes(self, &mut next_cursor));
            let world = &mut *read.world;
            let upstream = &self.data(world).seq;
            let (keys, mut topology) = if batch.reset {
                let current = upstream.to_vec();
                let missing = index.outer.to_vec().into_iter().filter(|key| !upstream.contains(key));
                let topology = current.iter().cloned().enumerate().collect::<Vec<_>>();
                (missing.chain(current).collect::<Vec<_>>(), topology)
            } else {
                let keys = batch.value_keys().cloned().collect();
                let topology = batch.topology_keys().filter_map(|key| Some((upstream.index_of(key)?, key.clone()))).collect();
                (keys, topology)
            };
            topology.sort_unstable_by_key(|(rank, _)| *rank);
            let anchors = topology.into_iter().rev().map(|(rank, key)| (key, upstream.nth(rank + 1).cloned())).collect::<Vec<_>>();
            let edits = keys
                .into_iter()
                .map(|key| {
                    let edit = match self.value(world, &key) {
                        Some(row) => {
                            let blocks = project(row).into_iter().collect::<Vec<_>>();
                            let mut local = FxHashSet::default();
                            if blocks.iter().any(|(key, _)| !local.insert(key)) { SliceEdit::Reject } else { SliceEdit::Project(blocks) }
                        }
                        None => SliceEdit::Remove,
                    };
                    (key, edit)
                })
                .collect::<Vec<_>>();
            let mut deltas = Vec::new();
            for (key, edit) in edits {
                match edit {
                    SliceEdit::Remove => index.remove(output.data_mut(world), key, &mut deltas),
                    SliceEdit::Reject => {
                        index.start(&key);
                        world.report(Diagnostic::new(&codes::DUPLICATE_ROW_KEY, "Cannot flatten an outer row with duplicate block keys"));
                    }
                    SliceEdit::Project(rows) => {
                        index.start(&key);
                        index.reconcile(output.data_mut(world), &key, rows, &mut deltas);
                    }
                }
            }
            let data = output.data_mut(world);
            for (key, next) in anchors {
                index.move_before(data, &key, next.as_ref(), &mut deltas);
            }
            settle_moves(&data.seq, &mut deltas);
            cursor = next_cursor;
            output.emit(world, deltas)
        });
        output
    }
}
