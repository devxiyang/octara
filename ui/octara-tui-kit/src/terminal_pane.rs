//! An opt-in PTY surface driven by a Rust VT parser.

mod keys;
mod process;
mod program_status;
mod surface;

use crate::TuiTheme;
use octara::prelude::*;
use octara::tui::{ProgramStatus, TuiClipboardKey};
use std::{
    ffi::OsString,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

#[derive(Clone, Debug)]
pub struct TerminalPaneOptions {
    /// An empty command selects the platform shell.
    pub command: Vec<OsString>,
    pub working_directory: Option<PathBuf>,
    pub scrollback: usize,
    pub escape: Chord,
}

impl Default for TerminalPaneOptions {
    fn default() -> Self {
        Self {
            command: Vec::new(),
            working_directory: None,
            scrollback: 2048,
            escape: Chord { key: Key::Char('\\'), modifiers: Modifiers::CTRL, platform_mod: false },
        }
    }
}

/// Owns its child process for the lifetime of the pane's mounted scope.
pub fn terminal_pane(build: &mut BuildCx<'_>, options: TerminalPaneOptions) -> El {
    terminal_pane_with_status(build, options).0
}

/// Mounts a PTY pane and returns its current OSC 7501 status as a scoped signal.
/// The signal starts at idle and follows the most recently updated surviving record.
pub fn terminal_pane_with_status(build: &mut BuildCx<'_>, options: TerminalPaneOptions) -> (El, ReadSignal<ProgramStatus>) {
    let status = build.signal(ProgramStatus::Idle);
    (mount_pane(build, options, status), status.read_only())
}

fn mount_pane(build: &mut BuildCx<'_>, options: TerminalPaneOptions, status: Signal<ProgramStatus>) -> El {
    let process::Started { pane, updates, child } = match process::start(&options) {
        Ok(pane) => pane,
        Err(error) => return vstack().fill().child(text(format!("Terminal could not start: {error}"))),
    };
    build.on_cleanup(move |_| drop(child));
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let name: Arc<str> = format!("pty-pane-{}", NEXT.fetch_add(1, Ordering::Relaxed)).into();
    let geometry = build.signal(None::<LayoutBox>);
    let revision = build.signal(0_u64);
    let focused = build.signal(false);
    let env = build.env();
    let for_draw = pane.clone();
    let frame = build.memo(move |read| {
        read.get(revision);
        let focused = read.get(focused);
        let palette = TuiTheme::read(read, env);
        Arc::new(for_draw.capture(palette, focused))
    });
    publish_output(build, pane.clone(), updates, status, revision);
    let resizing = pane.clone();
    build.watch(
        move |read| {
            read.get(geometry).map(|layout| {
                let rows = layout.rect.h.clamp(1.0, 240.0) as u16;
                let columns = layout.rect.w.clamp(1.0, 512.0) as u16;
                (rows, columns)
            })
        },
        move |write, size, _| {
            if let Some((rows, columns)) = *size {
                resizing.resize(rows, columns);
                refresh(write, revision);
            }
        },
    );
    let dragging = pane.clone();
    let drag_name = name.clone();
    let clipboard = build.env_key::<TuiClipboardKey>();
    let input = pane.clone();
    let semantic_scroll = pane.clone();
    let paste = pane;
    vstack()
        .id(name)
        .fill()
        .min_width(0)
        .min_height(0)
        .focusable()
        .semantic_role(SemanticRole::Terminal)
        .semantic_label("Embedded terminal")
        .semantic_data(move |read| {
            let bounds = read.get(geometry).map_or_else(Rect::default, |layout| layout.rect);
            crate::semantic::object([
                ("columns", (bounds.w as u32).into()),
                ("rows", (bounds.h as u32).into()),
                ("focused", read.get(focused).into()),
                (
                    "status",
                    match read.get(status) {
                        ProgramStatus::Idle => "idle",
                        ProgramStatus::Working => "working",
                        ProgramStatus::Done => "done",
                        ProgramStatus::Blocked(_) => "blocked",
                        ProgramStatus::Error => "error",
                    }
                    .into(),
                ),
            ])
        })
        .semantic_action("scrollback", "scrollback(direction)", move |write, args| {
            let Some(direction) = args.and_then(SemanticValue::as_str) else { return false };
            let up = match direction {
                "up" => true,
                "down" => false,
                _ => return false,
            };
            semantic_scroll.scroll(up);
            refresh(write, revision);
            true
        })
        .observe_geometry(geometry)
        .frame_buffer_with(move |read| read.get(frame))
        .on_focus(move |write| {
            write.set_if_changed(focused, true);
        })
        .on_blur(move |write| {
            write.set_if_changed(focused, false);
        })
        .on_drag(move |write, event| {
            let Some(bounds) = write.named_bounds(&drag_name) else { return };
            let position = ((event.pos.y - bounds.y).max(0.0) as u16, (event.pos.x - bounds.x).max(0.0) as u16);
            dragging.select(event.phase, position);
            refresh(write, revision);
        })
        .on_paste(move |_, paste_event| {
            let Some(text) = paste_event.items.iter().find_map(|item| match item {
                ClipboardItem::Text(text) => Some(text),
                _ => None,
            }) else {
                return false;
            };
            paste.paste(text)
        })
        .on_key(move |write, event| {
            if options.escape.matches(*event, Modifiers::CTRL) {
                write.blur();
                return true;
            }
            if event.modifiers == Modifiers::SHIFT && matches!(event.key, Key::PageUp | Key::PageDown) {
                input.scroll(event.key == Key::PageUp);
                refresh(write, revision);
                return true;
            }
            if event.key == Key::Char('c')
                && event.modifiers == Modifiers::CTRL
                && let Some(selection) = input.selection()
                && let Some(clipboard) = &clipboard
            {
                clipboard.copy(&selection);
                return true;
            }
            input.key(event)
        })
}

fn publish_output(
    build: &mut BuildCx<'_>,
    pane: Arc<process::Pane>,
    mut updates: Receiver<()>,
    status: Signal<ProgramStatus>,
    revision: Signal<u64>,
) {
    build.spawn("terminal output", move |task| async move {
        while updates.recv().await.is_some() {
            task.sleep(Duration::from_millis(8)).await;
            if task
                .write(|write| {
                    write.set_if_changed(status, pane.program_status());
                    refresh(write, revision);
                })
                .is_none()
            {
                return;
            }
        }
    });
}

fn refresh(write: &mut WriteCx<'_>, revision: Signal<u64>) {
    let next = write.get(revision).wrapping_add(1);
    write.set(revision, next);
}
