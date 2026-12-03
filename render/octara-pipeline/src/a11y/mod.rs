//! Project retained semantics and physical text into AccessKit's incremental protocol.

use crate::interaction::InputProjection;
use crate::layout::LayoutKernel;
use crate::projected::DenseProjected;
use crate::text::TextEngine;
use accesskit as ak;
use octara_core::model::geometry::Rect;
use octara_core::model::identity::TreeId;
use octara_core::model::style::Display;
use octara_core::tree::semantics::SemanticScope;
use octara_core::tree::{DirtyBitmap, NodeId, NodeKind, Tree, TreeDelta};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use std::sync::Arc;

mod entry;
mod publication;

use entry::{Entry, Geometry, Run, ak_rect, build_entry, text_selection};
pub(crate) use publication::AccessPublication;
use publication::Published;
pub use publication::{AccessibilityCommit, AccessibilityContext};

/// Cumulative accessibility projection work, including staged feedback rounds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AccessibilityWork {
    /// Active projection rounds, including the initial full build.
    pub projections: u64,
    /// Semantic, scope, and geometry inputs considered across those rounds.
    pub candidates: u64,
    /// Entries projected from retained semantics.
    pub nodes_built: u64,
    /// Geometry patches to existing entries.
    pub geometry_updates: u64,
}

pub fn node_identity(node: NodeId) -> ak::NodeId {
    ak::NodeId(u64::from(node.bits()))
}

// Text runs carry their owner in the low 32 bits and their ordinal above it.
const TEXT_RUN_TAG: u64 = 1 << 63;

#[derive(Clone, Copy, PartialEq, Eq)]
struct ScopeInput {
    // Modal ordering uses display and attachment even for accessibility-hidden nodes.
    shown: bool,
    visible: bool,
    parent: Option<NodeId>,
    owner: Option<NodeId>,
    modal: bool,
    group: Option<octara_core::model::overlay::LayerGroupId>,
}

impl ScopeInput {
    fn read(tree: &Tree, node: NodeId) -> Option<Self> {
        tree.node(node)?;
        Some(Self {
            shown: tree.is_live(node) && tree.layout_style_ref(node).display != Display::None,
            visible: tree.is_locally_accessible(node),
            parent: tree.physical_parent(node),
            owner: tree.logical_parent(node),
            modal: tree.overlay(node).and_then(|overlay| overlay.layer).is_some_and(|layer| layer.inert_outside),
            group: tree.layer_group(node),
        })
    }
}

#[derive(Clone, Copy)]
struct Scope<'a> {
    tree: &'a Tree,
    modal: Option<&'a SemanticScope>,
}

impl Scope<'_> {
    fn exposes(self, node: NodeId) -> bool {
        self.modal.map_or_else(|| self.tree.is_accessible_without_modal(node), |scope| scope.exposes(node))
    }

    fn includes(self, node: NodeId) -> bool {
        node == self.tree.root() || self.modal.map_or_else(|| self.exposes(node), |scope| scope.includes(node))
    }

    fn focus(self) -> NodeId {
        self.tree
            .focus()
            .filter(|&focus| self.exposes(focus))
            .or_else(|| self.modal.and_then(|scope| scope.modal).filter(|&modal| self.exposes(modal)))
            .unwrap_or_else(|| self.tree.root())
    }
}

#[derive(Default)]
struct Staging {
    // A cycle can project several feedback rounds. Revisit their dirty inputs against the
    // committed baseline so changes that are superseded before commit never escape.
    dirty: DirtyBitmap,
    geometry_dirty: DirtyBitmap,
    scope_dirty: DirtyBitmap,
    entry_dirty: DirtyBitmap,
    modal_order_dirty: bool,
    baseline: Option<TreeId>,
    tree_id: Option<TreeId>,
    root: Option<NodeId>,
    focus: Option<NodeId>,
    scale: f32,
    modal: Option<Arc<SemanticScope>>,
    scopes: DenseProjected<Option<ScopeInput>>,
    names: DenseProjected<[Option<Arc<str>>; 2]>,
    entries: DenseProjected<Option<Entry>>,
    geometry: DenseProjected<Geometry>,
    built: usize,
    candidates: usize,
}

