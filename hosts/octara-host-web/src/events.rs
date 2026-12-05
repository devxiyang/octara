//! Routes browser input and connection events to the window driver.

use super::*;

impl Driver {
    pub(super) fn connect(self: &Rc<Self>) -> Result<(), JsValue> {
        self.watch_resolution()?;
        for query in [&self.dark_mode, &self.reduced_motion, &self.reduced_transparency, &self.high_contrast].into_iter().flatten() {
            self.listen(query.as_ref(), "change", false, |driver, _| {
                driver.refresh_preferences.set(true);
                driver.schedule_frame();
            })?;
        }
        for name in ["languagechange", "resize"] {
            self.listen(self.browser.as_ref(), name, false, |driver, _| {
                driver.refresh_preferences.set(true);
                driver.schedule_frame();
            })?;
        }
        if let Some(viewport) = self.browser.visual_viewport() {
            for name in ["resize", "scroll"] {
                self.listen(viewport.as_ref(), name, false, |driver, _| driver.schedule_frame())?;
            }
        }
        for name in ["pointerdown", "pointermove", "pointerup", "pointercancel", "pointerleave"] {
            // Track release outside the mount and use the physical hit for captured touch pointers.
            let target =
                if matches!(name, "pointerup" | "pointermove" | "pointercancel") { self.browser.as_ref() } else { self.mount.as_ref() };
            self.listen(target, name, matches!(name, "pointerup" | "pointercancel"), move |driver, event| driver.pointer(name, &event))?;
        }
        self.connect_gestures()?;
        self.listen(self.mount.as_ref(), "click", false, |driver, event| {
            if let Some(input) = event.target().and_then(|target| target.dyn_into::<web_sys::HtmlInputElement>().ok())
                && input.type_() == "checkbox"
                && driver.dom.node(input.as_ref()).is_some()
            {
                event.prevent_default();
                if event.dyn_ref::<MouseEvent>().is_some_and(|mouse| mouse.detail() == 0) {
                    // Canceled native activation restores the pre-click properties.
                    // Reapply the authored state after the browser finishes that step.
                    spawn_local(async move {
                        let checked = input.get_attribute("aria-checked");
                        input.set_checked(checked.as_deref() == Some("true"));
                        input.set_indeterminate(checked.as_deref() == Some("mixed"));
                    });
                }
            }
            let Some(mouse) = event.dyn_ref::<MouseEvent>() else { return };
            if mouse.detail() != 0 {
                if let Some(link) = event_element(&event).and_then(|element| element.closest("a").ok().flatten())
                    && driver.dom.node(link.as_ref()).is_some()
                {
                    // The window's pointer cycle already decided the link activation.
                    event.prevent_default();
                }
                return;
            }
            // Keyboard, assistive-technology and programmatic clicks can arrive without a contact.
            let Ok(consumed) = driver.cycle(|app, id| {
                let Some(contact) = driver.contact(app, id, &event) else { return Ok(false) };
                let tree = app.runtime().window(id).ok_or(AppError::UnknownWindow(id))?.tree();
                if contact.hit.node().is_some_and(|node| tree.is_busy(node)) {
                    return Ok(true);
                }
                let Some(target) = contact.action else { return Ok(false) };
                app.dispatch(id, Input::Host(HostReply::ActivateRequested { target })).map(|receipt| receipt.handled)
            }) else {
                return;
            };
            if consumed {
                event.prevent_default();
            }
        })?;
        self.listen(self.mount.as_ref(), "contextmenu", false, |driver, event| {
            if let Some(element) = event_element(&event)
                && let Ok(app) = driver.app.try_borrow()
                && let Some(window) = app.as_ref().and_then(|app| app.runtime().window(driver.window.get()?))
                && let Some(hit) = driver.dom.target(window.tree(), element.as_ref()).and_then(|hit| hit.hit.node())
                && std::iter::successors(Some(hit), |&node| window.tree().logical_parent(node)).any(|node| {
                    window.tree().is_interactive(node)
                        && [octara::HandlerKind::SecondaryPress, octara::HandlerKind::ContextMenu]
                            .into_iter()
                            .any(|kind| window.tree().handler(node, kind).is_some())
                })
            {
                event.prevent_default();
            }
        })?;
        self.listen(self.mount.as_ref(), "dragstart", false, |driver, event| driver.drag_out(&event))?;
        for name in ["focus", "blur"] {
            self.listen(self.browser.as_ref(), name, false, move |driver, _| {
                if name == "blur" {
                    driver.cancel_gestures();
                    driver.pointer.set(None);
                }
                driver.send(Input::Interaction(InteractionEvent::WindowActive(name == "focus")));
            })?;
        }
        self.listen(self.document.as_ref(), "visibilitychange", false, |driver, _| {
            driver.report_visibility(!driver.document.hidden());
        })?;
        self.listen(self.browser.as_ref(), "pagehide", false, |driver, event| {
            driver.report_visibility(false);
            if !event.dyn_ref::<PageTransitionEvent>().is_some_and(PageTransitionEvent::persisted) {
                driver.stop();
            }
        })?;
        self.listen(self.browser.as_ref(), "pageshow", false, |driver, _| {
            driver.report_visibility(!driver.document.hidden());
        })?;
        self.listen(self.document.as_ref(), "fullscreenchange", false, |driver, _| driver.schedule_frame())?;
        self.listen(self.browser.as_ref(), "popstate", false, |driver, event| {
            let Some(event) = event.dyn_ref::<PopStateEvent>() else { return };
            let url = driver.browser.location().href().ok();
            if let Err(error) = driver.cycle(|app, id| {
                if let Some(history) = driver.history.borrow_mut().as_mut() {
                    history.popstate(app, id, event.state(), url)
                } else {
                    location_event(app, id, url, UrlSource::BrowserHistory)
                }
            }) {
                driver.report_error(error);
            }
        })?;
        self.listen(self.mount.as_ref(), "scroll", true, |driver, event| {
            if let Some(target) = event.target()
                && let Some(node) = driver.dom.node(target.as_ref())
                && let Some(element) = target.dyn_ref::<HtmlElement>()
            {
                let offset = undo::scroll_offset(element);
                match driver.cycle(|app, id| {
                    let tree = app.runtime().window(id).ok_or(AppError::UnknownWindow(id))?.tree();
                    let Some(slot) = tree.scroll(node) else { return Ok(false) };
                    let at_end = match slot.policy.anchor {
                        octara_core::model::scroll::ScrollAnchorPolicy::FollowTail { threshold_px } => {
                            let max_y = (element.scroll_height() - element.client_height()).max(0) as f32;
                            offset.y >= max_y - threshold_px.max(0.0)
                        }
                        _ => false,
                    };
                    let target = tree.guard(node);
                    app.dispatch(id, Input::Host(HostReply::ScrollChanged { target, offset, at_end }))?;
                    Ok(true)
                }) {
                    Ok(true) => {}
                    Ok(false) => {
                        driver.dom.resize_nodes(&[node]);
                        driver.refresh.set(true);
                        driver.schedule_frame();
                    }
                    Err(error) => driver.report_error(error),
                }
            }
        })?;
        self.connect_editor()?;
        self.listen(self.mount.as_ref(), "dragover", false, |driver, event| driver.file_drop(&event, false))?;
        self.listen(self.mount.as_ref(), "drop", false, |driver, event| driver.file_drop(&event, true))?;

        // A rem-sized box tracks computed root font changes even when the mount keeps its size.
        let text_scale_probe = dom::html(&self.document, "span")?;
        text_scale_probe.set_attribute("aria-hidden", "true")?;
        text_scale_probe.set_attribute(
            "style",
            "all:initial!important;display:block!important;position:fixed!important;bottom:100%!important;left:0!important;\
             width:0!important;height:1rem!important;overflow:hidden!important;visibility:hidden!important;pointer-events:none!important;",
        )?;
        let probe_parent = self.document.body().map(Element::from).or_else(|| self.document.document_element());
        let probe_parent = probe_parent.ok_or("Octara needs a document element to observe text scale")?;
        let weak = Rc::downgrade(self);
        let probe = text_scale_probe.clone();
        let callback = Closure::new(move |entries: Array| {
            let Some(driver) = weak.upgrade().filter(|driver| !driver.stopped.get()) else { return };
            let mut nodes = Vec::new();
            for entry in entries.iter() {
                let target = entry.unchecked_into::<ResizeObserverEntry>().target();
                if let Some(node) = driver.dom.node(target.as_ref()) {
                    nodes.push(node);
                } else if target == *driver.mount || target == *probe {
                    driver.refresh_preferences.set(true);
                }
            }
            if !nodes.is_empty() {
                driver.dom.resize_nodes(&nodes);
                driver.refresh.set(true);
            }
            // Delivery happens during browser layout. Publish any resulting DOM changes on a new frame.
            driver.schedule_frame();
        });
        let observer = ResizeObserver::new(callback.as_ref().unchecked_ref())?;
        probe_parent.append_child(&text_scale_probe)?;
        observer.observe(&text_scale_probe);
        observer.observe(&self.mount);
        self.dom.install_observer(observer.clone());
        self.resize.replace(Some(Resize { observer, text_scale_probe, _callback: callback }));
        Ok(())
    }

