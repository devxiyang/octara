//! Element behavior, interaction, and event handlers.

use super::super::{
    behavior::{Behavior, Handler},
    prop::{IntoProp, Prop},
    style::Styled,
};
use super::{Command, El, RareProps};
use crate::DragEvent;
use octara_core::model::{
    geometry::Point,
    input::{
        ContextMenuEvent, DragItem, DragPayload, DropAxis, DropEvent, DropHover, DroppedFile, GestureEvent, KeyEvent, LinkEvent, PasteEvent,
    },
    style::StyleProp,
};
use octara_core::runtime::{HandlerEvent, HandlerOutcome, WriteCx};
use octara_core::tree::{
    NodeFlags,
    arbiter::InteractionPayload,
    tables::{DropTarget, HandlerKind},
};
use std::{mem, sync::Arc};

impl RareProps {
    prop_setters! {
        set_disabled(Prop<bool>) => disabled,
        set_busy(Prop<bool>) => busy,
        set_key_context(Arc<str>) => key_context,
    }

    #[inline(never)]
    fn extend_disabled(&mut self, mut value: Prop<bool>) {
        self.disabled = Some(match self.disabled.take() {
            Some(Prop::Static(true)) => Prop::Static(true),
            Some(Prop::Dyn(mut existing)) => Prop::Dyn(Box::new(move |read| {
                existing(read)
                    || match &mut value {
                        Prop::Static(value) => *value,
                        Prop::Dyn(value) => value(read),
                    }
            })),
            _ => value,
        });
    }

    #[inline(never)]
    fn extend_behavior(&mut self, behavior: Behavior) {
        self.behavior.extend(behavior);
    }

    #[inline(never)]
    fn prepend_behavior(&mut self, mut behavior: Behavior) {
        behavior.extend(mem::take(&mut self.behavior));
        self.behavior = behavior;
    }

    fn set_drag_source(&mut self, payload: DragPayload) {
        self.drag_drop.get_or_insert_with(Box::default).source = Some(payload);
    }

    fn set_drop_target(&mut self, target: DropTarget) {
        self.drag_drop.get_or_insert_with(Box::default).target = Some(target);
    }

    fn enable_keyboard_drag(&mut self) {
        self.drag_drop.get_or_insert_with(Box::default).keyboard = true;
    }

    #[inline(never)]
    fn push_command(&mut self, command: Command) {
        self.commands.push(command);
    }
}

impl<C> El<C> {
    /// Lets unclaimed primary presses on this element move the host window.
    pub fn window_drag_region(mut self, enabled: bool) -> Self {
        self.props.set_flag(NodeFlags::WINDOW_DRAG_REGION, enabled);
        self
    }

    /// Controls whether this element itself can be targeted by a pointer.
    pub fn pointer_events(self, enabled: bool) -> Self {
        self.style(StyleProp::PointerEvents(enabled))
    }

    /// Lets pointer input reach elements behind this one.
    pub fn pointer_events_none(self) -> Self {
        self.pointer_events(false)
    }

    pub fn preserve_focus_on_press(self) -> Self {
        self.flags(NodeFlags::PRESERVE_FOCUS)
    }

    pub fn disabled(mut self, value: impl IntoProp<bool>) -> Self {
        self.props.rare_mut().set_disabled(value.into_prop());
        self
    }

    /// Blocks activation while busy and keeps the element eligible for focus.
    pub fn busy(mut self, value: impl IntoProp<bool>) -> Self {
        self.props.rare_mut().set_busy(value.into_prop());
        self
    }

    /// Adds a disabling condition while preserving any condition already authored.
    pub fn disabled_when(mut self, value: impl IntoProp<bool>) -> Self {
        self.props.rare_mut().extend_disabled(value.into_prop());
        self
    }

    /// Gives this element pointer interaction states even without an activation callback.
    pub fn track_interaction(self) -> Self {
        self.flags(NodeFlags::INTERACTION_STATE)
    }

