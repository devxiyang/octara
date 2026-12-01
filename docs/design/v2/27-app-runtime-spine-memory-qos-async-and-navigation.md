# Spec 27 — App Runtime Spine: Memory Pressure, QoS Workers, Async Resources & Navigation

> **Design premise**: Zero historical baggage, zero third-party async-runtime lock-in (`tokio`-free core), zero OOM surprises on iOS/Web, and strict micro-kernel separation (`octara-tree` / `octara-runtime` stay tiny and target-agnostic).  
> **Goal**: Close the remaining production application-lifecycle seams across Tier-1 platforms: unified `MemoryPressure` & deterministic cache eviction, compiled Asset loading, a single QoS-tiered native worker pool, reactive `Resource` / `StreamSignal` async primitives, and core OS Deep-Link / Single-Instance ingress paired with an optional declarative `Router`.

---

## 1. Unified `MemoryPressure`, Cache Budgets & Asset Pipeline

In `0.0.12`, memory ceilings are hardcoded independently across crates (`ShapeCache` `32 MiB`, retained `Canvas` `32 MiB`, glyph/image atlas page limits, `DocumentCache`, `ResidencyPool`, and decoded image caches) with no central OS pressure response. On iOS (Jetsam) and long-running multi-window desktop sessions, uncoordinated caches risk sudden process termination.

### 1.1 `SystemEvent::MemoryPressure` & Deterministic Eviction Priority
All platform hosts emit a unified `MemoryPressure` signal:
- **macOS**: `DISPATCH_SOURCE_TYPE_MEMORYPRESSURE` (`NORMAL` / `WARN` / `CRITICAL`);
- **iOS**: `UIApplicationDidReceiveMemoryWarningNotification` + `UISceneDidEnterBackgroundNotification`;
- **Linux**: PSI / cgroup memory pressure events (when available);
- **Web**: `visibilitychange` (background tab throttling).

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MemoryPressure {
    Normal,
    Warning,
    Critical,
}
```

`CacheBudget` expresses normal, warning, and critical capacity in each cache's own units. The application coordinator trims registered CPU caches in priority order and dispatches the same pressure to each device owner, which reclaims render plans, atlas arrays, and unreferenced GPU allocations at a command boundary.

1. **`Normal`** restores ordinary capacity. On real-time hosts, maintenance checks a 0.15 ms deadline and permits at most 16 steps per pass. Deterministic hosts use the fixed step allowance.
2. **`Warning`** reclaims discardable plans, document ASTs, shape layouts, and decoded bitmaps toward half of their normal capacity.
3. **`Critical`** reclaims cold plans, parked rows, unpinned atlas arrays, transient blur textures, and empty chunk-pool pages. In-flight commands and active views retain their resources. The hosts map background memory demand to this level and restore `Normal` on recovery.

### 1.2 Declarative Asset Pipeline (Zero Wasm / Launch Bloat)
To prevent `include_bytes!` from inflating `.wasm` bundles or iOS cold launch:
- `octara.toml` declares `[assets]` directories (fonts, raster images, SVGs, static shaders). `octara modules merge` stages their contents under `assets/`, and `octara web publish --app-root` includes them in the content-addressed release.
- **`AssetHandle`** provides a uniform, lazy, DPI-aware handle across platforms:
  - **Native**: Memory-mapped or async file reads from the `.app` / Linux bundle resource root decoded on the `Utility` QoS worker;
  - **Web**: Cache-hashed URL fetch + `createImageBitmap` / FontFace API streaming (zero base64/inline bloat in `.wasm`).

---

## 2. Unified QoS-Tiered Native Worker Pool & Reactive Async Primitives

### 2.1 Single QoS-Tiered Worker Pool (Preventing Thread Explosion)
Rather than separate thread pools for parallel layout (Spec 25), background text pre-shaping (`0.0.12`), media decoding (`octara-host-native`), and `TaskCx::background`, native hosts share **one bounded, QoS-aware worker pool** (zero `tokio` dependency):

| QoS Class | OS Thread Mapping | Permitted Workloads |
| --- | --- | --- |
| **`UserInteractive`** | Apple `QOS_CLASS_USER_INTERACTIVE` (P-cores) / Linux high-priority | Spec 25 parallel `Contain::LAYOUT` subtree layout & Live Resize line-breaking |
| **`Utility`** | Apple `QOS_CLASS_UTILITY` / Linux normal | Image/SVG decoding, `PrefetchHint` background text shaping, `DocumentCache` Markdown/syntax parsing |
| **`Background`** | Apple `QOS_CLASS_BACKGROUND` (E-cores) / Linux `SCHED_IDLE` / nice | Index building, `MTLBinaryArchive` / `VkPipelineCache` disk persistence, telemetry log compaction |

- **Off-Thread Lazy-Free (`lazy_drop`, Redis `UNLINK` Pattern)**: Retiring large subtrees, switching heavy chat threads, or evicting bulk `PaintChunk` / `DocumentCache` / `Arc<Shape>` collections detaches ownership in `O(1)` on the main thread and pushes the payload onto the `Background` QoS E-core drop queue so `dealloc()` / allocator lock contention never causes frame drops on tab/thread switch (runs inline under DST and single-threaded Wasm).
- **Cache-Line Padded Queues & Budgeted Eviction**: Per-worker queue heads and counters use `#[repr(C, align(128))]` (`CachePadded<T>`) to prevent Apple Silicon 128-byte false sharing. Normal maintenance uses bounded candidate searches, and pressure events can reclaim discardable entries in one pass.
- **DST & Web Guarantees**: Under `VirtualClock` / deterministic test mode, all three QoS queues execute deterministically via a single-threaded reproducible scheduler. On single-threaded Wasm (`octara-host-web`), the native QoS thread pool is omitted and `TaskCx` / `Resource` / `StreamSignal` execute directly on browser microtasks with an identical authoring API.

