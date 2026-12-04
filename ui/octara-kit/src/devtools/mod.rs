//! Native DevTools built with Octara and backed by the local Inspector protocol.
//!
//! Enable the crate as an optional dependency and call
//! [`DevtoolsExt::with_devtools`] under `cfg(debug_assertions)` after declaring
//! the application's windows. The native host must serve the Inspector at the
//! supplied path and opt in to DevTools inspection.

#![cfg(all(debug_assertions, unix))]

mod geometry;
mod panel;
mod repro;
mod socket;

use octara::prelude::*;
use octara_inspect::{AgentReceipt, TargetRef, protocol::devtools::HUD_ROOT};
use std::{path::PathBuf, sync::Arc};

/// Attaches DevTools to the application's already declared native windows.
pub trait DevtoolsExt {
    /// Add the platform's primary modifier + Shift + D shortcut to each window.
    ///
    /// The HUD and companion both read the supplied Inspector socket. The
    /// companion can be detached without resizing the inspected window.
    /// Repro archives are saved to the application's working directory.
    fn with_devtools(self, socket: impl Into<PathBuf>) -> Self;

    /// Attach DevTools and save repro archives in the given existing directory.
    fn with_devtools_output_dir(self, socket: impl Into<PathBuf>, output_dir: impl Into<PathBuf>) -> Self;
}

impl DevtoolsExt for AppDefinition {
    fn with_devtools(self, socket: impl Into<PathBuf>) -> Self {
        self.with_devtools_output_dir(socket, ".")
    }

    fn with_devtools_output_dir(self, socket: impl Into<PathBuf>, output_dir: impl Into<PathBuf>) -> Self {
        let socket = Arc::new(socket.into());
        let output_dir = Arc::new(output_dir.into());
        self.map_windows(move |window| {
            let socket = socket.clone();
            let output_dir = output_dir.clone();
            window.with_layer(move |build| mount(build, socket, output_dir))
        })
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Closed,
    Hud,
    Companion(WindowId),
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Layout,
    Frames,
    Signals,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Layers {
    paint_coverage: bool,
    damage: bool,
    overdraw: bool,
}

type Observation = Result<Arc<AgentReceipt>, String>;

#[derive(Clone, Copy)]
struct State {
    target: WindowId,
    mode: Signal<Mode>,
    tab: Signal<Tab>,
    layers: Signal<Layers>,
    observation: Signal<Option<Observation>>,
    picked: Signal<Option<TargetRef>>,
    graph_cursor: Signal<Option<u64>>,
    paused_frames: Signal<Option<panel::PausedFrames>>,
}

impl State {
    fn new(build: &mut BuildCx<'_>) -> Self {
        Self {
            target: build.window_id().expect("DevTools layer requires a window"),
            mode: build.signal(Mode::Closed),
            tab: build.signal(Tab::Layout),
            layers: build.signal(Layers::default()),
            observation: build.signal(None),
            picked: build.signal(None),
            graph_cursor: build.signal(None),
            paused_frames: build.signal(None),
        }
    }

    fn receipt(self, read: &mut ReadCx<'_>) -> Option<Arc<AgentReceipt>> {
        read.try_get(self.observation).flatten()?.ok()
    }

    fn show_hud(self, write: &mut WriteCx<'_>) {
        match write.get(self.mode) {
            Mode::Closed => write.set(self.mode, Mode::Hud),
            Mode::Hud => write.set(self.mode, Mode::Closed),
            Mode::Companion(id) => {
                write.close_window(id);
                write.set(self.mode, Mode::Hud);
            }
        }
    }
}

fn mount(build: &mut BuildCx<'_>, socket: Arc<PathBuf>, output_dir: Arc<PathBuf>) -> View {
    let state = State::new(build);
    let repro = repro::Control::mount(build, socket.clone(), output_dir);
    let shortcut = repro.clone();
    build.on_chord(toggle_chord(), move |write| {
        state.show_hud(write);
        if write.get(state.mode) == Mode::Hud {
            shortcut.arm(write);
        }
    });
    View::fragment([
        show(move |read| read.get(state.mode) != Mode::Closed, move |build| geometry::overlay(build, state)),
        show(
            move |read| read.get(state.mode) == Mode::Hud,
            move |_| {
                let socket = socket.clone();
                let repro = repro.clone();
                hstack().absolute().size(0).pointer_events_none().portal_part(
                    |_| true,
                    move |build| {
                        socket::poll(build, state, socket.clone());
                        let socket = socket.clone();
                        let companion_repro = repro.clone();
                        panel::panel(
                            state,
                            repro.clone(),
                            panel::Actions::new(
                                "Detach",
                                move |write| detach(write, state, socket.clone(), companion_repro.clone()),
                                move |write| write.set(state.mode, Mode::Closed),
                            ),
                        )
                        .test_id(HUD_ROOT)
                        .absolute()
                        .top(12)
                        .right(12)
                        .z_index(i32::MAX)
                        .width(456)
                        .max_width(fraction(0.96))
                        .max_height(fraction(0.94))
                    },
                )
            },
        ),
    ])
}

fn detach(write: &mut WriteCx<'_>, state: State, socket: Arc<PathBuf>, repro: repro::Control) {
    let options = WindowOptions {
        presentation: WindowPresentation { title: "Octara DevTools".into(), ..WindowPresentation::default() },
        viewport: WindowViewport { size: Size::new(590.0, 510.0), ..WindowOptions::default().viewport },
        min_size: Some(Size::new(320.0, 260.0)),
        non_activating_panel: cfg!(target_os = "macos"),
        ..WindowOptions::default()
    };
    let companion = write.open_window(options, move |build| {
        let companion = build.window_id().expect("companion has a window");
        build.on_chord(toggle_chord(), move |write| finish_companion(write, state, Mode::Hud));
        build.on_close_request(move |write| {
            if write.try_get(state.mode) == Some(Mode::Companion(companion)) {
                write.set(state.mode, Mode::Closed);
            }
            true
        });
        socket::poll(build, state, socket);
        panel::panel(
            state,
            repro,
            panel::Actions::new(
                "Dock",
                move |write| finish_companion(write, state, Mode::Hud),
                move |write| finish_companion(write, state, Mode::Closed),
            ),
        )
        .test_id("octara-devtools-companion")
        .fill_width()
        .fill_height()
    });
    write.set(state.mode, Mode::Companion(companion));
}

fn finish_companion(write: &mut WriteCx<'_>, state: State, mode: Mode) {
    if let Some(Mode::Companion(id)) = write.try_get(state.mode) {
        write.close_window(id);
        write.set(state.mode, mode);
    }
}

fn toggle_chord() -> Chord {
    Chord { key: Key::Char('d'), modifiers: Modifiers::SHIFT, platform_mod: true }
}
