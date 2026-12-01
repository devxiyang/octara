---
name: octara
description: "Build, inspect, audit, test, and package native or Web UI with the Octara Rust framework and `octara` CLI: views, reactive state, Kit controls, Phosphor icons, streaming Markdown, platform modules, headless tests, live inspection, and diagnostics. Use whenever code uses `octara` crates (`use octara::prelude::*`), touches Octara views/tests, runs `octara` CLI workflows, or hits an Octara diagnostic code (such as STALE_TARGET or LAYOUT_LOOP)."
license: MIT OR Apache-2.0
---

# Build, inspect, and ship apps with Octara

Start with the [Getting Started guide](references/start-here.md). Prefer the `octara` CLI over guessing APIs, manually wiring harnesses, or hand-checking UI states—it reads the exact crate versions in the current workspace.

## Use the `octara` CLI first

Declare the app entry point in the library crate’s `Cargo.toml` (`[package.metadata.octara] entry = "my_app::startup"`, returning `AppDefinition`) so every CLI workflow works out of the box:

- **Discover exact APIs & diagnostics**
  - `octara vocab` — list the prelude; `octara vocab <name> [--json]` — print exact signatures, import paths, tokens, springs, and definitions from the project’s dependencies.
  - `octara explain [CODE] [--json]` — explain any diagnostic code (`STALE_TARGET`, `LAYOUT_LOOP`, etc.) or paste a panic/error line to decode it.
  - `octara skill install` — install/refresh this skill and generate a local [API index by module](references/api/index.md) matched to the project’s exact dependencies.
- **Verify, audit, and drive UI (headless & live)**
  - `octara check -p my-app [--json]` — check runtime diagnostics and frame settling across light/dark themes and phone/desktop sizes.
  - `octara audit -p my-app [--json]` (or `--connect SOCKET`) — detect text clipping, missing accessible names, and invalid focus targets with `provenance.file` and `provenance.line` (exit code 1 on errors).
  - `octara inspect -p my-app [--json]` (or `--connect SOCKET --receipt FILE`) — inspect the semantic tree, geometry, and frame progress; `octara inspect repro` captures reproduction archives.
  - `octara launch -p my-app --socket SOCKET --receipt FILE` — launch the native host with an Inspector Unix socket and a SHA-256 build receipt.
  - `octara run -p my-app` (or `--connect SOCKET --require-build FILE [--script FILE]`) — drive interactive `octara.inspect/2` sessions (`list_windows`, `observe`, `act`, `painted` screenshot captures).
  - `octara replay` — rebuild and verify a deterministic reproduction archive.
- **Develop, deploy, and package**
  - `octara dev -p my-app` — live rebuild and relaunch with persisted state (`--web` for local Wasm dev server, `--ios` for the booted iOS Simulator).
  - `octara run ios -p my-app [--simulator | --device <id>]` — build and deploy directly to an iOS Simulator or physical device.
  - `octara modules merge` — merge declarative `octara-module.toml` metadata from dependencies into Apple plists, entitlements, framework lists, and Web headers.
  - `octara bundle <macos|ios|linux|web> -p my-app [--out-dir DIR]` — package platform apps and assets.
  - `octara web` / `octara release` — publish standalone Web builds or prepare signed native resource packages.

## Compose views and reactive state

- Write views as ordinary Rust functions; annotate components with short, purpose-specific `#[ui]` functions so `octara inspect` and `octara audit` report exact source provenance.
- Declare windows with `AppDefinition` and `WindowDefinition`. Put semantic roles, accessible labels, and handlers on interactive nodes, and use `El::select_none()` on non-selectable UI labels.
- Chain typed `Styled` methods (`.gap_2().rounded_md().bg_surface()`), `.when(cond, |s| ...)` for conditional styles, `.dark(|s| ...)` for color-scheme overrides, and `.style_with(|r, s| ...)` for reactive styles. Numeric values are logical pixels; use `sp(...)`, `FontSizeToken`, `ColorToken`, and `Radius` for theme tokens.
- Group fixed heterogeneous children with `.child((a, b, c))` and homogeneous collections with `.children(iter)`.
- Use `BuildCx` to create signals, memos, collections, and tasks; `ReadCx` for tracked reads; `WriteCx` for mutations; `cx.read(|r| ...)` for one-time untracked reads. Controlled widgets take a copyable `Binding<T>` (from a signal or `cx.binding(read, write)`).
- Persist restartable state with `cx.persisted(key, init)` and a state schema. Give dynamic lists stable domain keys (`StateList::read_only()`, `cx.derive_list`, and keyed `each`).
- Apply `.contain_content()` for layout/paint containment or `.contain_strict()` to isolate intrinsic sizing as well.

## Kit controls, Headless, Themes, and Phosphor Icons

- Use `octara-kit` for ready-made themed controls (`button(label).sm().primary()`, `icon_button`, `switch`, `segmented`, `empty_state`, `command_palette`, `kbd`, `slider`, `progress`, etc.) and customize sub-parts via style slots (`.style_track(...)`, `.style_thumb(...)`, `.style_input(...)`, `.style_title(...)`, `.icon_size(...)`, etc.). Look up any control’s slots with `octara vocab <ControlName>`.
- Provide `build.provide(KitLocale::zh_cn())` (or another locale) to localize Kit controls in scope.
- Build custom controls by pairing behavior from `octara_kit::headless` (`Choice`, `SelectionModel`, `PopupOptions`, virtualized `.render(...)` pickers) with themed styling from `octara_kit::theme::parts`.
- Use `octara-icons` for built-in MIT-licensed **Phosphor Icons** (`PhosphorIcon` in `IconWeight::Regular` and `IconWeight::Fill` via `.to_icon()`, `.filled()`, `.weight(...)`, `by_name`, `by_name_with_weight`, and `search`). Icons inherit the active text color.

