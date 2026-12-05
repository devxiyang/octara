//! Frontends for the compact semantic outline and host-specific diagnostics.

#[cfg(unix)]
mod feed;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod gui;
#[cfg(unix)]
mod tui;

use crate::{AppArgs, WindowArgs};
#[cfg(unix)]
use crate::{receipt, session::Session};
#[cfg(unix)]
use feed::{Feed, Frame};
#[cfg(unix)]
use octara_core::model::{identity::TargetGuard, semantic::SemanticNode};
use std::path::{Path, PathBuf};

pub(crate) enum Viewer {
    Tui,
    Gui,
}

impl Viewer {
    pub(crate) fn selected(tui: Option<PathBuf>, gui: Option<PathBuf>) -> Option<(Self, PathBuf)> {
        tui.map(|socket| (Self::Tui, socket)).or_else(|| gui.map(|socket| (Self::Gui, socket)))
    }

    #[cfg(unix)]
    pub(crate) fn run(
        self,
        socket: PathBuf,
        app: &AppArgs,
        window: &WindowArgs,
        connect: Option<&Path>,
        build: Option<&Path>,
        window_id: Option<u64>,
    ) -> Result<(), String> {
        if matches!(self, Self::Gui) && !cfg!(any(target_os = "macos", target_os = "linux")) {
            return Err("the graphical inspector requires a macOS or Linux desktop".into());
        }
        let uses_app = app.manifest_path.is_some() || app.package.is_some() || window.size.is_some() || window.theme.is_some();
        let terminal_socket = if socket.as_os_str() != "-" {
            if connect.is_some() || uses_app || window_id.is_some() {
                return Err("a terminal snapshot socket cannot be combined with --connect, app options or --window-id".into());
            }
            Some(socket)
        } else if connect.is_none() && !uses_app && window_id.is_none() {
            std::env::var_os("OCTARA_TUI_INSPECT_SOCKET").map(PathBuf::from)
        } else {
            None
        };
        let feed = if let Some(socket) = terminal_socket {
            Feed::terminal(&socket)?
        } else {
            let expected = build.map(receipt::Receipt::read).transpose()?;
            let session = Session::open(app, window, connect)?;
            Feed::session(session, window_id, expected, connect.is_some())?
        };
        match self {
            Self::Tui => tui::run(feed),
            Self::Gui => {
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                {
                    gui::run(feed)
                }
                #[cfg(not(any(target_os = "macos", target_os = "linux")))]
                {
                    drop(feed);
                    unreachable!("platform checked above")
                }
            }
        }
    }

    #[cfg(not(unix))]
    pub(crate) fn run(
        self,
        _socket: PathBuf,
        _app: &AppArgs,
        _window: &WindowArgs,
        _connect: Option<&Path>,
        _build: Option<&Path>,
        _window_id: Option<u64>,
    ) -> Result<(), String> {
        Err(match self {
            Self::Tui => "the terminal inspector requires a Unix terminal",
            Self::Gui => "the graphical inspector requires a macOS or Linux desktop",
        }
        .into())
    }
}

#[cfg(unix)]
fn caption(node: &SemanticNode) -> String {
    let name = node.label.as_deref().or(node.text.as_deref()).or(node.key.as_deref());
    let caption = name.and_then(|name| name.lines().next()).unwrap_or("");
    format!("{:?} {}", node.role, clean(caption))
}

#[cfg(unix)]
fn status(frame: &Frame) -> String {
    let semantic = &frame.semantic;
    if let Some(terminal) = &frame.terminal {
        let timing = |field: &str| terminal[field].as_u64().map_or_else(|| "—".into(), |time| format!("{time} µs"));
        format!("Frame {} · CPU {} · Paint {} · Revision {}", terminal["frame"], timing("cpu_us"), timing("paint_us"), semantic.revision)
    } else {
        format!("Revision {} · {} nodes", semantic.revision, semantic.nodes.len())
    }
}

#[cfg(unix)]
fn details(frame: &Frame, node: Option<&SemanticNode>) -> String {
    use std::fmt::Write as _;

    let mut output = String::new();
    if let Some(node) = node {
        let _ = writeln!(output, "{:?}", node.role);
        for value in [&node.key, &node.label, &node.text].into_iter().flatten() {
            let _ = writeln!(output, "{}", clean(value));
        }
        if let Some(value) = &node.data {
            let _ = writeln!(output, "\n{value:#}");
        }
        if !node.actions.is_empty() {
            let _ = writeln!(output, "\nActions");
            for action in &node.actions {
                let _ = writeln!(output, "{} {}", clean(&action.name), clean(&action.hint));
            }
        }
    } else {
        output.push_str("Select a node\n");
    }
    if let Some(terminal) = &frame.terminal {
        if let Some(node) = node {
            let bounds = terminal["bounds"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|item| serde_json::from_value(item["target"].clone()).ok() == Some(node.target));
            if let Some(bounds) = bounds {
                let _ = writeln!(output, "\nBounds {}", bounds["bounds"]);
                let _ = writeln!(output, "HitGrid bands");
                for hit in terminal["hits"].as_array().into_iter().flatten().filter(|hit| hit[3] == bounds["id"]).take(30) {
                    let _ = writeln!(output, "{hit}");
                }
            }
        }
        let _ = writeln!(
            output,
            "\nMode {}\nGrid {}\nColor {}\nScheme {}\nActive {}\nSelections {}",
            terminal["screen_mode"],
            terminal["grid"],
            terminal["color_tier"],
            terminal["color_scheme"],
            terminal["active"],
            terminal["selections"]
        );
    }
    output
}

#[cfg(unix)]
fn clean(text: &str) -> String {
    text.chars().map(|character| if character == '\n' || !character.is_control() { character } else { ' ' }).collect()
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct OutlineTarget(TargetGuard);

#[cfg(unix)]
impl std::fmt::Display for OutlineTarget {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{:?}", self.0)
    }
}
