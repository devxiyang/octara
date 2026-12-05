//! Pointer contact admission, motion, release, and cancellation.

use super::*;

impl InteractionArbiter {
    pub(super) fn down(
        &mut self,
        tree: &Tree,
        decision: &mut InteractionDecision,
        mut contact: Contact,
        mods: Modifiers,
        context: InteractionContext<'_>,
    ) {
        if let Some(active) = &mut self.contact {
            if contact.id != active.id && contact.kind == PointerKind::Touch && active.kind == PointerKind::Touch {
                active.cancel_gesture(decision);
                self.last_tap = None;
            }
            return;
        }
        if !finite(contact.down) {
            return;
        }
        let previous_drag = self.window_drag_press.take();
        let Some(action) = contact_action(tree, contact.target, contact.button, None) else { return };
        let modal = tree.front_modal();
        let hit = contact.target.hit.node();
        let blocked = modal.is_some_and(|modal| hit.is_none_or(|node| !tree.is_in_modal_scope(node, modal)));
        if !blocked && scoped_action(tree, action, modal).is_none() {
            return;
        }
        contact.outside_modal = blocked;
        contact.target.action = if blocked { None } else { action };
        contact.activation_blocked = hit.is_some_and(|node| tree.is_busy(node));
        if contact.activation_blocked {
            self.last_press = None;
            self.last_tap = None;
        }
        let text_target = (context.text_selection && contact.button == Button::Primary && !blocked)
            .then(|| TextPointerTarget::at(tree, hit?, action.and_then(TargetGuard::node)))
            .flatten();
        contact.extends_link_selection = contact.button == Button::Primary
            && mods.contains(Modifiers::SHIFT)
            && action.and_then(TargetGuard::node).is_some_and(|node| {
                tree.link(node).is_some() && tree.region_of(node).and_then(|region| tree.doc_selection(region)).is_some()
            });
        contact.text = self.text_press(text_target, contact.kind, contact.down, mods, context.now);

        let dismissal = tree.outside_dismissal(hit, modal);
        if contact.kind == PointerKind::Touch && context.keyboard_open {
            contact.deferred_dismissal = dismissal.map(|layer| tree.guard(layer));
        }
        if blocked && contact.deferred_dismissal.is_none() {
            if let Some(layer) = dismissal {
                decision.dismiss(tree, layer);
            }
            return;
        }

        if contact.button == Button::Primary
            && !blocked
            && action.is_none()
            && contact.text.is_none()
            && let Some(region) = hit.and_then(|hit| window_drag_region(tree, hit, modal))
        {
            if let Some(layer) = dismissal {
                decision.dismiss(tree, layer);
            }
            let target = tree.guard(region);
            let maximize = contact.kind != PointerKind::Touch
                && previous_drag.is_some_and(|(pointer, press)| {
                    pointer == contact.id
                        && press.target == target
                        && press.kind == contact.kind
                        && context.now.checked_sub(press.now).is_some_and(|elapsed| elapsed <= self.tuning.double_click)
                        && distance(press.pos, contact.down) <= self.slop(contact.kind)
                });
            if !maximize {
                self.window_drag_press =
                    Some((contact.id, LastPress { target, kind: contact.kind, pos: contact.down, now: context.now, count: 1 }));
            }
            self.last_press = None;
            self.last_tap = None;
            decision.intents.push(InteractionIntent::WindowDrag { target, maximize });
            return;
        }

        let mut focus = None;
        if contact.button == Button::Primary && !blocked {
            let action = contact.target.action.and_then(TargetGuard::node);
            if !contact.activation_blocked {
                contact.pressed_feedback = hit.and_then(|hit| {
                    tree.logical_ancestors(hit).find(|&node| {
                        Some(node) != action
                            && tree.interactive_in(node, modal)
                            && tree.node(node).is_some_and(|core| core.flags.contains(NodeFlags::INTERACTION_STATE))
                    })
                });
                for node in action.into_iter().chain(contact.pressed_feedback) {
                    decision.state(node, State::PRESSED, true);
                }
            }
            if contact.kind == PointerKind::Touch && context.keyboard_open && action.is_none_or(|node| tree.editor(node).is_none()) {
                contact.deferred_editor = tree.focus().filter(|&node| tree.editor(node).is_some()).map(|node| tree.guard(node));
            }
            if contact.deferred_editor.is_none() {
                focus =
                    Some(FocusHandoff { hit: contact.target.hit, action: contact.target.action, outside_dismissal: dismissal.is_some() });
            }
        }
        decision.pointer_focus(tree, focus, dismissal.filter(|_| contact.deferred_dismissal.is_none()));
        if context.text_selection && contact.button == Button::Primary && !blocked && contact.kind != PointerKind::Touch {
            decision
                .intents
                .push(InteractionIntent::TextPointer(contact.text.map_or(TextPointerIntent::Clear, |text| text.down(contact.down))));
        }
        contact.begin_gesture(tree, context.now);
        self.contact = Some(contact);
    }