    fn watch_resolution(self: &Rc<Self>) -> Result<(), JsValue> {
        // A monitor or zoom change can alter DPR while the mount stays the same CSS size.
        let dpr = self.browser.device_pixel_ratio();
        let Some(query) = self.browser.match_media(&format!("(resolution: {dpr}dppx)"))? else { return Ok(()) };
        let target: EventTarget = query.into();
        let weak = Rc::downgrade(self);
        let callback = Closure::<dyn Fn(Event)>::new(move |_| {
            let Some(driver) = weak.upgrade().filter(|driver| !driver.stopped.get()) else { return };
            driver.schedule_frame();
            // Replace the query after its callback returns.
            spawn_local(async move {
                if !driver.stopped.get()
                    && let Err(error) = driver.watch_resolution()
                {
                    web_sys::console::error_1(&error);
                }
            });
        });
        target.add_event_listener_with_callback("change", callback.as_ref().unchecked_ref())?;
        self.resolution_watch.set(Some(Listener { target, name: "change", capture: false, callback }));
        Ok(())
    }

    pub(super) fn listen(
        self: &Rc<Self>,
        target: &EventTarget,
        name: &'static str,
        capture: bool,
        action: impl Fn(&Rc<Self>, Event) + 'static,
    ) -> Result<(), JsValue> {
        let weak = Rc::downgrade(self);
        // Focus can dispatch another event synchronously while publishing a projection.
        let callback = Closure::<dyn Fn(Event)>::new(move |event: Event| {
            if let Some(driver) =
                weak.upgrade().filter(|driver| !driver.stopped.get() && !driver.dom.is_projecting() && driver.services.try_borrow().is_ok())
            {
                action(&driver, event);
            }
        });
        let options = AddEventListenerOptions::new();
        options.set_capture(capture);
        if matches!(name, "wheel" | "touchstart" | "touchmove") {
            options.set_passive(false);
        }
        target.add_event_listener_with_callback_and_add_event_listener_options(name, callback.as_ref().unchecked_ref(), &options)?;
        self.listeners.borrow_mut().push(Listener { target: target.clone(), name, capture, callback });
        Ok(())
    }

