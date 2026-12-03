//! Core kernel, shared model, retained tree, and reactive runtime for Octara.

#![deny(unsafe_op_in_unsafe_fn)]

extern crate alloc;

pub mod kernel;
pub mod model;
pub mod runtime;
pub mod tree;
