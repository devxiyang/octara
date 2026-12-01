# Spec 26 — Engineering DX Moat: Fast `octara dev`, Native DevTools HUD, `octara bundle` & `.octara-repro` (`0.1.0`)

> **Design premise**: Zero historical baggage, zero fragile binary hot-patching ABI hacks, zero Electron/browser DevTools bloat, zero debug overhead in release binaries.  
> **Goal**: Close the production beta (`0.1.0`) developer experience loop across macOS, iOS, Linux, and Web by uniting sub-second state-preserving `octara dev`, a self-hosted native DevTools HUD backed by `octara-inspect`, zero-config `octara bundle` packaging, and one-click `.octara-repro` deterministic replay bundles for both humans and AI agents.

---

## 1. Two-Tier `octara dev` Loop (Zero Fragile `cdylib` Hacks)

`0.0.12` (`tooling/octara-cli/src/dev.rs`) already proves state-preserving process restarts over the `octara-inspect` Unix socket (`RestartState` snapshot → shutdown → relaunch). `0.1.0` upgrades it into a **two-tier, crash-free fast loop** across desktop, Web, and iOS Simulator — explicitly rejecting fragile Rust `cdylib` function-patching in favor of deterministic Rust safety:

### 1.1 Tier A — Fast State-Preserving Relink (`~0.8–1.5 s`)
1. **OS-native file watching**: Replace 150 ms workspace directory polling with native OS events (`FSEvents` on macOS, `inotify` on Linux) with minimal debounce (`≤ 30 ms`).
2. **Zero-copy staging**: Replace `fs::copy` (~50–100 MB debug binary copy) with `fs::hard_link` (falling back to atomic rename/copy only across filesystems).
3. **Fast linker defaults & background pre-build**: Prefer platform fast linkers (`ld_prime` on macOS, `lld` / `wild` on Linux) and compile the updated binary while the current app window stays interactive.
4. **Seamless state + shader handoff**: Once the build succeeds, snapshot `RestartState` (window frame, scroll offsets, focus/selection, `cx.persisted` values) and hand off cleanly. Combined with Spec 23's persistent `MTLBinaryArchive` / `VkPipelineCache`, the relaunched process opens with **zero first-frame shader compilation hitch**.
5. **Unified multi-target CLI**:
   - `octara dev` — native desktop (macOS / Linux);
   - `octara dev --web` — incremental `wasm32` build + local static server with COOP/COEP headers from `octara modules merge`;
   - `octara dev --ios` — incremental Simulator build + relaunch into the active booted iOS Simulator.

### 1.2 Tier B — Sub-50 ms Zero-Restart Live Patching
For high-frequency visual iteration where full Cargo relinking is unnecessary, `octara-inspect` exposes a live dev-only patch channel (`AgentCommand::LivePatch`):
- **Theme & design-token edits** (colors, radii, spacing, typography scales);
- **DevTools box-model / layout probe overrides**;
- **Spec 24 Tier-2 author WGSL shaders** (revalidated & recompiled hot on the worker thread without restarting the app process).

---

## 2. Self-Hosted Native DevTools HUD (`octara-devtools`, Zero Release Bytes)

Because `octara-inspect` already models the live `Tree`, `LayoutBox`, `FrameTelemetry`, `PaintChunk` cache, and `ReactiveWorld` dependency graph over one typed protocol, Octara's DevTools is built **using Octara itself** — zero embedded Chromium/Electron runtime.

- **Strict Layer-4 isolation (`tools/check_layers.py`)**: To avoid introducing upward or cyclic dependencies from `octara-host-native` (Layer 3) or `octara-inspect` into `octara-kit` (Layer 2), the DevTools UI lives in a dedicated optional **Layer-4 crate `octara-devtools`** (`octara-devtools -> {octara, octara-kit, octara-inspect}`), attached cleanly at app startup (`#[cfg(debug_assertions)] app.with_devtools()`). Release builds without the opt-in crate/feature pay **0 bytes**.

### 2.1 Dual Presentation Mode (Same Protocol, Same Components)
- **In-window HUD toggle** (`Cmd+Shift+D` / `Ctrl+Shift+D`): Lightweight translucent overlay floating directly inside the running app window.
- **Pop-out companion window**: One-click detach into a separate native Octara window connected over the exact same `octara-inspect` socket, keeping the inspected window's layout and viewport untouched.

### 2.2 Four Core Inspection Views
1. **Box-Model, Containment & `PaintChunk` Cache Overlay**:
   - Hover any node to inspect margin/border/padding/content boxes, Flex/Grid tracks, safe-area insets, and `Contain::LAYOUT | PAINT` boundaries.
   - **Chunk Flash Mode**: Visually highlights every `PaintChunk` per frame — **green = cached reuse**, **red = rebuilt this frame** — making accidental whole-screen rebuilds immediately obvious.
