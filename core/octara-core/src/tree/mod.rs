//! Retained topology, logical text and interaction state.
//!
//! Authored changes pass through [Tree::apply]. Transient changes pass through
//! [Tree::apply_runtime]. Projection engines only receive shared tree references.

mod ancestry;
pub mod arbiter;
mod arena;

pub use arena::{NodeGeometry, NodeGeometryContext};
mod changes;
mod cursor;
pub mod delta;
#[cfg(debug_assertions)]
mod devtools;
pub mod editor;
mod exit;
pub mod external;
pub mod focus;
mod integrity;
mod node_access;
pub mod overlay;
#[doc(hidden)]
pub mod reconcile;
mod retained;
pub mod runtime_op;
pub mod search;
pub mod selection;
pub mod semantics;
pub mod style;
pub mod tables;
pub mod transaction;

pub use crate::model::identity::{DirtyBitmap, ExitTicket, GuardTarget, NodeId, RowKey, TargetGuard, TreeId, TreeRev};
pub use cursor::resolve_cursor;
pub use delta::{DirtyMask, GeometryDemand, RetiredNode, TreeDelta};
pub use runtime_op::{RuntimeOp, ScrollUpdate};
pub use tables::TableMask;
pub use transaction::{NodeChange, NodeContent, NodeRef, NodeSpec, Retirement, Transaction, TreeReceipt, TxBuilder};

#[cfg(debug_assertions)]
use crate::model::devtools::LayoutProbe;
use crate::model::geometry::{SlotOrigin, Vec2, VirtualExtent};
use crate::model::identity::EntityMap;
use crate::model::scroll::ScrollActivity;
use crate::model::style::{Inherited, LayoutStyle, State, UserSelect};
use crate::model::theme::{Breakpoint, ResponsiveBreakpoint, Theme};
use arena::NodeArena;
use bitflags::bitflags;
use focus::FocusRestore;
use overlay::OverlayMount;
use rustc_hash::FxHashMap;
use selection::DocSelection;
use smallvec::SmallVec;
use std::collections::BTreeMap;
use std::sync::Arc;
use style::{CompiledCache, StyleIds, StyleInterner, StyleResolver, sensitivity};
use tables::*;
use transaction::RichText;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    Root,
    Box,
    Text,
    TextInput,
    Image,
    Media,
    Icon,
    Canvas,
    Native,
    Link,
}

bitflags! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct NodeFlags: u32 {
        const ATTACHED           = 1 << 0;
        const EXITING            = 1 << 1;
        const DECORATIVE             = 1 << 2;
        const FOCUSABLE          = 1 << 3;
        const FOCUS_PREFERRED    = 1 << 4;
        const PRESERVE_FOCUS     = 1 << 5;
        const AUTOFOCUS          = 1 << 6;
        const HOVER_ALONE        = 1 << 7;
        const SELECT_REGION      = 1 << 8;
        const SELECT_NONE        = 1 << 9;
        const HAS_OVERLAY_MOUNT  = 1 << 10;
        const HAS_ANCHOR         = 1 << 11;
        const HAS_NATIVE         = 1 << 12;
        const HAS_CUSTOM_PAINT   = 1 << 13;
        const INERT              = 1 << 14;
        /// The authoring element has checkbox semantics and no child slots.
        const NATIVE_CHECKBOX    = 1 << 15;
        const INTERACTION_STATE  = 1 << 16;
        const WINDOW_DRAG_REGION = 1 << 17;
        /// Excludes only this node from direct pointer hit testing.
        const POINTER_EVENTS_NONE = 1 << 18;
        const PARKED = 1 << 19;
        const DISMISS_KEYBOARD_IMMEDIATELY = 1 << 20;
        const DISMISS_KEYBOARD_INTERACTIVELY = 1 << 21;
        /// Redacts this subtree in semantic observations.
        const SENSITIVE = 1 << 22;
        /// Render a horizontal terminal rule in this node's cell row.
        const CELL_RULE = 1 << 23;
        const CHECKBOX_STYLE = 1 << 24;
        const SWITCH_STYLE = 1 << 25;
    }
}

