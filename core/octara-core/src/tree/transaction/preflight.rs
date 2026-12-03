//! Read-only structural validation and retirement preflight.

use super::*;

#[derive(Default)]
pub(super) struct StagedTopology {
    parents: FxHashMap<NodeRef, NodeRef>,
    mount_owners: FxHashMap<NodeRef, Option<NodeRef>>,
    pub(super) changed_mounts: FxHashSet<NodeRef>,
    pub(super) placements: Vec<(NodeRef, usize, NodeRef)>,
    pub(super) parked: FxHashSet<NodeRef>,
    pub(super) retirements: FxHashMap<NodeRef, Retirement>,
    pub(super) retire_order: Vec<NodeRef>,
}

pub(super) struct Preflight<'a> {
    pub(super) tree: &'a Tree,
    pub(super) tx: &'a Transaction,
    pub(super) topology: StagedTopology,
    pub(super) retirement_cache: std::cell::RefCell<RetirementCache>,
}

/// Shares retirement queries across a staged physical and portal topology.
#[doc(hidden)]
#[derive(Default)]
pub struct RetirementCache {
    known: FxHashMap<NodeRef, Option<NodeRef>>,
    visiting: FxHashSet<NodeRef>,
    pending: smallvec::SmallVec<[RetirementPath; 8]>,
}

struct RetirementPath {
    node: NodeRef,
    ancestors: Option<std::array::IntoIter<Option<NodeRef>, 2>>,
    uncertain: bool,
}

impl RetirementPath {
    fn new(node: NodeRef) -> Self {
        Self { node, ancestors: None, uncertain: false }
    }
}

impl RetirementCache {
    pub fn clear(&mut self) {
        self.known.clear();
    }

    pub fn changed_ancestry(&mut self, node: NodeRef) {
        if self.known.contains_key(&node) {
            self.clear();
        }
    }

    pub fn find(
        &mut self,
        node: NodeRef,
        retired: impl Fn(NodeRef) -> bool,
        ancestors: impl Fn(NodeRef) -> [Option<NodeRef>; 2],
    ) -> Option<NodeRef> {
        if let Some(&known) = self.known.get(&node) {
            return known;
        }
        self.pending.push(RetirementPath::new(node));
        self.visiting.insert(node);
        while let Some(current) = self.pending.last_mut() {
            let node = current.node;
            if let Some(found) = self.known.get(&node).copied().flatten().or_else(|| retired(node).then_some(node)) {
                for path in self.pending.drain(..) {
                    self.known.insert(path.node, Some(found));
                }
                self.visiting.clear();
                return Some(found);
            }
            if let Some(ancestor) = current.ancestors.get_or_insert_with(|| ancestors(node).into_iter()).next() {
                if let Some(ancestor) = ancestor {
                    if let Some(known) = self.known.get(&ancestor) {
                        if let Some(found) = known {
                            self.known.insert(node, Some(*found));
                        }
                    } else if self.visiting.insert(ancestor) {
                        self.pending.push(RetirementPath::new(ancestor));
                    } else {
                        // This staged topology is still subject to cycle validation.
                        current.uncertain = true;
                    }
                }
            } else {
                let current = self.pending.pop().expect("retirement path");
                self.visiting.remove(&node);
                if current.uncertain {
                    if let Some(parent) = self.pending.last_mut() {
                        parent.uncertain = true;
                    }
                } else {
                    self.known.insert(node, None);
                }
            }
        }
        None
    }
}

