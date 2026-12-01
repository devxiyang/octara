# Spec 30 — Clean-Sheet Style Kernel, UI Primitives, Headless & Kit Architecture

> **Status**: Pre-`0.1.0` API-freeze architectural specification (executes as Wave U1–U3 at the start of `0.1.0`, immediately before freezing the `0.1.x` public core API)
>
> **Companion Specs**: [Spec 07](07-app-primitives-and-headless-kit.md) (App Primitives & Kit), [Spec 25](25-cpu-layout-text-ceilings-and-gpu-compositor-motion.md) (`128 B` `CompositorSlot` & Spring), [Spec 26](26-engineering-dx-devtools-bundling-and-repro.md) (`octara-devtools`), [Spec 28](28-hardware-native-kernel-and-algorithmic-ceilings.md) (`EntitySlot`, `FrameBump`, `StyleInternPool`), [Spec 29](29-high-performance-tui-host.md) (`DisplayMode::Terminal`)
>
> **Premise**: Zero backwards compatibility, zero legacy shims, zero dual-syntax tax. Delete the string style utility parser, bloated `~80 B` `StyleProp`, coupled `ResolvedStyle`, 31-field monolithic `ElementProps`, positional-argument `octara-kit` functions, and hardcoded pixel heights outright so `0.1.0` freezes the true 10-year optimal UI stack.

---

## 1. Bottom-Up Four-Layer Redesign Overview

| Layer | Crates | Clean-Sheet `0.1.0` Contract |
| :--- | :--- | :--- |
| **L0 · Style & Theme Kernel** | `octara-model`, `octara-tree::style`, `octara-macros` | `size_of::<StyleProp>() <= 16`; three orthogonal interned handles (`LayoutStyleId`, `VisualStyleId`, `TextStyleId`); zero-heap `Theme` + `MaterialToken` / `MotionToken` / `Density`; short typed `Styled` methods + 8-byte `&'static CompiledStyle` O(1) interning |
| **L1 · Declarative Core Primitives** | `octara::view` | Split `ElementProps` into lean `HotProps` + `Option<Box<RareProps>>` (`70–80%` smaller node construction); universal `Styled + IntoView` across both `El` and every `octara-kit` builder; split 845-line `view/list.rs` into `each` / `virtual_each` / `keyed` |
| **L2 · Headless Behavior & Gestures** | `octara-headless` | Single state contract (`impl Into<Control<T>>` for scalars; `Copy` `XxxState::new(build, ...)` for composites); shared `DismissableLayer` / `FocusScope` / `RovingFocus`; first-class `Draggable`/`Droppable`, `Sortable<K>` (GPU FLIP), `Swipeable`, `Resizable` |
| **L3 · Modern Component Kit** | `octara-kit` | 100% Fluent Builders implementing `Styled + IntoView` (zero 3–6 arg positional functions, zero `_with` split, zero hardcoded `.h(320.0)`/`.max_h(240)`); first-class `Slot` style overrides; `MaterialToken::GlassRegular` + `MotionToken::Snappy` defaults; complete modern essentials (`Kbd`, `Card`, `EmptyState`, `ScrollArea`) |

---

## 2. L0 — Style & Theme Kernel (`octara-model` + `octara-tree::style` + `octara-macros`)

### 2.1 Compact `StyleProp` (`<= 16 B` Compile-Time Invariant)
Previously, cold variants such as `Transform3D(Option<Transform3D>)` (~64–80 B) and `Background(Option<Fill>)` inflated **every** `StyleProp` enum value to ~80 bytes, causing 5× memory bloat across `ElementProps.styles`, `StylePatch`, and static style tables.
- **Hard Invariant**: `const _: () = assert!(size_of::<StyleProp>() <= 16);`
- Move large cold payloads (`Transform3D`, `Gradient`, custom multi-layer `Shadows`, `ScrollPolicy`) behind compact boxed/interned descriptors or `u32` handles so common layout/color/spacing properties pack tightly at `<= 16 B`.

