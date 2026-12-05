//! Transaction construction and read-only validation of authored writes.

mod commit;
mod preflight;

pub use preflight::RetirementCache;
use preflight::{Preflight, StagedTopology};

use crate::model::CacheLine;
use crate::model::geometry::{Placement, SlotOrigin, Vec2, VirtualExtent};
use crate::model::image::ImageSource;
use crate::model::motion::TextReveal;
use crate::model::native::{NativeSlot, TypedNativeProps};
use crate::model::overlay::AnchorTarget;
use crate::model::paint::{CanvasOp, Image, NodeIcon, ObjectFit};
use crate::model::text::{InlineAttachment, InputTraits, RichSpan};
use crate::model::theme::Theme;
use crate::tree::delta::TreeDelta;
use crate::tree::editor::EditorRichText;
use crate::tree::overlay::{LayerGroupId, LayerPolicy};
use crate::tree::tables::{
    AuthoredStyle, CommandSlot, Component, DragDrop, EditorSlot, HandlerId, HandlerKind, LinkSlot, PaintSlot, SemanticsSlot,
};
use crate::tree::{NodeFlags, NodeId, NodeKind, RowKey, Tree, TreeId, TreeRev};
use rustc_hash::{FxHashMap, FxHashSet};
use std::borrow::Cow;
use std::ops::Range;
use std::panic::Location;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PendingNode {
    batch_ns: u128,
    index: u32,
}

