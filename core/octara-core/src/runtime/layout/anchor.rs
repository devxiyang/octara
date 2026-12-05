//! Overlay anchor dependencies, measurement, and placement.

use super::compute::Compute;
use super::kernel::{LayoutKernel, Projection};
use super::text::LayoutText;
use super::viewport::rect_size;
use crate::model::geometry::{Placed, Point, Rect, Side, Size, WindowViewport};
use crate::model::identity::EntityMap;
use crate::model::overlay::AnchorTarget;
use crate::tree::{NodeId, RuntimeOp, Tree};
use smallvec::SmallVec;
use std::collections::BTreeSet;

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct Fit {
    pub(super) width: Option<f32>,
    pub(super) height: Option<f32>,
}

#[derive(Clone, Copy)]
pub(super) struct NaturalSize {
    authored: Size,
    cross: Option<(Fit, Size)>,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum AnchorPlacement {
    Suppressed,
    Placed(Placed),
}

type AnchorTargets = SmallVec<[NodeId; 2]>;

#[derive(Default)]
pub(super) struct AnchorIndex {
    pub(super) targets: EntityMap<AnchorTargets>,
    pub(super) watchers: EntityMap<BTreeSet<NodeId>>,
}

impl AnchorIndex {
    pub(super) fn sync(&mut self, tree: &Tree, node: NodeId) {
        let mut targets = AnchorTargets::new();
        if let Some(target) = tree
            .overlay(node)
            .and_then(|slot| slot.target)
            .and_then(|(target, _)| target.node())
            .filter(|&target| tree.node(target).is_some())
        {
            targets.push(target);
            if tree.link(target).is_some()
                && let Some(parent) = tree.physical_parent(target)
            {
                targets.push(parent);
            }
        }
        if self.targets.get(node) == Some(&targets) {
            return;
        }
        for target in self.targets.remove(node).into_iter().flatten() {
            let Some(watchers) = self.watchers.get_mut(target) else { continue };
            watchers.remove(&node);
            if watchers.is_empty() {
                self.watchers.remove(target);
            }
        }
        if tree.overlay(node).is_some_and(|slot| slot.target.is_some()) {
            for &target in &targets {
                self.watchers.entry(target).expect("anchor target key").or_default().insert(node);
            }
            self.targets.insert(node, targets);
        }
    }
}

impl LayoutKernel {
    pub(super) fn queue_anchor_watchers(&self, tree: &Tree, target: NodeId, projection: &mut Projection) {
        if let Some(watchers) = self.anchors.watchers.get(target) {
            for &node in watchers {
                projection.queue_anchor(tree, node);
            }
        }
    }

    fn anchor_bounds(&self, tree: &Tree, text: &mut impl LayoutText, target: AnchorTarget) -> Option<Rect> {
        if target.node().is_some_and(|node| !tree.is_shown(node)) {
            return None;
        }
        match target {
            AnchorTarget::Node(node) => {
                if let Some(link) = tree.link(node) {
                    let parent = tree.physical_parent(node)?;
                    return text.link_bounds(tree, parent, &link.range, self.content_bounds(parent)?);
                }
                self.bounds(node)
            }
            AnchorTarget::EditorCaret(node) => text.caret_anchor(tree, self, node),
            AnchorTarget::TextSelection(node) => text.selection_anchor(tree, self, node),
            AnchorTarget::Point(_) | AnchorTarget::Rect(_) => target.fixed_rect(),
        }
    }