### 2.2 Three Orthogonal Style Interning Pools (`LayoutStyleId` / `VisualStyleId` / `TextStyleId`)
Previously, `ResolvedStyle { layout: LayoutStyle, visual: Visual }` fused layout and visual fields into one hash key, forcing hover/color changes to re-hash 70+ layout fields and polluting L1 caches across Lane 1 (layout) and paint.
- **Replacement**: Three independent `u32` interned handles per node (`12 B` total):
  1. **`LayoutStyleId(u32)`**: Pure Flexbox/Grid/Box geometry. Read exclusively by `LayoutKernel`. Comparing `old_layout_id == new_layout_id` is a **1-cycle integer proof** that a visual/hover/theme change requires zero layout work.
  2. **`VisualStyleId(u32)`**: Pure background, `MaterialToken`, border, radius, ring, shadow, opacity, transform, motion. Never dirtied by layout-only sizing changes.
  3. **`TextStyleId(u32)`**: Inherited typography (`font_size`, `line_height`, `font_weight`, `family`, `letter_spacing`, `text_align`, `wrap`, `tabular_nums`). Ten thousand body text nodes share one L1-resident `TextStyle`.
- Directly feeds `octara-devtools` ([Spec 26](26-engineering-dx-devtools-bundling-and-repro.md)) with clean per-category style provenance.

### 2.3 Zero-Heap `Theme` with `MaterialToken`, `MotionToken`, and `Density`
- Eliminate the 8 heap `Vec<BoxShadow>` allocations inside `Theme` using inline fixed-capacity shadow layers.
- Add three first-class hardware-aware Design Token families:
  - **`MaterialToken`**: `Solid`, `Surface`, `Elevated`, `GlassThin`, `GlassRegular`, `GlassThick`, `GlassChrome` — maps to TBDR + Dual-Kawase Liquid Glass on Apple Silicon / Vulkan, CSS `backdrop-filter` on Web, crisp solid surfaces under `When::ReducedTransparency`, and rounded/single Unicode box borders under `DisplayMode::Terminal` ([Spec 29](29-high-performance-tui-host.md)).
  - **`MotionToken`**: `Instant`, `Tactile`, `Snappy`, `Smooth`, `Color`. The spatial tokens use spring curves and resolve to instant motion under reduced motion. The color token applies to color and opacity.
  - **`Density`**: `Compact` (IDE / dense pro tools), `Default`, `Comfortable` (Touch / Mobile) — scales control heights, padding, and gaps cleanly via scoped `ThemePatch`, eliminating hardcoded pixel heights across `octara-kit`.

### 2.4 Typed `Styled` Methods and `&'static CompiledStyle`
Remove the string style utility macro and its parser. Typed styles support autocomplete, go-to-definition, and reactive values.
- **GPUI-Grade Ultra-Short Strongly Typed `Styled` Methods**:
  - Add ergonomic zero-boilerplate token shorthands alongside orthogonal value methods:
    ```rust
    row()
        .items_center()
        .gap_2()
        .px_3()
        .py_1_5()
        .rounded_md()
        .bg_surface()
        .glass_regular()
        .hover(|s| s.bg_surface_hover())
    ```
  - The same methods take explicit values (`.px(pad)` / `.bg(color)`) in a `.style_with(...)` closure.
- **8-Byte `&'static CompiledStyle` Fast Path**:
  - Reusable static style presets compile to `CompiledStyle { layout_hash: u64, visual_hash: u64, text_hash: u64, layout: &'static [StyleProp], visual: &'static [StyleProp], text: &'static [StyleProp], overrides: &'static [(When, &'static [StyleProp])] }`.
  - Attaching a static preset stores only an **8-byte `&'static CompiledStyle` pointer** on `HotProps` and hits the three orthogonal `StyleInternPool`s in **`O(1)`** with zero per-property copying or re-hashing.

---

## 3. L1 — Declarative Core Primitives (`octara::view`)

### 3.1 `ElementProps` Hot/Rare Split
Previously, `ElementProps` laid out 31 fields inline (`scroll_window`, `copy_formats`, `commands`, `layer`, `portals`, `custom_paint`, `transition_paint`, `native_props`, `drag_drop`, `text_reveal`, `behavior`, `semantics`, etc.), forcing every plain `row()`/`col()`/`text()`/`spacer()` to initialize hundreds of zeroed cold bytes.
- **Replacement**:
  - **`HotProps`**: `content`, `origin`, `flags`, `preset: Option<&'static CompiledStyle>`, `children: SmallVec<[View; 4]>`, `styles: SmallVec<[StyleEntry; 4]>` (with `StyleProp <= 16 B`).
  - **`RareProps`** (`Option<Box<RareProps>>` on `HotProps`): All cold/rare fields (`scroll_*`, `semantics`, `behavior`, `portals`, `layer*`, `custom_paint`, `transition_paint`, `native_props`, `drag_drop`, `commands`, `copy_*`, `text_reveal`, `theme_patch`, `overrides`, `geometry`, `id`, `test_id`).
