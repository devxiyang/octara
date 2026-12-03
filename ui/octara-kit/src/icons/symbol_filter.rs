use octara_core::kernel::BinaryFuse8Ref;

#[path = "symbol_key.rs"]
mod key;
pub(super) use key::name_key;

include!(concat!(env!("OUT_DIR"), "/symbol_filter.rs"));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_exported_symbols_pass_the_filter() {
        for entry in crate::icons::ALL {
            assert!(NAMES.may_contain(name_key(entry.name)), "{}", entry.name);
        }
    }
}
