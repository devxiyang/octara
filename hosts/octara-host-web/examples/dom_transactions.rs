//! Build for wasm32 and initialize the module with wasm-bindgen to run the browser regressions.

fn main() {}

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
#[path = "dom_transactions/browser/mod.rs"]
mod browser;