impl PendingNode {
    pub(crate) fn index(self) -> usize {
        self.index as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NodeRef {
    Existing { tree: TreeId, id: NodeId },
    Pending(PendingNode),
}

impl From<PendingNode> for NodeRef {
    fn from(node: PendingNode) -> Self {
        Self::Pending(node)
    }
}

pub enum NodeContent {
    Box,
    Text(Arc<str>),
    TextInput(Box<EditorSlot>),
    Image { image: Image, fit: ObjectFit },
    ImageSource { source: ImageSource, fit: ObjectFit },
    Icon(Arc<NodeIcon>),
    Canvas(Arc<[CanvasOp]>),
    Native { kind: &'static str, slot: NativeSlot },
}

impl NodeContent {
    pub(crate) fn kind(&self) -> NodeKind {
        match self {
            Self::Box => NodeKind::Box,
            Self::Text(_) => NodeKind::Text,
            Self::TextInput(_) => NodeKind::TextInput,
            Self::Image { .. } => NodeKind::Image,
            Self::ImageSource { .. } => NodeKind::Media,
            Self::Icon(_) => NodeKind::Icon,
            Self::Canvas(_) => NodeKind::Canvas,
            Self::Native { .. } => NodeKind::Native,
        }
    }
}

pub struct NodeSpec {
    pub content: NodeContent,
    pub origin: &'static Location<'static>,
    pub component: Option<Component>,
    pub row_key: Option<RowKey>,
}

impl NodeSpec {
    #[track_caller]
    pub fn new(content: NodeContent) -> Self {
        Self { content, origin: Location::caller(), component: None, row_key: None }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Retirement {
    Exit,
    VisibleExit,
    Destroy,
}

#[derive(Debug, Default)]
pub struct RichText {
    pub text: Arc<str>,
    pub runs: Vec<(Range<usize>, RichSpan)>,
    pub links: Vec<LinkSlot>,
    pub attachments: Vec<InlineAttachment>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct OverlaySpec {
    pub target: Option<(AnchorTarget<NodeRef>, Placement)>,
    pub layer: Option<LayerPolicy>,
    pub group: Option<LayerGroupId>,
    pub mount: Option<(NodeRef, u64)>,
}

pub enum NodeChange {
    #[doc(hidden)]
    InputModePreview(bool),
    Style(Box<AuthoredStyle>),
    /// Replaces a subtree theme patch, or clears it with `None`.
    Theme(Option<Box<Theme>>),
    Flags(NodeFlags),
    Disabled(bool),
    Busy(bool),
    Text(Arc<str>),
    RichText(Box<RichText>),
    SpliceText {
        range: Range<usize>,
        insert: Arc<str>,
    },
    EditorValue(String),
    EditorRichText(Box<EditorRichText>),
    EditorPlaceholder(Arc<str>),
    EditorSecure(bool),
    EditorInputTraits(InputTraits),
    Image {
        image: Image,
        fit: ObjectFit,
    },
    ImageSource {
        source: ImageSource,
        fit: ObjectFit,
    },
    TextReveal(Option<TextReveal>),
    Icon(Arc<NodeIcon>),
    Canvas(Arc<[CanvasOp]>),
    NativeProps(TypedNativeProps),
    Paint(Box<PaintSlot>),
    Terminal(Box<crate::model::terminal::CellMetadata>),
    Semantics(Box<SemanticsSlot>),
    Handler {
        kind: HandlerKind,
        id: Option<HandlerId>,
    },
    DragDrop(Option<Box<DragDrop>>),
    Commands(Box<CommandSlot>),
    Overlay(OverlaySpec),
    TestId(Option<Arc<str>>),
    Id(Option<Arc<str>>),
    VirtualExtent(Option<VirtualExtent>),
    SlotOrigin(Option<SlotOrigin>),
    AdjustVirtualScroll {
        shift: Vec2,
        follow_tail: Option<bool>,
    },
    DemandBounds,
}

impl NodeChange {
    fn content_kind(&self) -> Option<NodeKind> {
        match self {
            Self::Text(_) | Self::RichText(_) | Self::SpliceText { .. } | Self::TextReveal(_) => Some(NodeKind::Text),
            Self::EditorValue(_)
            | Self::EditorRichText(_)
            | Self::EditorPlaceholder(_)
            | Self::EditorSecure(_)
            | Self::EditorInputTraits(_) => Some(NodeKind::TextInput),
            Self::Image { .. } => Some(NodeKind::Image),
            Self::ImageSource { .. } => Some(NodeKind::Media),
            Self::Icon(_) => Some(NodeKind::Icon),
            Self::Canvas(_) => Some(NodeKind::Canvas),
            Self::NativeProps(_) => Some(NodeKind::Native),
            _ => None,
        }
    }
}

pub enum TxOp {
    Change(NodeRef, NodeChange),
    /// The destination index after removing the moved children.
    Place {
        parent: NodeRef,
        index: usize,
        child: NodeRef,
    },
    Retire {
        node: NodeRef,
        mode: Retirement,
    },
    Park(NodeRef),
}

pub struct Transaction {
    pub tree: TreeId,
    pub base_rev: TreeRev,
    pub batch_ns: u128,
    pub specs: Vec<NodeSpec>,
    pub ops: Vec<TxOp>,
    animations: rustc_hash::FxHashMap<NodeRef, crate::model::motion::AnimationTransaction>,
}

pub struct TxBuilder(Transaction);

impl TxBuilder {
    pub fn new(tree: TreeId, base_rev: TreeRev) -> Self {
        Self(Transaction {
            tree,
            base_rev,
            batch_ns: Self::next_namespace(tree),
            specs: Vec::new(),
            ops: Vec::new(),
            animations: Default::default(),
        })
    }

    fn next_namespace(tree: TreeId) -> u128 {
        use std::sync::atomic::AtomicU64;
        static NEXT: CacheLine<AtomicU64> = CacheLine(AtomicU64::new(1));
        use std::sync::atomic::Ordering::Relaxed;
        let ns = NEXT.try_update(Relaxed, Relaxed, |next| next.checked_add(1)).expect("transaction namespace exhausted");
        (u128::from(tree.namespace[0]) << 64) | u128::from(ns)
    }

    pub fn create(&mut self, spec: NodeSpec) -> PendingNode {
        let index = u32::try_from(self.0.specs.len()).expect("transaction node budget exhausted");
        self.0.specs.push(spec);
        PendingNode { batch_ns: self.0.batch_ns, index }
    }

    pub fn change(&mut self, node: impl Into<NodeRef>, change: NodeChange) {
        self.0.ops.push(TxOp::Change(node.into(), change));
    }

    pub fn place(&mut self, parent: impl Into<NodeRef>, index: usize, child: impl Into<NodeRef>) {
        self.0.ops.push(TxOp::Place { parent: parent.into(), index, child: child.into() });
    }

    pub fn retire(&mut self, node: impl Into<NodeRef>, mode: Retirement) {
        self.0.ops.push(TxOp::Retire { node: node.into(), mode });
    }

    /// Detaches a virtual slot while retaining its subtree for later placement.
    pub fn park(&mut self, node: impl Into<NodeRef>) {
        self.0.ops.push(TxOp::Park(node.into()));
    }

    /// Moves the scroll origin with its content in this same transaction.
    pub fn adjust_virtual_scroll(&mut self, node: impl Into<NodeRef>, delta: Vec2) {
        self.change(node, NodeChange::AdjustVirtualScroll { shift: delta, follow_tail: None });
    }

    /// Marks a pending allocation as destroyed before it acquires authored properties.
    pub fn discard(&mut self, pending: PendingNode) {
        let node = NodeRef::Pending(pending);
        self.0.ops.retain(|op| !matches!(op, TxOp::Change(target, _) | TxOp::Retire { node: target, .. } if *target == node));
        self.retire(node, Retirement::Destroy);
    }

    pub(crate) fn animate(&mut self, node: NodeRef, animation: crate::model::motion::AnimationTransaction) {
        self.0.animations.insert(node, animation);
    }

    pub fn is_empty(&self) -> bool {
        self.0.specs.is_empty() && self.0.ops.is_empty()
    }

    pub fn finish(self) -> Transaction {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeError {
    WrongTree,
    StaleRevision,
    RevisionExhausted,
    EntityCapacityExhausted,
    UnknownNode(NodeRef),
    InternalNode(NodeRef),
    RetiredNode(NodeRef),
    WrongContent(NodeRef),
    DuplicatePlacement(NodeRef),
    DuplicateRow(NodeRef),
    Cycle(NodeRef),
    InvalidTextEdit(NodeRef),
    InvalidVirtualGeometry(NodeRef),
}

pub struct RejectedTransaction {
    pub reason: TreeError,
    pub tx: Box<Transaction>,
}

impl std::fmt::Debug for RejectedTransaction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RejectedTransaction").field("reason", &self.reason).finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub struct TreeReceipt {
    pub revision: TreeRev,
    pub created: Vec<NodeId>,
    batch_ns: u128,
}

impl TreeReceipt {
    pub fn node(&self, pending: PendingNode) -> Option<NodeId> {
        if self.batch_ns != pending.batch_ns {
            return None;
        }
        self.created.get(pending.index as usize).copied()
    }
}

impl Tree {
    pub fn transaction(&self) -> TxBuilder {
        TxBuilder::new(self.id(), self.revision())
    }
}

#[cfg(test)]
mod tests;
