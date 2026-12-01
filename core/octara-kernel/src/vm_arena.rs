//! Demand-paged storage with a permanently inaccessible trailing page.

use core::{
    cell::Cell,
    ffi::{c_int, c_void},
    ptr::NonNull,
};

const PROT_NONE: c_int = 0;
const PROT_READ_WRITE: c_int = 3;
const MAP_PRIVATE: c_int = 2;
#[cfg(any(target_vendor = "apple", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd", target_os = "dragonfly"))]
const MAP_ANON: c_int = 0x1000;
#[cfg(any(target_os = "linux", target_os = "android"))]
const MAP_ANON: c_int = 0x20;

unsafe extern "C" {
    fn getpagesize() -> c_int;
    fn mmap(addr: *mut c_void, length: usize, protection: c_int, flags: c_int, fd: c_int, offset: i64) -> *mut c_void;
    fn mprotect(addr: *mut c_void, length: usize, protection: c_int) -> c_int;
    fn munmap(addr: *mut c_void, length: usize) -> c_int;
}

/// Owned virtual address range. Committing more pages never relocates the range.
pub struct VmArena {
    mapping: NonNull<u8>,
    mapping_len: usize,
    base: NonNull<u8>,
    capacity: usize,
    page_size: usize,
    committed: Cell<usize>,
}

// SAFETY: The mapping is uniquely owned and commitment requires access to a
// non-Sync arena. Raw pointers are subject to the caller's aliasing obligations.
unsafe impl Send for VmArena {}

impl VmArena {
    /// Reserves at least `capacity` bytes and an inaccessible trailing OS page.
    pub fn reserve(capacity: usize) -> Option<Self> {
        // SAFETY: This libc query has no arguments or preconditions.
        let page_size = usize::try_from(unsafe { getpagesize() }).ok()?;
        if !page_size.is_power_of_two() {
            return None;
        }
        let alignment = page_size.max(crate::FRAME_PAGE_SIZE);
        let capacity = capacity.max(1).checked_add(page_size - 1)? & !(page_size - 1);
        let mapping_len = capacity.checked_add(alignment)?;
        if mapping_len > isize::MAX as usize {
            return None;
        }
        // SAFETY: The anonymous mapping does not use a file descriptor.
        let raw = unsafe { mmap(core::ptr::null_mut(), mapping_len, PROT_NONE, MAP_PRIVATE | MAP_ANON, -1, 0) };
        if raw.addr() == usize::MAX {
            return None;
        }
        let Some(mapping) = NonNull::new(raw.cast::<u8>()) else {
            // SAFETY: A mapping at zero is valid to release but unsuitable for Rust references.
            unsafe { munmap(raw, mapping_len) };
            return None;
        };
        let padding = raw.addr().wrapping_neg() & (alignment - 1);
        // SAFETY: The mapping includes enough padding and at least one trailing
        // page because the initial address is aligned to the OS page size.
        let base = unsafe { mapping.add(padding) };
        Some(Self { mapping, mapping_len, base, capacity, page_size, committed: Cell::new(0) })
    }

    /// First address in the owned range. The caller must uphold aliasing and initialization.
    pub fn as_ptr(&self) -> NonNull<u8> {
        self.base
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn page_size(&self) -> usize {
        self.page_size
    }

    pub fn committed(&self) -> usize {
        self.committed.get()
    }

    /// Makes the pages covering the prefix readable and writable.
    pub fn commit(&self, bytes: usize) -> bool {
        if bytes > self.capacity {
            return false;
        }
        let start = self.committed.get();
        if bytes <= start {
            return true;
        }
        let end = bytes.next_multiple_of(self.page_size);
        // SAFETY: The pages are inside the owned mapping and stop before the guard.
        if unsafe { mprotect(self.base.as_ptr().add(start).cast(), end - start, PROT_READ_WRITE) } != 0 {
            return false;
        }
        self.committed.set(end);
        true
    }
}

impl Drop for VmArena {
    fn drop(&mut self) {
        // SAFETY: This is the original extent returned by mmap and is uniquely owned.
        unsafe { munmap(self.mapping.as_ptr().cast(), self.mapping_len) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;

    #[test]
    fn commits_only_touched_pages_at_stable_addresses() {
        let arena = VmArena::reserve(64 * 1024 * 1024).unwrap();
        let base = arena.as_ptr();
        let page = arena.page_size();
        assert_eq!(arena.committed(), 0);
        assert!(base.as_ptr().addr().is_multiple_of(crate::FRAME_PAGE_SIZE));
        assert!(arena.commit(1));
        assert_eq!(arena.committed(), page);
        // SAFETY: Both writes are inside explicitly committed pages.
        unsafe { base.as_ptr().write(17) };
        assert!(arena.commit(page + 1));
        unsafe { base.as_ptr().add(page).write(23) };
        assert_eq!(arena.as_ptr(), base);
        assert_eq!(unsafe { base.as_ptr().read() }, 17);
        assert_eq!(arena.committed(), 2 * page);
        assert!(!arena.commit(arena.capacity() + 1));
        assert_eq!(arena.committed(), 2 * page);
        std::eprintln!("VM arena: {} bytes reserved, {} bytes committed, stable base", arena.capacity(), arena.committed());
    }

    #[test]
    fn trailing_hardware_guard_rejects_access() {
        const CHILD: &str = "OCTARA_TEST_VM_GUARD_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let arena = VmArena::reserve(1).unwrap();
            assert!(arena.commit(arena.capacity()));
            // Use integer address arithmetic to probe the OS guard page.
            let guard = core::ptr::without_provenance::<u8>(arena.as_ptr().as_ptr().addr() + arena.capacity());
            // SAFETY: This intentionally faults in a sacrificial process after
            // mapping and protecting the address above.
            let _ = unsafe { guard.read_volatile() };
            panic!("VM guard allowed the read");
        }
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "vm_arena::tests::trailing_hardware_guard_rejects_access"])
            .env(CHILD, "1")
            .output()
            .unwrap()
            .status;
        // Native Unix reports inaccessible mapped pages as SIGSEGV or SIGBUS.
        assert!(matches!(status.signal(), Some(7 | 10 | 11)), "guard process exited with {status}");
    }
}