    pub(super) fn contact(&self, app: &App, id: WindowId, event: &Event) -> Option<ContactTarget> {
        let tree = app.runtime().window(id)?.tree();
        event.target().and_then(|target| self.dom.target(tree, target.as_ref())).or_else(|| {
            event_element(event).filter(|element| self.mount.is_same_node(Some(element)))?;
            Some(ContactTarget { hit: TargetGuard::for_window(tree.id()), action: None })
        })
    }

    fn pointer(&self, name: &str, event: &Event) {
        let Some(pointer) = event.dyn_ref::<PointerEvent>() else { return };
        let id = PointerId(pointer.pointer_id() as u32 as u64);
        let kind = match pointer.pointer_type().as_str() {
            "touch" => PointerKind::Touch,
            "pen" => PointerKind::Pen,
            _ => PointerKind::Mouse,
        };
        if (kind == PointerKind::Touch && self.pinch_pointer(name, id, pointer)) || !pointer.is_primary() {
            return;
        }
        if matches!(name, "pointerup" | "pointercancel") && self.pointer.get() != Some(id) {
            return;
        }
        if name == "pointermove"
            && self.pointer.get() != Some(id)
            && event_element(event).is_none_or(|target| !self.mount.contains(Some(&target)))
        {
            return;
        }
        let pos = self.window_point(pointer.client_x() as f32, pointer.client_y() as f32);
        if kind == PointerKind::Mouse {
            self.gestures.cursor.set((name != "pointerleave").then_some(pos));
        }
        let mods = modifiers(pointer.shift_key(), pointer.ctrl_key(), pointer.alt_key(), pointer.meta_key());
        let result = self.cycle(|app, window| {
            let input = match name {
                "pointerdown" => {
                    let button = match pointer.button() {
                        0 => Button::Primary,
                        1 => Button::Middle,
                        2 => Button::Secondary,
                        _ => return Ok(false),
                    };
                    let Some(target) = self.contact(app, window, event) else { return Ok(false) };
                    let tree = app.runtime().window(window).expect("browser window").tree();
                    let preserve_focus = target
                        .action
                        .and_then(|guard| guard.node())
                        .and_then(|node| tree.node(node))
                        .is_some_and(|node| node.flags.contains(NodeFlags::PRESERVE_FOCUS));
                    let blocked_by_modal =
                        tree.front_modal().is_some_and(|modal| target.hit.node().is_none_or(|node| !tree.is_in_modal_scope(node, modal)));
                    if preserve_focus || blocked_by_modal {
                        event.prevent_default();
                    }
                    if let Some(previous) = self.pointer.replace(Some(id)) {
                        app.dispatch(window, Input::Interaction(InteractionEvent::PointerCancel { id: previous }))?;
                    }
                    let keyboard_open = kind == PointerKind::Touch && self.active_field().is_some();
                    app.runtime_mut().set_keyboard_open(window, keyboard_open);
                    InteractionEvent::PointerDown { id, kind, target, pos, button, mods }
                }
                "pointermove" => InteractionEvent::PointerMove { id, pos, mods },
                "pointerup" => {
                    self.pointer.set(None);
                    let tree = app.runtime().window(window).expect("browser window").tree();
                    let target = if event_element(event).is_some_and(|element| element.has_pointer_capture(pointer.pointer_id())) {
                        self.document
                            .element_from_point(pointer.client_x() as f32, pointer.client_y() as f32)
                            .and_then(|element| self.dom.target(tree, element.as_ref()))
                    } else {
                        self.contact(app, window, event)
                    };
                    InteractionEvent::PointerUp { id, target, pos, mods }
                }
                "pointercancel" => {
                    self.pointer.set(None);
                    InteractionEvent::PointerCancel { id }
                }
                "pointerleave" => InteractionEvent::PointerLeave,
                _ => return Ok(false),
            };
            app.dispatch(window, Input::Interaction(input)).map(|receipt| receipt.handled)
        });
        // Keep the page's own context menu when no app interaction consumed the event.
        if name == "pointerup" && pointer.button() == 2 && result == Ok(true) {
            event.prevent_default();
        }
    }