impl Staging {
    fn discard_patches(&mut self) {
        self.scopes.rollback();
        self.names.rollback();
        self.entries.rollback();
        self.geometry.rollback();
        self.entry_dirty.clear();
    }

    fn entry<'a>(&'a self, committed: &'a Published, node: NodeId) -> Option<&'a Entry> {
        if self.entry_dirty.contains(&node) { self.entries.get(node).and_then(Option::as_ref) } else { committed.entries.get(node) }
    }
}

pub(crate) struct AccessKitProjector {
    publication: AccessPublication,
    staging: Staging,
}

impl AccessKitProjector {
    pub(crate) fn new(publication: AccessPublication) -> Self {
        Self { publication, staging: Staging::default() }
    }

    pub(crate) fn project(&mut self, tree: &Tree, delta: &TreeDelta, layout: &LayoutKernel, text: &TextEngine, scale: f32, verify: bool) {
        if !self.publication.active() {
            if self.staging.root.is_some() {
                self.reset_staging();
            }
            return;
        }
        let committed = self.publication.0.lock().expect("accessibility publication");
        let staging = &mut self.staging;
        if staging.root.is_some() {
            staging.discard_patches();
        }
        staging.scopes.begin();
        staging.names.begin();
        staging.entries.begin();
        staging.geometry.begin();
        staging.baseline = committed.tree_id;
        staging.tree_id = Some(tree.id());
        staging.root = Some(tree.root());
        staging.scale = scale;
        let reset = committed.tree_id != staging.tree_id;

        staging.scope_dirty.extend(delta.created.iter().copied());
        staging.scope_dirty.union_with(&delta.semantics_dirty);
        staging.scope_dirty.union_with(&delta.topology_dirty);
        staging.scope_dirty.extend(delta.retired.iter().map(|retired| retired.node()));
        if !delta.semantics_dirty.is_disjoint(&delta.layout_dirty)
            || !delta.semantics_dirty.is_disjoint(&delta.overlay_dirty)
            || !delta.topology_dirty.is_empty()
            || !delta.retired.is_empty()
        {
            staging.scope_dirty.extend(
                tree.overlay_nodes().filter(|&node| tree.overlay(node).is_some_and(|slot| slot.mount.is_some() || slot.target.is_some())),
            );
        }
        staging.modal_order_dirty |=
            delta.topology_dirty.iter().any(|node| tree.node(node).is_some_and(|core| core.kind != NodeKind::Text));
        if reset {
            staging.scope_dirty.extend(tree.nodes().map(|(node, _)| node));
        }
        for node in staging.scope_dirty.iter() {
            let input = ScopeInput::read(tree, node);
            if reset || input.as_ref() != committed.scopes.get(node) {
                staging.scopes.insert(node, input);
            }
            let names = indexed_names(tree, node);
            let previous = committed.names.get(node).map(|names| names.each_ref().map(Option::as_ref)).unwrap_or_default();
            if reset || names != previous {
                staging.names.insert(node, names.map(|name| name.cloned()));
            }
        }
        staging.modal = modal_scope(tree, &committed, staging, reset);
        let scope = Scope { tree, modal: staging.modal.as_deref() };
        staging.focus = Some(scope.focus());

        staging.dirty.union_with(&delta.semantics_dirty);
        staging.dirty.union_with(&delta.topology_dirty);
        staging.dirty.extend(delta.created.iter().copied());
        staging.dirty.union_with(&delta.layout_dirty);
        staging.dirty.union_with(&delta.editor_dirty);
        if !reset {
            staging.dirty.union_with(text.changed());
            staging.geometry_dirty.union_with(layout.local_changed());
            staging.geometry_dirty.union_with(layout.scroll_changed());
        }
        let mut dirty = std::mem::take(&mut staging.entry_dirty);
        dirty.union_with(&staging.dirty);
        if committed.scale != scale {
            staging.geometry_dirty.insert(tree.root());
        }

        let exposure = exposure_changes(tree, scope, reset, &committed, staging);
        let mut relation_names = FxHashSet::default();
        for node in staging.names.undo_keys() {
            relation_names.extend(committed.names.get(node).into_iter().flatten().flatten());
            relation_names.extend(staging.names.get(node).into_iter().flatten().flatten());
        }
        for node in exposure.iter() {
            dirty.insert(node);
            dirty.extend(tree.physical_parent(node));
            dirty.extend(committed.entries.get(node).and_then(|entry| entry.parent));
            relation_names.extend(indexed_names(tree, node).into_iter().flatten());
        }
        for name in relation_names {
            dirty.extend(committed.related.get(name).into_iter().flatten().copied());
        }
        let regions = dirty.iter().filter_map(|node| committed.selecting.get(node)).flatten().copied().collect::<SmallVec<[NodeId; 4]>>();
        dirty.extend(regions);

        staging.candidates = staging.scope_dirty.iter().count();
        for node in staging.geometry_dirty.iter() {
            staging.candidates += 1;
            if !dirty.contains(&node)
                && let Some(entry) = committed.entries.get(node)
            {
                let geometry = Geometry::read(layout, node, if node == tree.root() { scale } else { 1.0 });
                if entry.geometry != geometry {
                    staging.geometry.insert(node, geometry);
                }
            }
        }
        staging.built = 0;
        for node in dirty.iter() {
            staging.candidates += 1;
            let entry = scope.includes(node).then(|| build_entry(tree, scope, node, layout, text, scale));
            staging.built += usize::from(entry.is_some());
            if entry.is_some() || committed.entries.contains_key(node) {
                staging.entries.insert(node, entry);
            }
        }
        staging.entry_dirty = dirty;

        // Document selection positions refer to text runs, potentially in different leaves.
        let selections = staging.entries.undo_keys().filter_map(|node| Some((node, staging.entries.get(node)?.as_ref()?.selection?)));
        let selections = selections
            .map(|(node, selection)| {
                let resolve = |id| staging.entry(&committed, id);
                (node, text_selection(selection, resolve))
            })
            .collect::<Vec<_>>();
        for (node, selection) in selections {
            if let Some(entry) = staging.entries.get_mut(node).and_then(Option::as_mut) {
                entry.node.clear_text_selection();
                if let Some(selection) = selection {
                    entry.node.set_text_selection(selection);
                }
            }
        }
        if verify {
            verify_projection(tree, layout, text, scale, &committed, staging);
        }
        drop(committed);
        let mut published = self.publication.0.lock().expect("accessibility publication");
        published.work.projections += 1;
        published.work.candidates += staging.candidates as u64;
        published.work.nodes_built += staging.built as u64;
        published.work.geometry_updates += staging.geometry.len() as u64;
    }

