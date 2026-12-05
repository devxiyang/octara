use crate::clipboard::TerminalClipboard;
use crate::wheel::{TuiScrollPhysics, WheelBurst, WheelReport, WheelRoute};
use crate::{Capabilities, FrameWriter, KeyPhase, MouseEvent, ScrollbackSink, TerminalEvent, TuiHostEngine, TuiOptions};
use octara::tui::{
    ClipboardContent, ClipboardOutcome, ClipboardSink, ConsoleLogSink, ScrollbackCommit, TuiCapabilities, TuiCapabilitiesKey,
    TuiClipboardKey, TuiConsoleLogKey, TuiPalette, TuiPaletteKey, TuiPointer, TuiScrollbackKey,
};
use octara::{App, BuildCx, IntoView, Signal, WindowId, WindowOptions};
use octara_core::model::ask::ClipboardItem;
use octara_core::model::geometry::{Point, Vec2};
use octara_core::model::identity::TargetGuard;
use octara_core::model::input::{
    Button, EditorEvent, HostReply, InteractionEvent, Key, KeyEvent, Modifiers, PasteEvent, PointerId, PointerKind, TextEdit, WheelPhase,
};
use octara_core::model::semantic::{SemanticAction, SemanticSnapshot};
use octara_core::model::window::SystemPreferences;
use octara_core::runtime::{
    HostEngine, Input,
    cycle::{AppError, CycleReceipt},
};
use octara_core::tree::{NodeId, editor::EditorSession};
use std::{cell::Cell, rc::Rc};
use std::{io, time::Duration};

pub struct TuiSession {
    app: App,
    window: WindowId,
    options: TuiOptions,
    capabilities: Signal<TuiCapabilities>,
    palette: Signal<TuiPalette>,
    terminal: Capabilities,
    log: ConsoleLogSink,
    clipboard: Rc<dyn ClipboardSink>,
    wheel: WheelBurst,
    pointer: Option<Point>,
    selection_region: Option<NodeId>,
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
        let frame_log = console.clone();
        let clipboard: Rc<dyn ClipboardSink> = Rc::new(TerminalClipboard::new(writer.clone()));
        let clipboard_env = clipboard.clone();
        let capability_slot = Rc::new(Cell::new(None));
        let signal_slot = capability_slot.clone();
        let mut app = App::new(move |_, _| {
            let mut engine = TuiHostEngine::new(options, capabilities, sink.clone(), writer.clone());
            engine.set_initial_cursor_row(cursor_row);
            engine.set_console(frame_log.clone());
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
            let palette = cx.signal(capabilities.palette());
            signal_slot.set(Some((caps, palette)));
            cx.provide_env::<TuiPaletteKey>(palette.read_only());
            cx.provide_env::<TuiCapabilitiesKey>(caps.read_only());
            cx.provide_env::<TuiConsoleLogKey>(log);
            cx.provide_env::<TuiClipboardKey>(clipboard_env);
            build(cx)
        })?;
        app.runtime_mut().set_scroll_physics(window, TuiScrollPhysics)?;
        let (capability_signal, palette) = capability_slot.get().expect("terminal window built");
        Ok(Self {
            app,
            window,
            options,
            capabilities: capability_signal,
            palette,
            terminal: capabilities,
            log: console,
            clipboard,
            wheel: WheelBurst::default(),
            pointer: None,
            selection_region: None,
            interrupt: None,
            active: true,
            closed: false,
        })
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

    /// Read the compact semantic outline for this terminal session.
    pub fn semantic_snapshot(&mut self) -> Option<SemanticSnapshot> {
        if !self.is_open() {
            return None;
        }
        self.app.runtime_mut().semantic_snapshot(self.window)
    }

    /// Submit a semantic action to a target from this session's outline.
    pub fn dispatch_semantic(&mut self, target: TargetGuard, action: SemanticAction) -> Result<CycleReceipt, AppError> {
        if !self.is_open() {
            return Ok(CycleReceipt::default());
        }
        self.app.dispatch(self.window, Input::Host(HostReply::SemanticAction { target, action }))
    }

    #[cfg(all(unix, feature = "inspect"))]
    pub(crate) fn accepts_inspected_target(&self, target: TargetGuard) -> bool {
        self.is_open()
            && self.app.runtime().window(self.window).is_some_and(|window| {
                let tree = window.tree();
                target.node().is_some_and(|node| {
                    tree.contains_target(target)
                        && tree.is_accessible_without_modal(node)
                        && tree.is_interactive(node)
                        && !tree.is_semantically_decorative(node)
                        && !tree.is_semantically_sensitive(node)
                })
            })
    }

    pub fn is_open(&self) -> bool {
        !self.closed && self.app.window(self.window).is_some()
    }

