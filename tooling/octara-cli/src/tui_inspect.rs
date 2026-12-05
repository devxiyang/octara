//! Read-only viewer for the opt-in terminal inspection socket.

use std::path::PathBuf;

#[cfg(unix)]
pub use unix::run;

#[cfg(not(unix))]
pub fn run(_socket: PathBuf) -> Result<(), String> {
    Err("terminal inspection requires Unix domain sockets".into())
}

#[cfg(unix)]
mod unix {
    use super::PathBuf;
    use octara::prelude::*;
    use octara_host_tui::TuiOptions;
    use octara_tui_kit::{ScrollBox, SelectionModel, TreeItem, TreeViewState, keybind_bar, scroll_box, split_pane, status_bar, tree_view};
    use serde_json::Value;
    use std::{
        io::{BufRead, BufReader, Read},
        os::unix::net::UnixStream,
        sync::Arc,
        thread,
    };

    pub fn run(mut socket: PathBuf) -> Result<(), String> {
        if socket.as_os_str() == "-" {
            socket = std::env::var_os("OCTARA_TUI_INSPECT_SOCKET")
                .map(PathBuf::from)
                .ok_or_else(|| "pass the socket path or configure OCTARA_TUI_INSPECT_SOCKET".to_owned())?;
        }
        let stream = UnixStream::connect(&socket).map_err(|error| format!("{}: {error}", socket.display()))?;
        let (send, receive) = bounded_channel(4);
        thread::Builder::new()
            .name("octara-tui-inspector-client".into())
            .spawn(move || {
                let mut stream = BufReader::new(stream);
                let mut line = String::new();
                loop {
                    line.clear();
                    let Ok(bytes) = stream.by_ref().take(4 * 1024 * 1024).read_line(&mut line) else { return };
                    if bytes == 0 {
                        return;
                    }
                    if !line.ends_with('\n') {
                        return;
                    }
                    if let Ok(frame) = serde_json::from_str::<Value>(&line) {
                        let _ = send.send(Arc::new(frame));
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        octara_host_tui::run(TuiOptions { inspect_from_env: false, ..Default::default() }, move |build| view(build, receive))
            .map_err(|error| error.to_string())
    }

    fn view(build: &mut BuildCx<'_>, mut receive: Receiver<Arc<Value>>) -> El {
        let frame = build.signal(None::<Arc<Value>>);
        let closed = build.signal(false);
        let expanded = build.signal(Vec::<String>::new());
        let selected = build.signal(None::<String>);
        build.spawn("terminal inspection snapshots", move |task| async move {
            let mut first = true;
            while let Some(next) = receive.recv().await {
                let _ = task.write(|write| {
                    if first {
                        first = false;
                        write.set(
                            expanded,
                            nodes(&next).filter_map(|node| node.get("id").and_then(Value::as_str).map(str::to_owned)).collect(),
                        );
                    }
                    write.set_if_changed(frame, Some(next));
                });
            }
            task.write(|write| write.set(closed, true));
        });
        let rows = build.derive_list(move |read| {
            read.with(frame, |frame| {
                frame
                    .iter()
                    .flat_map(|frame| nodes(frame))
                    .filter_map(|node| {
                        let id = node.get("id")?.as_str()?.to_owned();
                        let kind = node.get("kind")?.as_str()?;
                        let mut item = TreeItem::new(format!("{kind} {id}"));
                        if let Some(parent) = node.get("parent").and_then(Value::as_str) {
                            item = item.under(parent.to_owned());
                        }
                        Some((id, item))
                    })
                    .collect()
            })
        });
        let selection = SelectionModel::single(build, selected);
        let tree = TreeViewState::new(build, rows, expanded, selection);
        let details = scroll_box(build, "terminal-inspection-details", false);
        let right = detail_view(build, &details, frame, selected);
        vstack()
            .fill()
            .min_height(0)
            .child(status_bar(hstack().spacing(2).child(text("TUI Inspector").font_weight(Weight::Semibold)).child(text(
                move |read: &mut ReadCx<'_>| {
                    if read.get(closed) {
                        "Disconnected".to_owned()
                    } else {
                        read.with(frame, |frame| {
                            frame.as_deref().map_or_else(
                                || "Waiting for frame".into(),
                                |frame| format!("Frame {} · CPU {} µs · Paint {} µs", frame["frame"], frame["cpu_us"], frame["paint_us"]),
                            )
                        })
                    }
                },
            ))))
            .child(split_pane(tree_view(tree), right, 48.0).grow(1.0))
            .child(keybind_bar(&[("↑ ↓", "Navigate"), ("← →", "Expand"), ("Ctrl+C", "Exit")]))
    }

    fn detail_view(build: &mut BuildCx<'_>, region: &ScrollBox, frame: Signal<Option<Arc<Value>>>, selected: Signal<Option<String>>) -> El {
        region.view(
            build,
            text(move |read: &mut ReadCx<'_>| {
                let Some(frame) = read.get(frame) else { return String::new() };
                let selected = read.get(selected);
                let node = selected.as_deref().and_then(|id| nodes(&frame).find(|node| node["id"] == id));
                let geometry = node.map_or_else(|| "Select a node".into(), |node| format!("{}\n{}", node["kind"], node["bounds"]));
                let hits: Vec<_> = frame["hits"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|run| selected.as_deref().is_some_and(|id| run[3] == id))
                    .take(30)
                    .map(ToString::to_string)
                    .collect();
                format!(
                    "{geometry}\n\nHitGrid bands\n{}\n\nMode {}\nGrid {}\nColor {}\nScheme {}\nActive {}\nSelections {}",
                    hits.join("\n"),
                    frame["screen_mode"],
                    frame["grid"],
                    frame["color_tier"],
                    frame["color_scheme"],
                    frame["active"],
                    frame["selections"]
                )
            })
            .fill_width(),
        )
    }

    fn nodes(frame: &Value) -> impl Iterator<Item = &Value> {
        frame["nodes"].as_array().into_iter().flatten()
    }
}
