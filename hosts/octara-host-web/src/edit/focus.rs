//! Routes focus, keyboard shortcuts, and document selection.

use super::*;

impl Driver {
    pub(super) fn report_focus(&self) {
        if let Err(error) = self.cycle(|app, window| {
            let element = self.document.active_element();
            let visible = element.as_ref().is_some_and(|element| element.matches(":focus-visible").unwrap_or(false));
            let node = element.as_ref().and_then(|element| self.dom.node(element));
            let Some(tree) = app.runtime().window(window).map(|window| window.tree()) else { return Ok(()) };
            if node.is_none()
                && let Some(modal) = tree.front_modal()
                && element.as_ref().and_then(|element| self.dom.owner(element)).is_some_and(|owner| {
                    tree.is_in_modal_scope(owner, modal)
                        && tree
                            .front_focus_layer(FocusTrapFeatures::FOCUS_LOCK)
                            .is_none_or(|lock| tree.is_in_interaction_scope(owner, lock))
                })
            {
                return Ok(());
            }
            let target = node.filter(|&node| tree.is_live(node)).map(|node| tree.guard(node));
            if tree.focus() == target.and_then(|target| target.node())
                && tree
                    .focus()
                    .and_then(|node| tree.node(node))
                    .is_none_or(|node| node.state.contains(octara_core::model::style::State::FOCUS_VISIBLE) == visible)
            {
                return Ok(());
            }
            app.dispatch(window, Input::Host(HostReply::FocusChanged { target, visible }))?;
            Ok(())
        }) {
            self.report_error(error);
        }
    }

    pub(super) fn keydown(&self, event: &Event) {
        if event.default_prevented() || self.editor.composing() {
            return;
        }
        let Some(key) = event.dyn_ref::<KeyboardEvent>().filter(|key| !key.is_composing()) else { return };
        let Some(key) = browser_key_event(key) else { return };
        let element = event_element(event);
        let native = element.as_ref().and_then(dom::native_view_host).is_some();
        let plain_tab = key.key == Key::Tab && (key.modifiers - Modifiers::SHIFT).is_empty();
        let modal_tab = plain_tab
            && self
                .with_tree(|tree| tree.front_modal().is_some() && tree.front_focus_layer(FocusTrapFeatures::TAB_LOCK).is_some())
                .unwrap_or(false);
        if native && !modal_tab {
            return;
        }
        if modal_tab
            && let Some(active) = element
            && let Some(owner) = self.dom.owner(&active)
        {
            let foreign = native || self.dom.node(&active).is_none();
            let forward = !key.modifiers.contains(Modifiers::SHIFT);
            let can_enter_native =
                self.mount.query_selector("[data-octara-native-view]").ok().flatten().is_some() && !self.has_tab_handler(owner, key);
            let next = if foreign || can_enter_native {
                self.dom_tab_target(&active, forward, foreign).or_else(|| {
                    if !foreign {
                        return None;
                    }
                    self.with_tree(|tree| {
                        tree.front_modal().filter(|&modal| tree.is_in_modal_scope(owner, modal))?;
                        tree.tab_target_from(None, forward).and_then(|node| self.dom.element(node))
                    })
                    .flatten()
                })
            } else {
                None
            };
            if let Some(next) = next {
                // Stay in scope even when browser sequential focus would reach page chrome.
                let _ = undo::focus(&next);
                event.prevent_default();
                return;
            }
        }
        let field = self.event_field(event);
        let shortcut = self.services.borrow().shortcut(key);
        let handled = self.cycle(|app, window| {
            let authored_shortcut = app.runtime().window(window).is_some_and(|window| window.has_shortcut(key));
            let managed_tab = app.runtime().window(window).is_some_and(|window| window.tree().manages_tab());
            if let Some(field) = field.as_ref() {
                self.sync_selection(app, window, field)?;
                if let Some(stamp) = Stamp::read(app, window, field.node)
                    && app
                        .dispatch(
                            window,
                            Input::Editor(EditorEvent::KeyIntercept { session: stamp.session, expected_rev: stamp.rev, key }),
                        )?
                        .handled
                {
                    return Ok(true);
                }
            }
            if field.is_none()
                && (key.key != Key::Tab || authored_shortcut || managed_tab)
                && app.dispatch(window, Input::Interaction(InteractionEvent::Key(key)))?.handled
            {
                return Ok(true);
            }
            // The browser keeps native editing and sequential focus for unhandled keys.
            if let Some((name, chord)) = shortcut
                && app.dispatch(window, Input::Host(HostReply::MenuCommand { name, chord: Some(chord) }))?.handled
            {
                return Ok(true);
            }
            if let Some(field) = field.as_ref()
                && let Some(command @ (EditorCommand::Undo | EditorCommand::Redo)) = octara::tree::editor::command_for_key(key)
                && let Some(stamp) = Stamp::read(app, window, field.node)
            {
                app.dispatch(window, Input::Editor(EditorEvent::Command { session: stamp.session, expected_rev: stamp.rev, command }))?;
                return Ok(true);
            }
            Ok(field.is_none()
                && matches!(key.key, Key::Char('a' | 'A'))
                && matches!(key.modifiers, Modifiers::CTRL | Modifiers::META)
                && self.select_document_region(app, window))
        });
        match handled {
            Ok(true) => event.prevent_default(),
            Err(error) => self.report_error(error),
            Ok(false) if modal_tab => event.prevent_default(),
            Ok(false) => {}
        }
    }

