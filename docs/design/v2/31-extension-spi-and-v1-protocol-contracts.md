# Spec 31 — Public extension SPIs and v1 protocol contracts

## Scoped compute and indirect rendering

A Tier-3 `CustomPass` can carry a `CustomComputePass` via `with_compute`. The descriptor contains three nonzero workgroup counts and an optional `IndirectDrawSpec`. It is copied into the existing Metal, Vulkan, or wgpu callback scope and is available through `compute_spec()`.

`IndirectDrawSpec` identifies one extension-owned buffer slot and a byte offset aligned to four bytes. Non-indexed arguments occupy 16 bytes in vertex count, instance count, first vertex, and first instance order. Indexed arguments occupy 20 bytes in index count, instance count, first index, signed base vertex, and first instance order.

Implement `octara_render::compute::ComputePassRecorder` for the scoped adapter and call `record_compute_pass`. The helper validates workgroup limits and the argument range before dispatching. The adapter binds pipelines and resources, synchronizes compute writes before indirect argument reads, and records the optional draw into the Tier-3 target. Resources must remain valid through submission. Metal and Vulkan callbacks can return a `PaintFallback`. Use `WgpuPassEncoder::try_new` to return the same fallback from wgpu. On retained passes, publish a new paint input or program when output changes. A cached pass may skip its callback.

## Borrowed documents and grid extents

`ExternalTextSource` describes a revisioned UTF-8 snapshot with an exact byte length. Each lookup returns the absolute byte offset and a borrowed slice that covers the requested byte. Providers keep bytes and chunk boundaries stable for the borrow. `external_text_chunks` walks a half-open byte range as borrowed slices and reports an invalid range or inconsistent chunk. Editing, storage, and collaborative synchronization remain with the provider.

`ExternalExtentSource` supplies cumulative logical-pixel offsets for each axis at ranks zero through `len` inclusive. Offsets start at zero and are finite and nondecreasing. Publish a new revision whenever membership or offsets change. `external_extent_range` uses two binary searches to find the candidate ranks for a half-open viewport. Equal boundaries can represent zero-sized rows or columns. The Octara facade's `external_extent_window` returns row and column ranges plus the logical content size for sparse layout. Providers can use a prefix index, a constant extent formula, or any equivalent storage behind the same contract.

## Theme packs and token overlays

`ThemePack::theme` returns a complete `Theme` for the requested scheme. Use `Theme::oklch_color` for gamut-mapped colors, `with_density` for control density, and `with_token_overlay` for a static `ThemeTokenOverlay`. Overlay material and motion bindings are indexed by token. Unspecified tokens inherit the theme's defaults. Scoped Kit components consume packs through `octara_kit::theme::theme_pack`, which uses the ordinary theme scope.

Material overrides supply an opaque fallback and may supply a backdrop and terminal border. Reduced-transparency and terminal hosts suppress the backdrop. Authored motion overrides describe the exact motion for normal presentation. Reduced-motion preferences resolve the accessible built-in behavior, and terminal hosts suppress motion.

## Live Inspect event protocol v1

The JSON Lines live event protocol uses `"protocol":"octara.inspect/1"` and `"op":"poll_events"`. Requests contain an optional unsigned `last_seen_seq`. The stream is global across windows within one Inspector instance. A new session starts from a fresh snapshot. Each successful receipt carries `events` with either `{"kind":"items","current_seq":N,"items":[...]}` or `{"kind":"reset","current_seq":N}`. Items carry the sequence, window key, observation revision, and last presented frame. A missing observation revision means the window closed. Events carry revision metadata only.

The owner retains 64 events. Consumers maintain independent cursors and can poll the same history. A missing, expired, or future cursor receives a reset. Obtain a fresh snapshot after a reset and resume from that snapshot's `event_sequence`. The existing `octara.inspect/2` observes windows and executes commands. Its successful `observe` and `inspect_devtools` replies carry the snapshot cursor as an additive field. Hosts should sample live events between client requests. The native bridge samples settled and presented revisions on the owning thread. Debug sessions also invalidate for hovered targets and reactive cycle changes.

## Reproduction archive v1

An archive starts with the ASCII bytes `OCTARA-REPRO`, followed by the byte `0x01` and a gzip-compressed UTF-8 JSON payload. The payload contains the app entry point, initial state, trace, cycle records, and reference window digests. The parser validates time order, namespace, clock bounds, viewport geometry, and the uncompressed byte limit. Gzip encoders can choose different compressed bytes for the same payload.

`Redacted<T>` formats and serializes as `"[REDACTED]"`. An explicit `SensitiveCx::with` call documents the purpose and permits raw access at the application or platform boundary. The replay verifier recognizes both the legacy module marker and the current marker and refuses exact replay of sensitive records. Golden vectors freeze the [live request and reset receipt](../../../tooling/octara-inspect/tests/fixtures) and the [v1 archive](../../../tooling/octara-inspect/tests/fixtures/repro-v1.octara-repro).

## Facade profiles and verification

Use `default-features = false` when selecting a single profile. `preset-mobile` supplies touch viewport defaults. `preset-web-lite` supplies DOM viewport defaults and enables browser timing and entropy. `preset-tui` supplies terminal material and motion resolution without linking a renderer or shaping engine. `preset-dst` constructs a manually advanced app with a caller-owned engine, an explicit namespace, seeded randomness, and inline workers. The host remains a separate dependency.

`tools/check_profiles.py` verifies target-specific dependency ceilings and rejects platform dependencies in the simulation graph. CI also checks the native example's release symbol table and the native and browser release size budgets.
