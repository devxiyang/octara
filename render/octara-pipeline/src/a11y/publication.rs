//! Committed accessibility state for the current window.

use super::entry::Run;
use super::{AccessibilityWork, Entry, ScopeInput, Staging, TEXT_RUN_TAG, node_identity};
use accesskit as ak;

use octara_core::model::identity::{EntityMap, TargetGuard, TreeId};
use octara_core::model::input::HostReply;
use octara_core::model::semantics::{A11yAction, TextPosition};
use octara_core::runtime::engine::AccessibilityConsumer;
use octara_core::tree::semantics::SemanticScope;
use octara_core::tree::{NodeId, Tree};
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::{Arc, Mutex};

/// The metadata of a committed native accessibility tree.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AccessibilityContext {
    pub tree: TreeId,
    pub modal: Option<ak::NodeId>,
    pub scale: f32,
}

/// A platform delta with the scope and scale that were current at its commit.
#[derive(Clone)]
pub struct AccessibilityCommit {
    pub version: u64,
    pub context: AccessibilityContext,
    pub update: Arc<ak::TreeUpdate>,
}

#[derive(Clone, Default)]
pub(crate) struct AccessPublication(pub(super) Arc<Mutex<Published>>);

impl AccessPublication {
    pub(crate) fn for_window_host() -> Self {
        Self(Arc::new(Mutex::new(Published { platform_updates: Some(Vec::new()), ..Published::default() })))
    }

    pub(crate) fn active(&self) -> bool {
        self.0.lock().expect("accessibility publication").active()
    }

    pub(crate) fn set_active(&self, consumer: AccessibilityConsumer, active: bool) {
        let mut published = self.0.lock().expect("accessibility publication");
        match consumer {
            AccessibilityConsumer::Platform => {
                published.platform_active = active;
                if !active && let Some(updates) = &mut published.platform_updates {
                    updates.clear();
                    published.platform_nodes.clear();
                    published.platform_focus = None;
                }
            }
            AccessibilityConsumer::Inspector => published.inspector_active = active,
        }
        if !published.active() {
            published.clear_tree();
        }
    }

    pub(crate) fn has_tree(&self) -> bool {
        self.0.lock().expect("accessibility publication").root.is_some()
    }

    pub(crate) fn work(&self) -> AccessibilityWork {
        self.0.lock().expect("accessibility publication").work
    }

    pub(crate) fn take_platform_updates(&self) -> Vec<(u64, Arc<ak::TreeUpdate>)> {
        self.take_platform_commits().into_iter().map(|commit| (commit.version, commit.update)).collect()
    }

    pub(crate) fn take_platform_commits(&self) -> Vec<AccessibilityCommit> {
        self.0.lock().expect("accessibility publication").platform_updates.as_mut().map(std::mem::take).unwrap_or_default()
    }

    pub(crate) fn context(&self) -> Option<AccessibilityContext> {
        self.0.lock().expect("accessibility publication").context()
    }

    pub(crate) fn target(&self, native: ak::NodeId) -> Option<TargetGuard> {
        let published = self.0.lock().expect("accessibility publication");
        let node = NodeId::from_bits(u32::try_from(native.0).ok()?);
        let tree = published.tree_id?;
        published.entries.get(node)?.exposed.then(|| TargetGuard::for_node(tree, node))
    }

    pub(crate) fn supports_action(&self, target: TargetGuard, action: ak::Action) -> bool {
        let published = self.0.lock().expect("accessibility publication");
        published.tree_id == Some(target.tree)
            && target
                .node()
                .and_then(|node| published.entries.get(node))
                .is_some_and(|entry| entry.exposed && !entry.node.is_disabled() && entry.node.supports_action(action))
    }

    pub(crate) fn snapshot_full(&self) -> Option<ak::TreeUpdate> {
        self.0.lock().expect("accessibility publication").snapshot_full()
    }

    pub(crate) fn publish_logical(&self, version: u64, update: Arc<ak::TreeUpdate>) {
        let mut published = self.0.lock().expect("accessibility publication");
        let Some(context) = published.context().filter(|_| published.platform_active && published.platform_updates.is_some()) else {
            return;
        };
        for (id, node) in &update.nodes {
            published.platform_nodes.insert(*id, node.clone());
        }
        published.platform_focus = Some(update.focus);
        published.platform_updates.as_mut().unwrap().push(AccessibilityCommit { version, context, update });
    }

    pub(crate) fn publish_sampled(&self, commit: &AccessibilityCommit) {
        let mut published = self.0.lock().expect("accessibility publication");
        if !published.platform_active || published.tree_id != Some(commit.context.tree) || published.platform_updates.is_none() {
            return;
        }
        let focus = commit.update.focus;
        let previous_focus = published.platform_focus.replace(focus);
        let first = previous_focus.is_none();
        let mut nodes = Vec::new();
        for (id, node) in &commit.update.nodes {
            if published.platform_nodes.get(id) != Some(node) {
                if !first {
                    nodes.push((*id, node.clone()));
                }
                published.platform_nodes.insert(*id, node.clone());
            }
        }
        let update = if first {
            commit.update.clone()
        } else if nodes.is_empty() && previous_focus == Some(focus) {
            return;
        } else {
            Arc::new(ak::TreeUpdate { nodes, tree: None, tree_id: commit.update.tree_id, focus })
        };
        published.platform_updates.as_mut().unwrap().push(AccessibilityCommit { update, ..commit.clone() });
    }

