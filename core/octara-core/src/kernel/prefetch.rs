/// Hints that `value` will soon be read. Targets without a supported
/// instruction ignore the hint. The hint has no synchronization semantics.
#[inline(always)]
pub fn prefetch_read<T>(value: &T) {
    if core::mem::size_of::<T>() == 0 {
        return;
    }
    let address = core::ptr::from_ref(value);
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: The address comes from a live reference. PRFM is a
        // non-binding cache hint and does not load a Rust value.
        unsafe {
            core::arch::asm!("prfm pldl1keep, [{address}]", address = in(reg) address, options(nostack, readonly, preserves_flags));
        }
    }
    #[cfg(target_arch = "x86_64")]
    {
        // SAFETY: SSE is baseline on x86-64 and the reference is live.
        unsafe { core::arch::x86_64::_mm_prefetch(address.cast(), core::arch::x86_64::_MM_HINT_T0) }
    }
    #[cfg(all(target_arch = "x86", target_feature = "sse"))]
    {
        // SAFETY: SSE is enabled for this target and the reference is live.
        unsafe { core::arch::x86::_mm_prefetch(address.cast(), core::arch::x86::_MM_HINT_T0) }
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64", all(target_arch = "x86", target_feature = "sse"))))]
    let _ = address;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel::test_support::{OracleRng, STEPS};
    use alloc::vec::Vec;

    #[test]
    fn prefetch_preserves_a_deterministic_indexed_stream() {
        let mut random = OracleRng::new(808);
        let values: Vec<_> = (0..1024).map(|_| random.next()).collect();
        let indices: Vec<_> = (0..STEPS).map(|_| random.index(values.len())).collect();
        let expected = indices.iter().map(|&index| values[index]);
        let prefetched = indices.iter().enumerate().map(|(i, &index)| {
            if let Some(&next) = indices.get(i + 4) {
                prefetch_read(&values[next]);
            }
            values[index]
        });
        assert!(expected.eq(prefetched));
        prefetch_read(&());
    }
}
