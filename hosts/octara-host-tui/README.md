# Octara terminal host

The host runs cell-native Octara views in an interactive terminal. It uses retained layout from `octara-core`, a 16-byte cell grid, and one synchronized terminal write per rendered frame. Pair it with `octara-tui-kit` for controls, or author cells directly with `octara`.

`TuiOptions::default()` uses cell coordinates and `ScreenMode::AlternateScreen`. Choose `SplitFooter` to commit completed output into native terminal history, or `MainScreen` for a fixed-height region on the main buffer. `UnitScale::LogicalPx` supports views authored in pixels.

## Run the examples

```sh
cargo run --release --locked -p tui_agent --features syntax-highlight
cargo run --release --locked -p tui_inline --features syntax-highlight
cargo run --release --locked -p tui_dashboard
```

The agent opens the full-screen workspace with Ctrl+P commands and an F12 console. The inline example uses the native scrollback buffer. Enter submits, Shift+Enter inserts a line, and Ctrl+C cancels an active response or exits. Type `@` for files or `/` for commands. The dashboard demonstrates virtual rows, tabs, progress, and a half-cell sparkline.

## Host services

Read `octara::tui::TuiScrollbackKey` inside a SplitFooter application to submit snapshots. Capture each view's data at submission time so it can mount in the host's offscreen layout. The history queue accepts up to 512 items, mounts up to 16 views together, and emits up to 256 rows or 1 MiB per synchronized frame. An unfocused host can commit history while live updates converge.

On resize, SplitFooter uses terminal cursor feedback to repaint the surviving live rows in place. A terminal can scroll rows itself before delivering the resize notification, especially when the hardware cursor was below the new height.

Selectable regions support drag selection, word and line selection, and automatic copy by default in the alternate buffer. Clipboard outcomes distinguish an OSC 52 write from a confirmed local copy. Bracketed paste and received OSC strings are bounded at 1 MiB.

The optional `inline-images` feature enables Kitty graphics. Uploads are bounded per frame and moving loaded images updates their placement.

## Verification

```sh
cargo test --locked -p octara-host-tui --features inline-images
cargo test --locked -p tui_inline -p octara-tui-kit --all-features
cargo bench --locked -p tui_inline --no-default-features --bench streaming
```
