//! Row identity, child scopes, and mounting shared by both list kinds.

use crate::view::{El, NodeHandle, Target, control::next_region, el::build_el};
use octara_core::model::{geometry::Size, identity::LogicalGroupKey};
use octara_core::runtime::{BuildCx, MountCx, ScopeId, Signal, graph::list::RowSignal};
use octara_core::tree::{Retirement, RowKey};
use rustc_hash::FxHashSet;

pub(super) struct MountedRow {
    scope: ScopeId,
    pub(super) node: NodeHandle,
    pub(super) identity: RowKey,
}

impl MountedRow {
    pub(super) fn retire(self, cx: &mut MountCx<'_>, retirement: Retirement) {
        if let Some(node) = cx.resolve_node(self.node) {
            cx.retire(node, retirement);
        }
        cx.retire_scope(self.scope);
    }
}

#[inline(never)]
pub(super) fn row_identity(region: u64, label: String, group: Option<LogicalGroupKey>, used: &mut FxHashSet<RowKey>) -> RowKey {
    let mut identity = RowKey::new(region, label);
    identity.logical_group = group;
    if !used.insert(identity.clone()) {
        identity.region = next_region();
        used.insert(identity.clone());
    }
    identity
}

pub(super) type RenderRow<K, T> = dyn FnMut(&mut BuildCx<'_>, &K, RowSignal<T>) -> El;

pub(super) struct RowObservation {
    pub(super) size: Signal<Option<Size>>,
    pub(super) pinned: Signal<bool>,
}

#[inline(never)]
pub(super) fn build_row(
    cx: &mut MountCx<'_>,
    target: &Target,
    identity: RowKey,
    render: &mut dyn FnMut(&mut BuildCx<'_>) -> El,
    virtual_row: bool,
) -> (MountedRow, Option<RowObservation>) {
    let name = identity.to_string();
    let (scope, (node, feedback)) = cx.with_named_scope(&name, |cx| {
        let element = cx.build(render);
        let node = build_el(cx, element, target.component, Some(identity.clone()), None);
        let feedback = virtual_row.then(|| {
            let (size, pinned) = cx.build(|cx| (cx.signal(None::<Size>), cx.signal(false)));
            cx.observe_virtual_row_size(node, size);
            cx.observe_pinned(node, pinned);
            RowObservation { size, pinned }
        });
        (cx.retain_node(node), feedback)
    });
    (MountedRow { scope, node, identity }, feedback)
}
