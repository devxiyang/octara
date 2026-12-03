# Octara

GPU-driven native and Web UI framework in Rust.

- **Core**: `octara-core`, `octara-macros`, `octara-shader-compiler`.
- **Rendering**: `octara-render`, `octara-render-metal`, `octara-render-vulkan`, `octara-pipeline`.
- **UI**: `octara`, `octara-kit` (themed controls, `headless`, Phosphor `icons`, `svg`, `devtools`), `octara-markdown`.
- **Hosts**: `octara-host-native` (macOS 15.4+, iOS 18.4+, Linux Wayland/X11), `octara-host-web` (DOM + optional WebGPU).
- **Capabilities**: `octara-modules` (opt-in features for `audio`, `biometrics`, `camera`, `desktop-shell`, `haptics`, `location`, `network`, `notifications`, `picker`, `release`, `secure-store`, `share`, `storage`, `video`, `webview`).
- **Tooling**: `octara-inspect`, `octara-cli`.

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
python3 tools/check_profiles.py
OCTARA_VERIFY_RELEASE_API=1 cargo test --workspace
cargo test -p octara-cli --doc
cargo test -p octara-markdown --all-features
cargo clippy --workspace --all-targets -- -D warnings
```

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).
