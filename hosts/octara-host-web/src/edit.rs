//! Delegates editing to native browser controls and admits proposals against the active session.

mod events;
mod focus;

use crate::{
    Driver, dom, event_element, modifiers, rich,
    services::clipboard_image,
    undo::{self, DomUndoLog},
};
use octara::App;
use octara::runtime::{Input, WindowId, cycle::AppError};
use octara::tree::{
    Tree,
    editor::{EditorSession, EditorSlot},
    selection::Address,
};
use octara_core::model::ask::ClipboardItem;
use octara_core::model::identity::{EditorSessionId, NodeId};
use octara_core::model::input::{EditorCommand, EditorEvent, HostReply, InteractionEvent, Key, KeyEvent, Modifiers, PasteEvent};
use octara_core::model::overlay::FocusTrapFeatures;
use octara_core::model::semantics::TextPosition;
use octara_core::model::text::{CommitKind, InlineAttachment, TextEdit};
use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::spawn_local;
use web_sys::{
    ClipboardEvent, CompositionEvent, Element, Event, HtmlElement, HtmlInputElement, HtmlTextAreaElement, InputEvent as BrowserInput,
    KeyboardEvent, Node,
};

#[derive(Default)]
pub(crate) struct Editor {
    before: Cell<Option<Stamp>>,
    composition: Cell<Option<Stamp>>,
    ending: Cell<Option<Stamp>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    session: EditorSessionId,
    rev: u64,
}

impl Stamp {
    fn read(app: &App, window: WindowId, node: NodeId) -> Option<Self> {
        let window = app.runtime().window(window)?;
        window.settled()?;
        let session = EditorSession::active(window.tree())?;
        (session.id().node == node).then(|| Self { session: session.id(), rev: session.editor().document_rev() })
    }

    fn current(self, app: &App, window: WindowId) -> bool {
        Self::read(app, window, self.session.node) == Some(self)
    }
}

#[derive(PartialEq, Eq)]
struct PasteContext {
    window: WindowId,
    focus: Option<NodeId>,
    modal: Option<NodeId>,
    editor: Option<Stamp>,
}

impl PasteContext {
    fn read(app: &App, window: WindowId) -> Option<Self> {
        let tree = app.runtime().window(window)?.tree();
        let focus = tree.focus();
        Some(Self { window, focus, modal: tree.front_modal(), editor: focus.and_then(|node| Stamp::read(app, window, node)) })
    }
}

pub(crate) struct Field {
    node: NodeId,
    control: Control,
}

enum Control {
    Input(HtmlInputElement),
    Area(HtmlTextAreaElement),
    Rich(HtmlElement),
}

struct Observation {
    text: String,
    selection: (usize, usize),
}

impl Field {
    fn new(node: NodeId, element: Element) -> Option<Self> {
        let control = if let Some(input) = element.dyn_ref::<HtmlInputElement>() {
            if input.disabled() || input.read_only() || input.type_() == "checkbox" {
                return None;
            }
            Control::Input(input.clone())
        } else if let Some(area) = element.dyn_ref::<HtmlTextAreaElement>() {
            if area.disabled() || area.read_only() {
                return None;
            }
            Control::Area(area.clone())
        } else if element.has_attribute("data-octara-editor") && element.get_attribute("contenteditable").as_deref() == Some("true") {
            Control::Rich(element.dyn_into().ok()?)
        } else {
            return None;
        };
        Some(Self { node, control })
    }

    fn element(&self) -> &Element {
        match &self.control {
            Control::Input(input) => input,
            Control::Area(area) => area,
            Control::Rich(element) => element,
        }
    }

    fn active(&self) -> bool {
        self.element()
            .owner_document()
            .and_then(|document| document.active_element())
            .is_some_and(|element| self.element().is_same_node(Some(&element)))
    }

