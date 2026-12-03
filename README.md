# Octara

Native and Web UI framework in Rust with CPU layout and GPU rasterization.

- **Core**: `octara-core`, `octara-macros`, `octara-shader-compiler`.
- **Rendering**: `octara-render`, `octara-render-metal`, `octara-render-vulkan`, `octara-pipeline`.
- **UI**: `octara`, `octara-kit` (themed controls, `headless`, Phosphor `icons`, `svg`, `devtools`), `octara-markdown`.
- **Hosts**: `octara-host-native` (macOS 15.4+, iOS 18.4+, Linux Wayland/X11 with Vulkan 1.3), `octara-host-web` (DOM + optional WebGPU).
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

## Rendering and capture

Metal and Vulkan consume the same typed frame streams. Apple UMA systems write the streams directly into shared Metal buffers. Set `OCTARA_METAL_FRAME_STORAGE=ram` to compare Metal staging. Vulkan stages streams by default and can use coherent device-local mapped memory with `OCTARA_VULKAN_FRAME_STORAGE=mapped` on supported devices.

Inspect's logic mode runs without a graphics backend. For CPU-rendered PNGs, use the scoped software capture command.

```sh
cargo run -q -p octara-cli -- capture --software --manifest-path examples/Cargo.toml --output counter.png
```

A partial software capture names the unsupported effects, writes the available pixels, and returns a nonzero exit status. Full painted capture uses a persistent offscreen Metal or Vulkan provider. Its `PaintedCapture` callback receives a sealed `FrameView` and the corresponding `FrameAssets`.

Native GPU extensions use `CustomPass` and a scoped RGBA16F target. Attach graphics or compute encoders with `CustomPass::with_backend` and query the device's capabilities before selecting a program. WebGPU material callables use `octara_shader!`. [Metal and Vulkan examples](examples/tests/frame_capture/custom.rs)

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