    pub(super) fn with_tree<R>(&self, read: impl FnOnce(&Tree) -> R) -> Option<R> {
        let app = self.app.try_borrow().ok()?;
        Some(read(app.as_ref()?.runtime().window(self.window.get()?)?.tree()))
    }

    fn has_tab_handler(&self, owner: NodeId, key: KeyEvent) -> bool {
        let Ok(app) = self.app.try_borrow() else { return true };
        let Some(window) = self.window.get().and_then(|id| app.as_ref()?.runtime().window(id)) else { return true };
        window.has_shortcut(key) || window.tree().handler(owner, octara::HandlerKind::Key).is_some()
    }

    fn dom_tab_target(&self, active: &Element, forward: bool, foreign: bool) -> Option<HtmlElement> {
        if self.document.active_element().as_ref() != Some(active) {
            return None;
        }
        self.with_tree(|tree| {
            let modal = tree.front_modal()?;
            let lock = tree.front_focus_layer(FocusTrapFeatures::TAB_LOCK);
            let focus_lock = tree.front_focus_layer(FocusTrapFeatures::FOCUS_LOCK);
            let in_scope = |element: &Element| {
                self.dom.owner(element).is_some_and(|owner| {
                    tree.is_in_modal_scope(owner, modal)
                        && lock.is_none_or(|lock| tree.is_in_interaction_scope(owner, lock))
                        && focus_lock.is_none_or(|lock| tree.is_in_interaction_scope(owner, lock))
                }) && element.closest("[inert]").ok().flatten().is_none()
            };
            if !in_scope(active) {
                return None;
            }
            let elements =
                self.mount.query_selector_all("a[href],button,input,select,textarea,iframe,summary,[tabindex],[contenteditable]").ok()?;
            let mut stops = (0..elements.length())
                .filter_map(|index| elements.item(index)?.dyn_into::<HtmlElement>().ok())
                .filter(|element| {
                    element.tab_index() >= 0
                        && in_scope(element)
                        && element.matches(":not(:disabled):not([type=hidden])").unwrap_or(false)
                        && element.get_client_rects().length() > 0
                        && self
                            .browser
                            .get_computed_style(element)
                            .ok()
                            .flatten()
                            .is_some_and(|style| style.get_property_value("visibility").as_deref() == Ok("visible"))
                })
                .collect::<Vec<_>>();
            stops.sort_by_key(|element| (element.tab_index() == 0, element.tab_index()));
            let position = stops.iter().position(|element| element.is_same_node(Some(active)))?;
            let mut following = (1..=stops.len()).map_while(|offset| {
                let next = if forward { position + offset } else { position.checked_sub(offset)? };
                stops.get(next)
            });
            let next = following.next()?;
            if !foreign {
                if self.dom.node(next).is_some() {
                    return None;
                }
                // Treat unregistered controls as stops between logical neighbors.
                let logical = tree.tab_target(forward)?;
                if following.find_map(|element| self.dom.node(element)).is_some_and(|node| node != logical) {
                    return None;
                }
            }
            Some(next.clone())
        })
        .flatten()
    }

    pub(super) fn dom_selection_node(&self, node: Node) -> Option<NodeId> {
        std::iter::successors(Some(node), Node::parent_node).find_map(|node| self.dom.node(node.as_ref()))
    }

    fn select_document_region(&self, app: &App, window: WindowId) -> bool {
        let Some(tree) = app.runtime().window(window).map(|window| window.tree()) else { return false };
        let Some(selection) = self.document.get_selection().ok().flatten() else { return false };
        let Some(region) = selection
            .anchor_node()
            .and_then(|node| self.dom_selection_node(node))
            .and_then(|node| tree.region_of(node))
            .or_else(|| tree.focus().and_then(|node| tree.region_of(node)))
        else {
            return false;
        };
        let texts = tree.selectable_texts(region);
        let Some((first, last)) =
            texts.first().and_then(|&first| self.dom.element(first)).zip(texts.last().and_then(|&last| self.dom.element(last)))
        else {
            return false;
        };
        selection.set_base_and_extent(&first, 0, &last, last.child_nodes().length()).is_ok()
    }

