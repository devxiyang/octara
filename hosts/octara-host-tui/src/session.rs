use crate::{Capabilities, FrameWriter, KeyPhase, MouseEvent, ScrollbackSink, TerminalEvent, TuiHostEngine, TuiOptions};
use octara::tui::{ConsoleLogSink, ScrollbackCommit, TuiCapabilities, TuiCapabilitiesKey, TuiConsoleLogKey, TuiScrollbackKey};
use octara::{App, BuildCx, IntoView, Signal, WindowId, WindowOptions};
use octara_core::model::ask::ClipboardItem;
use octara_core::model::geometry::Vec2;
use octara_core::model::input::{
    EditorEvent, HostReply, InteractionEvent, Key, KeyEvent, Modifiers, PasteEvent, PointerId, PointerKind, TextEdit, WheelPhase,
};
use octara_core::model::window::SystemPreferences;
use octara_core::runtime::{HostEngine, Input, cycle::AppError};
use octara_core::tree::editor::EditorSession;
use std::{cell::Cell, rc::Rc};
use std::{io, time::Duration};

pub struct TuiSession {
    app: App,
    window: WindowId,
    options: TuiOptions,
    capabilities: Signal<TuiCapabilities>,
    log: ConsoleLogSink,
    interrupt: Option<Duration>,
    active: bool,
    closed: bool,
}

impl TuiSession {
    pub fn new<V: IntoView>(
        options: TuiOptions,
        capabilities: Capabilities,
        size: (u16, u16),
        writer: impl FrameWriter + Clone + 'static,
        build: impl FnOnce(&mut BuildCx<'_>) -> V + 'static,
    ) -> Result<Self, AppError> {
        Self::start(options, capabilities, size, Some(0), writer, build)
    }

    pub(crate) fn start<V: IntoView>(
        options: TuiOptions,
        capabilities: Capabilities,
        size: (u16, u16),
        cursor_row: Option<usize>,
        writer: impl FrameWriter + Clone + 'static,
        build: impl FnOnce(&mut BuildCx<'_>) -> V + 'static,
    ) -> Result<Self, AppError> {
        let options_sink = (options.split_footer()).then(ScrollbackSink::default);
        let sink = options_sink.clone().unwrap_or_default();
        let console = ConsoleLogSink::default();
        console.log("Terminal session started");
        let log = console.clone();
        let capability_slot = Rc::new(Cell::new(None));
        let signal_slot = capability_slot.clone();
        let mut app = App::new(move |_, _| {
            let mut engine = TuiHostEngine::new(options, capabilities, sink.clone(), writer.clone());
            engine.set_initial_cursor_row(cursor_row);
            Box::new(engine)
        });
        let theme = options.theme(capabilities);
        let preferences = SystemPreferences {
            color_scheme: theme.scheme,
            reduced_motion: options.reduce_motion || capabilities.color == crate::ColorTier::NoColor,
            reduced_transparency: true,
            locale: ["LC_ALL", "LC_CTYPE", "LANG"]
                .into_iter()
                .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()))
                .map_or_else(|| "en-US".into(), |value| value.split('.').next().unwrap_or(&value).replace('_', "-").into()),
            ..SystemPreferences::default()
        };
        app.runtime_mut().set_system_preferences(preferences)?;
        app.runtime_mut().set_frame_interval(options.frame_interval());
        let mut window_options = WindowOptions { viewport: options.window(size.0, size.1), ..WindowOptions::default() };
        window_options.presentation.theme = theme;
        let window = app.open_window(window_options, move |cx| {
            if let Some(sink) = options_sink {
                cx.provide_env::<TuiScrollbackKey>(ScrollbackCommit::new(sink));
            }
            let caps = cx.signal(TuiCapabilities {
                color: capabilities.color,
                screen: options.screen,
                columns: size.0,
                rows: size.1,
                icons: options.icons,
            });
            signal_slot.set(Some(caps));
            cx.provide_env::<TuiCapabilitiesKey>(caps.read_only());
            cx.provide_env::<TuiConsoleLogKey>(log);
            build(cx)
        })?;
        let capabilities = capability_slot.get().expect("terminal window built");
        Ok(Self { app, window, options, capabilities, log: console, interrupt: None, active: true, closed: false })
    }

    pub fn app(&self) -> &App {
        &self.app
    }

    pub fn app_mut(&mut self) -> &mut App {
        &mut self.app
    }

    pub fn window(&self) -> WindowId {
        self.window
    }

    pub fn is_open(&self) -> bool {
        !self.closed && self.app.window(self.window).is_some()
    }

    pub fn take_output_error(&mut self) -> Option<io::Error> {
        self.app.runtime_mut().with_host_engine_mut::<TuiHostEngine, _>(self.window, |_, engine| engine.take_error()).flatten()
    }

    pub fn exit_sequence(&self) -> Vec<u8> {
        self.app
            .runtime()
            .window(self.window)
            .and_then(|window| window.host_engine::<TuiHostEngine>())
            .map_or_else(Vec::new, TuiHostEngine::exit_sequence)
    }

