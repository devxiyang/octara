# 22 — Unified Scroll Architecture, Analytic Compositor Tracks & 2D Native Virtual Viewport (`0.0.12`)

> **Design premise**: Zero historical baggage, zero dual-path virtualizers (Flex spacers are retired completely), zero `thread_local!`, zero hardcoded 60 Hz frame intervals.
> **North star**: Unify input pacing, scroll session ownership, cross-platform scroll physics, `PaintScene` analytic sampling, 2D-ready native virtual slots, and reactive block flattening into four orthogonal, DST-deterministic mechanisms that deliver Apple-native 120/144 Hz scroll fidelity and zero-hitch rich-content lists (such as AI thread transcripts, code editors, tables, and feeds) across macOS, iOS, Linux, and Web.

---

## 1. Architectural Diagnosis (`Octara 0.0.11` Baseline)

Code audit of `0.0.11` alongside real-app M4 testing on long variable-height chat transcripts (`Octoii` Thread Messages) identified two systemic root causes: **fragmented scroll ownership** and **Flex-coupled virtualization**.

### 1.1 Fragmented Scroll State & Input Pacing
1. **Three disconnected scroll state machines**:
   - Wheel dispatch in `octara-runtime/src/cycle.rs` discards `WheelPhase` (`Direct` vs `Momentum` vs `Discrete`), re-runs `hit_test(pos)` on every event (allowing nested code blocks to hijack an active momentum gesture), and hard-clamps at scroll edges with zero rubber-band bounce.
   - Touch overscroll in `octara-runtime/src/cycle/scroll.rs` handles only `TouchScrollIntent`, has no velocity tracker or fling deceleration on release, hardcodes `const STEP = Duration::from_millis(16)`, and its `overscroll_offset` is not routed into `PaintCompiler`'s `ScrollPlacement`.
   - Programmatic smooth scrolling in `octara-pipeline/src/motion/mod.rs` owns a separate `ScrollMotion` map whose `next_frame()` hardcodes `1.0 / 60.0` — capping rebound and glide animations to 60 Hz even on 120/144 Hz displays.
2. **Uncoalesced drag input & cold-start lag**:
   - While `Wheel` and hover `PointerMove` enter `FrameInput` coalescing in `octara-host-native/src/shell.rs`, scrollbar thumb dragging and pointer dragging arrive as `PlatformEvent::Pointer { phase: Moved }`, bypassing `FrameInput` and synchronously calling `drain_commands()` on every raw mouse sample (125–1000 Hz), repeatedly thrashing layout and virtual row mounting within a single frame.
   - When a window is `Idle` (display clock paused), the first scroll event arms the clock and waits for the next VSync tick before dispatching and drawing, adding half to a full frame of initial "stickiness".

### 1.2 Flex-Coupled Virtualization & Scope-Bound Data Caches
1. **Per-pixel Reactive wakeups**: `VirtualRows` in `ui/octara/src/view/list.rs` subscribes directly to `Signal<Vec2>` scroll offsets, waking `plan()` on every sub-pixel scroll delta even when the visible row range has not changed.
2. **Flex Spacer coupling & double-pass commits**: Virtualization uses `leading`, `trailing`, and `gap` spacer nodes inside a Flex column. Changing `leading.height` dirties container topology and reflows surviving sibling rows; newly mounted rows transition `geometry` from `None` to `Some`, triggering `refresh_current_structure()` and a second commit/layout pass in the same cycle.
3. **Eager destroy, fixed row overscan & unbounded synchronous mounts**: Overscan is measured in fixed row count (`overscan: 4`) rather than velocity-aware pixels. Leaving overscan immediately calls `Retirement::Destroy`, discarding the row's `Scope` and its `octara-markdown` AST/syntax-highlight caches; crossing several heavy messages in one frame mounts them all synchronously without a frame budget.
4. **Giant single-row messages**: In rich AI transcripts, a single turn can span 3,000–15,000 pt (multiple code blocks, tables, diffs). Turn-level virtualization forces the entire turn to mount and shape at once as soon as 1 px enters the viewport.
5. **Variable-height thumb drift**: Uniform `estimated_row_height` causes large extent jumps when scrolling upward from a `follow_tail` bottom position, mutating `scale = scroll / travel` mid-drag and destabilizing scrollbar thumb tracking.