    pub(crate) fn commit(&mut self, version: u64, publish_platform: bool) -> Option<Arc<ak::TreeUpdate>> {
        self.staging.root?;
        let mut published = self.publication.0.lock().expect("accessibility publication");
        let update = if published.active() && self.staging.baseline == published.tree_id {
            published.commit(&mut self.staging, true).map(Arc::new)
        } else {
            None
        };
        if publish_platform && let Some(update) = &update {
            published.record_platform_update(version, update);
        }
        drop(published);
        self.reset_staging();
        update
    }

    pub(crate) fn project_visual_bounds(&mut self, layout: &LayoutKernel, projection: &InputProjection<'_>) {
        if self.staging.root.is_none() {
            return;
        }
        let committed = self.publication.0.lock().expect("accessibility publication");
        let staged = &mut self.staging;
        let mut candidates = committed.projected_bounds.clone();
        candidates.extend(projection.projected_nodes());
        for node in candidates.iter() {
            let Some(entry) = staged.entry(&committed, node) else { continue };
            let mut geometry = staged.geometry.get(node).copied().unwrap_or(entry.geometry);
            let bounds = layout.bounds(node);
            geometry.projected = bounds.filter(|_| projection.affects_bounds(node)).map(|bounds| {
                projection.rect(node, bounds, true).map_or_else(Rect::default, |visual| {
                    Rect::new(
                        visual.x - bounds.x + geometry.visual_offset.x,
                        visual.y - bounds.y + geometry.visual_offset.y,
                        visual.w,
                        visual.h,
                    )
                })
            });
            if entry.runs.is_empty() && !staged.entry_dirty.contains(&node) {
                if entry.geometry != geometry {
                    staged.geometry.insert(node, geometry);
                }
                continue;
            }
            let mut updated = entry.clone();
            updated.geometry = geometry;
            geometry.apply(&mut updated.node);
            for run in &mut updated.runs {
                let mut rect = run.settled_bounds;
                if let Some(bounds) = bounds.filter(|_| geometry.projected.is_some()) {
                    let pivot = run.node.transform().copied().unwrap_or(ak::Affine::IDENTITY) * ak::Point::new(0.0, 0.0);
                    let x = bounds.x + pivot.x as f32 - geometry.visual_offset.x;
                    let y = bounds.y + pivot.y as f32 - geometry.visual_offset.y;
                    let source = Rect::new(x, y, rect.width() as f32, rect.height() as f32);
                    rect = projection.rect(node, source, true).map_or_else(
                        || ak_rect(Rect::default()),
                        |visual| ak_rect(Rect::new(visual.x - x, visual.y - y, visual.w, visual.h)),
                    );
                }
                run.node.set_bounds(rect);
            }
            // A full entry carries its geometry along with the text-run updates.
            let changed = &updated != entry;
            staged.geometry.remove(node);
            if changed {
                staged.entries.insert(node, Some(updated));
                staged.entry_dirty.insert(node);
            }
        }
    }