    pub(super) fn moved(
        &mut self,
        tree: &Tree,
        decision: &mut InteractionDecision,
        contact: &mut Contact,
        pos: Point,
        context: InteractionContext<'_>,
    ) {
        let now = context.now;
        let previous = std::mem::replace(&mut contact.at, pos);
        if previous == pos {
            return;
        }
        let delta = displacement(previous, pos);
        match contact.mode {
            ContactMode::Dragging(target) => {
                let velocity = contact.velocity.as_mut().expect("drag velocity tracker").push(now, displacement(pos, previous));
                contact.drag(tree, decision, target, DragPhase::Move, velocity);
            }
            ContactMode::Scrolling(target) => contact.scroll(decision, target, TouchScrollPhase::Move, delta, now),
            ContactMode::Selecting => contact.text.expect("selecting contact").moved(decision, pos),
            ContactMode::Pressed => self.begin_moved_contact(tree, decision, contact, context),
            _ => {}
        }
    }

    pub(super) fn up(
        &self,
        tree: &Tree,
        decision: &mut InteractionDecision,
        contact: &mut Contact,
        target: Option<ContactTarget>,
        modifiers: Modifiers,
        now: Duration,
    ) {
        contact.clear_press(decision);
        match contact.mode {
            ContactMode::Dragging(target) => {
                let velocity = contact.velocity.as_mut().expect("drag velocity tracker").push(now, Vec2::default());
                return contact.drag(tree, decision, target, DragPhase::End, velocity);
            }
            ContactMode::Scrolling(target) => return contact.scroll(decision, target, TouchScrollPhase::End, Vec2::default(), now),
            ContactMode::Spent | ContactMode::Transferring(_) | ContactMode::Selecting => return,
            ContactMode::Pressed => {}
        }

        let modal = tree.front_modal();
        let release_scope = if contact.target.action.is_some() { modal } else { None };
        let Some(released) = target.map_or(Some(None), |target| contact_action(tree, target, contact.button, release_scope)) else {
            return;
        };
        if contact.target.action.is_some() && contact.target.action != released {
            return;
        }
        let hit = target.and_then(|target| target.hit.node());
        let dismissal =
            contact.deferred_dismissal.and_then(TargetGuard::node).filter(|&layer| tree.outside_dismissal(hit, modal) == Some(layer));

        let deferred_editor = contact.deferred_editor.is_some_and(|editor| editor.node() == tree.focus() && tree.contains_target(editor));
        let deferred_dismissal = dismissal.is_some() && contact.button == Button::Primary && !contact.outside_modal;
        let focus = (deferred_editor || deferred_dismissal).then_some(FocusHandoff {
            hit: contact.target.hit,
            action: contact.target.action,
            outside_dismissal: dismissal.is_some(),
        });
        decision.pointer_focus(tree, focus, dismissal);
        if contact.kind == PointerKind::Touch
            && let Some(text) = contact.text
        {
            decision.intents.push(InteractionIntent::TextPointer(text.down(contact.down)));
        }
        if let Some(action) = contact.target.action
            && !contact.activation_blocked
            && hit.is_none_or(|node| !tree.is_busy(node))
        {
            decision.intents.push(InteractionIntent::Activate(ActivationIntent {
                hit: contact.target.hit,
                action,
                kind: ActivationKind::Pointer { button: contact.button, kind: contact.kind, pos: contact.at, modifiers, now },
                extends_link_selection: contact.extends_link_selection,
            }));
        }
    }

    pub(super) fn cancel(&mut self, tree: &Tree, decision: &mut InteractionDecision, now: Duration) {
        if let Some(capture) = self.scrollbar.take() {
            capture.cancel(decision);
        }
        self.last_press = None;
        self.last_text_press = None;
        self.last_tap = None;
        self.window_drag_press = None;
        self.end_transfer(tree, decision, None);
        if let Some(mut contact) = self.contact.take() {
            contact.clear_press(decision);
            contact.cancel_gesture(decision);
            match contact.mode {
                ContactMode::Dragging(target) => contact.drag(tree, decision, target, DragPhase::Cancel, Vec2::default()),
                ContactMode::Scrolling(target) => contact.scroll(decision, target, TouchScrollPhase::Cancel, Vec2::default(), now),
                _ => {}
            }
        }
    }

    pub(super) fn slop(&self, kind: PointerKind) -> f32 {
        if kind == PointerKind::Touch { self.tuning.touch_drag_threshold } else { self.tuning.drag_threshold }
    }

    pub(super) fn drag_out_source(tree: &Tree, contact: &Contact) -> Option<NodeId> {
        if !matches!(contact.mode, ContactMode::Pressed)
            || contact.kind == PointerKind::Touch
            || contact.button != Button::Primary
            || contact.outside_modal
        {
            return None;
        }
        tree.drag_out_source(contact.target.hit.node()?)
    }
}