    fn read(&self) -> Option<Observation> {
        let (text, start, end, direction) = match &self.control {
            Control::Input(input) => (input.value(), input.selection_start(), input.selection_end(), input.selection_direction()),
            Control::Area(area) => (area.value(), area.selection_start(), area.selection_end(), area.selection_direction()),
            Control::Rich(element) => {
                return Some(Observation { text: rich::logical_text(element), selection: rich::selection(element)? });
            }
        };
        let start = byte_offset(&text, start.ok()??);
        let end = byte_offset(&text, end.ok()??);
        let selection = if direction.ok().flatten().as_deref() == Some("backward") { (end, start) } else { (start, end) };
        Some(Observation { text, selection })
    }

    fn restore(&self, tree: &Tree) {
        let Some(editor) = tree.editor(self.node) else { return };
        if let Control::Rich(element) = &self.control {
            let _ = dom::update_rich_editor(&mut DomUndoLog::default(), element, tree, self.node, false);
            return;
        }
        let (text, selection) = displayed(editor);
        let previous = self.read();
        let changed = previous.as_ref().is_none_or(|previous| previous.text != text);
        if changed {
            match &self.control {
                Control::Input(input) => input.set_value(text),
                Control::Area(area) => area.set_value(text),
                Control::Rich(_) => unreachable!(),
            }
        }
        let Some((anchor, caret)) = selection else { return };
        if !changed && previous.is_some_and(|previous| previous.selection == (anchor, caret)) {
            return;
        }
        let rope = editor.displayed_rope();
        let start = rope.byte_to_utf16(anchor.min(caret)).unwrap_or_default() as u32;
        let end = rope.byte_to_utf16(anchor.max(caret)).unwrap_or_default() as u32;
        let direction = if caret < anchor { "backward" } else { "forward" };
        let _ = match &self.control {
            Control::Input(input) => input.set_selection_range_with_direction(start, end, direction),
            Control::Area(area) => area.set_selection_range_with_direction(start, end, direction),
            Control::Rich(_) => unreachable!(),
        };
    }

    fn rich(&self) -> bool {
        matches!(self.control, Control::Rich(_))
    }
}

impl Driver {
    fn paste(self: &Rc<Self>, event: &Event) {
        if event.default_prevented() || event_element(event).as_ref().and_then(dom::native_view_host).is_some() {
            return;
        }
        let Some(clipboard) = event.dyn_ref::<ClipboardEvent>().and_then(ClipboardEvent::clipboard_data) else { return };
        let mut items = clipboard
            .get_data("text/plain")
            .ok()
            .filter(|text| !text.is_empty())
            .map_or_else(Vec::new, |text| vec![ClipboardItem::Text(text)]);
        let files = clipboard.files();
        let images: Vec<_> = files
            .into_iter()
            .flat_map(|files| (0..files.length()).filter_map(move |index| files.get(index)))
            .filter(|file| file.type_().starts_with("image/"))
            .collect();
        let field = self.event_field(event);
        if items.is_empty() && images.is_empty() && field.is_none() {
            return;
        }
        // Browser clipboard files expose a Blob and a basename, with no local path.
        event.prevent_default();
        let context = self.cycle(|app, window| {
            if let Some(field) = &field {
                self.sync_selection(app, window, field)?;
            }
            if images.is_empty() {
                let paste = PasteEvent { items: std::mem::take(&mut items) };
                app.dispatch(window, Input::Host(HostReply::Paste(paste)))?;
                return Ok(None);
            }
            Ok(PasteContext::read(app, window))
        });
        let context = match context {
            Ok(Some(context)) => context,
            Ok(None) => return,
            Err(error) => {
                self.report_error(error);
                return;
            }
        };
        let driver = Rc::downgrade(self);
        spawn_local(async move {
            for file in images {
                if let Some(image) = clipboard_image(file.as_ref(), file.type_()).await {
                    items.push(image);
                }
            }
            let Some(driver) = driver.upgrade().filter(|driver| !driver.stopped.get()) else { return };
            if let Err(error) = driver.cycle(|app, window| {
                if PasteContext::read(app, window) == Some(context) {
                    app.dispatch(window, Input::Host(HostReply::Paste(PasteEvent { items })))?;
                }
                Ok(())
            }) {
                driver.report_error(error);
            }
        });
    }

