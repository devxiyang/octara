//! Admits events from native browser text controls.

use super::*;

impl Driver {
    pub(crate) fn connect_editor(self: &Rc<Self>) -> Result<(), JsValue> {
        self.listen(self.mount.as_ref(), "focusin", false, |driver, _| driver.report_focus())?;
        self.listen(self.mount.as_ref(), "focusout", false, |driver, _| driver.defer(Self::report_focus))?;
        self.listen(self.document.as_ref(), "focusin", false, |driver, event| {
            if event_element(&event).is_some_and(|element| !driver.mount.contains(Some(&element)))
                && driver.with_tree(|tree| tree.front_modal().is_some() && !tree.can_set_focus(None)).unwrap_or(false)
            {
                driver.report_focus();
            }
        })?;
        for target in [self.mount.as_ref(), self.document.as_ref()] {
            self.listen(target, "selectionchange", false, |driver, _| {
                if let Some(field) = driver.active_field()
                    && let Err(error) = driver.cycle(|app, window| driver.sync_selection(app, window, &field))
                {
                    driver.report_error(error);
                }
            })?;
        }
        self.listen(self.document.as_ref(), "selectionchange", false, |driver, _| {
            if let Err(error) = driver.cycle(|app, window| driver.sync_document_selection(app, window)) {
                driver.report_error(error);
            }
        })?;
        self.listen(self.mount.as_ref(), "select", false, |driver, event| {
            if let Some(field) = driver.event_field(&event)
                && let Err(error) = driver.cycle(|app, window| driver.sync_selection(app, window, &field))
            {
                driver.report_error(error);
            }
        })?;
        self.listen(self.mount.as_ref(), "beforeinput", false, |driver, event| {
            let Some(field) = driver.event_field(&event) else { return };
            let Some(input) = event.dyn_ref::<BrowserInput>() else { return };
            let kind = input.input_type();
            if input.is_composing() || is_composition_input(&kind) || driver.editor.composing() {
                return;
            }
            driver.editor.before.set(None);
            if kind == "insertFromPaste"
                && input.cancelable()
                && let Some(text) = input.data_transfer().and_then(|data| data.get_data("text/plain").ok()).or_else(|| input.data())
            {
                event.prevent_default();
                if let Err(error) = driver.cycle(|app, window| {
                    driver.sync_selection(app, window, &field)?;
                    let paste = PasteEvent { items: vec![ClipboardItem::Text(text)] };
                    app.dispatch(window, Input::Host(HostReply::Paste(paste)))?;
                    Ok(())
                }) {
                    driver.report_error(error);
                }
                return;
            }
            if let Some(command) = beforeinput_command(&kind)
                && (input.cancelable() || matches!(command, EditorCommand::Undo | EditorCommand::Redo))
            {
                if input.cancelable() {
                    event.prevent_default();
                }
                driver.editor_command(&field, command);
                return;
            }
            if field.rich() && input.cancelable() && driver.rich_edit(&field, input) {
                event.prevent_default();
                return;
            }
            if let Err(error) = driver.cycle(|app, window| {
                driver.sync_selection(app, window, &field)?;
                let stamp = Stamp::read(app, window, field.node).filter(|_| {
                    field.read().zip(editor_slot(app, window, field.node)).is_some_and(|(observed, editor)| observed.text == editor.value())
                });
                driver.editor.before.set(stamp);
                Ok(())
            }) {
                driver.report_error(error);
            }
        })?;
        self.listen(self.mount.as_ref(), "input", false, |driver, event| {
            let Some(field) = driver.event_field(&event) else { return };
            let Some(input) = event.dyn_ref::<BrowserInput>() else { return };
            let kind = input.input_type();
            if input.is_composing() || is_composition_input(&kind) || driver.editor.composing() {
                return;
            }
            let before = driver.editor.before.take();
            if let Err(error) = driver.cycle(|app, window| {
                // A native history mutation is reconciled with the retained command handled in beforeinput.
                if !matches!(kind.as_str(), "historyUndo" | "historyRedo")
                    && let Some(stamp) = before.filter(|stamp| stamp.session.node == field.node && stamp.current(app, window))
                    && let Some(observed) = field.read()
                {
                    let kind = match kind.as_str() {
                        "insertText" => CommitKind::Typing,
                        "deleteContentBackward" | "deleteContentForward" | "deleteSoftLineBackward" | "deleteSoftLineForward" => {
                            CommitKind::Deleting
                        }
                        _ => CommitKind::Other,
                    };
                    let edit = TextEdit::Commit { text: observed.text, selection: observed.selection, kind };
                    app.dispatch(window, Input::Editor(EditorEvent::Edit { session: stamp.session, expected_rev: stamp.rev, edit }))?;
                }
                if let Some(tree) = editor_tree(app, window) {
                    field.restore(tree);
                }
                Ok(())
            }) {
                driver.report_error(error);
            }
        })?;
        self.listen(self.mount.as_ref(), "compositionstart", false, |driver, event| {
            let Some(field) = driver.event_field(&event) else { return };
            if let Err(error) = driver.cycle(|app, window| {
                driver.sync_selection(app, window, &field)?;
                let stamp = Stamp::read(app, window, field.node);
                driver.editor.before.set(None);
                driver.editor.ending.set(None);
                driver.editor.composition.set(stamp);
                driver.dom.set_composing(stamp.map(|stamp| stamp.session.node));
                Ok(())
            }) {
                driver.report_error(error);
            }
        })?;
        self.listen(self.mount.as_ref(), "compositionupdate", false, |driver, event| {
            let Some(field) = driver.event_field(&event) else { return };
            let Some(text) = event.dyn_ref::<CompositionEvent>().and_then(CompositionEvent::data) else { return };
            let Some(stamp) = driver.editor.composition.get().filter(|stamp| stamp.session.node == field.node) else { return };
            if let Err(error) = driver.cycle(|app, window| {
                if stamp.current(app, window) {
                    let end = text.len();
                    app.dispatch(
                        window,
                        Input::Editor(EditorEvent::Edit {
                            session: stamp.session,
                            expected_rev: stamp.rev,
                            edit: TextEdit::Mark { text, selection: Some(end..end), replacement: None, clauses: Default::default() },
                        }),
                    )?;
                    driver.update_composition(app, window, stamp);
                }
                Ok(())
            }) {
                driver.report_error(error);
            }
        })?;
        self.listen(self.mount.as_ref(), "compositionend", false, |driver, event| {
            let Some(field) = driver.event_field(&event) else { return };
            let Some(text) = event.dyn_ref::<CompositionEvent>().and_then(CompositionEvent::data) else { return };
            let Some(stamp) = driver.editor.composition.get().filter(|stamp| stamp.session.node == field.node) else { return };
            driver.editor.composition.set(None);
            driver.editor.ending.set(Some(stamp));
            driver.defer(move |driver| driver.finish_composition(field, stamp, text));
        })?;
        self.listen(self.mount.as_ref(), "keydown", false, |driver, event| driver.keydown(&event))?;
        self.listen(self.document.as_ref(), "keydown", false, |driver, event| {
            // An accepted editor command can replace its event target before this listener runs.
            if event.default_prevented() || event.composed_path().includes(&driver.mount, 0) {
                return;
            }
            let modal_navigation = event.dyn_ref::<KeyboardEvent>().is_some_and(|key| matches!(key.key().as_str(), "Tab" | "Escape"))
                && driver.with_tree(|tree| tree.front_modal().is_some()).unwrap_or(false);
            if modal_navigation
                || driver
                    .document
                    .get_selection()
                    .ok()
                    .flatten()
                    .and_then(|selection| selection.anchor_node())
                    .and_then(|node| driver.dom_selection_node(node))
                    .is_some()
            {
                driver.keydown(&event);
            }
        })?;
        self.listen(self.document.as_ref(), "copy", false, |driver, event| {
            if !event.default_prevented()
                && let Some(clipboard) = event.dyn_ref::<ClipboardEvent>().and_then(ClipboardEvent::clipboard_data)
                && let Some(text) = driver.format_document_copy()
                && clipboard.set_data("text/plain", &text).is_ok()
            {
                event.prevent_default();
            }
        })?;
        for name in ["copy", "cut"] {
            self.listen(self.mount.as_ref(), name, false, move |driver, event| {
                if let Some(field) = driver.event_field(&event)
                    && field.rich()
                    && let Some(clipboard) = event.dyn_ref::<ClipboardEvent>().and_then(ClipboardEvent::clipboard_data)
                    && let Some(observed) = field.read()
                {
                    let (a, b) = observed.selection;
                    if a != b && clipboard.set_data("text/plain", &observed.text[a.min(b)..a.max(b)]).is_ok() {
                        event.prevent_default();
                        if name == "cut" {
                            driver.editor_command(&field, EditorCommand::DeleteForward);
                        }
                    }
                    return;
                }
                let Some(node) = event.target().and_then(|target| driver.dom.node(target.as_ref())) else { return };
                let Some(window) = driver.window.get() else { return };
                if driver
                    .app
                    .try_borrow()
                    .ok()
                    .and_then(|slot| Some(slot.as_ref()?.runtime().window(window)?.tree().editor(node)?.is_secure()))
                    == Some(true)
                {
                    event.prevent_default();
                }
            })?;
        }
        self.listen(self.mount.as_ref(), "paste", false, |driver, event| driver.paste(&event))?;
        Ok(())
    }
}
