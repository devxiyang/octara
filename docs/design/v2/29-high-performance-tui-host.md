# Spec 29 — High-Performance 120 Hz Terminal Host (`octara-host-tui`)

> **Status**: Long-term architectural specification (additive Layer-3c host, post-`0.0.15` / `0.1.0`)
>
> **Companion Specs**: [Spec 02](02-reactive-runtime.md) (`HostEngine` SPI), [Spec 03](03-tree-microkernel.md) (`TreeDelta`, `InteractionArbiter`, `EditorSession`), [Spec 18](18-native-layout-and-spatial-kernel.md) (`LayoutKernel`), [Spec 28](28-hardware-native-kernel-and-algorithmic-ceilings.md) (`FrameBump`, power-of-2 cache-line discipline)
>
> **Premise**: Zero changes to Layer 0–2 (`octara-model`, `octara-tree`, `octara-runtime`, `octara`, `octara-headless`, `octara-markdown`), zero GPU/font dependencies, zero 1980s VT100 legacy fallback paths, and zero per-cell heap allocations.

---

## 1. Architectural Fit: Layer-3c `HostEngine`

Because Octara strictly isolates reactive state, sparse ECS topology, interaction arbitration, logical editing, and `octara-headless` behavior from platform rendering, a high-performance terminal host plugs directly into **Layer 3** alongside Native and Web:

```text
Layer 0–2 (100% Shared, Zero Platform Deps)
  octara-model · octara-tree · octara-runtime · octara · octara-headless · octara-markdown
        │
        ├── Layer 3a: octara-host-native  (Metal / Vulkan / DX12 + AppKit / UIKit / Wayland / X11)
        ├── Layer 3b: octara-host-web     (Delta-First Browser DOM + opt-in WebGPU)
        └── Layer 3c: octara-host-tui     (16 B Cell Grid + SIMD Diff + DEC 2026 ANSI Stream)
```

### Key Advantages Over Traditional TUI Frameworks
1. **Fine-Grained Reactive Updates (`TreeDelta`)**: Unlike immediate-mode TUIs (full tree rebuild every tick) or React-based TUIs (Virtual DOM diffing overhead), `octara-host-tui` re-layouts and re-rasterizes only dirty subtrees.
2. **Full GUI-Grade Interaction Kernel Out of the Box**: Focus rings, tab navigation, keyboard/mouse/wheel/drag arbitration (`InteractionArbiter`), multiline undo/selection editing (`EditorSession`), and `VirtualList v2` work identically in the terminal.
3. **First-Class DST & `octara-inspect` Verification**: Terminal apps (including AI coding CLI agents) inherit deterministic virtual-clock simulation, seed replay, and exact cell-grid snapshot testing.
4. **Tiny Footprint**: Links zero GPU, shader, font-shaping, or rasterizer crates (`no octara-render`, `no parley`, `no swash`, `no metal`/`wgpu`) — targeting **2–4 MB release binaries** and 1–2 second incremental rebuilds.

---

## 2. Prerequisite: Decoupling `LayoutKernel` from `Parley`

Currently `octara-pipeline` bundles `LayoutKernel` together with `Parley`, `PaintCompiler`, and `AccessKit`. To keep `octara-host-tui` completely font-free:
- Gate text shaping and native paint behind default features on `octara-pipeline` (or extract a thin `octara-layout` crate) so `octara-host-tui` depends strictly on the pure Flexbox/Grid `LayoutKernel` plus a pluggable `CellTextMeasure` trait implemented in ~50 lines via `unicode-width` and `unicode-segmentation`.
- All terminal layout executes in **integer cell coordinates (`1 col × 1 row`)** — eliminating subpixel rounding jitter completely.

---

## 3. Hardware-Native Cell Grid & SIMD Diff Engine

Applying [Spec 28](28-hardware-native-kernel-and-algorithmic-ceilings.md)'s power-of-2 cache-line and zero-allocation discipline eliminates the per-cell `String` heap churn that bottlenecks conventional TUI engines:

### 3.1 Exact 16-Byte `Cell` (`#[repr(C)]`, 8 Cells per 128 B Cache Line)
```rust
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    /// Bit 31 == 0: inline Unicode scalar (`char`, bits 0..21).
    /// Bit 31 == 1: 31-bit index into the per-frame `FrameBump` grapheme arena
    ///              (for multi-codepoint emoji, ZWJ sequences, combining marks).
    pub grapheme: u32,
    /// Packed 24-bit TrueColor RGB + 8-bit color mode (Default / Indexed256 / TrueColor).
    pub fg: u32,
    /// Packed 24-bit TrueColor RGB + 8-bit color mode (Transparent / Default / Indexed256 / TrueColor).
    pub bg: u32,
    /// Style flags: bold, italic, dim, underline, curly-underline, strikethrough,
    /// reverse, blink, wide-lead, wide-continuation.
    pub attrs: u16,
    /// Internal raster/damage flags.
    pub flags: u16,
}

const _: () = assert!(size_of::<Cell>() == 16);
```
- A massive `200 × 60` (`12,000`-cell) 4K terminal viewport occupies only **`192 KiB`** — completely resident inside L2 cache with **zero per-cell heap allocations**.

