//! Identities and revision stamps shared by the tree, runtime, and hosts.

mod dirty_bitmap;
mod entity_map;

pub use dirty_bitmap::DirtyBitmap;
pub use entity_map::{EntityEntry, EntityMap};

use crate::{CacheLine, capture::PaintSample};
use octara_kernel::EntitySlot;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};

slotmap::new_key_type! {
    /// A generational handle to a window allocation within an application.
    pub struct WindowId;
}

/// A packed generational handle to an entity in a tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(transparent)]
#[serde(from = "u32", into = "u32")]
pub struct NodeId(EntitySlot);

const _: () = assert!(size_of::<NodeId>() == 4 && align_of::<NodeId>() == 4);

impl NodeId {
    pub const CAPACITY: u32 = EntitySlot::CAPACITY;
    pub const MAX_GENERATION: u16 = EntitySlot::MAX_GENERATION;
    /// Source identity for frame scene items that have no corresponding entity.
    pub const SYNTHETIC: Self = Self::from_bits(u32::MAX);

    pub const fn new(index: u32, generation: u16) -> Option<Self> {
        match EntitySlot::new(index, generation) {
            Some(slot) if slot.bits() != u32::MAX => Some(Self(slot)),
            _ => None,
        }
    }

    pub const fn from_bits(bits: u32) -> Self {
        Self(EntitySlot::from_bits(bits))
    }

    pub const fn bits(self) -> u32 {
        self.0.bits()
    }

    pub const fn index(self) -> u32 {
        self.0.index()
    }

    pub const fn generation(self) -> u16 {
        self.0.generation()
    }

    pub const fn is_synthetic(self) -> bool {
        self.bits() == Self::SYNTHETIC.bits()
    }

    pub const fn next_generation(self) -> Option<Self> {
        Self::new(self.index(), self.generation() + 1)
    }
}

impl Default for NodeId {
    fn default() -> Self {
        Self::SYNTHETIC
    }
}

impl From<u32> for NodeId {
    fn from(bits: u32) -> Self {
        Self::from_bits(bits)
    }
}

impl From<NodeId> for u32 {
    fn from(node: NodeId) -> Self {
        node.bits()
    }
}

impl Ord for NodeId {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.index(), self.generation()).cmp(&(other.index(), other.generation()))
    }
}

impl PartialOrd for NodeId {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// One incarnation of a tree within a window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TreeId {
    pub namespace: [u64; 2],
    pub window: u64,
    pub generation: u64,
}

impl TreeId {
    pub const fn new(namespace: [u64; 2], window: u64) -> Self {
        Self { namespace, window, generation: 0 }
    }

    /// Allocate a namespace to share among all windows of a new application.
    pub fn fresh_namespace() -> [u64; 2] {
        static SEED: LazyLock<[u64; 2]> = LazyLock::new(namespace_seed);
        static NEXT: CacheLine<AtomicU64> = CacheLine(AtomicU64::new(0));
        let index = NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |index| index.checked_add(1)).expect("app namespace exhausted");
        [SEED[0], SEED[1] ^ index]
    }

    /// Advance the tree incarnation after replacing its retained nodes.
    pub fn next_generation(self) -> Option<Self> {
        Some(Self { generation: self.generation.checked_add(1)?, ..self })
    }
}

#[cfg(all(target_arch = "wasm32", target_os = "unknown", feature = "browser-platform"))]
fn namespace_seed() -> [u64; 2] {
    std::array::from_fn(|_| getrandom::u64().expect("browser entropy for Octara identity"))
}

#[cfg(all(target_arch = "wasm32", target_os = "unknown", not(feature = "browser-platform")))]
fn namespace_seed() -> [u64; 2] {
    [0; 2]
}

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
fn namespace_seed() -> [u64; 2] {
    use std::collections::hash_map::RandomState;
    use std::hash::BuildHasher as _;

    std::array::from_fn(|index| RandomState::new().hash_one((std::process::id(), index)))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TreeRev(pub u64);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ViewportRev(pub u64);

/// Authored tree and viewport revisions used to settle a window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WindowRev {
    pub tree: TreeRev,
    pub viewport: ViewportRev,
}

/// One geometry request for a specific incarnation and revision of a window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MeasureTicket {
    pub tree: TreeId,
    pub window_rev: WindowRev,
    pub request: u64,
}

/// Completion of one visual exit on a particular retained allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ExitTicket {
    pub tree: TreeId,
    pub node: NodeId,
}

/// A monotonic fence for geometry, rendering, input, and native view handoffs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(transparent)]
#[serde(transparent)]
pub struct FencingEpoch(pub u64);

impl FencingEpoch {
    pub fn advance(&mut self) -> Self {
        self.0 = self.0.checked_add(1).expect("fencing epoch exhausted");
        *self
    }

    pub const fn is_initial(&self) -> bool {
        self.0 == 0
    }
}

/// Shared by a single window's publication owner and its asynchronous consumers.
#[derive(Clone, Default)]
pub struct FencingClock(Arc<AtomicU64>);

impl FencingClock {
    pub fn current(&self) -> FencingEpoch {
        FencingEpoch(self.0.load(Ordering::Acquire))
    }

