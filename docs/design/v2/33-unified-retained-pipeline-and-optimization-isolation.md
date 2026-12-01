# Spec 33 — Unified Retained Frame Pipeline

> Companion specs: [23 — Incremental Chunk Renderer](23-incremental-chunk-renderer-and-native-gpu-backends.md), [28 — Hardware Ceilings](28-hardware-native-kernel-and-algorithmic-ceilings.md), [31 — Extension and Wire Contracts](31-extension-spi-and-v1-protocol-contracts.md), and [32 — Render Graph](32-render-graph-compiler-and-silicon-ceilings.md).

## Scene publication

`octara-pipeline` publishes a `FrameScene` containing the logical size, background, immutable chunk manifest, scroll placements, and text reveal samples. The compiler attaches the publication revision, its preceding revision, dirty chunk IDs, and advisory logical damage from the tree's dirty sets. Renderers can apply those bounds when their retained snapshot matches that publication base. Independently sampled placements, reveals, producer resources, and painter order can contribute further damage.

A paint chunk contains ordered, homogeneous primitive runs and explicit control operations for clipping, layers, transitions, custom paint, and native composition. CPU reference rendering, native and WebGPU rendering, print and PDF export, and inspection all consume the same scene. The v1 inspection and repro wire data retain their published schema.

## Preparation and submission

Metal and Vulkan enter the same retained planner with their target geometry and atlas state. The planner walks painter order once. Compatible scroll and reveal placements use compositor control rows. Raster-dependent geometry uses device coordinates. Layer, backdrop, custom paint, transition and native operations participate in the same pass plan.

The planner looks up immutable primitive spans by chunk revision, allocation, placement, clip context, and raster target. An eligible cache hit keeps its packed instances, draw batches, and atlas bindings. A dirty span goes through the same scheduler used for transient paint. Resource samples expand or bind as that scheduler packs GPU instances. Atlas handles referenced by resident spans stay pinned while new samples are prepared.

Each native backend records an ordered packet stream into the pass graph. Its frame uploads contain the transient payloads, control records, and any resident payloads newly admitted to the GPU pool. Resident buffer ranges stay live until the serial GPU queue has completed its readers. The graph orders isolated targets and backdrop reads relative to the parent painter stream.

The GPU worker owns encoding, commit, and asynchronous presentation. Live resize and native airspace updates use the host transaction with epoch validation. Scheduled GPU work remains valid on the serial queue. Command errors, surface changes, and device loss invalidate the affected retained state.

## Optimization and verification

`RenderOptFlags::NONE` establishes the full-raster reference. The production defaults enable independently testable damage, graph aliasing, batching and compaction, layer and backdrop caching, hollow meshes, shader-pass fusion, analytic text, and adaptive pacing, subject to renderer support. Each enabled optimization needs differential pixel coverage against the reference and real-device evidence for its cost.

| Gate | Expected result |
| --- | --- |
| Warm native paint-transition allocation probe | Zero Rust allocator calls per frame in both the host draw and GPU-worker draw |
| Standard sRGB root with glass and opaque output | 4 bytes per pixel in the root target and zero opaque resolve pixels |
| Two FIFO frames in flight | Damage and isolated layer content survive a preceding scheduled frame |
| Cold panel wake and software resize | Open and close within 50 ms, with positive scanout timestamps throughout resize |
| Metal and ARM64 Vulkan validation | Required-GPU suites and supported optimization differential oracles pass |
| Supported targets | Layer and profile checks, strict Clippy, workspace tests, and release performance ceilings pass |

The M4 run at 2560 × 1600 and 60 Hz measured 63.603 ms steady GPU-to-scanout p95 across 90 frames at preferred latency 1. Cold open and close took 48.967 ms and 49.428 ms. The resize sweep recorded 47 positive scanout timestamps and one cancellation across 52 renders. The steady scanout latency target of 47 ms remains open. See the [window and allocation probes](../../../tools/macos-display-clock/README.md).
