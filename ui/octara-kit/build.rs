#[cfg(feature = "icons")]
#[path = "src/icons/symbol_key.rs"]
mod key;

#[cfg(not(feature = "icons"))]
fn main() {}

#[cfg(feature = "icons")]
fn main() {
    use octara_core::kernel::BinaryFuse8;
    use std::{env, fs, path::PathBuf};

    println!("cargo:rerun-if-changed=src/icons/phosphor.rs");
    println!("cargo:rerun-if-changed=src/icons/symbol_key.rs");
    let source = fs::read_to_string("src/icons/phosphor.rs").expect("generated symbol catalog");
    let names = source.lines().filter_map(|line| {
        let entry = line.trim().strip_prefix("Entry { name: \"")?;
        entry.split_once('"').map(|(name, _)| key::name_key(name))
    });
    let filter = BinaryFuse8::new(names).expect("symbol membership filter");
    let (table, segment, seed) = filter.parts();
    assert!(!table.is_empty(), "symbol membership requires a nonempty catalog");
    let data = format!(
        "pub(super) const NAMES: BinaryFuse8Ref<'static> = match BinaryFuse8Ref::from_parts(&{table:?}, {segment}, {seed}) {{
            Some(filter) => filter,
            None => panic!(\"invalid generated symbol filter\"),
        }};"
    );
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("build directory")).join("symbol_filter.rs");
    fs::write(output, data).expect("write static symbol filter");
}