    fn file_drop(&self, event: &Event, dropped: bool) {
        let Some(drag) = event.dyn_ref::<DragEvent>() else { return };
        let Some(transfer) = drag.data_transfer() else { return };
        if !transfer.types().iter().any(|kind| kind.as_string().as_deref() == Some("Files")) {
            return;
        }
        let rect = self.mount.get_bounding_client_rect();
        let pos = Point::new(drag.client_x() as f32 - rect.x() as f32, drag.client_y() as f32 - rect.y() as f32);
        if !dropped {
            let target =
                self.app.try_borrow().ok().and_then(|app| app.as_ref()?.runtime().window(self.window.get()?)?.file_drop_target(pos));
            if target.is_some() {
                transfer.set_drop_effect("copy");
                event.prevent_default();
            }
            return;
        }
        let Some(files) = transfer.files() else { return };
        let files: Vec<_> = (0..files.length()).filter_map(|idx| files.get(idx)).map(|file| DroppedFile::Name(file.name())).collect();
        if files.is_empty() {
            return;
        }
        if let Err(error) = self.cycle(|app, window| {
            let Some(target) = app.runtime().window(window).and_then(|runtime| runtime.file_drop_target(pos)) else { return Ok(()) };
            event.prevent_default();
            app.dispatch(window, Input::Host(HostReply::FilesDropped { target, files }))?;
            Ok(())
        }) {
            self.report_error(error);
        }
    }
}
