//! Scroll observation, policies, and touch input.

use super::super::style::Styled;
use super::{El, RareProps};
use octara_core::model::{
    geometry::Vec2,
    scroll::{ScrollAnchorPolicy, ScrollState, ScrollWindow},
    style::StyleProp,
};
use octara_core::runtime::{HandlerEvent, HandlerOutcome, ReadSignal, Signal, WriteCx};
use octara_core::tree::{NodeFlags, arbiter::InteractionPayload, tables::HandlerKind};

impl RareProps {
    prop_setters! {
        set_scroll(Signal<Vec2>) => scroll,
    }
}

impl<C> El<C> {
    /// Publishes this element's current scroll offset to a signal.
    pub fn observe_scroll(mut self, signal: Signal<Vec2>) -> Self {
        self.props.rare_mut().set_scroll(signal);
        self
    }

    /// Publishes scroll state only when the offset leaves the supplied window.
    pub fn observe_scroll_window(mut self, window: impl Into<ReadSignal<ScrollWindow>>, signal: Signal<ScrollState>) -> Self {
        self.props.rare_mut().scroll_window = Some((window.into(), signal));
        self
    }

    /// Publishes the current logical offset, overscroll, velocity, and activity.
    pub fn observe_scroll_state(mut self, signal: Signal<ScrollState>) -> Self {
        self.props.rare_mut().scroll_state = Some(signal);
        self
    }

    /// Sets how a captured touch scroll dismisses an active soft keyboard.
    pub fn scroll_dismisses_keyboard(mut self, mode: octara_core::model::input::ScrollDismissesKeyboard) -> Self {
        use octara_core::model::input::ScrollDismissesKeyboard;
        self.props.flags.remove(NodeFlags::DISMISS_KEYBOARD_IMMEDIATELY | NodeFlags::DISMISS_KEYBOARD_INTERACTIVELY);
        self.flags(match mode {
            ScrollDismissesKeyboard::Never => NodeFlags::empty(),
            ScrollDismissesKeyboard::Immediately => NodeFlags::DISMISS_KEYBOARD_IMMEDIATELY,
            ScrollDismissesKeyboard::Interactively => NodeFlags::DISMISS_KEYBOARD_INTERACTIVELY,
        })
    }

    /// Follows the bottom of the content until the user scrolls away.
    pub fn follow_tail(self) -> Self {
        self.style(StyleProp::ScrollAnchor(ScrollAnchorPolicy::FollowTail { threshold_px: 1.0 }))
    }

    /// Keeps the first visible content in place when content above it changes.
    pub fn maintain_scroll_anchor(self, enabled: bool) -> Self {
        let anchor = if enabled { ScrollAnchorPolicy::MaintainFirstVisible } else { ScrollAnchorPolicy::None };
        self.style(StyleProp::ScrollAnchor(anchor))
    }

    /// Sets the visibility of this scrollport's overlay scrollbars.
    pub fn scrollbar(self, visibility: octara_core::model::style::ScrollbarVisibility) -> Self {
        self.style(StyleProp::Scrollbar(visibility))
    }

    pub fn on_touch_scroll_pre(self, f: impl Fn(&mut WriteCx<'_>, Vec2) -> HandlerOutcome + 'static) -> Self {
        self.on_touch_scroll(HandlerKind::TouchScrollPre, f)
    }

    pub fn on_touch_scroll_post(self, f: impl Fn(&mut WriteCx<'_>, Vec2) -> HandlerOutcome + 'static) -> Self {
        self.on_touch_scroll(HandlerKind::TouchScrollPost, f)
    }

    /// Observes direct overscroll changes and the end or cancellation of a touch pull.
    pub fn on_overscroll(self, f: impl Fn(&mut WriteCx<'_>, octara_core::model::input::OverscrollEvent) + 'static) -> Self {
        self.handle(HandlerKind::Overscroll, move |write, event| {
            if let HandlerEvent::Interaction { payload: InteractionPayload::Overscroll(overscroll), .. } = *event {
                f(write, overscroll);
            }
            HandlerOutcome::default()
        })
    }

    fn on_touch_scroll(self, kind: HandlerKind, f: impl Fn(&mut WriteCx<'_>, Vec2) -> HandlerOutcome + 'static) -> Self {
        self.handle(kind, move |write, event| {
            if let HandlerEvent::Interaction { payload: InteractionPayload::TouchScroll { available }, .. } = *event {
                f(write, available)
            } else {
                HandlerOutcome::default()
            }
        })
    }
}