- Reduces ordinary element construction memory by **70–80%** and aligns cleanly with `octara_kernel::FrameBump` allocation.

### 3.2 Universal `Styled + IntoView` & Modular `view/list/`
- Every `octara-kit` Fluent Builder implements **`Styled + IntoView`**, allowing `.w_full()`, `.mt_2()`, `.flex_1()`, `.glass_regular()`, and event modifiers directly on any component without wrapper elements.
- Decompose the 845-line `ui/octara/src/view/list.rs` into focused submodules (`each.rs`, `virtual_each.rs`, `keyed.rs`, `options.rs`).

---

## 4. L2 — Unified Headless Behavior & Gesture Primitives (`octara-headless`)

### 4.1 Single State Contract
- **Scalar controls** (`Checkbox`, `Switch`, `Toggle`, `Slider`, `NumberField`, `RadioGroup`, `Disclosure`): Accept `impl Into<Control<T>>` (raw initial value, `Signal<T>`, or `Binding<T>`).
- **Composite state machines** (`Dialog`, `Sheet`, `Popover`, `Menu`, `Tabs`, `Combobox`, `Listbox`, `DataTable`, `TreeView`, `Form`, `CommandPalette`, `ToastQueue`): Expose a `Copy` handle `XxxState::new(build, ...)` backed by scope-owned generational arenas (`0 Rc`, `0 RefCell`).
- All part-binder methods (`state.trigger(el)`, `state.content(el)`, `state.item(el, key)`, `state.backdrop(el)`) attach strictly semantics, keyboard/focus/pointer handlers, and `State::*` flags — never layout dimensions or colors.

### 4.2 Shared Overlay Core & First-Class Gesture Primitives
- **Shared Overlay & Focus Core**: Factor `DismissableLayer` (Escape / outside pointer dismiss / nested stack order), `FocusScope` (trap + restore), and `RovingFocus` (arrow/home/end/typeahead) once and reuse across `Dialog`, `Sheet`, `Popover`, `Menu`, `Tabs`, `Toolbar`, and `CommandPalette`.
- **First-Class Spatial & Gesture Primitives**:
  - `Draggable` / `Droppable` (pointer capture, drag threshold, preview ghost, keyboard fallback);
  - `Sortable<K>` (drag-to-reorder wired directly to `FlipMode::Clip` GPU FLIP animations);
  - `Swipeable` (velocity-aware spring detent snapping for `Sheet`/`Drawer` and swipeable list rows);
  - `Resizable` (unified 1D/2D drag handle backing `SplitPane`, `DataTable` column resize, and floating panels).

---

## 5. L3 — Clean-Sheet Fluent Component Kit (`octara-kit`)

### 5.1 100% Fluent Builders (Zero Positional-Argument Hell, Zero Hardcoded Sizes)
Construct components from their primary content or state. Set layout constraints through the fluent builder and let the caller size collection viewports.

```rust
// Concise lowercase constructor aliases returning Fluent Builders that implement Styled + IntoView:
button("Deploy")
    .primary()
    .sm()
    .leading(icon(ROCKET))
    .loading(is_deploying)
    .w_full()
    .on_press(|w| deploy(w))

data_table(state, rows)
    .sort_by(compare_rows)
    .cell(|b, col, key, row| render_cell(b, col, key, row))
    .virtualized(opts)
    .flex_1()
```

### 5.2 Slot Customization & Native-Grade Defaults
- **Slot Styling & Ergonomic Conventions (Locked)**:
  - Lowercase constructors (`button("Deploy")`, `dialog(state)`, `data_table(state, rows)`) return concrete Fluent Builder structs (`Button`, `Dialog`, `DataTable`, also exported for type signatures) that implement `Styled + IntoView`.
  - Root layout/styling attaches directly via `Styled` (`.w_full().mt_2()`); internal sub-parts expose strongly typed `StylePatch` closures (`.style_panel(|s| ...)`, `.style_header(|s| ...)`, `.style_row(|s| ...)`, `.style_backdrop(|s| ...)`).
  - Overlays (`Popover`, `Menu`, `Dialog`, `Sheet`, `CommandPalette`, `ToastViewport`) default to **`MaterialToken::GlassRegular` + `MotionToken::Snappy`**, support `.adaptive_sheet(true)` (centered `Dialog` on wide desktop, draggable bottom `Sheet` on compact/touch viewports), and adapt automatically to `Density`, `When::Touch` (44×44 pt targets), `When::ReducedTransparency`, `When::ReducedMotion`, and `DisplayMode::Terminal`.