impl Preflight<'_> {
    fn kind(&self, node: NodeRef) -> Result<NodeKind, TreeError> {
        self.resolve_kind(node, false)
    }

    fn resolve_kind(&self, node: NodeRef, allow_exiting: bool) -> Result<NodeKind, TreeError> {
        match node {
            NodeRef::Existing { tree, id } => {
                if tree != self.tree.id() {
                    return Err(TreeError::WrongTree);
                }
                let core = self.tree.node(id).ok_or(TreeError::UnknownNode(node))?;
                if !allow_exiting && core.flags.contains(NodeFlags::EXITING) {
                    return Err(TreeError::RetiredNode(node));
                }
                Ok(core.kind)
            }
            NodeRef::Pending(pending) => self
                .tx
                .specs
                .get(pending.index as usize)
                .filter(|_| pending.batch_ns == self.tx.batch_ns)
                .map(|spec| spec.content.kind())
                .ok_or(TreeError::UnknownNode(node)),
        }
    }

    fn application_node(&self, node: NodeRef, allow_exiting: bool) -> Result<(), TreeError> {
        let kind = self.resolve_kind(node, allow_exiting)?;
        if matches!(kind, NodeKind::Root | NodeKind::Link) || matches!(node, NodeRef::Existing { id, .. } if id == self.tree.overlay_root())
        {
            return Err(TreeError::InternalNode(node));
        }
        Ok(())
    }

    fn parent(&self, node: NodeRef) -> Option<NodeRef> {
        if self.topology.parked.contains(&node) {
            return None;
        }
        self.topology.parents.get(&node).copied().or_else(|| match node {
            NodeRef::Existing { id, .. } => self.tree.physical_parent(id).map(|parent| self.tree.node_ref(parent)),
            NodeRef::Pending(_) => None,
        })
    }

    fn parked_owner(&self, node: NodeRef) -> Option<NodeRef> {
        let NodeRef::Existing { id, .. } = node else { return None };
        if self.topology.parked.contains(&node) {
            self.tree.physical_parent(id)
        } else if self.topology.parents.contains_key(&node) {
            None
        } else {
            self.tree.parked_owner(id)
        }
        .map(|owner| self.tree.node_ref(owner))
    }

    fn row_key(&self, node: NodeRef) -> Option<&RowKey> {
        match node {
            NodeRef::Existing { id, .. } => self.tree.provenance(id)?.row_key.as_ref(),
            NodeRef::Pending(pending) => self.tx.specs[pending.index as usize].row_key.as_ref(),
        }
    }

    fn retirement_ancestor(&self, node: NodeRef) -> Option<NodeRef> {
        if self.topology.retirements.is_empty() {
            return None;
        }
        self.retirement_cache.borrow_mut().find(
            node,
            |node| self.topology.retirements.contains_key(&node),
            |node| [self.portal_owner(node), self.parent(node).or_else(|| self.parked_owner(node))],
        )
    }

    fn portal_owner(&self, node: NodeRef) -> Option<NodeRef> {
        self.topology.mount_owners.get(&node).copied().unwrap_or_else(|| match node {
            NodeRef::Existing { id, .. } => self.tree.portal_owner(id).map(|owner| self.tree.node_ref(owner)),
            NodeRef::Pending(_) => None,
        })
    }

    pub(super) fn validate(mut self) -> Result<StagedTopology, TreeError> {
        for op in &self.tx.ops {
            match *op {
                TxOp::Place { parent, child, index } => {
                    self.application_node(child, false)?;
                    if !matches!(self.kind(parent)?, NodeKind::Box | NodeKind::Root) {
                        return Err(TreeError::WrongContent(parent));
                    }
                    if self.topology.parked.contains(&child) || self.topology.parents.insert(child, parent).is_some() {
                        return Err(TreeError::DuplicatePlacement(child));
                    }
                    self.topology.placements.push((parent, index, child));
                }
                TxOp::Retire { node, mode } => {
                    self.application_node(node, mode == Retirement::Destroy)?;
                    use std::collections::hash_map::Entry;
                    match self.topology.retirements.entry(node) {
                        Entry::Vacant(entry) => {
                            entry.insert(mode);
                            self.topology.retire_order.push(node);
                        }
                        Entry::Occupied(mut entry) if mode == Retirement::Destroy => {
                            entry.insert(mode);
                        }
                        Entry::Occupied(_) => {}
                    }
                }
                TxOp::Park(node) => {
                    self.application_node(node, false)?;
                    if !matches!(node, NodeRef::Existing { id, .. } if self.tree.can_park(id)) {
                        return Err(TreeError::InvalidVirtualGeometry(node));
                    }
                    if self.topology.parents.contains_key(&node) || !self.topology.parked.insert(node) {
                        return Err(TreeError::DuplicatePlacement(node));
                    }
                }
                TxOp::Change(node, NodeChange::Overlay(overlay)) => {
                    let owner = overlay.mount.map(|(owner, _)| owner);
                    if owner != self.portal_owner(node) {
                        self.topology.changed_mounts.insert(node);
                    }
                    self.topology.mount_owners.insert(node, owner);
                }
                TxOp::Change(..) => {}
            }
        }

        let mut resolved = FxHashSet::default();
        let mut visited = FxHashSet::default();
        for &(parent, _, child) in &self.topology.placements {
            visited.clear();
            visited.insert(child);
            let mut cursor = Some(parent);
            while let Some(ancestor) = cursor {
                if !visited.insert(ancestor) {
                    return Err(TreeError::Cycle(child));
                }
                if resolved.contains(&ancestor) {
                    break;
                }
                cursor = self.parent(ancestor);
            }
            resolved.extend(visited.iter().copied());
        }

        let mut rows = FxHashSet::default();
        for &(parent, _, child) in &self.topology.placements {
            if let Some(retired) = self.retirement_ancestor(child) {
                return Err(TreeError::RetiredNode(retired));
            }
            let Some(key) = self.row_key(child) else { continue };
            if !rows.insert((parent, key)) {
                return Err(TreeError::DuplicateRow(child));
            }
            if let NodeRef::Existing { id, .. } = parent
                && let Some(old) = self.tree.row_child(id, key)
            {
                let old = self.tree.node_ref(old);
                if old != child && self.parent(old) == Some(parent) && self.retirement_ancestor(old).is_none() {
                    return Err(TreeError::DuplicateRow(child));
                }
            }
        }

        self.validate_changes()?;
        self.validate_overlay_paths()?;
        self.topology.placements.sort_by_key(|&(_, index, _)| index);
        Ok(self.topology)
    }

    fn validate_overlay_paths(&self) -> Result<(), TreeError> {
        let overlays: FxHashMap<_, _> = self
            .tx
            .ops
            .iter()
            .filter_map(|op| match op {
                TxOp::Change(node, NodeChange::Overlay(spec)) => Some((*node, *spec)),
                _ => None,
            })
            .collect();
        if overlays.is_empty()
            && self.tree.overlay_index.is_empty()
            && self.tree.parked_owners.is_empty()
            && self.topology.parked.is_empty()
        {
            return Ok(());
        }
        let anchor = |node| {
            if let Some(spec) = overlays.get(&node) {
                spec.target.and_then(|(target, _)| target.node())
            } else if let NodeRef::Existing { id, .. } = node {
                self.tree.overlay(id)?.target?.0.node().map(|node| self.tree.node_ref(node))
            } else {
                None
            }
        };
        let seeds = || overlays.keys().copied().chain(self.topology.parents.keys().copied());
        validate_parent_paths(seeds(), |node| [anchor(node).or_else(|| self.parent(node))])?;
        validate_parent_paths(seeds(), |node| [self.portal_owner(node), self.parent(node).or_else(|| self.parked_owner(node))])
    }

    fn validate_changes(&self) -> Result<(), TreeError> {
        let mut text = FxHashMap::default();
        for op in &self.tx.ops {
            let TxOp::Change(node, NodeChange::SpliceText { .. }) = op else { continue };
            let previous = match *node {
                NodeRef::Existing { id, .. } => self.tree.text(id).map(|slot| slot.text.as_ref()),
                NodeRef::Pending(pending) => match self.tx.specs.get(pending.index as usize).map(|spec| &spec.content) {
                    Some(NodeContent::Text(text)) => Some(text.as_ref()),
                    _ => None,
                },
            };
            text.insert(*node, Cow::Borrowed(previous.unwrap_or_default()));
        }
        for op in &self.tx.ops {
            let TxOp::Change(node, change) = op else { continue };
            let node = *node;
            let kind = self.kind(node)?;
            if let Some(retired) = self.retirement_ancestor(node) {
                return Err(TreeError::RetiredNode(retired));
            }
            if change.content_kind().is_some_and(|required| kind != required) {
                return Err(TreeError::WrongContent(node));
            }
            let valid_virtual_geometry = match change {
                NodeChange::VirtualExtent(Some(extent)) => {
                    matches!(kind, NodeKind::Box | NodeKind::Root)
                        && [extent.content_size.width, extent.content_size.height].into_iter().all(|size| size >= 0.0 && size.is_finite())
                }
                NodeChange::SlotOrigin(Some(SlotOrigin(origin))) => origin.x.is_finite() && origin.y.is_finite(),
                NodeChange::AdjustVirtualScroll { shift, .. } => shift.x.is_finite() && shift.y.is_finite(),
                _ => true,
            };
            if !valid_virtual_geometry {
                return Err(TreeError::InvalidVirtualGeometry(node));
            }
            if let NodeChange::Overlay(overlay) = change {
                if let Some((owner, _)) = overlay.mount {
                    self.application_node(node, false)?;
                    // Text edits rebuild inline link allocations without authoring placements.
                    if self.kind(owner)? == NodeKind::Link {
                        return Err(TreeError::InternalNode(owner));
                    }
                }
                for target in
                    overlay.target.and_then(|(target, _)| target.node()).into_iter().chain(overlay.mount.map(|(target, _)| target))
                {
                    self.kind(target)?;
                    if let Some(retired) = self.retirement_ancestor(target) {
                        return Err(TreeError::RetiredNode(retired));
                    }
                    if node == target {
                        return Err(TreeError::Cycle(node));
                    }
                }
            }
            let replacement = match change {
                NodeChange::Text(value) => Some(value),
                NodeChange::RichText(rich) => {
                    let ranges = rich.runs.iter().map(|run| &run.0).chain(rich.links.iter().map(|link| &link.range));
                    if ranges.into_iter().any(|range| rich.text.get(range.clone()).is_none())
                        || !InlineAttachment::valid_ranges(&rich.attachments, &rich.text)
                    {
                        return Err(TreeError::InvalidTextEdit(node));
                    }
                    Some(&rich.text)
                }
                NodeChange::SpliceText { range, insert } => {
                    let current = text.get_mut(&node).expect("staged splice");
                    if current.get(range.clone()).is_none() {
                        return Err(TreeError::InvalidTextEdit(node));
                    }
                    current.to_mut().replace_range(range.clone(), insert);
                    None
                }
                _ => None,
            };
            if let Some(replacement) = replacement
                && let Some(current) = text.get_mut(&node)
            {
                *current = Cow::Borrowed(replacement);
            }
        }
        Ok(())
    }
}

fn validate_parent_paths<const N: usize>(
    seeds: impl Iterator<Item = NodeRef>,
    parents: impl Fn(NodeRef) -> [Option<NodeRef>; N],
) -> Result<(), TreeError> {
    let mut resolved = FxHashSet::default();
    let mut path = FxHashSet::default();
    let mut pending = smallvec::SmallVec::<[(NodeRef, bool); 8]>::new();
    for seed in seeds {
        pending.push((seed, false));
        while let Some((node, leaving)) = pending.pop() {
            if leaving {
                path.remove(&node);
                resolved.insert(node);
            } else if !resolved.contains(&node) {
                if !path.insert(node) {
                    return Err(TreeError::Cycle(seed));
                }
                pending.push((node, true));
                pending.extend(parents(node).into_iter().flatten().map(|parent| (parent, false)));
            }
        }
    }
    Ok(())
}