    pub(super) fn place_anchors(
        &mut self,
        tree: &Tree,
        text: &mut impl LayoutText,
        projection: &mut Projection,
        updates: &mut Vec<RuntimeOp>,
    ) {
        let viewport = projection.viewport.clone();
        let safe_bounds = viewport.visible_bounds();
        while let Some((_, node)) = projection.anchors.pop_first() {
            projection.placed.insert(node);
            let slot = tree.overlay(node);
            let Some((target, placement)) = slot.and_then(|slot| slot.target) else {
                self.placement.set(node, None);
                continue;
            };
            self.work.anchors += 1;
            let target_bounds = tree.is_shown(node).then(|| self.anchor_bounds(tree, text, target)).flatten();
            let target_bounds = target_bounds
                .map(|target| {
                    let center = Point::new(target.x + target.w * 0.5, target.y + target.h * 0.5);
                    (target, viewport.overlay_bounds_for(Some(center)))
                })
                .filter(|(_, safe)| !safe.is_empty() || *safe == safe_bounds);
            let Some((target, safe)) = target_bounds else {
                self.placement.set(node, Some(AnchorPlacement::Suppressed));
                if self.frames.contains_key(node) {
                    self.walk_frames(tree, text, node, projection);
                }
                if slot.and_then(|slot| slot.placed).is_some() {
                    updates.push(RuntimeOp::SetPlacement { node, placed: None });
                }
                continue;
            };
            if !tree.is_live(node) || !tree.physical_parent(node).is_some_and(|parent| self.frames.contains_key(parent)) {
                continue;
            }
            let placement = if safe != safe_bounds {
                placement.fit(true).viewport_inset(placement.viewport_inset.min(safe.w.min(safe.h) * 0.25))
            } else {
                placement
            };
            let computes = self.work.computes;
            let mut natural = if let Some(&natural) = self.natural_sizes.get(node) {
                natural
            } else {
                if isolated_anchor(tree, node) {
                    self.fits.remove(node);
                    self.compute_overlay(tree, node, &viewport, text);
                }
                NaturalSize { authored: self.layout_size(node), cross: None }
            };
            let mut fit = Fit::default();
            let mut size = natural.authored;
            let usable = Size::new((safe.w - 2.0 * placement.viewport_inset).max(0.0), (safe.h - 2.0 * placement.viewport_inset).max(0.0));
            if placement.fit {
                // A cross-axis limit can wrap text and change the size we need on the main axis.
                fit = match placement.side {
                    Side::Top | Side::Bottom => Fit { width: (size.width > usable.width).then_some(usable.width), height: None },
                    Side::Left | Side::Right => Fit { width: None, height: (size.height > usable.height).then_some(usable.height) },
                };
                if fit != Fit::default() {
                    size = if let Some((_, constrained)) = natural.cross.filter(|(cross, _)| *cross == fit) {
                        constrained
                    } else {
                        self.apply_fit(tree, node, fit, &viewport, text);
                        let constrained = self.layout_size(node);
                        natural.cross = Some((fit, constrained));
                        constrained
                    };
                }
            }
            self.natural_sizes.insert(node, natural);
            let mut placed = placement.place(target, size, safe);
            if placement.fit {
                let (extent, available, axis) = match placed.side {
                    Side::Top | Side::Bottom => (size.height, usable.height, &mut fit.height),
                    Side::Left | Side::Right => (size.width, usable.width, &mut fit.width),
                };
                let limit = placed.limit.map_or(available, |limit| limit.min(available));
                placed.limit = (extent > limit).then_some(limit);
                *axis = placed.limit;
            }
            self.apply_fit(tree, node, fit, &viewport, text);
            let actual = self.layout_size(node);
            let position = placement.position(placed.side, target, actual, safe);
            let placed = Placed { x: position.x, y: position.y, ..placed };
            let placement_changed = self.placement.set(node, Some(AnchorPlacement::Placed(placed)));
            if self.work.computes != computes
                || placement_changed
                || projection.refresh_anchors.contains(&node)
                || !self.frames.contains_key(node)
            {
                self.walk_frames(tree, text, node, projection);
            }
            if slot.and_then(|slot| slot.placed) != Some(placed) {
                updates.push(RuntimeOp::SetPlacement { node, placed: Some(placed) });
            }
        }
    }

    fn apply_fit(&mut self, tree: &Tree, node: NodeId, fit: Fit, viewport: &WindowViewport, text: &mut impl LayoutText) {
        if self.fits.get(node).copied().unwrap_or_default() != fit {
            if fit == Fit::default() {
                self.fits.remove(node);
            } else {
                self.fits.insert(node, fit);
            }
            self.compute_overlay(tree, node, viewport, text);
        }
    }

    fn compute_overlay(&mut self, tree: &Tree, node: NodeId, viewport: &WindowViewport, text: &mut impl LayoutText) {
        if let Some(cache) = self.caches.get_mut(node) {
            cache.clear();
        }
        let size = tree
            .physical_parent(node)
            .and_then(|parent| self.frames.get(parent))
            .map_or(viewport.unobscured_size(), |frame| rect_size(frame.local_client));
        Compute::new(self, tree, text).root(node, size);
    }

    fn layout_size(&self, node: NodeId) -> Size {
        self.layouts.get(node).map_or_else(Size::default, |result| Size::new(result.size.width, result.size.height))
    }
}

impl Projection {
    pub(super) fn queue_anchor(&mut self, tree: &Tree, node: NodeId) {
        if !self.placed.contains(&node) {
            // Resolve targets within an anchored overlay after their enclosing anchor.
            let depth = std::iter::successors(Some(node), |&node| {
                tree.overlay(node).and_then(|slot| slot.target.and_then(|(target, _)| target.node())).or_else(|| tree.physical_parent(node))
            })
            .count();
            self.anchors.insert((depth, node));
        }
    }
}

pub(super) fn isolated_anchor(tree: &Tree, node: NodeId) -> bool {
    tree.physical_parent(node) == Some(tree.overlay_root()) && tree.overlay(node).is_some_and(|slot| slot.target.is_some())
}