    pub(crate) fn node(&self, native: ak::NodeId) -> Option<NodeId> {
        self.0.lock().expect("accessibility publication").node(native)
    }

    pub(crate) fn host_action(&self, tree: &Tree, request: ak::ActionRequest) -> Option<HostReply> {
        let published = self.0.lock().expect("accessibility publication");
        if request.target_tree != ak::TreeId::ROOT || published.tree_id != Some(tree.id()) {
            return None;
        }
        let id = published.node(request.target_node)?;
        let target = tree.guard(id);
        if !tree.contains_target(target) {
            return None;
        }
        let action = match (request.action, request.data) {
            (ak::Action::Click, _) => A11yAction::Press,
            (ak::Action::Focus, _) => A11yAction::Focus,
            (ak::Action::ShowContextMenu, _) => A11yAction::ShowContextMenu,
            (ak::Action::SetValue | ak::Action::ReplaceSelectedText, Some(ak::ActionData::Value(text))) => {
                A11yAction::SetValue(text.into())
            }
            (ak::Action::SetValue, Some(ak::ActionData::NumericValue(value))) => A11yAction::SetNumericValue(value),
            (ak::Action::Increment, _) => A11yAction::Increment,
            (ak::Action::Decrement, _) => A11yAction::Decrement,
            (ak::Action::SetTextSelection, Some(ak::ActionData::SetTextSelection(selection))) => A11yAction::SetTextSelection {
                anchor: published.text_position(selection.anchor)?,
                focus: published.text_position(selection.focus)?,
            },
            _ => return None,
        };
        Some(HostReply::AccessibilityAction { target, action })
    }
}

#[derive(Default)]
pub(super) struct Published {
    platform_active: bool,
    inspector_active: bool,
    platform_updates: Option<Vec<AccessibilityCommit>>,
    platform_nodes: FxHashMap<ak::NodeId, ak::Node>,
    platform_focus: Option<ak::NodeId>,
    pub work: AccessibilityWork,
    pub tree_id: Option<TreeId>,
    pub root: Option<NodeId>,
    pub focus: Option<NodeId>,
    pub scale: f32,
    pub modal: Option<Arc<SemanticScope>>,
    pub entries: EntityMap<Entry>,
    pub scopes: EntityMap<ScopeInput>,
    pub names: EntityMap<[Option<Arc<str>>; 2]>,
    pub related: FxHashMap<Arc<str>, Dependents>,
    pub selecting: EntityMap<Dependents>,
    #[cfg(test)]
    pub committed: usize,
    #[cfg(test)]
    pub snapshotted: std::cell::Cell<usize>,
}

impl Published {
    pub(super) fn active(&self) -> bool {
        self.platform_active || self.inspector_active
    }

    fn snapshot_full(&self) -> Option<ak::TreeUpdate> {
        let root = node_identity(self.root?);
        let mut nodes = Vec::new();
        for (id, entry) in self.entries.iter() {
            nodes.push((node_identity(id), entry.node.clone()));
            nodes.extend(entry.runs.iter().map(|run| (run.id, run.node.clone())));
        }
        nodes.sort_unstable_by_key(|(id, _)| *id);
        #[cfg(test)]
        self.snapshotted.set(nodes.len());
        Some(ak::TreeUpdate { nodes, tree: Some(ak::TreeInfo::new(root)), tree_id: ak::TreeId::ROOT, focus: node_identity(self.focus?) })
    }

    fn clear_tree(&mut self) {
        let platform_updates = self.platform_updates.as_ref().map(|_| Vec::new());
        *self = Self {
            platform_active: self.platform_active,
            inspector_active: self.inspector_active,
            platform_updates,
            work: self.work,
            ..Self::default()
        };
    }

    fn context(&self) -> Option<AccessibilityContext> {
        Some(AccessibilityContext {
            tree: self.tree_id?,
            modal: self.modal.as_ref().and_then(|scope| scope.modal).map(node_identity),
            scale: self.scale,
        })
    }

    fn node(&self, native: ak::NodeId) -> Option<NodeId> {
        if let Ok(bits) = u32::try_from(native.0) {
            let node = NodeId::from_bits(bits);
            return self.entries.contains_key(node).then_some(node);
        }
        self.run(native).map(|(node, _)| node)
    }

    fn run(&self, native: ak::NodeId) -> Option<(NodeId, &Run)> {
        if native.0 & TEXT_RUN_TAG == 0 {
            return None;
        }
        let node = NodeId::from_bits(native.0 as u32);
        let index = ((native.0 & !TEXT_RUN_TAG) >> u32::BITS) as usize;
        Some((node, self.entries.get(node)?.runs.get(index)?))
    }