### 5.3 Visual Craft & Design-System Foundations
Every `octara-kit` control inherits six engine-native design-craft guarantees out of the box (across built-in `Theme::light()`, `Theme::dark()`, and `Theme::high_contrast()`):
1. **Concentric Radius Law (`Radius::Concentric`)**: Containers (`Card`, `Popover`, `Menu`, `Dialog`) propagate their remaining inner radius (`R_inner = max(R_outer - padding, 2px)`) through scoped `ThemePatch`, keeping nested controls and option rows geometrically concentric automatically.
2. **OKLCH Perceptual Color Derivation & APCA Contrast Guard**: `Theme::with_accent(oklch)` derives perceptually uniform `AccentHover`, `AccentPressed`, `AccentSubtle`, and `AccentBorder` tokens in OKLCH (with native Display P3 gamut on P3 displays) and selects readable `AccentText` via APCA perceptual contrast.
3. **Optical Alignment & Optical Tracking**: `TextScale` carries `(size, line_height, tracking)` (tightening display headings `-0.02em..-0.03em`, opening small uppercase captions `+0.04em`); counters/tables/pickers enable `tabular-nums`; buttons with `.leading(icon)` reduce icon-side padding by ~20% for optical balance; text cells default to `.min_w_0()` to prevent flex overflow blowups.
4. **Physical Light/Dark Surface Elevation**: Light mode pairs soft two-layer ambient shadows with subtle `black/7%` hairline borders; dark mode uses stepped surface luminance plus a crisp `1 px` top inner highlight (`white/8%`) and Fresnel glass edges instead of muddy dark shadows.
5. **Progressive Disclosure & `HapticToken` Hooks**: Secondary row/card actions reveal smoothly on `GroupHover` / `FOCUS_WITHIN`; focus rings appear strictly on `State::FOCUS_VISIBLE`; interactive controls emit optional lightweight `HapticToken::{Selection, ImpactLight, Warning}` hooks wired to `octara-haptics` on touch/haptic devices.
6. **Design Gallery Visual Regression**: Maintain a compact `examples/` `Design Gallery` showcasing all `octara-kit` controls across light/dark, densities, Glass overlays, concentric corners, and `Loading`/`Empty`/`Error` states under Metal and CPU reference rendering.

### 5.4 Default Interaction Motion System (120 Hz GPU `CompositorSlot`, Zero Layout Rebuilds)
All built-in `octara-kit` interaction motion follows four strict physical laws:
1. **Interruptible & velocity-preserving**: Spatial transitions use analytic `Spring` physics in `128 B CompositorSlot` (never rigid fixed-duration `cubic-bezier`), inheriting instantaneous velocity on mid-flight reversal.
2. **Critically damped restraint**: Productivity interactions default to near-critical damping (`ζ = 0.96–1.0`, zero cheap bounce); micro-interactions feel instant (`80–140 ms`), and exits run slightly faster than entrances (`~100 ms`).
3. **100% GPU compositor-only**: Default animations mutate only `CompositorSlot` (`transform`, `clip_rect`, `color_mul`, `reveal_byte_limit`) — never `width`/`height`/`padding` layout properties.
4. **Automatic degradation**: `When::ReducedMotion` collapses spatial motion to `Instant` or `120 ms` cross-fade; `DisplayMode::Terminal` resolves to `Instant`; callers can override per component (`.motion(MotionToken::...)`) or per subtree (`ThemePatch::motion_scale`).

