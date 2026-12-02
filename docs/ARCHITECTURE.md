# Octara Architecture Overview

Octara is a layered Rust UI framework for native (macOS, iOS, Linux) and Web targets. `python3 tools/check_layers.py` enforces strict dependency direction and file-size bounds across all 43 workspace crates, including optional, build, and platform-specific edges.

| Layer | Crates & Responsibilities |
| --- | --- |
| Values & protocols | `octara-kernel` and `octara-model` define identities, style IR, theme tokens, paint values, input protocols, frame pacing, and diagnostics. `octara-icons` bundles MIT-licensed Phosphor Icons (`Regular` & `Fill`), `octara-svg` parses SVG on demand, and `octara-release` verifies Ed25519 signatures and release sequence numbers. |
| Tree microkernel | `octara-tree` owns compact nodes, sparse side tables, atomic transaction preflight (`Tree::apply`), logical editor sessions, and interaction arbitration. |
| Runtime & views | `octara-runtime` owns type-partitioned storage, the reactive dependency graph, tasks, persisted state, and the five-phase Cycle. `octara` exposes the public authoring facade (`El`, `Styled`, `AppDefinition`, `WindowDefinition`, `octara::module`). `octara-headless` attaches accessible behavior to caller-provided elements. `octara-kit` composes Headless parts with themed styling, slots, and locale presets. |
| Documents & editing | `octara-markdown` builds streaming documents (`markdown_stream`), replaceable block slots, vector math (`math`), and rich-text caret-anchored composition (`composer`) on the public authoring API. |
| Native rendering & hosts | `octara-pipeline` runs Taffy layout, Parley text shaping, motion sampling, primitive page emission, and incremental AccessKit projection. `octara-render` defines the shared native GPU scene ABI, page pool, and extension contracts. `octara-render-metal` owns shared GPU assets and per-window GPU state. `octara-gpu` manages native submission and readback, while `octara-host-native` connects platform windows to those surfaces. See the [GPU-driven architecture](GPU_DRIVEN_ARCHITECTURE.md) for the device requirements and pipeline stages. |
| Web host | `octara-host-web` stages DOM patches from `TreeDelta`, rolls back failed projections through an undo log, and batches layout reads over a numeric bridge. Opt-in browser WebGPU rendering (`--features webgpu`) lives in the Web host. |
| Platform modules | Optional `octara::module` packages (`octara-webview`, `octara-video`, `octara-picker`, `octara-haptics`, `octara-secure-store`, `octara-notifications`, `octara-desktop-shell`, `octara-audio`, `octara-biometrics`, `octara-camera`, `octara-location`, `octara-network`, `octara-share`, `octara-storage`) register cleanly with `AppDefinition::with_module` and provide deterministic `mock()` implementations for headless tests. |
| Verification & tooling | `octara-inspect` provides `octara.inspect/2` guarded actions, replay, deterministic multi-window simulation, and transport. `octara-devtools` provides live inspection overlays. `octara-cli` provides `vocab`, `explain`, `check`, `audit`, `inspect`, `launch`, `run`, `dev`, `bundle`, `modules merge`, `replay`, `web`, `release`, and `skill`. |

## The Cycle

1. **Ingress** validates targets and editor sessions. The interaction arbiter applies the same input rules across native, Web, and Inspect.
2. **React** runs events and ready tasks, then settles derived values, structure, bindings, and watch sources in topological order. Views write static and dynamic properties into the current window’s `TxBuilder`.
3. **Commit** uses `Tree::apply(Transaction)` to validate topology, versions, and contents before updating nodes and indices. `Tree::apply_runtime(RuntimeOp)` updates transient interaction state. Both paths emit `TreeDelta`.
4. **Project** passes deltas to the active `HostEngine` and settles layout and feedback within 16 causal rounds.
5. **Publish** emits frames and observation receipts. If projection fails, the host rolls back its staged state and the runtime retains deltas for reprojection.

At the app boundary, `App::dispatch` and `App::advance_to` return `Result<CycleReceipt, AppError>`, reporting delivery, handling, and the number of causal rounds.

Lists identify rows by domain key, and text input targets editor sessions. Derived values and lists settle on demand in the same graph. Native layout and browser measurement share a logical coordinate protocol. Tests can create independent apps on separate threads and replay input with a virtual clock and random seed.

## Windows, Native Views, and Modules

During Ingress, the runtime receives per-window `ChromeChanged` and `GeometryChanged` events and updates signals that views can observe. The host routes window control commands by `WindowId`, and `WindowOptions::persistence_key` includes geometry in `RestartState`. Tree interaction priorities let buttons, editors, and links inside a draggable title bar keep their own input targets.

On macOS and iOS, `octara-host-native` renders into the drawable supplied by each window's `CAMetalDisplayLink`. The host pauses the clock when the window is idle. Native views (`octara-webview`, custom `NativeViewFactory`) use typed commands and events across hosts. On Apple platforms, transparent cutouts reveal these views through the composited Metal surface.

Modules declare packaging contributions in `octara-module.toml`. `octara modules merge` resolves the app’s Cargo dependencies, substitutes variables from `octara.toml`, and merges Apple plists, entitlements, frameworks, and Web headers.

## Component Behavior and Appearance

Headless controllers in `octara-headless` compose state, bindings, and collections through copyable handles (for example, Listbox and Combobox share keyboard navigation, domain keys, active rows, and selection rules). `octara-kit` applies themes, sizing, and style slots on top of Headless and re-exports `octara_kit::headless` and `octara_kit::theme::parts` for custom controls.

## Inspection, Simulation, and Releases

Both `HeadlessDriver` and live native/Web hosts speak `octara.inspect/2` for guarded `observe`, `act`, `audit`, and deterministic `replay`.

Signed resource packages use Ed25519 signatures and monotonic sequence numbers verified by `octara-release::Store` before preparing a release. The app holds a launch lease and calls `Session::confirm` once the first frame meets its confirmation criteria. `App::export_persisted` and `App::import_persisted` handle explicitly declared persistent state.
