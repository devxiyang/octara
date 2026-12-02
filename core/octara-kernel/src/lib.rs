//! Hardware-oriented storage and algorithms shared by the Octara engine.

#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]

extern crate alloc;

#[cfg(test)]
extern crate std;

mod binary_fuse;
mod bit_search;
mod bit_tree;
mod bump;
mod cache_padded;
mod delta_ring;
mod lca;
mod prefetch;
mod prefix_tree;
mod slot_key;
#[cfg(test)]
mod test_support;
mod timing_wheel;
mod topo_slab;
pub use binary_fuse::{BinaryFuse8, BinaryFuse8Ref};
pub use bit_search::{BitPattern, BitSearchIndex};
pub use bit_tree::BitTree64;
pub use bump::{BumpVec, FRAME_PAGE_SIZE, FrameBump};
pub use cache_padded::CachePadded;
pub use delta_ring::{DeltaItems, DeltaRead, DeltaRing};
pub use lca::Lca;
pub use prefetch::prefetch_read;
pub use prefix_tree::B32PrefixTree;
pub use slot_key::EntitySlot;
pub use timing_wheel::{TimerId, TimingWheel, coalesced_deadline_ms};
pub use topo_slab::TopoSignalSlab;
