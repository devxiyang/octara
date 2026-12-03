//! Committed accessibility state for the current window.

use super::{AccessibilityWork, Entry, Run, ScopeInput, Staging, TEXT_RUN_TAG, node_identity};
use accesskit as ak;
use octara_core::model::identity::{EntityMap, TargetGuard, TreeId};
use octara_core::model::input::HostReply;
use octara_core::model::semantics::{A11yAction, TextPosition};
use octara_core::runtime::engine::AccessibilityConsumer;
use octara_core::tree::semantics::SemanticScope;
use octara_core::tree::{DirtyBitmap, NodeId, Tree};
use octara_render::abi::{WORLD_CLIPPED_OUT, WORLD_VISIBLE, WorldSpatial};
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
                }
            }
            AccessibilityConsumer::Inspector => published.inspector_active = active,
        }
        if !published.active() {
            published.clear_tree();
        }
    }

    pub(crate) fn update_world(&self, native_revision: u64, rendered_frame: u64, world: &[WorldSpatial]) -> bool {
        let mut published = self.0.lock().expect("accessibility publication");
        let Some(focus) = published.focus.filter(|_| published.active()) else { return false };
        if published.last_completed_frame >= rendered_frame {
            return false;
        }
        published.last_completed_frame = rendered_frame;
        let root_scale = ak::Affine::scale(f64::from(published.scale));
        let mut nodes = Vec::new();
        for (id, entry) in published.entries.iter_mut() {
            let Some(spatial) = world.get(id.index() as usize) else { continue };
            let Some(transform) = spatial_transform(spatial) else { continue };
            let local_transform = if let Some(parent) = entry.parent {
                let Some(parent) = world.get(parent.index() as usize).and_then(spatial_transform) else { continue };
                parent.inverse() * transform
            } else {
                root_scale * transform
            };
            let bounds = spatial_bounds(spatial, transform, entry.geometry.logical_size());
            if entry.node.bounds() != Some(bounds) || entry.node.transform().copied() != Some(local_transform) {
                entry.node.set_bounds(bounds);
                entry.node.set_transform(local_transform);
                nodes.push((node_identity(id), entry.node.clone()));
            }
            for run in &mut entry.runs {
                let transform = run.node.transform().copied().unwrap_or(ak::Affine::IDENTITY);
                let visible = transform.inverse().transform_rect_bbox(bounds);
                let bounds = if visible.is_empty() { ak::Rect::ZERO } else { run.settled_bounds.intersect(visible) };
                if run.node.bounds() != Some(bounds) {
                    run.node.set_bounds(bounds);
                    nodes.push((run.id, run.node.clone()));
                }
            }
        }
        if nodes.is_empty() {
            return false;
        }
        let update = Arc::new(ak::TreeUpdate { nodes, tree: None, tree_id: ak::TreeId::ROOT, focus: node_identity(focus) });
        published.record_platform_update(native_revision, &update);
        true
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

    /// A skipped frame may supply a delta needed by later deltas, so replace the
    /// whole batch with the final submitted tree when crossing a skipped revision.
    pub(crate) fn coalesce_for_submission(&self, tree: TreeId, version: u64) {
        let mut published = self.0.lock().expect("accessibility publication");
        if published.tree_id != Some(tree)
            || !published.platform_updates.as_ref().is_some_and(|commits| commits.iter().any(|commit| commit.version != version))
        {
            return;
        }
        if let (Some(context), Some(snapshot)) = (published.context(), published.snapshot_full())
            && let Some(updates) = &mut published.platform_updates
        {
            updates.clear();
            updates.push(AccessibilityCommit { version, context, update: Arc::new(snapshot) });
        }
    }

    pub(crate) fn publish_sampled(&self, commit: &AccessibilityCommit, previous: Option<&AccessibilityCommit>) {
        let mut published = self.0.lock().expect("accessibility publication");
        if published.platform_active
            && published.tree_id == Some(commit.context.tree)
            && let Some(updates) = &mut published.platform_updates
        {
            let previous = previous.filter(|_| updates.is_empty());
            updates.clear();
            let patch = previous.filter(|previous| previous.context == commit.context).map(|previous| {
                let nodes = commit
                    .update
                    .nodes
                    .iter()
                    .filter(|(id, node)| {
                        previous
                            .update
                            .nodes
                            .binary_search_by_key(id, |(key, _)| *key)
                            .ok()
                            .and_then(|index| previous.update.nodes.get(index))
                            .is_none_or(|(_, before)| before != node)
                    })
                    .cloned()
                    .collect();
                ak::TreeUpdate { nodes, tree: None, tree_id: commit.update.tree_id, focus: commit.update.focus }
            });
            let update = match patch {
                Some(update) if update.nodes.is_empty() && previous.is_some_and(|previous| previous.update.focus == update.focus) => return,
                Some(update) => Arc::new(update),
                None => commit.update.clone(),
            };
            updates.push(AccessibilityCommit { update, ..commit.clone() });
        }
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
    last_completed_frame: u64,
    pub work: AccessibilityWork,
    pub tree_id: Option<TreeId>,
    pub root: Option<NodeId>,
    pub focus: Option<NodeId>,
    pub scale: f32,
    pub modal: Option<Arc<SemanticScope>>,
    pub entries: EntityMap<Entry>,
    pub projected_bounds: DirtyBitmap,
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

    pub(super) fn record_platform_update(&mut self, version: u64, update: &Arc<ak::TreeUpdate>) {
        if self.platform_active
            && let Some(context) = self.context()
            && let Some(updates) = &mut self.platform_updates
        {
            updates.push(AccessibilityCommit { version, context, update: update.clone() });
        }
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
            if staged.entries.get(id).is_none_or(Option::is_none) {
                self.remove_entry(id);
            }
        }
        for id in staged.entry_dirty.iter() {
            let Some(entry) = staged.entries.get_mut(id).and_then(Option::take) else { continue };
            if self.entries.get(id) == Some(&entry) {
                continue;
            }
            let old = self.remove_entry(id);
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
            if entry.geometry.projected.is_some() {
                self.projected_bounds.insert(id);
            }
            self.entries.insert(id, entry);
        }
        for id in staged.geometry.undo_keys() {
            let Some(&geometry) = staged.geometry.get(id) else { continue };
            let entry = self.entries.get_mut(id).expect("geometry patch has a published node");
            geometry.apply(&mut entry.node);
            entry.geometry = geometry;
            if geometry.projected.is_some() {
                self.projected_bounds.insert(id);
            } else {
                self.projected_bounds.remove(id);
            }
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
        self.projected_bounds.remove(id);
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

fn spatial_transform(spatial: &WorldSpatial) -> Option<ak::Affine> {
    let [x, y] = spatial.world_origin.map(f64::from);
    let [sx, sy] = spatial.world_scale.map(f64::from);
    ([x, y, sx, sy].into_iter().all(f64::is_finite) && sx.abs() > f64::EPSILON && sy.abs() > f64::EPSILON)
        .then(|| ak::Affine::translate((x, y)) * ak::Affine::scale_non_uniform(sx, sy))
}

fn spatial_bounds(spatial: &WorldSpatial, transform: ak::Affine, size: [f32; 2]) -> ak::Rect {
    if spatial.flags & WORLD_VISIBLE == 0 || spatial.flags & WORLD_CLIPPED_OUT != 0 || spatial.world_opacity <= 0.0 {
        return ak::Rect::ZERO;
    }
    let [left, top, right, bottom] = spatial.world_clip.map(f64::from);
    let clip = transform.inverse().transform_rect_bbox(ak::Rect::new(left, top, right, bottom));
    let [width, height] = size.map(f64::from);
    ak::Rect::new(0.0, 0.0, width, height).intersect(clip)
}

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
