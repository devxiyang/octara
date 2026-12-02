//! Incremental layout and native projection of the Octara retained tree.
//!
//! Enable `layout` for geometry with host-supplied text measurement, `text` for
//! native shaping, `paint` for native frame projection, and `a11y` for AccessKit
//! publication from the same frames. The default enables all four stages.

#[cfg(feature = "a11y")]
pub mod a11y;
#[cfg(feature = "layout")]
pub mod layout;
#[cfg(feature = "paint")]
pub mod paint;
#[cfg(feature = "text")]
pub mod text;

#[cfg(feature = "paint")]
mod flat_tree;
#[cfg(feature = "paint")]
mod frame_arena;
#[cfg(feature = "paint")]
mod gpu_emit;
#[cfg(feature = "text")]
mod icon;
#[cfg(feature = "paint")]
mod motion;
#[cfg(feature = "paint")]
mod native;
#[cfg(feature = "layout")]
mod projected;
#[cfg(feature = "paint")]
mod telemetry;

#[cfg(feature = "a11y")]
pub use a11y::{AccessibilityCommit, AccessibilityContext, AccessibilityWork};
#[cfg(feature = "paint")]
pub use flat_tree::{FlatNode, FlatTreeMetrics};
#[cfg(feature = "paint")]
pub use gpu_emit::{GpuProjection, NativeCutoutGeometry};
#[cfg(feature = "paint")]
pub use native::{NativeEngine, NativeEngineConfig, NativeFrame, NativePublication};

#[cfg(feature = "paint")]
use octara_tree::{NodeId, Tree};

#[cfg(feature = "paint")]
fn paint_order(tree: &Tree, node: NodeId) -> std::borrow::Cow<'_, [NodeId]> {
    let children = tree.children(node);
    let order = |&child: &NodeId| tree.stacking_key(child);
    if children.is_sorted_by_key(order) {
        std::borrow::Cow::Borrowed(children)
    } else {
        let mut children = children.to_vec();
        children.sort_by_key(order);
        std::borrow::Cow::Owned(children)
    }
}
