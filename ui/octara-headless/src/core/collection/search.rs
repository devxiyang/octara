use std::hash::Hash;

use octara::prelude::*;

/// Take a tracked snapshot for a search index without subscribing to every row.
pub(crate) fn indexed_rows<K: Clone + Eq + Hash + 'static, T: Clone + 'static>(read: &mut ReadCx<'_>, rows: ReadList<K, T>) -> Vec<(K, T)> {
    read.list_cursor(rows);
    let keys = read.keys(rows);
    let lookup = read.untracked_row_lookup(rows);
    keys.into_iter()
        .filter_map(|key| {
            let row = lookup(&key)?.clone();
            Some((key, row))
        })
        .collect()
}