| `MotionToken` | Analytic Physics | Perceived Timing | Default Component Assignments |
| :--- | :--- | :--- | :--- |
| **`Instant`** | Step (`0 ms`) | `0 ms` | `ReducedMotion`, dense table scrolling, TUI |
| **`Tactile`** | Spring (`k=650, ζ=1.0`) | `80–110 ms` | `Button` press `scale(0.97)` (width-locked on `loading`), `Switch` thumb + press stretch, `Checkbox` check `scale(0.6→1.0)`, `Tabs`/`Segmented` shared-element FLIP indicator |
| **`Snappy`** | Spring (`k=420, ζ=0.96`) | `140–180 ms` | `Popover`/`Menu`/`Tooltip`/`Combobox` anchor-aligned `scale(0.96→1.0)` + `4px` shift + fade (same-group `Tooltip` glides with zero hover delay); `Dialog`/`CommandPalette` panel & backdrop |
| **`Smooth`** | Spring (`k=260, ζ=1.0`) | `220–280 ms` | `Sheet`/`Drawer` edge slide & `Swipeable` 1:1 drag + rubber-band + release-velocity detent snap; `Disclosure`/`TreeView` `FlipMode::Clip` expand; `Toast` & `Sortable` GPU FLIP reflow; `Progress` interpolation |
| **`Color`** | Fast ease-out | `120 ms` | Hover background, border highlight, focus ring color, disabled opacity |

- Complete modern community taxonomy:
  - **Actions**: `Button`, `IconButton`, `ToggleButton`, `ButtonGroup`
  - **Inputs & Forms**: `TextField`, `TextArea`, `PasswordField`, `SearchField`, `NumberField`, `Checkbox`, `Switch`, `RadioGroup`, `Select`, `Combobox`, `Slider`, `DatePicker`, `TimePicker`, `ColorPicker`, `FileDropzone`, `Form`, `Field`, `Fieldset`
  - **Data & Layout**: `DataTable`, `TreeView`, `List`, `Card`, `SplitPane`, `ScrollArea`, `Disclosure`, `Separator`, `EmptyState`, `Kbd`
  - **Overlays & Feedback**: `Dialog`, `AlertDialog`, `Sheet`, `Popover`, `Tooltip`, `Menu`, `ContextMenu`, `CommandPalette`, `ToastViewport`, `Progress`, `Spinner`, `Skeleton`, `Badge`, `Chip`, `Avatar`, `Callout`
  - **Navigation**: `Tabs`, `Segmented`, `Breadcrumb`, `Pagination`, `Stepper`

---

## 6. Workspace Code Organization & Module Hygiene

To eliminate the flat 23-crate pileup under `crates/` while preserving every published `crates.io` package name unchanged, `0.1.0` reorganizes the physical workspace into **six strictly layered semantic domains** (enforced automatically by `tools/check_layers.py`):

```text
octara/
├── core/                       # Layer 0–1: platform-independent core (no_std / Wasm-tiny)
│   ├── octara-kernel/          # L0: zero-dep hardware primitives
│   ├── octara-model/           # L0: values, StyleProp (<=16 B), Theme, Diagnostics
│   ├── octara-macros/          # L0: #[ui], #[derive(Store)] (0 naga)
│   ├── octara-shader-compiler/ # L0 (opt): shared WGSL validation and translation
│   ├── octara-shader-macros/   # L0 (opt): target-aware AOT WGSL proc-macro
│   ├── octara-tree/            # L1: Sparse ECS, 3-pool StyleInternPool, TreeDelta, Arbiter
│   └── octara-runtime/         # L1: ReactiveWorld, Cycle, QoS pool, MemoryPressure, Resource
│
├── ui/                         # Layer 2: authoring facade & UI ecosystem
│   ├── octara/                 # Public facade: El (Hot/Rare), short Styled, CompiledStyle, Router
│   ├── octara-headless/        # Pure behavior state machines & gesture primitives
│   ├── octara-kit/             # Clean-sheet Fluent Builder kit (1:1 symmetric with headless)
│   ├── octara-markdown/        # Streaming Markdown & DocumentCache
│   ├── octara-icons/           # Lucide vector icons
│   ├── octara-fonts/           # Bundled fallback fonts
│   └── octara-svg/             # Optional lightweight SVG parser
│
├── render/                     # Layer 3a: layout/paint pipeline & direct GPU backends
│   ├── octara-pipeline/        # Feature-decoupled: layout / text / paint / a11y
│   ├── octara-render/          # Device-free Frame Planning, BandAtlas, Scanline, opt wgpu
│   ├── octara-render-metal/    # Apple Silicon Metal 3.2+
│   ├── octara-render-vulkan/   # Linux / Android Vulkan 1.3
│   ├── octara-render-dx12/     # (0.2.0) Windows 11 DX12 SM 6.6
│   └── octara-gpu/             # GpuBackend, SurfaceSession, async capture
│
├── hosts/                      # Layer 3b: multi-platform HostEngine implementations
│   ├── octara-host-native/     # AppKit, UIKit, Wayland, X11, (0.2.0 Win32 / Android)
│   ├── octara-host-web/        # Delta-First DOM + opt WebGPU
│   └── octara-host-tui/        # (0.2.0) 120 Hz 16 B-Cell DEC-2026 terminal host
│
├── modules/                    # Optional OS & hardware modules (SPI-7, pure-Rust mock())
│   └── octara-{storage,secure-store,network,notifications,desktop-shell,share,webview,picker,haptics,video,biometrics,audio,camera,location}/
│
├── tooling/                    # Layer 4: inspection, DevTools, signed delivery & CLI
│   ├── octara-inspect/         # AgentCommand, DST/Replay, protocol bridge
│   ├── octara-devtools/        # Optional debug-only native HUD and companion window
│   ├── octara-release/         # Ed25519 signed packets & crash-safe rollback
│   └── octara-cli/             # octara dev / bundle / audit / modules / vocab / skill
│
└── apps/ · examples/ · docs/ · tools/
```

