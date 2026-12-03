//! Native view builders, props, and events.

use super::super::prop::{IntoProp, Prop};
use super::{Content, El, RareProps, element};
use octara_core::model::native::{NativeSlot, TypedNativeProps};
use octara_core::runtime::{HandlerEvent, HandlerOutcome, WriteCx};
use octara_core::tree::{NodeContent, tables::HandlerKind};

impl RareProps {
    prop_setters! {
        set_native_props(Prop<TypedNativeProps>) => native_props,
    }
}

/// A view backed by a factory registered by one of the application's modules.
#[track_caller]
pub fn typed_native_view(kind: &'static str, props: impl IntoProp<TypedNativeProps>) -> El {
    element(Content::Node(NodeContent::Native { kind, slot: NativeSlot::Overlay })).typed_native_props(props)
}

impl El {
    pub fn native_slot(mut self, native_slot: NativeSlot) -> Self {
        let Content::Node(NodeContent::Native { slot, .. }) = &mut self.props.content else {
            panic!("native_slot requires a native view");
        };
        *slot = native_slot;
        self
    }

    /// Supplies an in-process payload to a registered native view factory.
    pub fn typed_native_props(mut self, props: impl IntoProp<TypedNativeProps>) -> Self {
        self.props.rare_mut().set_native_props(props.into_prop());
        self
    }

    /// Handles events whose payload has the requested Rust type.
    pub fn on_typed_native<E: 'static>(self, f: impl Fn(&mut WriteCx<'_>, &'static str, &E) + 'static) -> Self {
        self.handle(HandlerKind::Native, move |w, event| {
            if let HandlerEvent::TypedNative(event) = event
                && let Some(payload) = event.downcast_ref::<E>()
            {
                f(w, event.name, payload);
                return HandlerOutcome { consumed: true, ..Default::default() };
            }
            HandlerOutcome::default()
        })
    }
}