    fn rich_edit(&self, field: &Field, input: &BrowserInput) -> bool {
        match input.input_type().as_str() {
            "insertFromPaste" => {}
            "insertFromDrop" => {
                if let Some(text) = input.data_transfer().and_then(|data| data.get_data("text/plain").ok()).or_else(|| input.data()) {
                    self.rich_insert(field, text);
                }
            }
            kind if kind.starts_with("format") => {}
            _ => return false,
        }
        true
    }

    fn editor_command(&self, field: &Field, command: EditorCommand) {
        if let Err(error) = self.cycle(|app, window| {
            self.sync_selection(app, window, field)?;
            if let Some(stamp) = Stamp::read(app, window, field.node) {
                app.dispatch(window, Input::Editor(EditorEvent::Command { session: stamp.session, expected_rev: stamp.rev, command }))?;
            }
            Ok(())
        }) {
            self.report_error(error);
        }
    }

    fn rich_insert(&self, field: &Field, text: String) {
        if let Err(error) = self.cycle(|app, window| {
            self.sync_selection(app, window, field)?;
            if let Some(stamp) = Stamp::read(app, window, field.node)
                && let Some(editor) = editor_slot(app, window, field.node)
            {
                let mut text = text.replace("\r\n", "\n").replace('\r', "\n");
                if !editor.multiline {
                    text.retain(|ch| ch != '\n');
                }
                if text.is_empty() {
                    return Ok(());
                }
                let edit = TextEdit::Insert { text, replacement: None };
                app.dispatch(window, Input::Editor(EditorEvent::Edit { session: stamp.session, expected_rev: stamp.rev, edit }))?;
            }
            Ok(())
        }) {
            self.report_error(error);
        }
    }

    fn event_field(&self, event: &Event) -> Option<Field> {
        let element = event_element(event)?;
        let element = element.closest("[data-octara-editor]").ok()??;
        let node = self.dom.node(element.as_ref())?;
        let field = Field::new(node, element)?;
        field.active().then_some(field)
    }

    pub(crate) fn active_field(&self) -> Option<Field> {
        let element = self.document.active_element()?;
        Field::new(self.dom.node(element.as_ref())?, element)
    }

    fn sync_selection(&self, app: &mut App, window: WindowId, field: &Field) -> Result<(), AppError> {
        if self.editor.ending.get().is_some() {
            return Ok(());
        }
        let Some(stamp) = Stamp::read(app, window, field.node) else { return Ok(()) };
        let Some(editor) = editor_slot(app, window, field.node) else { return Ok(()) };
        let Some(observed) = field.read() else { return Ok(()) };
        let (text, selection) = displayed(editor);
        if observed.text == text && Some(observed.selection) != selection {
            app.dispatch(
                window,
                Input::Editor(EditorEvent::Select { session: stamp.session, expected_rev: stamp.rev, selection: observed.selection }),
            )?;
            if self.editor.composition.get() == Some(stamp) {
                self.update_composition(app, window, stamp);
            }
        }
        Ok(())
    }

    fn update_composition(&self, app: &App, window: WindowId, stamp: Stamp) {
        let next = Stamp::read(app, window, stamp.session.node).filter(|next| next.session == stamp.session);
        self.editor.composition.set(next);
        self.dom.set_composing(next.map(|next| next.session.node));
    }

    pub(crate) fn reconcile_editor(&self, app: &App, window: WindowId) {
        let Some(settled) = app.runtime().window(window).map(|window| window.settled().is_some()) else { return };
        if !settled {
            return;
        }
        let stale = |entry: &Cell<Option<Stamp>>| {
            let stamp = entry.get().filter(|stamp| !stamp.current(app, window))?;
            entry.set(None);
            Some(stamp)
        };
        stale(&self.editor.before);
        let stale = stale(&self.editor.composition).or_else(|| stale(&self.editor.ending));
        if let Some(stamp) = stale {
            self.dom.set_composing(None);
            if let Some(field) = self.active_field().filter(|field| field.node == stamp.session.node)
                && let Some(tree) = editor_tree(app, window)
            {
                field.restore(tree);
            }
        }
    }

