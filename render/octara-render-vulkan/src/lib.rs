//! Required physical-device features for the Vulkan 1.3 renderer.

#![cfg(any(target_os = "linux", target_os = "windows", target_os = "android"))]
#![deny(unsafe_op_in_unsafe_fn)]

mod capabilities;

pub use capabilities::{Adapter, Probe};