---

## 2. Long-Term Layered Architecture (Four Orthogonal Mechanisms)

Every mechanism strictly obeys `tools/check_layers.py` (`L0 Model` → `L1 Tree/Runtime` → `L2 Octara/Markdown` → `L3 Pipeline/Render/Hosts`), preserves zero `thread_local!`, uses `Copy` handles in `ReactiveWorld`, and remains 100% deterministic under `VirtualClock`.

```mermaid
flowchart TB
    subgraph L0["Layer 0 · octara-model (Pure Value IR · Serializable · DST)"]
        M1["ScrollPolicy · ScrollState · ScrollTrack<br/>offset · overscroll(Vec2) · velocity(Vec2) · activity"]
        M2["VirtualExtent(Size) · SlotOrigin(Point)<br/>2D-ready sparse viewport protocol"]
    end

    subgraph L1["Layer 1 · octara-tree & octara-runtime (Domain-Agnostic Kernel)"]
        R1["Unified ScrollEngine + Pluggable ScrollPhysics<br/>Session Latching · RubberBand · Fling · Progress-Locked Thumb"]
        R2["ScrollWindowSubscription<br/>Thresholded deadband observer (Lists · Sticky · FAB · Infinite)"]
        R3["Reactive List: ReadList::flat_map (flatten.rs)<br/>O(k log n) incremental outer-to-inner block flattening"]
    end

    subgraph L2["Layer 2 · octara & octara-markdown (Composable Views & Data Caches)"]
        V1["VirtualList v2 (4 Decoupled Modules)<br/>ExtentIndex · ViewportPlanner · ResidencyPool · MountScheduler"]
        V2["Scope-Independent DocumentCache (Send + Sync LRU)<br/>Parsed AST + Highlighted Spans + QoS Background Prefetch"]
    end

    subgraph L3["Layer 3 · Pipeline, Render, Native & Web Hosts"]
        H1["Unified FrameInput<br/>All continuous inputs coalesced + Idle cold-start lead frame"]
        H2["Native: 2D VirtualSlots Layout + PaintScene Analytic ScrollTrack<br/>Valid Horizon contract · Compositor-only SpatialTable updates"]
        H3["Web: translate3d + contain DOM mapping · Native scroll sync"]
    end

    M1 --> R1 --> H2
    M1 --> R2 --> V1
    M2 --> V1 --> H2
    M2 --> H3
    R3 --> V1
    V2 -. "PrefetchHint" .- V1
    H1 --> R1
```

---

## 3. Mechanism 1 — Unified Scroll Model, `ScrollEngine` & Pluggable `ScrollPhysics` (L0 + L1)

Input normalization, session ownership, scroll physics, and visual presentation are separated into distinct, single-owner layers.

### 3.1 Layer 0 Pure Value IR (`octara-model::scroll`)
1. **`ScrollPolicy`** (authored on any scrollport via `El::scroll_policy(...)`):
   - `axes: ScrollAxes` (`X`, `Y`, `Both`).
   - `overscroll: OverscrollBehavior` (`PlatformDefault`, `Bounce`, `Clamp`). Default resolves to `Bounce` on macOS/iOS and `Clamp` on Linux/X11/Wayland (Web delegates to native browser behavior).
   - `chaining: ScrollChaining` (`Parent`, `Stop` — equivalent to CSS `overscroll-behavior: contain`).
   - `anchor: ScrollAnchorPolicy` (`None`, `MaintainFirstVisible`, `FollowTail { threshold_px: f32 }`).
   - The `follow_tail()` and `maintain_scroll_anchor(bool)` modifiers set the anchor in declaration order. Ordinary and virtual scrollports use the same policy.
   - `snap: Option<ScrollSnap>` (extensible hook for paging carousels, sheets, and wheels without altering core scroll state).