    pub(super) fn format_document_copy(&self) -> Option<String> {
        // A stale document selection can coexist with a focused field.
        if self.active_field().is_some() {
            return None;
        }
        let id = self.window.get()?;
        let mut state = self.app.try_borrow_mut().ok()?;
        let app = state.as_mut()?;
        let tree = app.runtime().window(id)?.tree();
        let selection = self.document_endpoints(tree)?;
        let touches_attachment = |attachments: &[InlineAttachment], range: &Range<usize>| {
            attachments.iter().any(|item| {
                if item.range.is_empty() {
                    (range.start..=range.end).contains(&item.range.start)
                } else {
                    !range.is_empty() && range.start < item.range.end && item.range.start < range.end
                }
            })
        };
        if let Some(region) = selection_region(tree, selection) {
            if let Some(formatted) = app.runtime_mut().format_document_selection(id, region, selection) {
                return Some(formatted);
            }
            // Attachment DOM contents may differ from the logical source.
            let tree = app.runtime().window(id)?.tree();
            let ranges = tree.selected_text_ranges(region, selection)?;
            if !ranges.iter().any(|(node, range)| tree.text(*node).is_some_and(|text| touches_attachment(&text.attachments, range))) {
                return None;
            }
            let mut text = String::new();
            for (index, (node, range)) in ranges.into_iter().enumerate() {
                if index != 0 {
                    text.push('\n');
                }
                text.push_str(tree.text(node)?.text.get(range)?);
            }
            return Some(text);
        }
        let [(node, start), (end_node, end)] = selection;
        let slot = tree.text(node)?;
        let range = start.min(end)..start.max(end);
        (node == end_node && touches_attachment(&slot.attachments, &range)).then(|| slot.text.get(range).map(str::to_owned)).flatten()
    }

    fn document_endpoints(&self, tree: &Tree) -> Option<[Address; 2]> {
        let selection = self.document.get_selection().ok()??;
        if selection.is_collapsed() {
            return None;
        }
        let [anchor, focus] = rich::selection_points(&selection)?;
        Some([self.document_address(tree, anchor)?, self.document_address(tree, focus)?])
    }

    pub(super) fn sync_document_selection(&self, app: &mut App, window: WindowId) -> Result<(), AppError> {
        let Some(tree) = editor_tree(app, window) else { return Ok(()) };
        let observed = self.active_field().is_none().then(|| self.document_endpoints(tree)).flatten();
        let observed = observed.and_then(|points| selection_region(tree, points).map(|region| (region, points)));
        let selection = if let Some((region, addresses)) = observed {
            if tree.doc_selection(region) == Some(addresses) {
                return Ok(());
            }
            Some((tree.guard(region), addresses.map(|(node, offset)| TextPosition { node, offset })))
        } else {
            if tree.selection_endpoints().next().is_none() {
                return Ok(());
            }
            None
        };
        app.dispatch(window, Input::Host(HostReply::DocumentSelection { selection }))?;
        Ok(())
    }

    fn document_address(&self, tree: &Tree, endpoint: rich::SelectionPoint) -> Option<Address> {
        let node = self.dom_selection_node(endpoint.node.clone())?;
        let node = if tree.link(node).is_some() { tree.physical_parent(node)? } else { node };
        let owner = self.dom.element(node)?;
        tree.text(node)?;
        Some((node, endpoint.logical_offset(&owner)?))
    }
}

fn browser_key_event(event: &KeyboardEvent) -> Option<KeyEvent> {
    let name = event.key();
    let key = match name.as_str() {
        "Tab" => Key::Tab,
        "Enter" => Key::Enter,
        "Escape" => Key::Escape,
        "Backspace" => Key::Backspace,
        "Delete" => Key::Delete,
        " " => Key::Space,
        "ArrowUp" => Key::Up,
        "ArrowDown" => Key::Down,
        "ArrowLeft" => Key::Left,
        "ArrowRight" => Key::Right,
        "Home" => Key::Home,
        "End" => Key::End,
        "PageUp" => Key::PageUp,
        "PageDown" => Key::PageDown,
        "ContextMenu" => Key::Menu,
        name => {
            if let Some(number) = name.strip_prefix('F').and_then(|number| number.parse().ok()).filter(|number| (1..=24).contains(number)) {
                Key::F(number)
            } else {
                let mut chars = name.chars();
                let first = chars.next()?;
                if chars.next().is_some() {
                    return None;
                }
                Key::Char(first)
            }
        }
    };
    let mods = modifiers(event.shift_key(), event.ctrl_key(), event.alt_key(), event.meta_key());
    let mut key = KeyEvent::new(key, mods);
    key.repeat = event.repeat();
    let code = event.code();
    key.code = match code.as_str() {
        "Backquote" => Some('`'),
        "Backslash" => Some('\\'),
        "BracketLeft" => Some('['),
        "BracketRight" => Some(']'),
        "Comma" => Some(','),
        "Equal" => Some('='),
        "Minus" => Some('-'),
        "Period" => Some('.'),
        "Quote" => Some('\''),
        "Semicolon" => Some(';'),
        "Slash" => Some('/'),
        _ => ["Key", "Digit"].iter().find_map(|prefix| {
            let mut chars = code.strip_prefix(prefix)?.chars();
            let first = chars.next()?;
            chars.next().is_none().then(|| first.to_ascii_lowercase())
        }),
    };
    Some(key)
}