### 3.2 SIMD Double-Buffer Diff & Single-Syscall ANSI Emitter
1. **Dirty-Row Short-Circuit**: `TreeDelta` marks touched terminal rows in a compact `u64` row bitmask (`dirty_rows`); untouched rows skip cell rasterization completely.
2. **128-Bit SIMD Diff (`prev_buf` vs `curr_buf`)**: Compares `Cell` rows via NEON/SSE `128-bit` lane equality (`< 15 µs` across 12,000 cells) to extract minimal contiguous changed spans.
3. **Single-`write(fd)` Buffered Stream (`FrameBump`)**:
   - Tracks running SGR state (`last_fg`, `last_bg`, `last_attrs`) so consecutive cells with identical styling emit **0 escape bytes**.
   - Elides redundant cursor moves on adjacent columns and emits `ECH` / `REP` run-length escapes for blank/repeated spans.
   - Flushes the entire frame in **1 `write(fd)` syscall** — sustaining **120–240 Hz streaming AI Markdown at `< 0.2 ms` CPU**.

---

## 4. Modern Zero-Flicker Terminal Protocol Stack

`octara-host-tui` targets modern GPU-accelerated and standard UTF-8 TrueColor terminals (Ghostty, Kitty, WezTerm, Alacritty, iTerm2, Windows Terminal, VS Code Terminal, tmux/screen passthrough) with zero 1980s VT100 cruft:

1. **DEC Mode 2026 Synchronized Output (`\x1b[?2026h` … `\x1b[?2026l`)**: Wraps every frame flush in an atomic terminal transaction — eliminating mid-frame tearing and cursor flicker completely.
2. **Kitty Keyboard Protocol (`CSI u`)**: Unambiguous modifier and release reporting (`Ctrl+Enter`, `Shift+Tab`, `Cmd+K`, key-up) mapped directly into Octara's 4-channel `InputEvent`.
3. **Rich Terminal I/O**: SGR-Pixels Mouse (`1006` / `1016`), Bracketed Paste (`2004`), Focus Events (`1004`), OSC 52 Clipboard, and clean raw-mode / panic-hook terminal restoration (`Drop` guard).
4. **Dual Viewport Modes**:
   - **`TuiViewport::AltScreen`** (`\x1b[?1049h`): Fullscreen applications (dashboards, editors, split-pane tools).
   - **`TuiViewport::InlineScrollback`**: First-class AI CLI agent mode — renders a live, reactive bottom composer & status area while committing finalized streaming output cleanly into the terminal's native scrollback history (preserving native copy/paste and scrollback search).
5. **Optional Inline Graphics**: Kitty Graphics Protocol (and optional Sixel) adapter so `Image` nodes render crisply inside modern terminals without breaking cell layout.

---

## 5. Ergonomics & `Theme::terminal()` Adaptation

Terminal cells have an approximate `1:2` aspect ratio (`~8×16 px`), so naive pixel division produces unreadable layouts. Instead:
- **`DisplayMode::Terminal` & `Theme::terminal()`**:
  - `border_radius > 0` automatically selects rounded Unicode box-drawing borders (`╭─╮│╰─╯`); `border_radius == 0` selects crisp single/heavy/double lines (`┌─┐` / `┏━┓` / `╔═╗`).
  - Elevation shadows degrade cleanly to border contrast or subtle dim background stepping.
  - Semantic spacing tokens quantize to integer cell units (`0`, `1`, `2` cols/rows).
- **100% Shared Application Core**: Desktop/Mobile apps (`Octoii Desktop`) and Terminal CLI agents (`Octoii CLI`) share the exact same `Store`s, `StreamSignal`s, `octara-markdown` streaming pipeline, `octara-headless` state machines, and DST verification suites while customizing only presentation density where appropriate.

---

## 6. Phased Delivery & Hard Verification Gates

`octara-host-tui` is strictly additive and does not block `0.0.13`–`0.0.15` native GPU or OS-module milestones:
- **Target Window**: Post-`0.0.15` / `0.1.0` (immediately after `LayoutKernel` is feature-decoupled from `Parley`).
- **Hard Gates**:
  1. `tools/check_layers.py` enforces Layer-3c isolation (`octara-host-tui` depends only on `octara`, `octara-pipeline` layout-only, and pure terminal I/O — `0` GPU/font/render crates).
  2. Deterministic DST `MockTerminal` oracle verifies exact cell-grid equivalence, zero-flicker DEC 2026 framing, Kitty `CSI u` + mouse + bracketed paste routing, and `InlineScrollback` cursor integrity.
  3. Benchmark gate: 120 Hz streaming Markdown + interactive composer at **`≤ 0.2 ms` p95 CPU**, **`0` per-cell heap allocations**, and **1 `write()` syscall per frame**.
