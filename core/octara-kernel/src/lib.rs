//! Hardware-oriented storage and algorithms shared by the Octara engine.

#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]

extern crate alloc;

#[cfg(test)]
extern crate std;

mod band_atlas;
mod binary_fuse;
mod bit_search;
mod bit_tree;
mod block_tree;
mod bump;
mod cache_padded;
mod delta_ring;
mod lazy_drop;
mod lca;
mod prefetch;
mod prefix_tree;
mod ring;
mod scanline;
mod slot_key;
#[cfg(test)]
mod test_support;
mod tile_mask;
mod timing_wheel;
mod topo_slab;
#[cfg(all(
    unix,
    target_pointer_width = "64",
    feature = "vm-arena",
    any(
        target_vendor = "apple",
        target_os = "linux",
        target_os = "android",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    )
))]
mod vm_arena;
#[cfg(all(
    unix,
    target_pointer_width = "64",
    feature = "vm-arena",
    any(
        target_vendor = "apple",
        target_os = "linux",
        target_os = "android",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    )
))]
pub use vm_arena::VmArena;

pub use band_atlas::{BandAtlas, BandEviction};
pub use binary_fuse::{BinaryFuse8, BinaryFuse8Ref};
pub use bit_search::{BitPattern, BitSearchIndex};
pub use bit_tree::BitTree64;
pub use block_tree::{BlockFlatTree, BlockRangeMut};
pub use bump::{BumpVec, FRAME_PAGE_SIZE, FrameBump};
pub use cache_padded::CachePadded;
pub use delta_ring::{DeltaItems, DeltaRead, DeltaRing};
pub use lazy_drop::{DropWorker, LazyDrop, lazy_drop};
pub use lca::Lca;
pub use prefetch::prefetch_read;
pub use prefix_tree::B32PrefixTree;
pub use ring::{ShadowConsumer, ShadowProducer, ShadowRing128};
pub use scanline::{ScanRect, Scanline};
pub use slot_key::EntitySlot;
pub use tile_mask::{Aabb, Aabb4, TileMask64, morton_key};
pub use timing_wheel::{TimerId, TimingWheel, coalesced_deadline_ms};
pub use topo_slab::TopoSignalSlab;