    fn text_position(&self, position: ak::TextPosition) -> Option<TextPosition> {
        let (node, run) = self.run(position.node)?;
        Some(TextPosition { node, offset: *run.bytes.get(position.character_index)? })
    }

    pub(super) fn commit(&mut self, staged: &mut Staging, emit: bool) -> Option<ak::TreeUpdate> {
        let root = staged.root.expect("project before publish");
        let focus = staged.focus.expect("project focus before publish");
        let focus_changed = self.focus != Some(focus);
        let modal_changed = self.modal.as_ref().and_then(|scope| scope.modal) != staged.modal.as_ref().and_then(|scope| scope.modal);
        let new_tree = self.tree_id != staged.tree_id;
        let tree = (new_tree || self.root != Some(root)).then(|| ak::TreeInfo::new(node_identity(root)));
        if new_tree {
            self.clear_tree();
        }
        self.root = Some(root);
        self.tree_id = staged.tree_id;
        self.focus = Some(focus);
        self.scale = staged.scale;
        self.modal = staged.modal.take();

        for id in staged.scopes.undo_keys() {
            set(&mut self.scopes, id, staged.scopes.get(id).copied().flatten());
        }
        for id in staged.names.undo_keys() {
            let retained = staged.names.get(id).filter(|names| names.iter().any(Option::is_some));
            set(&mut self.names, id, retained.cloned());
        }

        #[cfg(test)]
        {
            self.committed = staged.geometry.len()
                + staged.entry_dirty.iter().filter(|&id| staged.entries.get(id).and_then(Option::as_ref) != self.entries.get(id)).count();
        }
        let mut nodes = Vec::new();
        // A slot reused in this cycle may still have an older identity in the published indexes.
        for id in staged.entry_dirty.iter() {
            if staged.entries.get(id).is_none_or(Option::is_none)
                && let Some(old) = self.remove_entry(id)
            {
                self.platform_nodes.remove(&node_identity(id));
                for run in old.runs {
                    self.platform_nodes.remove(&run.id);
                }
            }
        }
        for id in staged.entry_dirty.iter() {
            let Some(entry) = staged.entries.get_mut(id).and_then(Option::take) else { continue };
            if self.entries.get(id) == Some(&entry) {
                continue;
            }
            let old = self.remove_entry(id);
            if let Some(old) = &old {
                for run in old.runs.iter().skip(entry.runs.len()) {
                    self.platform_nodes.remove(&run.id);
                }
            }
            let key = node_identity(id);
            if emit && old.as_ref().is_none_or(|old| entry.node != old.node) {
                nodes.push((key, entry.node.clone()));
            }
            for (index, run) in entry.runs.iter().enumerate() {
                if emit && old.as_ref().and_then(|entry| entry.runs.get(index)).is_none_or(|old| old.id != run.id || old.node != run.node) {
                    nodes.push((run.id, run.node.clone()));
                }
            }
            self.index(id, &entry, true);
            self.entries.insert(id, entry);
        }
        for id in staged.geometry.undo_keys() {
            let Some(&geometry) = staged.geometry.get(id) else { continue };
            let entry = self.entries.get_mut(id).expect("geometry patch has a published node");
            geometry.apply(&mut entry.node);
            entry.geometry = geometry;
            if emit {
                nodes.push((node_identity(id), entry.node.clone()));
            }
        }
        nodes.sort_unstable_by_key(|(id, _)| *id);
        (emit && (!nodes.is_empty() || tree.is_some() || focus_changed || modal_changed)).then(|| ak::TreeUpdate {
            nodes,
            tree,
            tree_id: ak::TreeId::ROOT,
            focus: node_identity(focus),
        })
    }

    fn remove_entry(&mut self, id: NodeId) -> Option<Entry> {
        let old = self.entries.remove(id)?;
        self.index(id, &old, false);
        Some(old)
    }

    fn index(&mut self, id: NodeId, entry: &Entry, insert: bool) {
        let relations = &entry.relations;
        for name in
            [&relations.labelled_by, &relations.described_by, &relations.controls, &relations.active_descendant].into_iter().flatten()
        {
            if insert {
                self.related.entry(name.clone()).or_default().insert(id);
            } else if self.related.get_mut(name).is_some_and(|others| remove_dependent(others, id)) {
                self.related.remove(name);
            }
        }
        for (endpoint, _) in entry.selection.iter().flatten() {
            if insert {
                if let Some(entry) = self.selecting.entry(*endpoint) {
                    entry.or_default().insert(id);
                }
            } else if self.selecting.get_mut(*endpoint).is_some_and(|others| remove_dependent(others, id)) {
                self.selecting.remove(*endpoint);
            }
        }
    }
}

type Dependents = FxHashSet<NodeId>;

fn remove_dependent(others: &mut Dependents, id: NodeId) -> bool {
    others.remove(&id);
    others.is_empty()
}

fn set<T>(entries: &mut EntityMap<T>, id: NodeId, value: Option<T>) {
    if let Some(value) = value {
        entries.insert(id, value);
    } else {
        entries.remove(id);
    }
}
