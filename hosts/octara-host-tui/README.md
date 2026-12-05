# Octara terminal host

The host runs cell-native Octara views in an interactive terminal. It uses retained layout from `octara-core`, a 16-byte cell grid, and one synchronized terminal write per rendered frame. Pair it with `octara-tui-kit` for controls, or author cells directly with `octara`.

`TuiOptions::default()` uses cell coordinates and `ScreenMode::AlternateScreen`. Choose `SplitFooter` to commit completed output into native terminal history, or `MainScreen` for a fixed-height region on the main buffer. `UnitScale::LogicalPx` supports views authored in pixels.

## Run the examples

```sh
cargo run --release --locked -p tui_agent --features pty,syntax-highlight
cargo run --release --locked -p tui_inline --features syntax-highlight
cargo run --release --locked -p tui_dashboard
```

The agent opens a full-screen workspace with Ctrl+P commands, Ctrl+F transcript search, Ctrl+G external editing, and an F12 console. Its command palette switches among Octara Dark, Octara Light, and Terminal Adaptive. The pty feature adds a toggleable side terminal. The inline example uses the native scrollback buffer. Enter submits, Shift+Enter inserts a line, and Ctrl+C cancels an active response or exits. Type `@` for files or `/` for commands. The dashboard demonstrates a sortable 10,000-row data table, virtual logs with a live filter, copyable metadata, and half-cell metric charts. The agent and dashboard shortcut bars also accept taps. Panels and the composer reduce horizontal padding below 60 columns.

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

## Live inspection

With the `inspect` feature enabled on Unix, set `OCTARA_TUI_INSPECT_SOCKET` or
`TuiOptions::inspect_socket` to a path in an owner-only directory, such as one
created by `mktemp -d`. The socket uses mode `0600` and accepts same-user peers.
It streams one JSON object per line with the `octara.semantic/1` outline and
terminal diagnostics. Each client starts with a fresh snapshot. While clients
are connected, the outline also refreshes when pull-only semantic data changes
without a render. Open the stream with `octara inspect --tui SOCKET` or
`octara inspect --gui SOCKET`.

The socket is read-only by default. To let local clients run guarded semantic
actions, also set `OCTARA_TUI_INSPECT_ACTIONS=1` or use
`TuiOptions { inspect_actions: true, ..Default::default() }`. Set
`inspect_from_env: false` to ignore both environment variables.

For example, start the dashboard in a terminal and share the printed socket path
with your second terminal.

```sh
export OCTARA_TUI_INSPECT_SOCKET="$(mktemp -d)/octara.sock"
printf '%s\n' "$OCTARA_TUI_INSPECT_SOCKET"
OCTARA_TUI_INSPECT_ACTIONS=1 cargo run -p tui_dashboard --features inspect
```

Select job 42 from the second terminal by copying the target guard directly from
its snapshot.

```sh
python3 - /path/to/octara.sock <<'PY'
import json
import socket
import sys

with socket.socket(socket.AF_UNIX) as sock:
    sock.settimeout(5)
    sock.connect(sys.argv[1])
    with sock.makefile("rb") as stream:
        frame = json.loads(stream.readline())
        jobs = next(node for node in frame["nodes"] if node.get("key") == "jobs")
        request = {
            "protocol": "octara.semantic/1",
            "op": "act",
            "session": frame["control"]["session"],
            "id": 1,
            "target": jobs["target"],
            "action": {"kind": "semantic", "action": {"select": ["41"]}},
        }
        sock.sendall(json.dumps(request).encode() + b"\n")
        for line in stream:
            message = json.loads(line)
            if message.get("kind") == "action_result" and message["id"] == 1:
                print(message)
                sys.exit(0 if message["handled"] else 1)
        sys.exit("socket closed before the action receipt")
PY
```

The first snapshot on an action-enabled connection supplies its
`control.session`, which applies only to that connection. Start request IDs at
1 and increment after each receipt. Keep the connection open and read until the
matching receipt before sending another request. Receipt lines carry the
protocol, `kind: "action_result"`, request ID, `delivered`, and `handled`. They
go only to the requesting client. Snapshots can arrive between receipt lines.
The server accepts up to four clients and caps each request at 16 KiB including
its newline. Invalid, replayed, or oversized requests close the connection. The
server also closes connections that stall for five seconds while receiving a
frame, assembling a request, or waiting for dispatch. If a connection drops
before a receipt arrives, check current state before issuing another action.