    pub(crate) fn frame_interval(&self) -> Duration {
        self.options.frame_interval()
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Supplies one decoded event to the retained Octara runtime.
    pub fn event(&mut self, event: TerminalEvent) -> Result<(), AppError> {
        if !self.is_open() {
            return Ok(());
        }
        match event {
            TerminalEvent::Close => self.closed = true,
            TerminalEvent::Resize(cols, rows) => {
                self.app.dispatch(self.window, Input::Host(HostReply::ViewportChanged(self.options.window(cols, rows))))?;
                let signal = self.capabilities;
                self.app.update_window(self.window, |write| {
                    let caps = write.get(signal);
                    write.set_if_changed(signal, TuiCapabilities { columns: cols, rows, ..caps });
                })?;
                self.log.log(format!("Terminal resized to {cols} × {rows}"));
            }
            TerminalEvent::Focus(active) => {
                self.active = active;
                self.log.log(if active { "Terminal focused" } else { "Terminal unfocused" });
                if active {
                    self.app.runtime_mut().invalidate_projection(self.window)?;
                }
                self.app.dispatch(self.window, Input::Interaction(InteractionEvent::WindowActive(active)))?;
            }
            TerminalEvent::Paste(text) => {
                // A bracketed payload is one host gesture and one EditorSession edit.
                let text = if text.contains('\r') { text.replace("\r\n", "\n").replace('\r', "\n") } else { text };
                self.app.dispatch(self.window, Input::Host(HostReply::Paste(PasteEvent { items: vec![ClipboardItem::Text(text)] })))?;
            }
            TerminalEvent::Key { event, phase, text } if phase != KeyPhase::Release => {
                self.key(event, text)?;
            }
            TerminalEvent::Mouse { col, row, kind, modifiers } if self.options.mouse() => self.mouse(col, row, kind, modifiers)?,
            TerminalEvent::Interrupt => {
                let now = self.app.runtime().now();
                let key = KeyEvent::new(Key::Char('c'), Modifiers::CTRL);
                if self.interrupt.is_some_and(|before| now.saturating_sub(before) <= Duration::from_millis(500))
                    || !self.intercept_interrupt(key)?
                {
                    self.closed = true;
                } else {
                    self.interrupt = Some(now);
                }
            }
            _ => {}
        }
        self.flush_history()
    }

    pub(crate) fn resize_at(&mut self, cols: u16, rows: u16, cursor: Option<usize>) -> Result<(), AppError> {
        self.app.runtime_mut().with_host_engine_mut::<TuiHostEngine, _>(self.window, |_, engine| engine.resize_from(cursor));
        self.event(TerminalEvent::Resize(cols, rows))
    }

    pub(crate) fn pending_output(&self) -> bool {
        self.is_open()
            && self
                .app
                .runtime()
                .window(self.window)
                .and_then(|window| window.host_engine::<TuiHostEngine>())
                .is_some_and(TuiHostEngine::wants_output)
    }

    pub(crate) fn flush_history(&mut self) -> Result<(), AppError> {
        if self.pending_output() {
            self.app.runtime_mut().invalidate_projection(self.window)?;
        }
        Ok(())
    }

    fn intercept_interrupt(&mut self, key: KeyEvent) -> Result<bool, AppError> {
        let session = self.app.runtime().window(self.window).and_then(|window| EditorSession::active(window.tree()));
        if let Some(session) = session
            && session.editor().clipboard_text().is_none()
        {
            let event = EditorEvent::KeyIntercept { session: session.id(), expected_rev: session.editor().document_rev(), key };
            return Ok(self.app.dispatch(self.window, Input::Editor(event))?.handled);
        }
        self.key(key, None)
    }

    fn key(&mut self, key: KeyEvent, associated_text: Option<String>) -> Result<bool, AppError> {
        let reply = self.app.dispatch(self.window, Input::Interaction(InteractionEvent::Key(key)))?;
        if reply.handled || !self.is_open() || key.modifiers.intersects(Modifiers::CTRL | Modifiers::ALT | Modifiers::META) {
            return Ok(reply.handled);
        }
        let text = associated_text.or_else(|| match key.key {
            Key::Char(ch) if !ch.is_control() => Some(ch.to_string()),
            Key::Enter if key.modifiers == Modifiers::SHIFT => Some("\n".to_owned()),
            Key::Space => Some(" ".to_owned()),
            _ => None,
        });
        let Some(text) = text else { return Ok(false) };
        let session = self.app.runtime().window(self.window).and_then(|window| EditorSession::active(window.tree()));
        let Some(session) = session else { return Ok(false) };
        let edit = EditorEvent::Edit {
            session: session.id(),
            expected_rev: session.editor().document_rev(),
            edit: TextEdit::Insert { text, replacement: None },
        };
        Ok(self.app.dispatch(self.window, Input::Editor(edit))?.handled)
    }

    fn mouse(&mut self, col: usize, row: usize, kind: MouseEvent, mods: Modifiers) -> Result<(), AppError> {
        let Some(window) = self.app.runtime().window(self.window) else { return Ok(()) };
        let Some(engine) = window.host_engine::<TuiHostEngine>() else { return Ok(()) };
        let Some(pos) = engine.pointer(col, row) else {
            self.app.dispatch(self.window, Input::Interaction(InteractionEvent::PointerLeave))?;
            return Ok(());
        };
        let id = PointerId(1);
        let target = engine.hit_test(window.tree(), pos);
        let event = match kind {
            MouseEvent::Down(button) => {
                let Some(target) = target else { return Ok(()) };
                InteractionEvent::PointerDown { id, kind: PointerKind::Mouse, target, pos, button, mods }
            }
            MouseEvent::Up => InteractionEvent::PointerUp { id, target, pos, mods },
            MouseEvent::Move => InteractionEvent::PointerMove { id, pos, mods },
            MouseEvent::Wheel { x, y } => InteractionEvent::Wheel {
                pos,
                delta: Vec2::new(f32::from(x) * 3.0 * self.options.units.x(), f32::from(y) * 3.0 * self.options.units.y()),
                phase: WheelPhase::Discrete,
                mods,
            },
        };
        self.app.dispatch(self.window, Input::Interaction(event))?;
        Ok(())
    }
}