2. **`ScrollSlot` (Single Source of Truth in `octara-tree`)**:
   - Replaces ad-hoc 1D `overscroll_offset: f32` with complete 2D state:
     - `offset: Vec2` — clamped logical scroll position.
     - `overscroll: Vec2` — 2D visual rubber-band displacement.
     - `velocity: Vec2` — instantaneous logical velocity (`pt/s`), readable by physics, virtual lookahead, and velocity-gated placeholders.
     - `activity: ScrollActivity` (`Idle`, `DirectDrag`, `ThumbDrag`, `Momentum`, `Rebounding`, `Programmatic`).
     - `requested: Option<(u64, Vec2)>` & `clamped: bool`.
     - `follow_tail_active: bool` records whether the authored `FollowTail` policy is currently engaged.
   - `RuntimeOp::UpdateScroll` carries a request, a geometry resolution, or a motion sample. Motion samples preserve pending requests and clamp results.
3. **`ScrollTrack` (Closed-Form Analytic Motion)**:
   - Pure value enum serializable for DST:
     - `Spring { origin: Vec2, target: Vec2, velocity: Vec2, params: Spring, start_s: f64 }` (rubber-band rebound, discrete wheel glide, programmatic scroll).
     - `Decay { origin: Vec2, velocity: Vec2, rate_per_ms: f64, start_s: f64 }` (exponential fling deceleration, `r = 0.998 / ms` matching `UIScrollView`).
   - Closed-form `sample(t) -> (Vec2, Vec2)` (position + velocity) and closed-form boundary/threshold crossing solver `crossing_time(bounds) -> Option<f64>`.

### 3.2 Layer 1 Authoritative `ScrollEngine` (`octara-runtime`)
Replaces wheel scrolling in `cycle.rs`, `cycle/scroll.rs`, and `pipeline/motion/mod.rs::ScrollMotion` with one unified, deterministic state machine:

1. **Scroll Session Latching & Axis Locking**:
   - `ActiveScrollSession { target: NodeId, axis_lock: Option<Axis>, mode, started_at }`.
   - On `WheelPhase::Direct(Start)` (or `TouchScrollPhase::Start`), resolve the target scrollport once (respecting `ScrollChaining`) and latch onto it through `Direct(Move)` → `Direct(End)` → `Momentum(Start/Move/End/Cancel)`. Passing over nested scrollable code blocks or cards during momentum never hijacks the active session.
   - `Direct(Start)` on a rebounding or coasting scrollport immediately interrupts the active `ScrollTrack` at exact `now`, seamlessly transferring residual state into the new gesture.
2. **Pluggable `ScrollPhysics` Trait + Built-In `PlatformScrollPhysics`**:
   - **Trackpad (`WheelPhase::Direct` + `Momentum`)**:
     - In-bounds: honors OS-supplied deltas directly so macOS trackpad feel matches native AppKit.
     - Out-of-bounds (`Bounce`): applies Apple's nonlinear rubber-band resistance:
       $$R(x, d) = \frac{c \cdot x \cdot d}{d + c \cdot x}, \quad c = 0.55$$
       where $x$ is raw over-drag distance and $d$ is viewport extent along the axis.
     - On `Direct(End)` without momentum, or when `Momentum` strikes a scroll edge with residual velocity $v$: transitions cleanly to a `ScrollTrack::Spring` rebound (absorbing $v$ into the elastic stretch before settling back to `0`).
   - **Touch & Content Hand-Pan (`TouchScroll`)**:
     - Uses a fixed-window (`100 ms`) least-squares `VelocityTracker` to estimate release velocity cleanly even under jittery samples.
     - On `End`: launches `ScrollTrack::Decay` (`0.998 / ms`), handing off smoothly into rubber-band `Spring` if the trajectory crosses `[0, max]`. Any touch contact stops coasting immediately.
   - **Discrete Mouse Wheel (`WheelPhase::Discrete`)**:
     - Retargets a short critically-damped `ScrollTrack::Spring` (~90 ms, or instant when `reduced_motion` or policy disables smoothing), eliminating harsh 32 pt stair-stepping.
   - **Unified Scrollbar Thumb Drag (`ScrollActivity::ThumbDrag { anchor_ratio }`)**:
     - Scrollbar interaction is unified into `ScrollEngine` rather than a separate side channel.
     - **Progress-Locked Dragging**: on thumb press, locks the pointer-to-progress mapping $p \in [0, 1]$ (`offset = p * max_scroll`). While dragging across unmeasured variable-height regions, `ExtentIndex` updates `max_scroll` underneath without yanking the thumb away from the user's cursor.