    fn finish_composition(&self, field: Field, stamp: Stamp, text: String) {
        if self.editor.ending.get() != Some(stamp) {
            return;
        }
        self.editor.ending.set(None);
        self.dom.set_composing(None);
        if let Err(error) = self.cycle(|app, window| {
            if stamp.current(app, window) && field.active() {
                let session = stamp.session;
                let expected_rev = stamp.rev;
                let event = if text.is_empty() {
                    EditorEvent::Edit { session, expected_rev, edit: TextEdit::Cancel }
                } else if let Some(observed) = field.read()
                    && editor_slot(app, window, field.node).is_some_and(|editor| matches_commit(editor, &text, &observed.text))
                {
                    EditorEvent::Edit {
                        session,
                        expected_rev,
                        edit: TextEdit::Commit { text: observed.text, selection: observed.selection, kind: CommitKind::Other },
                    }
                } else {
                    EditorEvent::Edit { session, expected_rev, edit: TextEdit::Insert { text, replacement: None } }
                };
                app.dispatch(window, Input::Editor(event))?;
            }
            if let Some(tree) = editor_tree(app, window) {
                field.restore(tree);
            }
            Ok(())
        }) {
            self.report_error(error);
        }
    }
}

impl Editor {
    fn composing(&self) -> bool {
        self.composition.get().is_some() || self.ending.get().is_some()
    }
}

fn editor_slot(app: &App, window: WindowId, node: NodeId) -> Option<&EditorSlot> {
    editor_tree(app, window)?.editor(node)
}

fn selection_region(tree: &Tree, points: [Address; 2]) -> Option<NodeId> {
    let region = tree.region_of(points[0].0)?;
    (points[0] != points[1] && tree.valid_doc_selection(region, points)).then_some(region)
}

fn editor_tree(app: &App, window: WindowId) -> Option<&Tree> {
    let window = app.runtime().window(window)?;
    window.settled()?;
    Some(window.tree())
}

fn displayed(editor: &EditorSlot) -> (&str, Option<(usize, usize)>) {
    editor
        .composition()
        .map_or_else(|| (editor.value(), Some(editor.selection())), |composition| (composition.text(), composition.selection()))
}

fn matches_commit(editor: &EditorSlot, text: &str, observed: &str) -> bool {
    let (displayed, _) = displayed(editor);
    let range = editor.composition().map_or_else(
        || {
            let (anchor, focus) = editor.selection();
            anchor.min(focus)..anchor.max(focus)
        },
        |composition| composition.marked(),
    );
    observed.strip_prefix(&displayed[..range.start]).and_then(|rest| rest.strip_prefix(text)) == Some(&displayed[range.end..])
}

fn byte_offset(text: &str, mut offset: u32) -> usize {
    for (byte, ch) in text.char_indices() {
        let width = ch.len_utf16() as u32;
        if offset < width {
            return byte;
        }
        offset -= width;
    }
    text.len()
}

fn beforeinput_command(kind: &str) -> Option<EditorCommand> {
    // The browser owns soft-line deletion because it knows where the field wraps.
    Some(match kind {
        "deleteContentBackward" => EditorCommand::DeleteBackward,
        "deleteContentForward" => EditorCommand::DeleteForward,
        "deleteWordBackward" => EditorCommand::DeleteWordBackward,
        "deleteWordForward" => EditorCommand::DeleteWordForward,
        "insertParagraph" | "insertLineBreak" => EditorCommand::InsertNewline,
        "historyUndo" => EditorCommand::Undo,
        "historyRedo" => EditorCommand::Redo,
        _ => return None,
    })
}

fn is_composition_input(kind: &str) -> bool {
    matches!(kind, "insertCompositionText" | "deleteCompositionText" | "insertFromComposition" | "deleteByComposition")
}