### 2.2 Scope-Bound `Resource<T, E>` & Incremental `StreamSignal<T>` (`octara-runtime`)
Built directly on top of `TaskCx` and the existing `TypedSlab` reactive DAG (zero `Rc`, all handles `Copy`):
- **`Resource<T, E>`** owns a reactive async query created with `cx.resource(source_memo, |param, task| async move { ... })`.
  - The owning scope cancels a pending attempt on disposal. A key change or explicit refresh cancels the current attempt and starts another.
  - `ResourceState<T, E>` exposes `Loading`, `Refreshing(T)`, `Ready(T)`, and `Error { error, previous }`. Equal keys share the current attempt.
- **`StreamSignal<T>` and `TextBuffer`** accept incremental appends from `TaskCx`. Typed stream readers keep independent cursors and borrow only the tail they need.
  - Contiguous storage doubles up to `1 MiB` and reserves an additional `1 MiB` above that threshold. Text consumers can continue reading incremental UTF-8 edits for rendering and Spec 25's GPU `TextRevealTrack`.

---

## 3. OS Deep-Link / Single-Instance Ingress & Optional Declarative `Router`

### 3.1 Core OS Ingress (`octara-model` + `octara-host-*`)
URL opening and single-instance handoff are OS lifecycle primitives and belong strictly in core `SystemEvent`:
- **`SystemEvent::OpenUrl(UrlPayload)`**:
  - **macOS**: `NSApplicationDelegate::application:openURLs:` + Universal Links (`NSUserActivity`);
  - **iOS**: `UISceneDelegate::scene:openURLContexts:` + `continueUserActivity`;
  - **Linux**: `.desktop` custom scheme + D-Bus single-instance activation forwarding to the running primary process;
  - **Web**: Initial `window.location` + `History API` `popstate` events.
- **`octara.toml` `[schemes]`**: `octara modules merge` adds macOS/iOS `CFBundleURLTypes` and Universal Link associated domains, and emits the Linux `MimeType=x-scheme-handler/...` desktop-entry declaration for the package.

### 3.2 Optional Declarative `Router<R>` (`octara`)
To keep `octara-runtime` minimal, typed navigation lives above Layer 1 as a lightweight reactive layer:
- `Router::new` or `Router::persisted` binds a typed navigator and a `RouteCodec<R>` in the window's build scope. `WebApp::bind_history` mirrors the router's navigation into browser history.
- Window scopes can also register `BuildCx::on_open_url` handlers directly. A live preferred window wins, followed by the menu window and the first window. Startup URLs wait until the first window has mounted.
- Native navigation stack transitions wired directly into Spec 25's **`Gesture → Spring` `CompositorSlot`** (including iOS interactive left-edge swipe-back gesture with live velocity handoff);
- Declarative leave-guards (`before_leave`) integrating seamlessly with Web `beforeunload` and native close-confirmation prompts;
- Persists active route state automatically inside `RestartState` across `octara dev` reloads and process restarts.