    pub fn advance(&self) -> FencingEpoch {
        let previous =
            self.0.try_update(Ordering::AcqRel, Ordering::Acquire, |value| value.checked_add(1)).expect("fencing epoch exhausted");
        FencingEpoch(previous + 1)
    }
}

/// The identity of a frame from admission through presentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[repr(align(128))]
pub struct FrameStamp {
    pub tree: TreeId,
    pub frame: u64,
    pub surface_generation: u64,
    pub device_generation: u64,
    pub native_rev: u64,
    #[serde(default, skip_serializing_if = "FencingEpoch::is_initial")]
    pub epoch: FencingEpoch,
    pub sample: PaintSample,
}

const _: () = assert!(std::mem::size_of::<FrameStamp>() == 128);

/// A visit to a focused editor and the incarnation of its document.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EditorSessionId {
    pub tree: TreeId,
    pub node: NodeId,
    pub session_gen: u64,
}

/// A target identified in a particular tree incarnation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TargetGuard {
    pub tree: TreeId,
    pub target: GuardTarget,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuardTarget {
    Window,
    Node(NodeId),
}

impl TargetGuard {
    pub const fn for_window(tree: TreeId) -> Self {
        Self { tree, target: GuardTarget::Window }
    }

    pub const fn for_node(tree: TreeId, node: NodeId) -> Self {
        Self { tree, target: GuardTarget::Node(node) }
    }

    pub const fn node(self) -> Option<NodeId> {
        match self.target {
            GuardTarget::Window => None,
            GuardTarget::Node(node) => Some(node),
        }
    }
}

/// A mounted native view's identity within its tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct NativeId(pub u64);

impl NativeId {
    /// The native node key. Resolve it only in the tree that supplied this identity.
    pub fn node(self) -> NodeId {
        u32::try_from(self.0).map_or(NodeId::SYNTHETIC, NodeId::from_bits)
    }
}

impl From<NodeId> for NativeId {
    fn from(node: NodeId) -> Self {
        Self(u64::from(node.bits()))
    }
}

/// A row's business key within a structural region under its parent.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RowKey {
    pub region: u64,
    pub key: RowValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logical_group: Option<LogicalGroupKey>,
}

/// Identity of a logical document or turn spanning multiple physical rows.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LogicalGroupKey(pub Arc<str>);

impl RowKey {
    pub fn new(region: u64, key: impl Into<RowValue>) -> Self {
        Self { region, key: key.into(), logical_group: None }
    }
}

impl fmt::Display for RowKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.key {
            RowValue::Text(value) => value.fmt(f),
            RowValue::Signed(value) => value.fmt(f),
            RowValue::Unsigned(value) => value.fmt(f),
        }
    }
}

/// A business key whose type participates in equality.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RowValue {
    Text(Arc<str>),
    Signed(i64),
    Unsigned(u64),
}

impl From<Arc<str>> for RowValue {
    fn from(value: Arc<str>) -> Self {
        Self::Text(value)
    }
}

impl From<&str> for RowValue {
    fn from(value: &str) -> Self {
        Self::Text(value.into())
    }
}

impl From<String> for RowValue {
    fn from(value: String) -> Self {
        Self::Text(value.into())
    }
}

impl From<i64> for RowValue {
    fn from(value: i64) -> Self {
        Self::Signed(value)
    }
}

impl From<u64> for RowValue {
    fn from(value: u64) -> Self {
        Self::Unsigned(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespace_generation_and_reused_slots_have_distinct_targets() {
        let tree = TreeId::new(TreeId::fresh_namespace(), 1);
        let another_app = TreeId::new(TreeId::fresh_namespace(), 1);
        let replacement = tree.next_generation().unwrap();
        let node = NodeId::new(2, 1).unwrap();
        let before = TargetGuard::for_node(tree, node);
        let new_node = node.next_generation().unwrap();

        assert_ne!(before, TargetGuard::for_node(tree, new_node));
        assert_ne!(before, TargetGuard::for_node(another_app, node));
        assert_ne!(before, TargetGuard::for_node(replacement, node));
        assert_ne!(NativeId::from(node), NativeId::from(new_node));
        assert_eq!(serde_json::from_value::<TargetGuard>(serde_json::to_value(before).unwrap()).unwrap(), before);
        assert_eq!(serde_json::to_value(node).unwrap(), node.bits());
        assert_eq!(NativeId::from(new_node).node(), new_node);
        assert_eq!(NativeId(u64::from(node.bits()) | (1 << 32)).node(), NodeId::SYNTHETIC);
        assert!(new_node < NodeId::new(node.index() + 1, 1).unwrap());
    }

    #[test]
    fn row_key_uses_region_and_business_key_type() {
        let key = RowKey::new(1, "42");
        assert_ne!(key, RowKey::new(2, "42"));
        assert_ne!(key, RowKey::new(1, 42u64));
        assert_eq!(key, RowKey::new(1, String::from("42")));
        assert_eq!(serde_json::from_value::<RowKey>(serde_json::to_value(&key).unwrap()).unwrap(), key);
    }
}