    pub(crate) fn activate(
        &self,
        tree: &Tree,
        layout: &LayoutKernel,
        text: &TextEngine,
        scale: f32,
        verify: bool,
        projection: &InputProjection<'_>,
    ) {
        let mut initial = Self::new(self.publication.clone());
        initial.project(tree, &TreeDelta::default(), layout, text, scale, verify);
        initial.project_visual_bounds(layout, projection);
        if initial.staging.root.is_some() {
            self.publication.0.lock().expect("accessibility publication").commit(&mut initial.staging, false);
        }
    }

    pub(crate) fn reset_staging(&mut self) {
        let staging = &mut self.staging;
        staging.discard_patches();
        staging.dirty.clear();
        staging.geometry_dirty.clear();
        staging.scope_dirty.clear();
        staging.modal_order_dirty = false;
        staging.root = None;
        staging.modal = None;
    }
}

fn indexed_names(tree: &Tree, node: NodeId) -> [Option<&Arc<str>>; 2] {
    tree.provenance(node)
        .filter(|_| tree.is_live(node))
        .map_or([None, None], |provenance| [provenance.id.as_ref(), provenance.test_id.as_ref()])
}

fn modal_scope(tree: &Tree, committed: &Published, staging: &Staging, reset: bool) -> Option<Arc<SemanticScope>> {
    let modal = tree.front_modal()?;
    if !reset
        && !staging.modal_order_dirty
        && staging.scopes.is_empty()
        && committed.modal.as_ref().is_some_and(|scope| scope.modal == Some(modal))
    {
        return committed.modal.clone();
    }
    if !reset && let Some(previous) = committed.modal.as_ref().filter(|scope| scope.modal == Some(modal)) {
        let exposes = |node| tree.is_accessible_without_modal(node) && tree.is_in_modal_scope(node, modal);
        let changed_physical_tree = staging.scopes.undo_keys().any(|node| {
            if previous.exposes(node) != exposes(node) {
                return true;
            }
            let path = |input: &ScopeInput| (input.parent, input.visible);
            let next = staging.scopes.get(node).and_then(Option::as_ref);
            previous.includes(node) && next.map(path) != committed.scopes.get(node).map(path)
        });
        // A portal may gain or lose an accessible physical path through a branch
        // outside the modal, or change its logical membership through its owner.
        if !changed_physical_tree && (staging.scopes.is_empty() || tree.overlay_nodes().all(|node| previous.exposes(node) == exposes(node)))
        {
            return Some(previous.clone());
        }
    }
    Some(Arc::new(tree.semantic_scope_with_modal(Some(modal))))
}

