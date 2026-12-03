//! Capped growth for the contiguous storage behind streams.

pub(super) const MIB: usize = 1024 * 1024;

fn capacity_for(required: usize, item_size: usize) -> usize {
    let step = MIB / item_size;
    if required <= step {
        required.saturating_mul(2).min(step)
    } else {
        required.saturating_add(step).min(isize::MAX as usize / item_size).max(required)
    }
}

pub(super) fn reserve_items<T>(items: &mut Vec<T>, additional: usize) {
    if additional > items.capacity() - items.len() {
        let len = items.len();
        let required = len.checked_add(additional).expect("stream length exhausted");
        items.reserve_exact(capacity_for(required, size_of::<T>()) - len);
    }
}

pub(super) fn reserve_text(text: &mut String, required: usize) {
    if required > text.capacity() {
        text.reserve_exact(capacity_for(required, 1) - text.len());
    }
}

pub(super) fn append_text(text: &mut String, suffix: &str) {
    let required = text.len().checked_add(suffix.len()).expect("stream text length exhausted");
    reserve_text(text, required);
    text.push_str(suffix);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn growth_keeps_spare_capacity_bounded_even_for_large_items() {
        assert_eq!(capacity_for(1, MIB + 1), 1);
        assert_eq!(capacity_for(4, MIB), 5);
    }
}