impl NodeFlags {
    const AUTHORED: Self = Self::DECORATIVE
        .union(Self::FOCUSABLE)
        .union(Self::FOCUS_PREFERRED)
        .union(Self::PRESERVE_FOCUS)
        .union(Self::AUTOFOCUS)
        .union(Self::HOVER_ALONE)
        .union(Self::SELECT_REGION)
        .union(Self::SELECT_NONE)
        .union(Self::INERT)
        .union(Self::NATIVE_CHECKBOX)
        .union(Self::INTERACTION_STATE)
        .union(Self::WINDOW_DRAG_REGION)
        .union(Self::DISMISS_KEYBOARD_IMMEDIATELY)
        .union(Self::DISMISS_KEYBOARD_INTERACTIVELY)
        .union(Self::SENSITIVE)
        .union(Self::CELL_RULE)
        .union(Self::CHECKBOX_STYLE)
        .union(Self::SWITCH_STYLE);
}

#[repr(C, align(64))]
#[derive(Clone, Copy, Debug)]
pub struct NodeCore {
    style_bloom: u64,
    pub parent: Option<NodeId>,
    pub kind: NodeKind,
    // The transaction's flag value before applying authored style.
    authored_pointer_events_none: bool,
    pub state: State,
    pub flags: NodeFlags,
    pub present: TableMask,
    pub style_rev: u32,
    pub layout_rev: u32,
    pub paint_rev: u32,
    pub semantics_rev: u32,
}

const _: () = assert!((size_of::<NodeCore>() == 32 || size_of::<NodeCore>() == 64) && align_of::<NodeCore>() == size_of::<NodeCore>());

impl NodeCore {
    fn new(kind: NodeKind) -> Self {
        Self {
            style_bloom: sensitivity::DEFAULT,
            parent: None,
            kind,
            authored_pointer_events_none: false,
            state: State::empty(),
            flags: NodeFlags::empty(),
            present: TableMask::empty(),
            style_rev: 0,
            layout_rev: 0,
            paint_rev: 0,
            semantics_rev: 0,
        }
    }
}

type SelectionProjection = Vec<(NodeId, std::ops::Range<usize>)>;

pub struct Tree {
    id: TreeId,
    rev: TreeRev,
    root: NodeId,
    overlay_root: NodeId,
    nodes: NodeArena,
    logical_ancestry: ancestry::LogicalAncestry,
    tables: Tables,
    id_index: FxHashMap<Arc<str>, SmallVec<[NodeId; 1]>>,
    test_id_index: FxHashMap<Arc<str>, SmallVec<[NodeId; 1]>>,
    row_children: FxHashMap<(NodeId, RowKey), NodeId>,
    parked_owners: EntityMap<NodeId>,
    parked_children: EntityMap<Vec<NodeId>>,
    overlay_index: DirtyBitmap,
    // Retained owner edges also keep visual exits reachable until they settle.
    logical_portals: EntityMap<SmallVec<[NodeId; 2]>>,
    native_index: DirtyBitmap,
    doc_selections: EntityMap<DocSelection>,
    search_marks: EntityMap<Vec<search::SearchMark>>,
    exit_roots: EntityMap<usize>,
    pending_exits: EntityMap<NodeId>,
    focus: Option<NodeId>,
    focus_restore: FocusRestore,
    scroll_seq: u64,
    theme: Theme,
    root_theme_revision: u64,
    latest_theme_revision: u64,
    breakpoint: Breakpoint,
    responsive_breakpoint: Option<ResponsiveBreakpoint>,
    viewport_scale: f32,
    touch: bool,
    input_touch: bool,
    appears_active: bool,
    input_mode_previews: EntityMap<bool>,
    initial_inherited: Inherited,
    initial_style: StyleIds,
    resolved_styles: EntityMap<StyleIds>,
    compiled_styles: CompiledCache,
    style_group_revision: u64,
    reduced_motion: bool,
    reduced_transparency: bool,
    system_preferences: crate::model::window::SystemPreferences,
    style_interner: StyleInterner,
    #[cfg(debug_assertions)]
    layout_probes: EntityMap<LayoutProbe>,
    #[cfg(test)]
    style_visits: usize,
    #[cfg(test)]
    style_prunes: usize,
}