3. **Zero Fixed-FPS Assumptions**:
   - Every deadline and integration step uses exact monotonic timestamps (`now: Duration`) and the host's live `frame_interval` (`6.94 ms` at 144 Hz, `8.33 ms` at 120 Hz, `16.67 ms` at 60 Hz). All hardcoded `16 ms` and `1.0 / 60.0` constants are deleted.
4. **Web Host Compatibility**:
   - On `octara-host-web`, browser-native scroll containers emit `HostReply::ScrollChanged` directly into `ScrollSlot`, keeping Web `.wasm` free of duplicate physics overhead while preserving identical `ScrollPolicy` and `ScrollState` semantics.

---

## 4. Mechanism 2 — Continuous Input Coalescing, Thresholded Subscriptions & `PaintScene` Analytic `ScrollTrack` (L1 + L3)

### 4.1 Unified Continuous Input Pacing (`octara-host-native`)
1. **Single `FrameInput` Coalescing Policy**:
   - Classify all high-frequency continuous inputs together: hover `PointerMove`, active drag/thumb-drag/touch-scroll `PointerMove`, same-phase/same-direction `Wheel`, and continuous `Gesture` (`Pinch`/`Rotate`).
   - Coalesce continuous packets to one dispatch per `FrameClockTick`; flush immediately on discrete edges (`PointerDown`, `PointerUp`, `Key`, `WheelPhase` transitions).
   - Remove the synchronous `drain_commands(os)` on non-touch `PointerPhase::Moved` in `shell.rs` (only initiate system drag-out when an actual `StartDragOut` command is staged).
2. **Zero-Latency Cold-Start Lead Frame**:
   - When a window is `Idle` (display clock paused and no in-flight GPU draw) and receives the first continuous scroll/drag packet of a gesture, dispatch and submit the lead frame immediately while simultaneously activating `DisplayClock` to pace frames `2..N` at native refresh cadence.

### 4.2 Thresholded Scroll Subscriptions (`ScrollWindowSubscription` in `octara-runtime`)
Add a general L1 observer primitive alongside `observe_scroll`:
```rust
pub struct ScrollWindow {
    pub min: Vec2,
    pub max: Vec2,
}
```
- Any subscriber (virtual viewport, sticky header, "Scroll to Bottom" button, infinite-scroll history loader) registers a safe deadband `[min, max]` on a scrollport.
- During scroll commits, `WindowRuntime` evaluates `offset` against `[min, max]` in `O(1)`.
- While `offset` remains inside the deadband, **zero Signals are dirtied and zero Reactive observers wake**. More than 90% of steady scrolling frames skip `VirtualList::plan()` completely.

### 4.3 `PaintScene` Analytic `ScrollTrack` & the `Valid Horizon` Contract (`octara-pipeline` → `octara-render-metal` / `octara-render`)
Scrolling animations (`Decay` fling, `Spring` rubber-band rebound, `Glide` discrete wheel, programmatic scroll) are promoted to first-class analytic tracks in `PaintScene`, structurally identical to `NodeMotion`:

1. **The `Valid Horizon` Invariant**:
   When `NativeEngine::project` freezes a `PaintScene`, each active `ScrollTrack` carries an exact **`horizon_time: f64`**:
   $$\text{horizon\_time} = \min\big(t_{\text{boundary}},\ t_{\text{deadband\_exit}},\ t_{\text{rest}}\big)$$
   where:
   - $t_{\text{boundary}}$ is the closed-form time the trajectory hits `0` or `max_scroll` (requiring `Decay → Rebound` transition),
   - $t_{\text{deadband\_exit}}$ is the closed-form time the trajectory crosses any registered `ScrollWindowSubscription` boundary (requiring new virtual rows to mount),
   - $t_{\text{rest}}$ is the time velocity/displacement settles below rest tolerance (`< 0.25 pt`).
