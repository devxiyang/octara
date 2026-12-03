//! Structural edits to the 32-way sequence.

use super::{B32PrefixTree, Entries, LANES, NONE, Node};

impl B32PrefixTree {
    /// Inserts an extent before rank, or appends when rank exceeds the length.
    pub fn insert(&mut self, rank: usize, extent: f64) {
        assert!(extent.is_finite() && extent >= 0.0, "prefix extent must be finite and nonnegative");
        if self.is_empty() {
            self.root = self.allocate(Node::with_entries(Entries::Rows([0.0; LANES])));
        }
        let rank = rank.min(self.len());
        if let Some(sibling) = self.insert_at(self.root, rank, extent) {
            let mut children = [NONE; LANES];
            children[..2].copy_from_slice(&[self.root, sibling]);
            let mut root = Node::with_entries(Entries::Branch { children, ranks: [0; LANES] });
            root.len = 2;
            self.root = self.allocate(root);
            self.refresh::<true>(self.root, 0);
        }
    }

    fn insert_at(&mut self, id: u32, rank: usize, extent: f64) -> Option<u32> {
        let node = &self.nodes[id as usize];
        let (lane, child) = match node.entries {
            Entries::Rows(_) => (rank, None),
            Entries::Branch { .. } => {
                let (lane, inside, child) = node.child_at(rank);
                let sibling = self.insert_at(child, inside, extent);
                if sibling.is_none() {
                    self.refresh::<true>(id, lane);
                    return None;
                }
                (lane + 1, sibling)
            }
        };
        let node = &mut self.nodes[id as usize];
        let mut target = id;
        let mut inside = lane;
        let sibling = if node.len == LANES {
            let half = LANES / 2;
            let entries = match &node.entries {
                Entries::Rows(rows) => Entries::Rows(suffix(rows, half)),
                Entries::Branch { children, .. } => Entries::Branch { children: suffix(children, half), ranks: [0; LANES] },
            };
            node.len = half;
            let mut sibling = Node::with_entries(entries);
            sibling.len = half;
            let sibling_id = self.allocate(sibling);
            if inside >= half {
                target = sibling_id;
                inside -= half;
            }
            Some(sibling_id)
        } else {
            None
        };

        let node = &mut self.nodes[target as usize];
        match &mut node.entries {
            Entries::Rows(rows) => insert_lane(rows, inside, node.len, extent),
            Entries::Branch { children, .. } => insert_lane(children, inside, node.len, child.expect("split child exists")),
        }
        node.len += 1;
        if let Some(sibling) = sibling {
            // A split branch's left descendant may already have shrunk.
            self.refresh::<true>(id, lane.saturating_sub(1).min(LANES / 2));
            self.refresh::<true>(sibling, 0);
        } else {
            self.refresh::<true>(id, lane.saturating_sub(usize::from(child.is_some())));
        }
        sibling
    }

    pub fn remove(&mut self, rank: usize) -> Option<f64> {
        if rank >= self.len() {
            return None;
        }
        let removed = self.remove_at(self.root, rank);
        let root = &self.nodes[self.root as usize];
        if root.len == 0 {
            self.free.push(self.root);
            self.root = NONE;
        } else if let Entries::Branch { children, .. } = &root.entries
            && root.len == 1
        {
            self.free.push(self.root);
            self.root = children[0];
        }
        Some(removed)
    }

    fn remove_at(&mut self, id: u32, rank: usize) -> f64 {
        let node = &mut self.nodes[id as usize];
        let (removed, start) = match &mut node.entries {
            Entries::Rows(rows) => {
                let height = rows[rank];
                rows.copy_within(rank + 1..node.len, rank);
                node.len -= 1;
                (height, rank)
            }
            Entries::Branch { .. } => {
                let (lane, inside, child) = node.child_at(rank);
                let removed = self.remove_at(child, inside);
                let start = if self.nodes[child as usize].len < LANES / 2 {
                    let pair = lane.saturating_sub(1);
                    self.rebalance(id, pair);
                    pair
                } else {
                    lane
                };
                (removed, start)
            }
        };
        self.refresh::<true>(id, start);
        removed
    }

    fn unlink(&mut self, parent: u32, lane: usize) {
        let node = &mut self.nodes[parent as usize];
        let Entries::Branch { children, .. } = &mut node.entries else { unreachable!() };
        self.free.push(children[lane]);
        children.copy_within(lane + 1..node.len, lane);
        node.len -= 1;
    }

    fn rebalance(&mut self, parent: u32, lane: usize) {
        let Entries::Branch { children, .. } = &self.nodes[parent as usize].entries else { unreachable!() };
        let (left, right) = (children[lane], children[lane + 1]);
        let [a, b] = self.nodes.get_disjoint_mut([left as usize, right as usize]).expect("adjacent children are distinct");
        let (left_len, right_len) = (a.len, b.len);
        let total = left_len + right_len;
        let next_left = if total <= LANES { total } else { total / 2 };
        match (&mut a.entries, &mut b.entries) {
            (Entries::Rows(to), Entries::Rows(from)) => redistribute(to, from, left_len, right_len, next_left),
            (Entries::Branch { children: to, .. }, Entries::Branch { children: from, .. }) => {
                redistribute(to, from, left_len, right_len, next_left);
            }
            _ => unreachable!(),
        }
        a.len = next_left;
        b.len = total - next_left;
        self.refresh::<true>(left, left_len.min(next_left));
        if total <= LANES {
            self.unlink(parent, lane + 1);
        } else {
            self.refresh::<true>(right, 0);
        }
    }
}

fn insert_lane<T: Copy>(values: &mut [T; LANES], lane: usize, len: usize, value: T) {
    values.copy_within(lane..len, lane + 1);
    values[lane] = value;
}

fn suffix<T: Copy + Default>(values: &[T; LANES], start: usize) -> [T; LANES] {
    let mut result = [T::default(); LANES];
    result[..LANES - start].copy_from_slice(&values[start..]);
    result
}

// Move the boundary between two adjacent nodes while preserving order.
fn redistribute<T: Copy>(left: &mut [T; LANES], right: &mut [T; LANES], old_left: usize, old_right: usize, next_left: usize) {
    if next_left < old_left {
        let moved = old_left - next_left;
        right.copy_within(..old_right, moved);
        right[..moved].copy_from_slice(&left[next_left..old_left]);
    } else {
        let moved = next_left - old_left;
        left[old_left..next_left].copy_from_slice(&right[..moved]);
        right.copy_within(moved..old_right, 0);
    }
}
