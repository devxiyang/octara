//! Incremental layout and native projection of the Octara retained tree.
//!
//! Enable `layout` for geometry with host-supplied text measurement, `text` for
//! native shaping, and `paint` for native frame projection. The default enables all three.

#[cfg(all(test, feature = "text"))]
mod layout;
#[cfg(feature = "text")]
pub mod text;

#[cfg(any(feature = "paint", all(test, feature = "text")))]
mod icon;
#[cfg(feature = "paint")]
mod interaction;
#[cfg(feature = "paint")]
mod native;
#[cfg(feature = "layout")]
use octara_core::runtime::layout::projected;
#[cfg(feature = "paint")]
mod telemetry;

#[cfg(feature = "paint")]
pub use native::{
    DrawObservation, DrawRole, EmitError, FramePublication, HitWorld, NativeEngine, NativeEngineConfig, NativeFrame, NativeHitRegions,
    ObservedFrame, PlacementPlan, SampleError, SampleStamp, SampledFrame,
};
