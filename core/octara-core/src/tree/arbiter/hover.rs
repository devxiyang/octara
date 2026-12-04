//! Hover state follows the authored branch, including ancestors of portals.

use super::{InteractionArbiter, InteractionDecision, guarded_node};
use crate::model::{
    identity::{TargetGuard, TreeId, TreeRev},
    style::State,
};
use crate::tree::{DirtyBitmap, NodeFlags, NodeId, Tree};
use smallvec::SmallVec;
use std::sync::Arc;

#[derive(Clone, Copy)]
struct PathEntry {
    node: NodeId,
    hovered: bool,
}

type PathStamp = (TreeId, TreeRev, u64);

#[derive(Default)]
pub(super) struct Hover {
    // Store the root first so a transition can retain the common prefix in place.
    path: SmallVec<[PathEntry; 8]>,
    stamp: Option<PathStamp>,
    checked: usize,
    eligibility: Option<(PathStamp, u64, Option<NodeId>)>,
    pruned: bool,
    membership: DirtyBitmap,
}

impl InteractionArbiter {
    #[cfg(debug_assertions)]
    pub fn inspect_hover(&self, tree: &Tree) -> Option<TargetGuard> {
        self.hover.path.last().filter(|entry| self.pointer_hover_active() && tree.is_live(entry.node)).map(|entry| tree.guard(entry.node))
    }

    /// A move within an unchanged branch can update the native pointer without routing input.
    pub fn holds_hover(&self, tree: &Tree, hit: Option<TargetGuard>) -> bool {
        let modal = tree.front_modal();
        self.active
            && self.contact.is_none()
            && self.scrollbar.is_none()
            && self.window_drag_press.is_none()
            && !self.hover.pruned
            && self.hover.stamp == Some(path_stamp(tree))
            && self.hover.path.last().map(|entry| entry.node) == self.hover_target(tree, hit, modal)
    }

    fn hover_target(&self, tree: &Tree, hit: Option<TargetGuard>, modal: Option<NodeId>) -> Option<NodeId> {
        hit.and_then(|target| guarded_node(tree, target, modal)).filter(|_| self.pointer_hover_active() && !tree.touch_profile())
    }

    /// The innermost interactive hover target with tooltip text.
    pub fn hovered_tooltip<'a>(&self, tree: &'a Tree, hit: Option<TargetGuard>, modal: Option<NodeId>) -> Option<(NodeId, &'a Arc<str>)> {
        if !self.active || self.contact.is_some() || self.scrollbar.is_some() {
            return None;
        }
        hover_path(tree, self.hover_target(tree, hit, modal)).filter(|entry| entry.hovered).find_map(|entry| {
            let text = tree.semantics(entry.node)?.tooltip.as_ref()?;
            (!text.trim().is_empty()).then_some((entry.node, text))
        })
    }

    pub fn update_hover(&mut self, tree: &Tree, hit: Option<TargetGuard>) -> InteractionDecision {
        let mut decision = InteractionDecision::default();
        let hit = self.hover_target(tree, hit, tree.front_modal());
        self.hover.update(tree, hit, &mut decision);
        decision
    }
}

impl Hover {
    pub(super) fn reconcile(&mut self, tree: &Tree, modal: Option<NodeId>, decision: &mut InteractionDecision) {
        let eligibility = (path_stamp(tree), tree.logical_ancestry.interaction_epoch(), modal);
        if self.eligibility != Some(eligibility) {
            self.checked = 0;
            self.eligibility = Some(eligibility);
        }
        for entry in self.path[self.checked..].iter_mut().rev() {
            if entry.hovered && !tree.interactive_in(entry.node, modal) {
                decision.state(entry.node, State::HOVER, false);
                entry.hovered = false;
                self.pruned = true;
            }
        }
        self.checked = self.path.len();
    }

    fn update(&mut self, tree: &Tree, hit: Option<NodeId>, decision: &mut InteractionDecision) {
        let stamp = path_stamp(tree);
        if self.path.is_empty() || hit.is_none() || (!self.pruned && self.stamp == Some(stamp)) {
            let previous = self.path.last().map(|entry| entry.node);
            let common = previous.zip(hit).and_then(|(a, b)| tree.logical_common_ancestor(a, b));
            self.transition(tree, hit, common, decision);
        } else {
            self.refresh(tree, hit, decision);
        }
        self.stamp = Some(stamp);
        self.pruned = false;
    }

    fn transition(&mut self, tree: &Tree, hit: Option<NodeId>, common: Option<NodeId>, decision: &mut InteractionDecision) {
        while self.path.last().is_some_and(|entry| Some(entry.node) != common) {
            let entry = self.path.pop().expect("retained hover branch");
            if entry.hovered {
                decision.state(entry.node, State::HOVER, false);
            }
        }
        // A HOVER_ALONE node participates as the hit itself, so the common
        // ancestor can enter or leave when crossing between it and its child.
        let enter_common = self.path.last_mut().and_then(|entry| {
            let hovered = accepts_hover(tree, hit, entry.node);
            if entry.hovered && !hovered {
                decision.state(entry.node, State::HOVER, false);
            }
            let enter = !entry.hovered && hovered;
            entry.hovered = hovered;
            enter.then_some(entry.node)
        });
        let boundary = self.path.len();
        self.checked = self.checked.min(boundary);
        for entry in hover_path(tree, hit).take_while(|entry| Some(entry.node) != common) {
            if entry.hovered {
                decision.state(entry.node, State::HOVER, true);
            }
            self.path.push(entry);
        }
        self.path[boundary..].reverse();
        if let Some(node) = enter_common {
            self.checked = self.checked.min(boundary - 1);
            decision.state(node, State::HOVER, true);
        }
    }

    fn refresh(&mut self, tree: &Tree, hit: Option<NodeId>, decision: &mut InteractionDecision) {
        let mut next = hover_path(tree, hit).collect::<SmallVec<[PathEntry; 8]>>();

        // After reparenting, old and new paths need not share a suffix.
        // Diff the retained generations before switching to the new branch.
        self.membership.extend(next.iter().filter(|entry| entry.hovered).map(|entry| entry.node));
        for entry in self.path.iter().rev() {
            if entry.hovered && !self.membership.contains(&entry.node) {
                decision.state(entry.node, State::HOVER, false);
            }
        }
        self.membership.clear();

        self.membership.extend(self.path.iter().filter(|entry| entry.hovered).map(|entry| entry.node));
        for entry in &next {
            if entry.hovered && !self.membership.contains(&entry.node) {
                decision.state(entry.node, State::HOVER, true);
            }
        }
        self.membership.clear();
        next.reverse();
        self.path = next;
        self.checked = 0;
    }
}

fn path_stamp(tree: &Tree) -> PathStamp {
    (tree.id(), tree.revision(), tree.logical_ancestry.epoch())
}

fn accepts_hover(tree: &Tree, hit: Option<NodeId>, node: NodeId) -> bool {
    Some(node) == hit || tree.node(node).is_some_and(|core| !core.flags.contains(NodeFlags::HOVER_ALONE))
}

fn hover_path(tree: &Tree, hit: Option<NodeId>) -> impl Iterator<Item = PathEntry> + '_ {
    std::iter::successors(hit, |&node| tree.logical_parent(node))
        .map(move |node| PathEntry { node, hovered: accepts_hover(tree, hit, node) })
}

#[cfg(test)]
mod tests;
