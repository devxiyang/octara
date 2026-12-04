# Octara terminal host

The default host viewport keeps completed output in native terminal scrollback and draws a reactive editor below it. The alternate-screen mode uses the same layout and cell renderer, with mouse reporting enabled.

Run the local streaming demo and the alternate-screen dashboard from the workspace root.

```sh
cargo run --release -p tui_agent
cargo run --release -p tui_dashboard
```

In the agent, Enter submits, Shift+Enter or Ctrl+J inserts a newline, and Ctrl+C cancels an active stream or exits an idle session. Type `@` for file completions or `/` for commands. The demo streams a scripted workspace summary.

Use `TuiOptions::default()` for cell-authored views. Select `UnitScale::LogicalPx` for views shared with desktop components. Read `ScrollbackKey` at build time to obtain the optional `ScrollbackSink`. Capture the current data in submitted views so they can mount in an independent, offscreen layout.

The history queue accepts 512 snapshots and reports backpressure through the return value of `ScrollbackSink::commit`. The host processes at most 16 views per mounted batch and advances up to 256 rows or 1 MiB of history output per synchronized frame. The offscreen window and raster band are reused across batches. While unfocused, the host coalesces changes to the live view and can still commit queued history.

During inline resize, the host uses the cursor position when the terminal reports it and redraws within the surviving screen rows. A terminal can move rows into its own history before delivering the resize notification, particularly when its hardware cursor was below the new height.

Bracketed paste accepts at most 1 MiB. An oversized paste is discarded through its closing marker. Incoming OSC strings are bounded at 1 MiB.

On capable terminals, the optional `inline-images` feature enables Kitty graphics for decoded image views in the live viewport. Image transfers send at most 16 Kitty chunks per frame. Moving a loaded image updates its placement.

```sh
cargo test -p octara-host-tui --features inline-images
cargo bench -p octara-host-tui --bench streaming
```