## Rich text, streaming Markdown, and Composer

- Use `markdown_with(build, source, MarkdownConfig::chat())` for rich Markdown, or share an `Arc<dyn MarkdownRenderer>` in scope. `TextBuffer` supports incremental appends with block caching.
- Use `markdown_stream` for streaming model output (respects reduced motion by default; tune reactively via `MarkdownConfig::streaming_effects_with`). Customize code/chart blocks with `BlockSlotRenderer`, update link pills with `LinkPillContent`, and embed measured attachments with `InlinePill::attachment`.
- Enable `octara-markdown` features `math` (vector `$...$` / `$$...$$` with copyable TeX source) and `composer` (`MarkdownComposer` with caret-anchored `Completion` popups, atomic mentions, and `editor_with_completion_row`).

## Window chrome, input, gestures, and platform modules

- Build custom title bars with `cx.window_chrome()`, `window_drag_region(true)`, and `cx.window_geometry()`. Persist window bounds via `WindowOptions::persistence_key`. Configure `WindowPresentation::level` (macOS/X11), `WindowOptions::non_activating_panel` (AppKit), and `WindowPresentation::status_bar` (iOS) with `level_with` / `status_bar_with`.
- Declare menus with `cx.menus` and keyboard chords with `cx.on_chord` sharing the same commands.
- Use `input()` / `textarea()`, `TextInput::submit_on_enter()` + `on_submit(...)`, and `observe_composition` for IME-safe editing (`on_key` handles non-composing keys; host adapters use `octara::EditorEvent` and `EditorCommand`).
- Handle touch and pointer interactions with `.on_gesture(...)`, `.scroll_dismisses_keyboard(...)`, `PullToRefresh`, `TextInput` keyboard traits, `.text_direction(...)`, `El::on_drag_start` / `El::draggable`, and `ServiceRequest::WriteClipboard { items }`.
- Load native images with `image_source(ImageSource::File(path.into()))` (on Linux, supply a `MediaTransport` via `NativeAppOptions::with_media_transport` for HTTP fetches).
- Add typed platform capabilities via `octara::module` packages (`octara-webview`, `octara-video`, `octara-picker`, `octara-haptics`, `octara-secure-store`, `octara-notifications`, `octara-desktop-shell`, etc.) registered with `AppDefinition::with_module`. Use each module’s `mock()` in headless tests (disable default features to omit platform bindings).
- Register custom native views with `NativeViewFactory`, mount them with `typed_native_view`, communicate via `WriteCx::send_typed_native_command` / `El::on_typed_native`, and opt overlays into `AirspacePolicy::SnapshotOnOcclude` when needed. Set manifest variables in `octara.toml` and run `octara modules merge` before bundling.

## Headless testing and live verification loop

Keep the app library (`my-app`, depending on `octara` and dev-depending on `octara-inspect`) separate from the native launcher (`my-app-desktop`, depending on `my-app` and `octara-host-native` and calling `octara_host_native::run_app(my_app::startup())`):

- Run `cargo test -p my-app` with `HeadlessDriver::launch(startup())` for fast CPU-rendered tests with zero native GPU dependencies (verify with `cargo tree -p my-app`). Use `App::dispatch` / `App::advance_to` when driving the runtime directly (`Result<CycleReceipt, AppError>`).
- Give interactive test nodes a stable `test_id`.
- For live native verification:
  1. Run `octara check -p my-app` and `octara audit -p my-app --json`.
  2. Launch with `octara launch -p my-app --socket SOCKET --receipt FILE` (use a fresh socket + receipt after every source change; Cargo rebuilds do not replace an already-staged running process).
  3. Drive with `octara run --connect SOCKET --require-build FILE` using one `octara.inspect/2` JSON line per request (`list_windows` → `observe` → `act` passing the snapshot’s `target` verbatim; look up payloads with `octara vocab AgentRequest` and `octara vocab AgentAction`).
  4. Verify `delivery`, `progress.settled`, `progress.committed_frame`, and `progress.presented_frame`, then confirm state with a follow-up `observe` (or a `painted` capture for pixels). On `STALE_TARGET`, re-observe before retrying.
- Native hosts render with direct Metal + unified `CADisplayLink` on macOS and iOS (`wgpu` feature optional on Apple, default on Linux) and DOM/WebGPU on Web. Use Release builds when measuring frame timing.

## Fast debug and test builds

Set `opt-level = 2` for external dependencies in the workspace root `Cargo.toml` while keeping workspace members at `opt-level = 0`:

```toml
[profile.dev.package."*"]
opt-level = 2

[profile.test.package."*"]
opt-level = 2
```

`octara` CLI copies the root `[profile.*]` tables into generated standalone harnesses, where your app crate counts as an external dependency; add `[profile.dev.package.my-app] opt-level = 0` if you want unoptimized debug builds for your app crate there too.
