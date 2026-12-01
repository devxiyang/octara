# Octara 0.1.10

Build native and Web interfaces in Rust. Explicit capability contexts let you compose views and update state. Direct AppKit, UIKit, Wayland, and X11 hosts render on the GPU. The Web host projects views into the DOM. Use the same target and editor session protocol to test interactions, track frame progress, and replay failures.

Octara 0.1.10 replaces Lucide with the full MIT-licensed **Phosphor Icons** (`@phosphor-icons/core@2.1.1`, 1,512 icons in `Regular` and `Fill` weights) in `octara-icons`, polishes `octara-kit` controls (`IconButton::icon_size`, `Switch` dark thumb & `.style_track`/`.style_thumb`, `Segmented` intrinsic-width non-clipping & dark elevation, `EmptyState` & `CommandPalette` style slots + trailing shortcuts, sans-serif `Kbd`, `Slider`/`Progress` track contrast, and modern `Primary`/`Destructive` button parts), and updates built-in `Theme::dark()` (native system blue + crisp white `AccentText`) and `Theme::light()` (warm amber `Warning`) while passing WCAG AA 4.5:1 contrast gates. [Release roadmap](docs/ROADMAP.md)

- Start with the [Getting Started guide](docs/start-here.md).
- Use themed controls from `octara-kit`, or compose behavior from `octara_kit::headless` with styles from `octara_kit::theme::parts`.
- Render streaming documents with `octara-markdown` and customize blocks such as code and charts. Link pills use measured text sizes, and streaming reveals respect the system’s reduced-motion preference by default. Enable `math` for vector math on native and Web, or `composer` for rich caret-anchored completions, atomic mentions, and Markdown serialization.
- Add WebView, video playback, file pickers, haptics, secure storage, notifications, or desktop shell integration through optional `octara::module` packages.
- Run `octara audit` to find clipped text, interactive controls with missing accessible names, and invalid focus targets.
- Explore the [architecture overview and crate boundaries](docs/ARCHITECTURE.md) and the [release roadmap](docs/ROADMAP.md).
- Run the [examples](examples/README.md) and the [streaming Chat app](apps/chat/README.md).

Run these commands from the workspace root with Rust 1.100 or later. The Apple deployment baselines are macOS 15.4 and iOS 18.4.

```sh
cargo run -p octara-examples-desktop --bin window -- counter
cargo run -p octara-examples-desktop --bin window -- showcase workspace
cargo run -q -p octara-cli -- vocab BuildCx
cargo run -q -p octara-cli -- audit --manifest-path examples/Cargo.toml --json
```

Run the workspace tests, dependency boundary check, Markdown feature tests, and Wasm checks.

```sh
python3 tools/check_layers.py
OCTARA_VERIFY_RELEASE_API=1 cargo test --workspace
cargo test -p octara-cli --doc
cargo test -p octara-markdown --all-features
cargo clippy --workspace --all-targets -- -D warnings
cargo check --target wasm32-unknown-unknown -p octara-markdown
cargo check --target wasm32-unknown-unknown -p octara-markdown --all-features
cargo check --target wasm32-unknown-unknown -p octara-host-web
cargo check --target wasm32-unknown-unknown -p octara-host-web --features webgpu
```

On a Mac with the iOS Simulator SDK and the matching Rust target, check the native host.

```sh
IPHONEOS_DEPLOYMENT_TARGET=18.4 cargo check --target aarch64-apple-ios-sim -p octara-host-native
```

Preflight all 39 publishable Octara 0.1.10 crates together. Cargo resolves internal dependencies in the release batch and builds from the unpacked archives.

```sh
cargo publish --workspace --dry-run --locked
```

Reuse the workspace Cargo cache. Clean up temporary captures, sockets, and test processes after verification. [Repository conventions](AGENTS.md)

Octara is licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).
