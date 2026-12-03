# Octara

GPU-driven native and Web UI framework in Rust.

- **Native hosts**: macOS 15.4+ and iOS 18.4+ (AppKit / UIKit + Metal), Linux (Wayland / X11 + Vulkan).
- **Web host**: DOM projection with optional WebGPU islands via `web-sys`.
- **UI & Markdown**: `octara`, `octara-headless`, `octara-kit`, `octara-markdown`, and optional `octara::module` packages.
- **CLI & Inspection**: `octara-cli` (`vocab`, `explain`, `check`, `audit`, `inspect`, `run`, `dev`, `bundle`, `replay`, `skill`).

## Quick Start

Requires Rust 1.100 or later.

```sh
cargo run -p octara-examples-desktop --bin window -- counter
cargo run -p octara-examples-desktop --bin window -- showcase workspace
cargo run -q -p octara-cli -- vocab BuildCx
cargo run -q -p octara-cli -- audit --manifest-path examples/Cargo.toml --json
```

## Verification

```sh
python3 tools/check_layers.py
OCTARA_VERIFY_RELEASE_API=1 cargo test --workspace
cargo test -p octara-cli --doc
cargo test -p octara-markdown --all-features
cargo clippy --workspace --all-targets -- -D warnings
```

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).