    pub fn take_output_error(&mut self) -> Option<io::Error> {
        self.app.runtime_mut().with_host_engine_mut::<TuiHostEngine, _>(self.window, |_, engine| engine.take_error()).flatten()
    }

    /// Runs foreground work with an embedding transport's terminal modes restored.
    pub fn suspend_for<T>(&mut self, work: impl FnOnce() -> T) -> io::Result<T> {
        self.prepare_handoff()?;
        let mut work = Some(work);
        let mut result = None;
        let mut run = || {
            if let Some(work) = work.take() {
                result = Some(std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)));
            }
        };
        let size = self
            .app
            .runtime_mut()
            .with_host_engine_mut::<TuiHostEngine, _>(self.window, |_, engine| engine.suspend(&mut run))
            .ok_or(io::ErrorKind::NotConnected)?;
        match result {
            Some(Err(payload)) => {
                if let Ok(size) = size {
                    let _ = self.after_handoff(size, None);
                }
                std::panic::resume_unwind(payload);
            }
            result => {
                self.after_handoff(size?, None).map_err(io::Error::other)?;
                result.and_then(Result::ok).ok_or_else(|| io::Error::other("foreground work was not called by the terminal transport"))
            }
        }
    }

    pub(crate) fn prepare_handoff(&mut self) -> io::Result<()> {
        self.flush_history().map_err(io::Error::other)?;
        self.app.runtime_mut().settle().map_err(io::Error::other)?;
        if let Some(error) = self.take_output_error() {
            return Err(error);
        }
        Ok(())
    }

    pub(crate) fn after_handoff(&mut self, size: Option<(u16, u16)>, cursor: Option<usize>) -> Result<(), AppError> {
        if self.is_open() {
            self.app.runtime_mut().with_host_engine_mut::<TuiHostEngine, _>(self.window, |_, engine| engine.after_handoff(cursor));
            self.app.runtime_mut().invalidate_projection(self.window)?;
            if let Some((columns, rows)) = size {
                self.event(TerminalEvent::Resize(columns, rows))?;
            }
            self.app.runtime_mut().settle()?;
        }
        Ok(())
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
                if !active {
                    self.selection_region = None;
                    self.pointer = None;
                    self.wheel = WheelBurst::default();
                }
                self.log.log(if active { "Terminal focused" } else { "Terminal unfocused" });
                self.app.dispatch(self.window, Input::Interaction(InteractionEvent::WindowActive(active)))?;
            }
            TerminalEvent::Appearance(scheme) => {
                self.update_palette(TuiPalette { scheme: Some(scheme), ..self.terminal.palette() })?;
            }
            TerminalEvent::PaletteColor { foreground, rgb } => {
                let mut palette = self.terminal.palette();
                crate::protocol::put_color(&mut palette, foreground, rgb);
                self.update_palette(palette)?;
            }
            TerminalEvent::Paste(text) => {
                // A bracketed payload is one host gesture and one EditorSession edit.
                self.app.dispatch(self.window, Input::Host(HostReply::Paste(PasteEvent { items: vec![ClipboardItem::Text(text)] })))?;
            }
            TerminalEvent::Key { event, phase, text } if phase != KeyPhase::Release => {
                self.key(event, text)?;
            }
            TerminalEvent::Mouse { col, row, kind, modifiers } if self.options.mouse() => {
                if let MouseEvent::Wheel { x, y } = kind {
                    let route = WheelRoute { col, row, modifiers, direction: (x.signum(), y.signum()) };
                    let report = self.sample_wheel(route, x, y);
                    self.wheel(report)?;
                } else {
                    self.mouse(col, row, kind, modifiers)?;
                }
            }
            TerminalEvent::Interrupt => {
                if self.copy_document_selection(None) {
                    return self.flush_history();
                }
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

    fn update_palette(&mut self, palette: TuiPalette) -> Result<(), AppError> {
        let before = self.terminal.palette();
        if before == palette {
            return Ok(());
        }
        let previous_scheme = self.options.theme(self.terminal).scheme;
        self.terminal.foreground = palette.foreground;
        self.terminal.background = palette.background;
        self.terminal.reported_scheme = palette.scheme;
        let theme = self.options.theme(self.terminal);
        self.app.runtime_mut().with_host_engine_mut::<TuiHostEngine, _>(self.window, |_, engine| engine.set_palette(palette));
        let signal = self.palette;
        self.app.update_window(self.window, |write| {
            write.set_if_changed(signal, palette);
            if theme.scheme != previous_scheme {
                write.set_window_theme(theme);
            }
        })
    }

    pub(crate) fn pointer_shape(&self, col: usize, row: usize) -> TuiPointer {
        let Some(window) = self.app.runtime().window(self.window) else { return TuiPointer::Default };
        let Some(engine) = window.host_engine::<TuiHostEngine>() else { return TuiPointer::Default };
        engine.pointer_shape(window.tree(), col, row)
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

    pub(crate) fn read_clipboard(&self) -> ClipboardContent {
        self.clipboard.read()
    }

    pub(crate) fn copy(&self, text: &str) -> ClipboardOutcome {
        self.clipboard.copy(text)
    }

    fn copy_document_selection(&mut self, region: Option<NodeId>) -> bool {
        let selection = self.app.runtime().window(self.window).and_then(|window| {
            window
                .tree()
                .document_selections()
                .find(|(node, [start, end])| start != end && region.is_none_or(|expected| expected == *node))
                .map(|(node, selection)| (node, selection, window.tree().selected_text(node)))
        });
        let Some((region, selection, plain)) = selection else { return false };
        let text = self.app.runtime_mut().format_document_selection(self.window, region, selection).or(plain);
        if let Some(text) = text.filter(|text| !text.is_empty()) {
            self.copy(&text);
            return true;
        }
        false
    }

    fn key(&mut self, key: KeyEvent, associated_text: Option<String>) -> Result<bool, AppError> {
        if key.key == Key::Char('c') && matches!(key.modifiers, Modifiers::CTRL | Modifiers::META) && self.copy_document_selection(None) {
            return Ok(true);
        }
        let reply = self.app.dispatch(self.window, Input::Interaction(InteractionEvent::Key(key)))?;
        if !reply.handled && key.key == Key::Escape && key.modifiers.is_empty() {
            let selection =
                self.app.runtime().window(self.window).is_some_and(|window| window.tree().document_selections().next().is_some());
            if selection {
                self.app.dispatch(self.window, Input::Host(HostReply::DocumentSelection { selection: None }))?;
                return Ok(true);
            }
        }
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

    pub(crate) fn sample_wheel(&mut self, route: WheelRoute, x: i8, y: i8) -> WheelReport {
        let delta = self.wheel.sample(self.app.runtime().now(), x, y, self.options.scroll_speed);
        WheelReport { route, delta }
    }

    pub(crate) fn wheel(&mut self, report: WheelReport) -> Result<(), AppError> {
        if !self.is_open() || !self.options.mouse() || report.delta == (0.0, 0.0) {
            return Ok(());
        }
        let WheelRoute { col, row, modifiers, .. } = report.route;
        let Some(pos) = self
            .app
            .runtime()
            .window(self.window)
            .and_then(|window| window.host_engine::<TuiHostEngine>())
            .and_then(|engine| engine.pointer(col, row))
        else {
            return Ok(());
        };
        self.app.dispatch(
            self.window,
            Input::Interaction(InteractionEvent::Wheel {
                pos,
                delta: Vec2::new(report.delta.0 * self.options.units.x(), report.delta.1 * self.options.units.y()),
                phase: WheelPhase::Discrete,
                mods: modifiers,
            }),
        )?;
        Ok(())
    }

    fn mouse(&mut self, col: usize, row: usize, kind: MouseEvent, mods: Modifiers) -> Result<(), AppError> {
        let id = PointerId(1);
        if mods.contains(Modifiers::SHIFT) {
            self.selection_region = None;
            self.pointer = None;
            self.app.dispatch(self.window, Input::Interaction(InteractionEvent::PointerCancel { id }))?;
            return Ok(());
        }
        let Some(window) = self.app.runtime().window(self.window) else { return Ok(()) };
        let Some(engine) = window.host_engine::<TuiHostEngine>() else { return Ok(()) };
        let position = engine.pointer(col, row);
        let Some(pos) = position.or_else(|| matches!(kind, MouseEvent::Up).then_some(self.pointer).flatten()) else {
            self.app.dispatch(self.window, Input::Interaction(InteractionEvent::PointerLeave))?;
            return Ok(());
        };
        let target = position.and_then(|pos| engine.hit_test(window.tree(), pos));
        let event = match kind {
            MouseEvent::Down(button) => {
                let Some(target) = target else { return Ok(()) };
                self.pointer = Some(pos);
                self.selection_region = (button == Button::Primary).then(|| window.tree().region_of(target.hit.node()?)).flatten();
                InteractionEvent::PointerDown { id, kind: PointerKind::Mouse, target, pos, button, mods }
            }
            MouseEvent::Up => {
                self.pointer = None;
                InteractionEvent::PointerUp { id, target, pos, mods }
            }
            MouseEvent::Move => {
                if self.pointer.is_some() {
                    self.pointer = Some(pos);
                }
                InteractionEvent::PointerMove { id, pos, mods }
            }
            MouseEvent::Wheel { .. } => return Ok(()),
        };
        self.app.dispatch(self.window, Input::Interaction(event))?;
        if matches!(kind, MouseEvent::Up)
            && let Some(region) = self.selection_region.take()
            && self.options.copy_on_select.unwrap_or(self.options.alternate())
        {
            self.copy_document_selection(Some(region));
        }
        Ok(())
    }
}
