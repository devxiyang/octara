//! Handles Wayland pointer, touch, and pinch events.

use super::{Contact, GrabContact, Pinch, PointerFocus, Protocol};
use crate::os::PointerPhase;
use octara_core::model::geometry::Point;
use octara_core::model::input::{Button, GesturePhase, PointerId};
use wayland_client::backend::ObjectId;
use wayland_client::protocol::{wl_pointer, wl_touch};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::pointer_gestures::zv1::client::zwp_pointer_gesture_pinch_v1::{self, ZwpPointerGesturePinchV1};

fn axis_index(axis: WEnum<wl_pointer::Axis>) -> Option<usize> {
    match axis {
        WEnum::Value(wl_pointer::Axis::HorizontalScroll) => Some(0),
        WEnum::Value(wl_pointer::Axis::VerticalScroll) => Some(1),
        _ => None,
    }
}

impl Dispatch<wl_pointer::WlPointer, ObjectId> for Protocol {
    fn event(
        state: &mut Self,
        object: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        data: &ObjectId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wl_pointer::Event::*;

        let Some(seat) = state.shared.seat(data) else { return };
        let mut seat = seat.borrow_mut();
        let modifiers = seat.keyboard.modifiers;
        let super::Seat { pointer, clock, .. } = &mut *seat;
        let Some(pointer) = pointer.as_mut().filter(|pointer| pointer.object == *object) else { return };
        match event {
            Enter { serial, surface, surface_x, surface_y } => {
                if let Some(window) = state.shared.window(&surface) {
                    let focus = PointerFocus {
                        surface,
                        window: window.id,
                        position: Point::new(surface_x as f32, surface_y as f32),
                        enter_serial: serial,
                    };
                    focus.motion(&state.shared, modifiers, None);
                    pointer.focus = Some(focus);
                    state.shared.apply_cursor(pointer);
                }
            }
            Leave { .. } => pointer.leave(&state.shared, modifiers),
            Motion { time, surface_x, surface_y } => {
                let timestamp = Some(clock.event(time));
                if let Some(focus) = &mut pointer.focus {
                    focus.position = Point::new(surface_x as f32, surface_y as f32);
                    if let Some(serial) = pointer.grab {
                        let event = focus.button(PointerPhase::Moved, self::Button::Primary, modifiers, timestamp);
                        state.shared.emit_grab(event, data, GrabContact::Pointer, serial);
                    } else {
                        focus.motion(&state.shared, modifiers, timestamp);
                    }
                }
            }
            Button { button, state: input, serial, time } => {
                let timestamp = Some(clock.event(time));
                let button = match button {
                    0x110 => self::Button::Primary,
                    0x111 => self::Button::Secondary,
                    0x112 => self::Button::Middle,
                    _ => return,
                };
                let Some(focus) = &pointer.focus else { return };
                match input {
                    WEnum::Value(wl_pointer::ButtonState::Pressed) => {
                        let event = focus.button(PointerPhase::Started, button, modifiers, timestamp);
                        if button == self::Button::Primary {
                            pointer.grab = Some(serial);
                            state.shared.emit_grab(event, data, GrabContact::Pointer, serial);
                        } else {
                            state.shared.emit(event);
                        }
                        let surface = focus.surface.clone();
                        seat.record_serial(surface, serial);
                    }
                    WEnum::Value(wl_pointer::ButtonState::Released) => {
                        if button == self::Button::Primary {
                            pointer.grab = None;
                        }
                        state.shared.emit(focus.button(PointerPhase::Ended, button, modifiers, timestamp));
                    }
                    _ => {}
                }
            }
            AxisSource { axis_source } => pointer.scroll.source = axis_source.into_result().ok(),
            Axis { axis, value, time } => {
                if let Some(index) = axis_index(axis) {
                    pointer.scroll.delta[index] += value as f32;
                    pointer.scroll.delta_at = Some(clock.event(time));
                    if object.version() < 5
                        && let Some(focus) = &pointer.focus
                    {
                        pointer.scroll.flush(&state.shared, focus, modifiers);
                    }
                }
            }
            AxisStop { axis, time } => {
                if let Some(index) = axis_index(axis) {
                    pointer.scroll.stopped[index] = true;
                    pointer.scroll.stop_at = Some(clock.event(time));
                }
            }
            AxisDiscrete { axis, discrete } => {
                if let Some(index) = axis_index(axis) {
                    pointer.scroll.wheel_ticks[index] = Some(discrete as f32);
                }
            }
            AxisValue120 { axis, value120 } => {
                if let Some(index) = axis_index(axis) {
                    pointer.scroll.wheel_ticks[index] = Some(value120 as f32 / 120.0);
                }
            }
            Frame => {
                if let Some(focus) = &pointer.focus {
                    pointer.scroll.flush(&state.shared, focus, modifiers);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_touch::WlTouch, ObjectId> for Protocol {
    fn event(state: &mut Self, object: &wl_touch::WlTouch, event: wl_touch::Event, data: &ObjectId, _: &Connection, _: &QueueHandle<Self>) {
        use wl_touch::Event::*;

        let Some(seat) = state.shared.seat(data) else { return };
        let mut seat = seat.borrow_mut();
        if seat.touch.as_ref() != Some(object) {
            return;
        }
        let modifiers = seat.keyboard.modifiers;
        match event {
            Down { serial, surface, id, x, y, time } => {
                let timestamp = Some(seat.clock.event(time));
                if let Some(window) = state.shared.window(&surface) {
                    let pointer = (u64::from(data.protocol_id()) << 32) | u64::from(id as u32);
                    let contact = Contact {
                        window: window.id,
                        id: PointerId(pointer),
                        position: Point::new(x as f32, y as f32),
                        serial: Some(serial),
                    };
                    let event = contact.event(PointerPhase::Started, modifiers, timestamp);
                    state.shared.emit_grab(event, data, GrabContact::Touch(id), serial);
                    seat.contacts.insert(id, contact);
                    seat.record_serial(surface, serial);
                }
            }
            Motion { id, x, y, time } => {
                let timestamp = Some(seat.clock.event(time));
                if let Some(contact) = seat.contacts.get_mut(&id)
                    && contact.serial.is_some()
                {
                    contact.position = Point::new(x as f32, y as f32);
                    contact.emit(&state.shared, PointerPhase::Moved, modifiers, timestamp);
                }
            }
            Up { id, time, .. } => {
                let timestamp = Some(seat.clock.event(time));
                if let Some(contact) = seat.contacts.remove(&id)
                    && contact.serial.is_some()
                {
                    contact.emit(&state.shared, PointerPhase::Ended, modifiers, timestamp);
                }
            }
            Cancel => seat.cancel_contacts(&state.shared),
            _ => {}
        }
    }
}

impl Dispatch<ZwpPointerGesturePinchV1, ObjectId> for Protocol {
    fn event(
        state: &mut Self,
        object: &ZwpPointerGesturePinchV1,
        event: zwp_pointer_gesture_pinch_v1::Event,
        data: &ObjectId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwp_pointer_gesture_pinch_v1::Event::*;

        let Some(seat) = state.shared.seat(data) else { return };
        let mut seat = seat.borrow_mut();
        let modifiers = seat.keyboard.modifiers;
        let super::Seat { pointer, clock, .. } = &mut *seat;
        let Some(pointer) = pointer.as_mut().filter(|pointer| pointer.pinch.as_ref() == Some(object)) else { return };
        match event {
            Begin { surface, time, .. } => {
                let timestamp = Some(clock.event(time));
                if let Some(focus) = pointer.focus.as_ref().filter(|focus| focus.surface == surface) {
                    let gesture = Pinch { window: focus.window, anchor: focus.position, scale: 1.0, rotation: 0.0 };
                    gesture.emit(&state.shared, GesturePhase::Started, 1.0, 0.0, modifiers, timestamp);
                    pointer.gesture = Some(gesture);
                }
            }
            Update { scale, rotation, time, .. } => {
                let timestamp = Some(clock.event(time));
                if let Some(gesture) = &mut pointer.gesture
                    && let Some((delta_scale, delta_radians)) = gesture.update(scale as f32, rotation as f32)
                {
                    gesture.emit(&state.shared, GesturePhase::Changed, delta_scale, delta_radians, modifiers, timestamp);
                }
            }
            End { cancelled, time, .. } => {
                let timestamp = Some(clock.event(time));
                if let Some(gesture) = pointer.gesture.take() {
                    let phase = if cancelled == 0 { GesturePhase::Ended } else { GesturePhase::Cancelled };
                    gesture.emit(&state.shared, phase, 1.0, 0.0, modifiers, timestamp);
                }
            }
            _ => {}
        }
    }
}