fn exposure_changes(tree: &Tree, scope: Scope<'_>, reset: bool, committed: &Published, staging: &Staging) -> DirtyBitmap {
    let changed = |node| {
        let entry = committed.entries.get(node);
        entry.is_some() != scope.includes(node) || entry.is_some_and(|entry| entry.exposed != scope.exposes(node))
    };
    match (staging.modal.as_ref(), committed.modal.as_ref()) {
        (Some(next), Some(previous)) if Arc::ptr_eq(next, previous) => DirtyBitmap::default(),
        (Some(next), _) => committed.entries.keys().chain(next.included()).filter(|&node| reset || changed(node)).collect(),
        (None, Some(_)) => {
            committed.entries.keys().chain(tree.semantic_scope_with_modal(None).included()).filter(|&node| reset || changed(node)).collect()
        }
        (None, None) if reset => committed.entries.keys().chain(tree.semantic_scope_with_modal(None).included()).collect(),
        (None, None) => {
            let mut affected = DirtyBitmap::default();
            for node in staging.scopes.undo_keys() {
                if affected.contains(&node) || !changed(node) {
                    continue;
                }
                let mut pending = vec![node];
                while let Some(node) = pending.pop() {
                    if affected.insert(node) {
                        pending.extend_from_slice(tree.children(node));
                    }
                }
            }
            affected
        }
    }
}

fn verify_projection(tree: &Tree, layout: &LayoutKernel, text: &TextEngine, scale: f32, committed: &Published, staged: &Staging) {
    let full = tree.semantic_scope();
    let scope = Scope { tree, modal: Some(&full) };
    let mut reference: FxHashMap<_, _> = full.included().map(|id| (id, build_entry(tree, scope, id, layout, text, scale))).collect();
    let selections = reference
        .iter()
        .filter_map(|(&node, entry)| Some((node, text_selection(entry.selection?, |id| reference.get(&id)))))
        .collect::<Vec<_>>();
    for (node, selection) in selections {
        let entry = reference.get_mut(&node).expect("included selection region");
        entry.node.clear_text_selection();
        if let Some(selection) = selection {
            entry.node.set_text_selection(selection);
        }
    }
    for node in reference.keys().copied().chain(committed.entries.keys()).chain(staged.entries.undo_keys()) {
        let current = staged.entry(committed, node);
        let patched = staged.geometry.get(node).map(|geometry| {
            let mut entry = current.expect("geometry patch has a committed entry").clone();
            geometry.apply(&mut entry.node);
            entry.geometry = *geometry;
            entry
        });
        let current = patched.as_ref().or(current);
        let settled = current.filter(|entry| entry.geometry.projected.is_some()).map(|entry| {
            let mut entry = entry.clone();
            entry.geometry.projected = None;
            entry.geometry.apply(&mut entry.node);
            for run in &mut entry.runs {
                run.node.set_bounds(run.settled_bounds);
            }
            entry
        });
        let current = settled.as_ref().or(current);
        assert_eq!(current, reference.get(&node), "incremental AccessKit projection diverged for {node:?}");
    }
    assert_eq!(staged.focus, Some(scope.focus()), "incremental AccessKit focus diverged");
}

#[cfg(test)]
mod tests;