2. **GPU Overdraw, `DamageRect` & 120 Hz Frame Waterfall**:
   - Live wireframes for `DamageRect` partial rasterization regions and `backdrop-filter` radius-$r$ inflation bounds.
   - Rolling 120 Hz frame-time waterfall backed by unified `FrameTelemetry`, highlighting any frame exceeding `8.33 ms` with exact per-stage timings (`Ingress / React / Commit / Project / Prepare / GPU / Present`).
3. **Reactive Signal DAG & Causal Cycle Inspector**:
   - Interactive dependency view (`Signal → Memo → ListView → Node`) showing which `WriteCx` mutation triggered a `CycleReceipt`, which memos hit early cutoff, and which bindings updated.
4. **Human + AI Agent Parity**:
   - Every DevTools widget queries the exact same `octara-inspect` RPC schema used by `octara inspect`, `octara audit`, and coding agents — guaranteeing identical causal ground truth for both humans and AI assistants.

---

## 3. Zero-Config Multi-Platform Packaging (`octara bundle`)

A single declarative `octara.toml` alongside `Cargo.toml` drives all Tier-1 release bundles, automatically invoking `octara modules merge` across the dependency graph:

| Target | Command | Output Artifacts & Automated Steps |
| --- | --- | --- |
| **macOS** (`arm64` Apple Silicon) | `octara bundle macos` | `.app` + `.dmg`: merges all `octara-module.toml` plists/entitlements/frameworks (`LSMinimumSystemVersion = 15.4`), generates `.icns` / `Assets.car`, embeds AOT `.metallib`, supports optional `codesign` & `notarytool` hooks |
| **iOS** (`arm64`) | `octara bundle ios` / `octara run ios` | `.app` + `.ipa`: enforces `MinimumOSVersion = 18.4`, `UIApplicationSceneManifest`, and ProMotion `CADisplayLink` plist; `octara run ios` auto-boots Simulator or deploys to connected device |
| **Linux** | `octara bundle linux` | `.desktop` + `AppImage` / `.deb`: bundles icons, XDG Portal declarations, and AOT SPIR-V (zero default `wgpu` / `naga`) |
| **Web** | `octara bundle web` | `wasm-bindgen` + `wasm-opt -Oz` + `web-headers.json` (COOP/COEP) + optional PWA manifest + font subsetting & lazy asset splitting |

---

## 4. Deterministic Repro Bundles (`.octara-repro`) — AI-Native Verification Moat

Leveraging Octara's zero-`thread_local!`, explicit `VirtualClock`, serializable 4-channel input, and deterministic `HostEngine` / CPU Reference Renderer:

1. **One-Click Capture**:
   - Triggered manually from the DevTools HUD (**"Capture Repro"**), CLI (`octara inspect record`), or automatically on a frame-budget violation / diagnostic trip.
   - Emits a compact, self-contained `.octara-repro` archive containing:
     - Initial `RestartState` + window viewport/scale/system preferences;
     - Deterministic `VirtualClock` seed & PRNG state;
     - Exact timestamped 4-channel input stream (`Pointer`, `Key`, `Ime`, `System`) and recorded module mock responses;
     - Reference `FrameTelemetry` & final expected pixel/layout digest.
2. **Instant Headless Replay & CI Regression Gate**:
   - `octara replay bug.octara-repro` replays the exact bug deterministically in milliseconds on a headless CPU thread (`cargo test`), with zero flakiness and zero OS windowing dependencies.
   - Coding agents and engineers share the exact same `.octara-repro` artifact to reproduce, fix, and permanently lock visual/layout/120 Hz regressions in CI.

---

## 5. `0.1.0` Acceptance Gates

| Gate | Target |
| --- | --- |
| `octara dev` incremental Rust edit → restarted window ready | `≤ 1.5 s` on Apple Silicon (warm `target/`, hardlink staging, `MTLBinaryArchive` hit) |
| Live Theme / Tier-2 WGSL Shader patch latency | `≤ 50 ms` without process restart |
| Release binary DevTools overhead | `0 bytes` (compiled out completely when `devtools` feature is disabled) |
| `octara bundle` Tier-1 matrix | Produces runnable, verified artifacts for macOS `.app`/`.dmg`, iOS `.app`, Linux `AppImage`/`.deb`, and optimized Web bundle from one `octara.toml` |
| `.octara-repro` determinism | `100%` bit-identical layout, cycle receipts, and CPU reference pixels across repeated headless replays |
