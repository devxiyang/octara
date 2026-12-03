use std::ffi::c_void;
use std::ptr::NonNull;

use block2::{Block, RcBlock};
use dispatch2::{DispatchQueue, DispatchRetained};

use crate::network::{Feed, NetworkKind, NetworkStatus};

type NetworkObject = NonNull<c_void>;

const PATH_SATISFIED: u32 = 1;
const INTERFACE_WIFI: u32 = 1;
const INTERFACE_CELLULAR: u32 = 2;
const INTERFACE_WIRED: u32 = 3;

#[link(name = "Network", kind = "framework")]
unsafe extern "C" {
    fn nw_path_monitor_create() -> Option<NetworkObject>;
    fn nw_path_monitor_set_queue(monitor: NetworkObject, queue: NonNull<DispatchQueue>);
    fn nw_path_monitor_set_update_handler(monitor: NetworkObject, block: &Block<dyn Fn(NetworkObject)>);
    fn nw_path_monitor_start(monitor: NetworkObject);
    fn nw_path_monitor_cancel(monitor: NetworkObject);
    fn nw_path_get_status(path: NetworkObject) -> u32;
    fn nw_path_uses_interface_type(path: NetworkObject, kind: u32) -> bool;
    fn nw_path_is_expensive(path: NetworkObject) -> bool;
    fn nw_path_is_constrained(path: NetworkObject) -> bool;
    fn nw_release(object: NetworkObject);
}

pub(crate) struct Monitor {
    object: NetworkObject,
    _queue: DispatchRetained<DispatchQueue>,
}

impl Monitor {
    pub(crate) fn start(feed: Feed) -> Option<Self> {
        // SAFETY: The SDK returns an owned monitor when allocation succeeds.
        let object = unsafe { nw_path_monitor_create()? };
        let queue = DispatchQueue::new("org.octara.network", None);
        let update = RcBlock::new(move |path| {
            // SAFETY: Network.framework lends a non-null, immutable path to this callback.
            let status = unsafe { status(path) };
            let _ = feed.publish(status);
        });
        // SAFETY: The monitor is valid and not started. Network.framework copies
        // the block and executes updates on the provided serial queue.
        unsafe {
            nw_path_monitor_set_queue(object, DispatchRetained::as_ptr(&queue));
            nw_path_monitor_set_update_handler(object, &update);
            nw_path_monitor_start(object);
        }
        Some(Self { object, _queue: queue })
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        // SAFETY: This is the owned monitor returned by nw_path_monitor_create.
        // A queued callback owns its captures and can outlive cancellation.
        unsafe {
            nw_path_monitor_cancel(self.object);
            nw_release(self.object);
        }
    }
}

unsafe fn status(path: NetworkObject) -> NetworkStatus {
    // SAFETY: The caller guarantees that path stays live for these queries.
    unsafe {
        if nw_path_get_status(path) != PATH_SATISFIED {
            return NetworkStatus::default();
        }
        let kind = if nw_path_uses_interface_type(path, INTERFACE_WIRED) {
            NetworkKind::Ethernet
        } else if nw_path_uses_interface_type(path, INTERFACE_WIFI) {
            NetworkKind::Wifi
        } else if nw_path_uses_interface_type(path, INTERFACE_CELLULAR) {
            NetworkKind::Cellular
        } else {
            NetworkKind::Other
        };
        NetworkStatus { online: true, kind, expensive: nw_path_is_expensive(path), constrained: nw_path_is_constrained(path) }
    }
}
