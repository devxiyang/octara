//! Translate AppKit pointer, wheel, and gesture input while the native event is available.

use super::{DragEvent, OctaraView};
use crate::os::{PlatformEvent, PointerPhase, apple_frame_clock::input_instant, macos::input::modifiers};
use objc2::{DefinedClass, Message};
use objc2_app_kit::NSEvent;
use octara_core::model::input::{Button, InteractionEvent, PointerId, PointerKind};

impl OctaraView {
    pub(super) fn interaction(&self, native: &NSEvent, event: InteractionEvent) {
        self.emit(PlatformEvent::Interaction { window: self.ivars().id, event, timestamp: input_instant(native.timestamp()) });
    }

    pub(super) fn cursor_moved(&self, event: &NSEvent) {
        self.emit(PlatformEvent::CursorMoved {
            window: self.ivars().id,
            position: self.position(event.locationInWindow()),
            modifiers: modifiers(event.modifierFlags()),
            timestamp: input_instant(event.timestamp()),
        });
    }

    pub(super) fn button(&self, event: &NSEvent, phase: PointerPhase) {
        let button = match event.buttonNumber() {
            0 => Button::Primary,
            1 => Button::Secondary,
            2 => Button::Middle,
            _ => return,
        };
        let input = PlatformEvent::Pointer {
            window: self.ivars().id,
            phase,
            position: Some(self.position(event.locationInWindow())),
            id: PointerId(0),
            kind: PointerKind::Mouse,
            button,
            modifiers: modifiers(event.modifierFlags()),
            timestamp: input_instant(event.timestamp()),
        };
        if phase == PointerPhase::Moved {
            let _keep_alive = self.retain();
            (self.ivars().dispatch)(input, Some(DragEvent { view: self, event }));
        } else {
            self.emit(input);
        }
    }
}