2. **Compositor-Only Sampling (`t < horizon_time`)**:
   - `HostWindow::draw` samples `PaintScene::sample(DisplayPulse.target)` directly at the exact glass scanout target timestamp — **zero Reactive runs, zero Tree writes, zero Layout, zero Text, zero PaintNode recompilation**.
   - `ScrollPlacement.offset` applies `-(offset + overscroll)` directly to the 16–32 B GPU `SpatialTable` entry and updates scrollbar thumb translation in a single Metal/wgpu command buffer (`< 0.1–0.2 ms` CPU).
3. **Exact Synchronization (`t >= horizon_time` or Interrupting Input)**:
   - At `horizon_time` (scheduled via runtime deadline), or immediately at `Ingress` upon any pointer/key/wheel input, `ScrollEngine` evaluates `track.sample(now)` using the exact same closed-form equation and writes the reconciled `ScrollSlot` back into `Tree` **before** `hit_test(pos)`.
   - Guarantees **0 px discrepancy** between rendered glass position, tap-to-stop hit-testing, accessibility bounds, and DST `VirtualClock` replay.

---

## 5. Mechanism 3 — 2D-Ready Native `VirtualSlots` Protocol & `VirtualList v2` (L0 + L1 + L2 + L3)

### 5.1 Engine-Level 2D `VirtualSlots` (Zero Flex Spacers, Zero Dual Path)
Flex spacers (`leading`, `trailing`, `gap`) and the hidden `VIRTUAL_SCROLL_ANCHOR` node hack are retired completely.

1. **Sparse ECS Side Tables (`octara-tree`)**:
   - On a virtual scrollport container: `VirtualExtent { content_size: Size }` (16 B, allocated only for virtual containers).
   - On each resident child: `SlotOrigin(Point)` (8 B, allocated only for resident virtual items; 0 B on normal nodes).
   - Modeling the protocol as **2D (`Size` + `Point`)** costs nothing extra today while permanently supporting vertical lists, horizontal carousels/timelines, 2D grids/masonry, spreadsheets, and infinite canvases without future kernel changes.
2. **Isolated Native Layout (`octara-pipeline::layout`)**:
   - `LayoutKernel` recognizes containers carrying `VirtualExtent`:
     - Container `scrollable_overflow_rect` is set directly from `VirtualExtent.content_size` (`O(1)`).
     - Each resident child is laid out independently at `(origin.x, origin.y)` constrained by the container's cross-axis client size, with implicit **`Contain::LAYOUT | Contain::PAINT`** isolation.
   - **Zero sibling ripple**: Mounting, unmounting, or resizing item `#42` never alters surviving siblings' local coordinates, `LayoutBox`, `PaintNode`, or `DrawingCache`.
   - **Single-pass exact anchor reconciliation**: When a resident row's measured size changes by $\Delta$, `ExtentIndex` updates `VirtualExtent`, shifts affected `SlotOrigin`s, and applies `ScrollSlot.offset += Δ` atomically inside the same projection round — zero spacer thrash, zero double-pass flicker.
3. **Web Host Mapping (`octara-host-web`)**:
   - Container maps to `position: relative` with an inner extent sizing element (`width`, `height = content_size`).
   - Resident children map to `position: absolute; top: 0; left: 0; transform: translate3d(x, y, 0); contain: layout style paint` — zero custom JS layout overhead and zero `.wasm` bloat.

### 5.2 `VirtualList v2` — Four Decoupled Modules (`ui/octara/src/view/list/`)
`virtual_each` keeps its ergonomic public entry point while its internals are structured into four reusable modules:

1. **`ExtentIndex` (Geometry Oracle & Cross-Route Memory)**:
   - Wraps `SumTree<K>` with:
     - Optional `estimate_height: Box<dyn Fn(&K, &T) -> f32>` for `O(1)` content-aware initial sizing (e.g., line/block heuristics reducing initial error from 20× to < 20%).
     - Optional injectable **`ExtentCache`** — a first-class **`Copy` handle in `ReactiveWorld`** storing `(Key, width_bucket) → measured_height` plus saved scroll anchor/offset. Switching between Thread A and Thread B in an app restores exact scroll position and heights with **0 jump and 0 re-measurement** (and zero `thread_local!`).
