//! Incremental layout and native projection of the Octara retained tree.
//!
//! Enable `layout` for geometry with host-supplied text measurement, `text` for
//! native shaping, `paint` for native frame projection, and `a11y` for AccessKit
//! publication from the same frames. The default enables all four stages.

#[cfg(feature = "a11y")]
pub mod a11y;
#[cfg(feature = "layout")]
pub mod layout;
#[cfg(feature = "text")]
pub mod text;

#[cfg(feature = "paint")]
mod gpu_emit;
#[cfg(feature = "text")]
mod icon;
#[cfg(feature = "paint")]
mod interaction;
#[cfg(feature = "paint")]
mod native;
#[cfg(feature = "layout")]
mod projected;
#[cfg(feature = "paint")]
mod telemetry;

#[cfg(feature = "a11y")]
pub use a11y::{AccessibilityCommit, AccessibilityContext, AccessibilityWork};
#[cfg(feature = "paint")]
pub use gpu_emit::{GpuProjection, NativeCutoutGeometry, NativeHitRegion};
#[cfg(feature = "paint")]
pub use native::{
    DrawObservation, DrawRole, EmitError, FramePublication, HitWorld, NativeEngine, NativeEngineConfig, NativeFrame, NativeHitRegions,
    ObservedFrame, PlacementPlan, SampleError, SampleStamp, SampledFrame,
};
