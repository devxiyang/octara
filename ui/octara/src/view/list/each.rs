//! Retained lists with one mounted row per business key.

use super::keyed::{MountedRow, RenderRow, build_row, row_identity};
use crate::view::{El, View, control::next_region};
use octara_core::runtime::{
    BuildCx,
    graph::list::{IntoReadList, ReadList, RowSignal},
};
use octara_core::tree::Retirement;
use rustc_hash::{FxHashMap, FxHashSet};
use std::{fmt::Display, hash::Hash};

/// Mounts one retained element per business key. Moves keep the existing row and child scope.
/// Row properties can subscribe to `RowSignal` to update independently of the row order.
#[track_caller]
pub fn each<K, T>(list: impl IntoReadList<K, T>, render: impl FnMut(&mut BuildCx<'_>, &K, RowSignal<T>) -> El + 'static) -> View
where
    K: Clone + Eq + Hash + Display + 'static,
    T: 'static,
{
    each_rows(list.into_read_list(), Box::new(render))
}

#[inline(never)]
fn each_rows<K, T>(list: ReadList<K, T>, mut render: Box<RenderRow<K, T>>) -> View
where
    K: Clone + Eq + Hash + Display + 'static,
    T: 'static,
{
    View::region(move |cx, target| {
        let region = next_region();
        let mut entries = FxHashMap::<K, MountedRow>::default();
        cx.with_scope(|cx| {
            cx.structure(
                move |r| r.keys(list),
                move |cx, keys| {
                    let keys_set: FxHashSet<_> = keys.iter().collect();
                    let removed: Vec<_> = entries.keys().filter(|key| !keys_set.contains(key)).cloned().collect();
                    for key in removed {
                        entries.remove(&key).expect("mounted key").retire(cx, Retirement::Destroy);
                    }
                    let mut identities = entries.values().map(|row| row.identity.clone()).collect();
                    for key in keys {
                        if !entries.contains_key(key) {
                            let identity = row_identity(region, key.to_string(), None, &mut identities);
                            let mut build = |cx: &mut BuildCx<'_>| {
                                let item = cx.row_signal(list, key.clone());
                                render(cx, key, item)
                            };
                            let (row, _) = build_row(cx, &target, identity, &mut build, false);
                            entries.insert(key.clone(), row);
                        }
                    }
                    target.set_nodes(cx, keys.iter().map(|key| entries[key].node));
                },
            )
        });
    })
}