    pub fn behavior(mut self, configure: impl FnOnce(Behavior) -> Behavior) -> Self {
        let behavior = configure(Behavior::default());
        if !behavior.is_empty() {
            self.props.rare_mut().extend_behavior(behavior);
        }
        self
    }

    /// Installs component behavior ahead of handlers already authored by the caller.
    pub fn behavior_first(mut self, configure: impl FnOnce(Behavior) -> Behavior) -> Self {
        let behavior = configure(Behavior::default());
        if !behavior.is_empty() {
            self.props.rare_mut().prepend_behavior(behavior);
        }
        self
    }

    pub fn on(self, kind: HandlerKind, f: impl Fn(&mut WriteCx<'_>, &HandlerEvent<'_>) + 'static) -> Self {
        self.handler(Handler::Event(kind, Box::new(f)))
    }

    pub fn handle(self, kind: HandlerKind, f: impl Fn(&mut WriteCx<'_>, &HandlerEvent<'_>) -> HandlerOutcome + 'static) -> Self {
        self.handler(Handler::Raw(kind, Box::new(f)))
    }

    pub fn on_tap(self, f: impl Fn(&mut WriteCx<'_>) + 'static) -> Self {
        self.handler(Handler::Action(HandlerKind::Press, Box::new(f)))
    }

    pub(super) fn handler(mut self, handler: Handler) -> Self {
        self.props.rare_mut().behavior.push(handler);
        self
    }

    /// Intercepts rich-text link events. A consumed press suppresses default navigation.
    pub fn on_link(self, f: impl Fn(&mut WriteCx<'_>, &LinkEvent) -> bool + 'static) -> Self {
        self.handle(HandlerKind::Link, move |write, event| {
            let consumed = matches!(event, HandlerEvent::Link(link) if f(write, link));
            HandlerOutcome { consumed, ..Default::default() }
        })
    }

    /// Receives the viewport geometry and available actions for a context-menu request.
    pub fn on_context_menu(self, f: impl Fn(&mut WriteCx<'_>, &ContextMenuEvent) -> bool + 'static) -> Self {
        self.handle(HandlerKind::ContextMenu, move |write, event| {
            let consumed = matches!(event, HandlerEvent::ContextMenu(menu) if f(write, menu));
            HandlerOutcome { consumed, ..Default::default() }
        })
    }

    pub fn on_double_press(self, f: impl Fn(&mut WriteCx<'_>) + 'static) -> Self {
        self.handler(Handler::Action(HandlerKind::DoublePress, Box::new(f)))
    }

    /// Receives gestures on this element or its logical descendants. Return `true` to stop bubbling.
    pub fn on_gesture(self, f: impl Fn(&mut WriteCx<'_>, &GestureEvent) -> bool + 'static) -> Self {
        self.handle(HandlerKind::Gesture, move |write, event| {
            let consumed = matches!(event, HandlerEvent::Gesture(gesture) if f(write, gesture));
            HandlerOutcome { consumed, ..Default::default() }
        })
    }

    pub fn on_secondary_press(self, f: impl Fn(&mut WriteCx<'_>, Point) + 'static) -> Self {
        self.handle(HandlerKind::SecondaryPress, move |write, event| {
            if let HandlerEvent::Interaction { payload: InteractionPayload::Press { pos, .. }, .. } = *event {
                f(write, pos);
                HandlerOutcome { consumed: true, ..Default::default() }
            } else {
                HandlerOutcome::default()
            }
        })
    }

    pub fn on_drag(self, f: impl Fn(&mut WriteCx<'_>, DragEvent) + 'static) -> Self {
        self.on(HandlerKind::Drag, move |write, event| {
            if let HandlerEvent::Interaction { payload: InteractionPayload::Drag(drag), .. } = *event {
                f(write, drag);
            }
        })
    }

    /// Offers data to the desktop or browser when a primary pointer drag begins.
    /// Return `None` to decline the drag.
    pub fn on_drag_start(self, f: impl Fn(&mut WriteCx<'_>) -> Option<Vec<DragItem>> + 'static) -> Self {
        self.handle(HandlerKind::DragStart, move |write, event| {
            let consumed = match event {
                HandlerEvent::Interaction { payload: InteractionPayload::DragOut { contact }, .. } => {
                    f(write).is_some_and(|items| write.start_drag_out(items, *contact))
                }
                _ => false,
            };
            HandlerOutcome { consumed, ..Default::default() }
        })
    }

    /// Starts a guarded element drag when the pointer exceeds its movement threshold.
    pub fn draggable(mut self, payload: DragPayload) -> Self {
        self.props.rare_mut().set_drag_source(payload);
        self
    }

    /// Accepts an element drag with one of the given kinds. The receiver's axis
    /// divides its bounds into before, inside, and after regions.
    pub fn drop_target(
        mut self,
        kinds: impl IntoIterator<Item = impl Into<Arc<str>>>,
        axis: DropAxis,
        on_drop: impl Fn(&mut WriteCx<'_>, &DropEvent) + 'static,
    ) -> Self {
        self.props.rare_mut().set_drop_target(DropTarget { kinds: kinds.into_iter().map(Into::into).collect(), axis });
        self.on(HandlerKind::Drop, move |write, event| {
            if let HandlerEvent::Interaction { payload: InteractionPayload::Drop { event, .. }, .. } = event {
                on_drop(write, event);
            }
        })
    }

    /// Reports entry, position changes, and departure during an element drag.
    pub fn on_drop_hover(self, on_hover: impl Fn(&mut WriteCx<'_>, &DropHover) + 'static) -> Self {
        self.on(HandlerKind::DropHover, move |write, event| {
            if let HandlerEvent::Interaction { payload: InteractionPayload::DropHover { event, .. }, .. } = event {
                on_hover(write, event);
            }
        })
    }

    /// Makes a draggable row focusable. Space or Enter grabs and drops it,
    /// arrows select a sibling receiver, and Escape cancels the operation.
    pub fn reorder_keys(mut self) -> Self {
        self.props.rare_mut().enable_keyboard_drag();
        self.focusable()
    }

    /// Accepts a file drop when this is the closest interactive receiver to the hit node.
    /// Native hosts supply local paths. Browsers supply display names.
    pub fn on_file_drop(self, f: impl Fn(&mut WriteCx<'_>, &[DroppedFile]) + 'static) -> Self {
        self.handler(Handler::FileDrop(Box::new(f)))
    }

    pub fn on_toggle(self, f: impl Fn(&mut WriteCx<'_>) + 'static) -> Self {
        self.handler(Handler::Action(HandlerKind::Toggle, Box::new(f)))
    }

    pub fn on_key(self, f: impl Fn(&mut WriteCx<'_>, &KeyEvent) -> bool + 'static) -> Self {
        self.handler(Handler::Key(Box::new(f)))
    }

    /// Receives paste gestures targeted at this element or a logical descendant.
    pub fn on_paste(self, f: impl Fn(&mut WriteCx<'_>, &PasteEvent) -> bool + 'static) -> Self {
        self.handler(Handler::Paste(Box::new(f)))
    }

    pub fn on_focus(self, f: impl Fn(&mut WriteCx<'_>) + 'static) -> Self {
        self.handler(Handler::Action(HandlerKind::Focus, Box::new(f)))
    }

    pub fn on_blur(self, f: impl Fn(&mut WriteCx<'_>) + 'static) -> Self {
        self.handler(Handler::Action(HandlerKind::Blur, Box::new(f)))
    }

    pub fn on_hover(self, f: impl Fn(&mut WriteCx<'_>, bool) + 'static) -> Self {
        self.handler(Handler::Hover(Box::new(f)))
    }

    pub fn on_command(mut self, name: impl Into<Arc<str>>, f: impl Fn(&mut WriteCx<'_>) + 'static) -> Self {
        self.props.rare_mut().push_command((name.into(), Box::new(f)));
        self
    }

    pub fn key_context(mut self, name: impl Into<Arc<str>>) -> Self {
        self.props.rare_mut().set_key_context(name.into());
        self
    }
}