2. **`ViewportPlanner` (Velocity-Aware Pixel Windowing)**:
   - Replaces fixed row counts (`overscan: 4`) with **pixel bands**:
     - **`VisibleBand`**: `[scroll_y, scroll_y + viewport_h]` — hard priority.
     - **`PrefetchBand`**: asymmetric pixel buffer biased in the direction of `scroll.velocity.y` (e.g., at rest `0.5× viewport` each side; during fast downward scroll, `1.5× viewport` ahead and `0.25×` behind).
   - Emits both the next **`ScrollWindow` deadband** (fed to Mechanism 2) and **`PrefetchHint(keys)`** (fed to Mechanism 4).
3. **`ResidencyPool` (3-State Lifecycle)**:
   - Transitions items across `Active` → `Parked` → `Evicted`:
     - **`Active`**: resident in `Tree` with `SlotOrigin`, painted and hit-testable.
     - **`Parked`**: bounded LRU keep-alive pool (default e.g. `park_capacity: 12`, opt-out for items hosting live native views/airspace). Detached from active painting/hit-testing while preserving its retained `Tree` subtree and `Scope` so minor back-and-forth scrolling re-attaches in `O(1)` with zero rebuild.
     - **`Evicted`**: retired via `Retirement::Destroy`; measured extent stays in `ExtentCache` and pure parsed data stays in `DocumentCache`.
4. **`MountScheduler` (Deterministic Frame-Budgeted Mounting)**:
   - Mounts `VisibleBand` items first; throttles `PrefetchBand` mounts to a per-frame budget:
     - Native production: `MountBudget::Time(0.4 * frame_interval)` (~2.8 ms at 144 Hz, ~6.5 ms at 60 Hz).
     - DST testing: `MountBudget::Items(n)` for 100% deterministic replay.
   - Overflowing prefetch mounts resume cleanly on the next frame clock tick.
   - **Velocity-Gated Placeholder (Optional)**: when `|velocity| > fast_fling_threshold` (e.g., rapid thumb scrubbing across 50 heavy messages), apps may supply a lightweight `placeholder` builder (header/skeleton at exact cached or estimated height) that automatically hydrates to full rich content as velocity drops below threshold.

---

## 6. Mechanism 4 — Reactive Block Flattening & Scope-Independent Data Caching (L1 + L2)

Core crates remain completely agnostic to chat messages or Markdown; instead, two general primitives eliminate "giant single-row" hitches cleanly.