### 6.1 1:1 Domain Symmetry Between `octara-headless` and `octara-kit`
Both crates mirror identical domain folders and per-component filenames so behavior and presentation map 1:1 without guesswork:
- `ui/octara-headless/src/{core, gesture, action, input, data, overlay, nav}/<component>.rs`
- `ui/octara-kit/src/{theme, action, input, data, overlay, nav}/<component>.rs`

### 6.2 Module Hygiene Gates (`tools/check_layers.py`)
- **Single-file size cap**: Handwritten production `.rs` files target a **400-line soft limit / 600-line hard limit** (exempting generated/static data tables such as `octara-icons/src/lucide.rs` and test files). Decompose oversized legacy files (`octara-model/src/paint.rs`, `octara-model/src/theme.rs`, `octara/src/view/list.rs`) during Wave U0–U2. The checker records the remaining over-limit files with their maximum line counts and assigned cleanup waves.
- **Pipeline feature decoupling**: Split `octara-pipeline` into clean Cargo features (`default = ["layout", "text", "paint", "a11y"]`) so `octara-host-tui` ([Spec 29](29-high-performance-tui-host.md)) consumes pure `layout` without Parley, Swash, Fontique, HarfRust, or AccessKit. The `layout` feature exposes `LayoutKernel` and the host-supplied `TextMeasure` interface. Native `text` extends layout with shaping, `paint` composes shaped content into native frames, and `a11y` projects those frames into AccessKit.

---

## 7. Execution Plan (`0.1.0` Waves U0–U3, Pre-Freeze)

1. **Wave U0 — Workspace 6-Domain Reorganization & Hygiene Gates**: Move workspace crates into `core/`, `ui/`, `render/`, `hosts/`, `modules/`, `tooling/` (preserving all published crate names), upgrade `tools/check_layers.py` for directory-based layer validation + 600-line cap, and feature-decouple `octara-pipeline` (`layout` / `text` / `paint` / `a11y`).
2. **Wave U1 — Style & Theme Kernel**: Enforce `size_of::<StyleProp>() <= 16`, split `LayoutStyleId` / `VisualStyleId` / `TextStyleId`, zero-heap `Theme` + `MaterialToken` / `MotionToken` / `Density`, remove the string utility parser and ship short typed `Styled` methods + `&'static CompiledStyle`, and decompose `octara-model/src/{paint,theme}.rs`.
3. **Wave U2 — Lean `ElementProps` & Unified `octara-headless`**: Split `HotProps` + `Option<Box<RareProps>>`, decompose `view/list.rs`, reorganize `octara-headless` into `{core, gesture, action, input, data, overlay, nav}`, unify state contract + shared `DismissableLayer` / `FocusScope` / `RovingFocus` + `Draggable` / `Sortable` / `Swipeable` / `Resizable`.
4. **Wave U3 — Clean-Sheet Fluent `octara-kit`**: Reorganize `octara-kit` 1:1 with `octara-headless` (`{theme, action, input, data, overlay, nav}`), replace all positional-arg Kit functions with Fluent Builders (`Styled + IntoView`), eliminate hardcoded `.h(320.0)`/`.max_h(240)`, add `Kbd` / `Card` / `EmptyState` / `ScrollArea` and `MaterialToken::GlassRegular` defaults, update all examples/apps/tests, and freeze the `0.1.0` public core API.