impl Tree {
    pub(crate) fn style_touch(&self, node: NodeId) -> bool {
        if self.input_mode_previews.is_empty() {
            return self.touch_input();
        }
        std::iter::successors(Some(node), |&node| self.logical_parent(node))
            .find_map(|node| self.input_mode_previews.get(node).copied())
            .unwrap_or_else(|| self.touch_input())
    }

    pub(crate) fn touch_input(&self) -> bool {
        self.touch || self.input_touch
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct StyleInvalidation {
    conditions: u64,
    local_state: u64,
    theme: u64,
    inherited_theme: bool,
    inherited_dirty: bool,
    force: bool,
}

impl Tree {
    pub fn new(id: TreeId, theme: Theme) -> Self {
        let mut nodes = NodeArena::default();
        let root = nodes.insert(NodeCore { flags: NodeFlags::ATTACHED, ..NodeCore::new(NodeKind::Root) });
        let overlay_root = nodes.insert(NodeCore { parent: Some(root), flags: NodeFlags::ATTACHED, ..NodeCore::new(NodeKind::Box) });
        nodes.insert_child(root, 0, overlay_root);
        let tables = Tables::default();
        let (initial_inherited, initial_visual, initial_text) = StyleResolver::initial(&theme);
        let mut style_interner = StyleInterner::default();
        let initial_style = style_interner.intern(LayoutStyle::default(), initial_visual, initial_text);
        let mut resolved_styles = EntityMap::new();
        for node in [root, overlay_root] {
            style_interner.retain(initial_style);
            resolved_styles.insert(node, initial_style);
        }
        Self {
            id,
            rev: TreeRev::default(),
            root,
            overlay_root,
            nodes,
            logical_ancestry: Default::default(),
            tables,
            id_index: FxHashMap::default(),
            test_id_index: FxHashMap::default(),
            row_children: FxHashMap::default(),
            parked_owners: EntityMap::new(),
            parked_children: EntityMap::new(),
            overlay_index: DirtyBitmap::default(),
            logical_portals: EntityMap::new(),
            native_index: DirtyBitmap::default(),
            doc_selections: EntityMap::new(),
            search_marks: EntityMap::new(),
            exit_roots: EntityMap::new(),
            pending_exits: EntityMap::new(),
            focus: None,
            focus_restore: FocusRestore::default(),
            scroll_seq: 0,
            theme,
            root_theme_revision: 0,
            latest_theme_revision: 0,
            breakpoint: Breakpoint::default(),
            responsive_breakpoint: None,
            viewport_scale: 1.0,
            touch: false,
            input_touch: false,
            appears_active: true,
            input_mode_previews: EntityMap::default(),
            initial_inherited,
            initial_style,
            resolved_styles,
            compiled_styles: CompiledCache::default(),
            style_group_revision: 0,
            reduced_motion: false,
            reduced_transparency: false,
            system_preferences: Default::default(),
            style_interner,
            #[cfg(debug_assertions)]
            layout_probes: EntityMap::new(),
            #[cfg(test)]
            style_visits: 0,
            #[cfg(test)]
            style_prunes: 0,
        }
    }

    pub fn id(&self) -> TreeId {
        self.id
    }
    pub fn revision(&self) -> TreeRev {
        self.rev
    }
    pub fn root(&self) -> NodeId {
        self.root
    }
    pub fn overlay_root(&self) -> NodeId {
        self.overlay_root
    }
    pub fn focus(&self) -> Option<NodeId> {
        self.focus
    }
    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    /// The effective theme for a node, including its own patch and ancestor scopes.
    pub fn theme_at(&self, node: NodeId) -> &Theme {
        self.theme_scope_at(Some(node)).map_or(&self.theme, |scope| &scope.theme)
    }

    /// Changes when a node starts using a different effective theme.
    pub fn theme_revision_at(&self, node: NodeId) -> u64 {
        self.theme_scope_at(Some(node)).map_or(self.root_theme_revision, |scope| scope.revision)
    }

    fn theme_scope_at(&self, mut node: Option<NodeId>) -> Option<&ThemeScope> {
        if !self.tables.theme_scopes.is_empty() {
            while let Some(current) = node {
                if let Some(scope) = self.theme_scope(current) {
                    return Some(scope);
                }
                node = self.logical_parent(current);
            }
        }
        None
    }

    fn theme_scope(&self, node: NodeId) -> Option<&ThemeScope> {
        self.has_table(node, TableMask::THEME_SCOPES).then_some(())?;
        self.tables.theme_scopes.get(node)
    }

    fn authored_theme(&self, node: NodeId) -> Option<&crate::model::theme::Theme> {
        self.has_table(node, TableMask::AUTHORED_THEMES).then_some(())?;
        self.tables.authored_themes.get(node)
    }

    /// Whether this node establishes a theme scope for its descendants.
    #[doc(hidden)]
    pub fn has_authored_theme(&self, node: NodeId) -> bool {
        self.has_table(node, TableMask::AUTHORED_THEMES)
    }

    fn next_theme_revision(&mut self) -> u64 {
        self.latest_theme_revision = self.latest_theme_revision.checked_add(1).expect("theme revisions exhausted");
        self.latest_theme_revision
    }

    pub fn node(&self, node: NodeId) -> Option<&NodeCore> {
        self.nodes.get(node)
    }

    #[inline]
    fn has_table(&self, node: NodeId, table: TableMask) -> bool {
        self.nodes.get(node).is_some_and(|core| core.present.contains(table))
    }

    pub fn nodes(&self) -> impl Iterator<Item = (NodeId, &NodeCore)> {
        self.nodes.iter()
    }

    pub(crate) fn entity_at(&self, index: u32) -> Option<NodeId> {
        self.nodes.key_at(index)
    }

    /// The parent used for layout, stacking, and clipping.
    pub fn physical_parent(&self, node: NodeId) -> Option<NodeId> {
        self.node(node)?.parent
    }

    /// The authored parent used for cascading properties and interaction.
    pub fn logical_parent(&self, node: NodeId) -> Option<NodeId> {
        let core = self.node(node)?;
        if core.flags.contains(NodeFlags::HAS_OVERLAY_MOUNT) {
            return self.tables.overlays[node].mount.map(|mount| mount.owner);
        }
        core.parent.or_else(|| self.parked_owner(node))
    }

    fn portal_owner(&self, node: NodeId) -> Option<NodeId> {
        self.node(node)?.flags.contains(NodeFlags::HAS_OVERLAY_MOUNT).then_some(())?;
        self.overlay(node)?.mount.map(|mount| mount.owner)
    }

    pub(crate) fn logical_portals(&self, owner: NodeId) -> &[NodeId] {
        self.logical_portals.get(owner).map_or(&[], SmallVec::as_slice)
    }

    /// Authored children, including portals mounted elsewhere for layout.
    pub fn logical_children(&self, node: NodeId) -> impl DoubleEndedIterator<Item = NodeId> + '_ {
        self.children(node)
            .iter()
            .copied()
            .filter(|&child| !self.nodes[child].flags.contains(NodeFlags::HAS_OVERLAY_MOUNT))
            .chain(self.logical_portals(node).iter().copied())
    }

    fn index_portal(&mut self, node: NodeId) {
        let Some(owner) = self.overlay(node).and_then(|slot| slot.mount).map(|mount| mount.owner) else { return };
        self.nodes[node].flags.insert(NodeFlags::HAS_OVERLAY_MOUNT);
        self.logical_portals.entry(owner).expect("portal owner key").or_default().push(node);
        self.add_style_bloom(owner, self.nodes[node].style_bloom);
    }

    fn unindex_portal(&mut self, node: NodeId) {
        let Some(owner) = self.portal_owner(node) else { return };
        self.nodes[node].flags.remove(NodeFlags::HAS_OVERLAY_MOUNT);
        let portals = &mut self.logical_portals[owner];
        portals.retain(|other| *other != node);
        if portals.is_empty() {
            self.logical_portals.remove(owner);
        }
        self.refresh_style_bloom(owner);
    }

    pub(crate) fn menu_command_opener(&self) -> Option<NodeId> {
        self.focus_restore.command_opener(self)
    }

    /// Resizes solid leaf shapes directly. Content keeps its settled scale and is clipped.
    pub fn scales_layout_animation(&self, node: NodeId) -> bool {
        self.node(node).is_some_and(|core| core.kind == NodeKind::Box) && self.children(node).is_empty()
    }

    pub fn children(&self, node: NodeId) -> &[NodeId] {
        if let Some(text) = self.text(node) {
            return &text.links;
        }
        self.nodes.children(node)
    }

    /// Sibling stacking priority. Use authored order for ties.
    pub fn stacking_key(&self, node: NodeId) -> (bool, i32) {
        (node == self.overlay_root, self.visual(node).z_index)
    }

    pub fn subtree(&self, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.physical_preorder(node)
    }

    pub fn is_live(&self, node: NodeId) -> bool {
        self.node(node).is_some_and(|core| core.flags.contains(NodeFlags::ATTACHED) && !core.flags.contains(NodeFlags::EXITING))
    }

    /// Whether the allocation belongs to a detached, retained virtual subtree.
    pub fn is_parked(&self, node: NodeId) -> bool {
        self.node(node).is_some_and(|core| core.flags.contains(NodeFlags::PARKED))
    }

    /// Counts slot roots from the sparse slot and parked-owner indexes.
    pub fn virtual_slot_residency(&self) -> crate::model::telemetry::VirtualSlotResidency {
        let mut counts = crate::model::telemetry::VirtualSlotResidency { active: 0, parked: self.parked_owners.len() };
        for node in self.tables.slot_origins.keys() {
            if !self.physical_parent(node).is_some_and(|parent| self.virtual_extent(parent).is_some()) {
                continue;
            }
            if self.is_live(node) {
                counts.active += 1;
            } else if self.is_parked(node) {
                counts.parked += 1;
            }
        }
        counts
    }

    /// Whether detaching this resident keeps all of its platform content within the subtree.
    pub fn can_park(&self, node: NodeId) -> bool {
        self.is_live(node)
            && self.slot_origin(node).is_some()
            && self.physical_parent(node).is_some_and(|parent| self.virtual_extent(parent).is_some())
            && self.subtree(node).all(|child| {
                self.nodes[child].kind != NodeKind::Native
                    && !self.nodes[child].flags.intersects(NodeFlags::EXITING | NodeFlags::HAS_OVERLAY_MOUNT)
                    && self.logical_portals(child).is_empty()
            })
    }

    #[doc(hidden)]
    pub fn parked_children(&self, owner: NodeId) -> &[NodeId] {
        self.parked_children.get(owner).map_or(&[], Vec::as_slice)
    }

    #[doc(hidden)]
    pub fn parked_owner(&self, node: NodeId) -> Option<NodeId> {
        self.parked_owners.get(node).copied()
    }

    pub fn guard(&self, node: NodeId) -> TargetGuard {
        TargetGuard::for_node(self.id, node)
    }

    pub fn contains_target(&self, target: TargetGuard) -> bool {
        target.tree == self.id
            && match target.target {
                GuardTarget::Window => true,
                GuardTarget::Node(node) => self.is_live(node),
            }
    }

    pub fn node_ref(&self, id: NodeId) -> NodeRef {
        NodeRef::Existing { tree: self.id, id }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_core_fits_hot_memory_budget() {
        let bytes = std::mem::size_of::<NodeCore>();
        println!("NodeCore: {bytes} bytes");
        assert_eq!(bytes, 64);
    }
}