### 6.1 General Incremental `ReadList::flat_map` (`octara-runtime/src/graph/list/flatten.rs`)
- Projects `ReadList<OuterK, OuterT>` into `ReadList<(OuterK, InnerK), Block>` inside the unified topological Delta DAG:
  - Adding/removing an outer item inserts/removes only its child block slice in `O(k log n)`.
  - Updating an outer item (e.g., streaming AI token append on the last paragraph of message #47) diffs only that outer item's block sequence and emits `Update((msg_47, last_block))` or `Insert((msg_47, new_block))` in `O(1)` — zero rebuild of earlier turns or earlier blocks of the same turn.
- Works identically for AI transcripts (`Turn → [Header, ParagraphGroup, CodeBlockChunk, ToolCard, DiffHunk]`), file diff viewers (`FileDiff → [Header, Hunk]`), grouped data tables (`Section → [Header, Rows]`), and log viewers.
- Optional `LogicalGroupKey` metadata preserves seamless cross-block selection and `SmartCopy` (via `virtual_each_with_copy`).

### 6.2 Scope-Independent `octara-markdown::DocumentCache`, Thread-Safe Text Pre-Shaping & QoS Prefetch
- **Markdown AST & Syntax Highlighting (`octara-markdown::DocumentCache`)**:
  - Decouple pure immutable computation (**parsed Markdown AST + syntax-highlighted `StyledSpans`**, `Send + Sync`) from UI `Scope` lifetimes.
  - Store results in a thread-safe LRU `DocumentCache` keyed by `(ContentHash, ThemeKey, ParseOptions)` — automatically provided per window by default and shareable across windows/routes via `cx.provide(cache)`.
  - Evicting and re-mounting a row (or switching threads) hits `DocumentCache` in `O(1)` with **zero re-parsing and zero re-highlighting**.
- **Thread-Safe Background Text Pre-Shaping (`octara-pipeline::text`)**:
  - Decompose `render/octara-pipeline/src/text/mod.rs` into focused submodules (`font_registry`, `shape_cache`, `document`, `editor_metrics`).
  - Share an immutable `Arc<FontRegistry>` and a `Send + Sync` content-addressed `ShapeCache` (`ShapeKey → Arc<ShapedParagraph>`) so background QoS workers can pre-shape paragraphs (Parley/HarfBuzz + line-breaking) off the main thread without blocking the UI loop.
- **Unified QoS Prefetch Pipeline**:
  - Wire `ViewportPlanner`'s `PrefetchHint(keys)` into `TaskCx::background` QoS workers so upcoming off-screen blocks are parsed, syntax-highlighted, and text-shaped off the main thread before entering `VisibleBand` — eliminating cold thread-switch and fast-fling shaping stalls.

---

## 7. Core Engine Structural Hygiene & Unified Observability (Wave S4)

Wave S4 consolidates the core engine before the `0.1.0` API freeze:

1. **Canonical scroll state**
   - `ScrollPolicy.anchor` controls anchoring for every scrollport. `ScrollSlot` owns the requested target and reports two-axis state through `ScrollUpdate` and `ScrollState`.
2. **Shared rendering plans (`octara-render::plan`)**
   - `octara-render::plan` owns device-free `AtlasAllocator` (Skyline bin-packing, LRU tile eviction, dirty uploads), sample resolution, redraw decisions, pass planning, and transition history. Metal and `wgpu` consume the shared plan as thin command encoders.
3. **Focused modules**
   - `octara-runtime/src/cycle.rs` drives ingress, React, commit, projection, and publication; `cycle/` holds scroll, pointer, editor, accessibility, host, commit, projection, and publication logic.
   - `octara-tree/src/editor/` holds document, selection, undo, and command logic. `octara/src/view/el.rs` + `view/el/*` define the fluent builder, and `view/mount.rs` handles element mounting.
4. **Scope-owned view state (`octara/src/view`)**
   - `WindowRuntime` manages node, sibling, and region handles through scoped generational arenas (`0 Rc`, `0 RefCell` in production view mounting). A mounted handle resolves only while its scope and node are valid, including when a virtual row is parked.
5. **Native FFI boundaries (`octara-host-native`)**
   - Private wrappers in `octara-host-native/src/os/` tie GPU surfaces and module registrations to the host window lifetime, with explicit `// SAFETY:` invariants and zero `unsafe` in platform-neutral shell orchestration.
6. **Unified `FrameTelemetry` & four-platform parity (`octara-model` + `octara-inspect`)**
   - The bounded [Inspector frame history](06-inspect-dst-release-migration.md#12-frame-telemetry) reports ingress, React, commit, projection, publication, layout, text, paint, encode, GPU, and presentation timings, along with causal rounds, input coalescing, display ticks, virtual slot residency, and renderer work where observable. Native Metal, Native `wgpu`, Web DOM, and DST Headless each advertise their available measurements.

---

## 8. Phased Delivery Plan & Acceptance Gates (`0.0.12`)

Each wave builds strictly on the prior wave with zero throwaway code and independent gates:

| Wave | Scope | Mandatory Acceptance Gates |
| :--- | :--- | :--- |
| **Wave S1 · Unified Scroll Engine & Compositor Tracks** | `L0 ScrollPolicy/State/Track`; `L1 ScrollEngine` + `ScrollPhysics` + `ScrollWindowSubscription` + unified thumb drag; `L3 FrameInput` drag coalescing + cold-start lead frame + `PaintScene` analytic `ScrollTrack` (`Valid Horizon`) + GPU `SpatialTable` overscroll; delete all `16 ms` / `1/60 s` hardcoding. | - DST tests: scroll latching over nested scrollports, rubber-band resistance & momentum impact rebound, touch velocity tracker + `0.998/ms` fling + tap-to-stop `0 px` hit-test alignment, progress-locked thumb drag under dynamic extent changes, deadband zero-wakeup proof.<br>- Hardware (M4 60 Hz + 144 Hz): 1000 Hz thumb drag coalesces to 1 dispatch/VSync; pure scroll/rebound frames run at native 144 Hz with **0 Reactive/Layout work** and **CPU < 0.25 ms/frame**; cold-start first-frame latency reduced by ≥ 0.5 frame. |
| **Wave S2 · 2D Native `VirtualSlots` & `VirtualList v2`** | `L0/L1/L3 VirtualExtent(Size)` + `SlotOrigin(Point)` sparse ECS tables & isolated `LayoutKernel` slot layout; Web `translate3d + contain`; delete Flex spacers & `VIRTUAL_SCROLL_ANCHOR`; `L2 ExtentIndex` (`estimate_height` + `ExtentCache`), `ViewportPlanner` (pixel bands + deadband), `ResidencyPool` (3-state LRU), `MountScheduler` (budgeted mount + velocity placeholder). | - `check_layout_cache` oracle green for virtual slot mount/unmount/resize/anchor shifts.<br>- DST performance gate: mounting/unmounting 1 virtual row touches **0 surviving sibling layouts** and **0 surviving sibling `PaintNode`s**; 90%+ steady scroll frames emit **0 `VirtualList::plan()` calls**.<br>- Web (`wasm32-unknown-unknown`) passes with zero new crate dependencies.<br>- Thread switch round-trip restores exact heights/offset with `0 pt` jump. |
| **Wave S3 · `ReadList::flat_map`, `DocumentCache` & Background Text Pre-Shaping** | `L1 octara-runtime::graph::list::flatten`; `L2 octara-markdown::DocumentCache` (`Send + Sync` LRU); `L3a octara-pipeline::text` modular split + `Arc<FontRegistry>` + `Send + Sync` `ShapeCache` wired to `PrefetchHint` QoS workers; cross-block selection & `SmartCopy` parity. | - DST tests: streaming append to tail block of a 100-turn flattened transcript dirties only `1` block (`O(1)`); cross-block selection/copy across unmounted blocks exact; background pre-shape hits `ShapeCache` with `0` main-thread re-shapes.<br>- Real-hardware M4 benchmark (50-turn rich Markdown/code transcript with 5,000+ pt turns): steady 120/144 Hz fling & thumb-scrub with **0 frame drops > 1 VSync**, **0 re-parse/re-highlight** on reverse scroll / thread return, and measurable heavy-thread switch CPU drop. |
| **Wave S4 · Core Engine Hygiene, Atlas Deduplication & `FrameTelemetry`** | Lift `AtlasAllocator` & shared pass planning into `octara-render::plan` (deduplicating `octara-render` & `octara-render-metal`); decompose `cycle.rs`, `editor.rs`, `el.rs`; replace `Rc<RefCell>` view handles in `octara/src/view` with Arena `Copy` handles; audit/tighten `octara-host-native` FFI wrappers; add unified `FrameTelemetry` ring buffer in `octara-model` / `octara-inspect` + four-platform parity check. | - Zero duplicate Skyline atlas implementations between `octara-render` and `octara-render-metal`; Metal vs `wgpu` vs CPU pixel parity tests 100% green.<br>- `octara` view mounting has **0 `Rc`** and **0 `RefCell`**; no core engine orchestrator file exceeds modular boundaries.<br>- `FrameTelemetry` reports real per-stage timings + work counts via `octara-inspect` in both DST and live Metal/wgpu runs.<br>- All cross-cutting gates green with zero regressions. |

### Cross-Cutting Gates (All Waves)
- `python3 tools/check_layers.py` passes with zero new upward dependencies and zero authoring facade bypasses.
- `cargo clippy --workspace --all-targets -- -D warnings`, full workspace tests, iOS Simulator, Linux, and both Wasm variants pass.
- Apple default dependency tree remains strictly **0 `winit`**, **0 `TaffyTree`**, **0 `wgpu`/`naga`**, **0 `tokio`/`reqwest`/`arboard`/`icu_locale`**.
