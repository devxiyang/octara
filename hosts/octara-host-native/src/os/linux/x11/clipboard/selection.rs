//! Serves requests against the owned X11 clipboard selection.

use super::{Outgoing, Selection, TRANSFER_TIMEOUT, XResult, older};
use std::time::Instant;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, EventMask, PropMode, Property, SelectionNotifyEvent,
    SelectionRequestEvent, Window,
};
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{CURRENT_TIME, NONE};

impl Selection {
    pub(super) fn dispatch(&mut self, event: Event) {
        match event {
            Event::SelectionRequest(request) if request.owner == self.owner && request.selection == self.atoms.CLIPBOARD => {
                self.serve(request);
            }
            Event::SelectionClear(event) if event.owner == self.owner && event.selection == self.atoms.CLIPBOARD => {
                if self.owned.as_ref().is_some_and(|owned| !older(event.time, owned.timestamp)) {
                    self.owned = None;
                }
            }
            Event::PropertyNotify(event) if event.state == Property::DELETE => self.send_chunk((event.window, event.atom)),
            Event::DestroyNotify(event) => self.outgoing.retain(|(window, _), _| *window != event.window),
            _ => {}
        }
    }

    fn serve(&mut self, request: SelectionRequestEvent) {
        let property = if request.property == NONE { request.target } else { request.property };
        let result = if self.owned.as_ref().is_some_and(|owned| request.time == CURRENT_TIME || !older(request.time, owned.timestamp)) {
            if request.target == self.atoms.MULTIPLE && request.property != NONE {
                self.multiple(request.requestor, property)
            } else {
                self.serve_target(request.requestor, request.target, property)
            }
        } else {
            Err("X11 clipboard request outside its ownership interval".into())
        };
        let notify = SelectionNotifyEvent {
            response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: request.time,
            requestor: request.requestor,
            selection: request.selection,
            target: request.target,
            property: if result.is_ok() { property } else { NONE },
        };
        let _ = self.connection.send_event(false, request.requestor, EventMask::NO_EVENT, notify);
        let _ = self.connection.flush();
    }

    fn multiple(&mut self, window: Window, property: Atom) -> XResult<()> {
        let list = self.connection.get_property(false, window, property, self.atoms.ATOM_PAIR, 0, 4096)?.reply()?;
        let Some(mut pairs) = list.value32().filter(|_| list.type_ == self.atoms.ATOM_PAIR && list.bytes_after == 0).map(Vec::from_iter)
        else {
            return Err("Invalid X11 clipboard MULTIPLE request".into());
        };
        let (conversions, remainder) = pairs.as_chunks_mut::<2>();
        if !remainder.is_empty() {
            return Err("Invalid X11 clipboard MULTIPLE pairs".into());
        }
        for [target, destination] in conversions {
            if *destination == property || self.serve_target(window, *target, *destination).is_err() {
                *destination = NONE;
            }
        }
        self.connection.change_property32(PropMode::REPLACE, window, property, self.atoms.ATOM_PAIR, &pairs)?.check()?;
        Ok(())
    }

    fn serve_target(&mut self, window: Window, target: Atom, property: Atom) -> XResult<()> {
        let owned = self.owned.as_ref().ok_or("No X11 clipboard ownership")?;
        if property == NONE || self.outgoing.contains_key(&(window, property)) {
            return Err("Unavailable X11 clipboard request property".into());
        }
        if target == self.atoms.TARGETS {
            let targets: Vec<_> = [self.atoms.TARGETS, self.atoms.TIMESTAMP, self.atoms.MULTIPLE]
                .into_iter()
                .chain(owned.targets.iter().map(|(atom, _)| *atom))
                .collect();
            self.connection.change_property32(PropMode::REPLACE, window, property, AtomEnum::ATOM, &targets)?.check()?;
        } else if target == self.atoms.TIMESTAMP {
            self.connection.change_property32(PropMode::REPLACE, window, property, AtomEnum::INTEGER, &[owned.timestamp])?.check()?;
        } else {
            let payload = &owned.targets.iter().find(|(atom, _)| *atom == target).ok_or("Unavailable X11 clipboard target")?.1;
            if payload.data.len() <= self.chunk_size {
                self.connection.change_property8(PropMode::REPLACE, window, property, payload.type_, &payload.data)?.check()?;
            } else {
                let payload = payload.clone();
                if window != self.owner && !self.outgoing.keys().any(|(active, _)| *active == window) {
                    self.watch(window, EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY)?;
                }
                let size = u32::try_from(payload.data.len()).unwrap_or(u32::MAX);
                if let Err(error) = self
                    .connection
                    .change_property32(PropMode::REPLACE, window, property, self.atoms.INCR, &[size])
                    .map_err(Into::into)
                    .and_then(|cookie| cookie.check().map_err(Into::into))
                {
                    self.unwatch_idle(window);
                    return Err(error);
                }
                self.outgoing.insert((window, property), Outgoing { payload, offset: 0, deadline: Instant::now() + TRANSFER_TIMEOUT });
            }
        }
        Ok(())
    }

    fn watch(&self, window: Window, mask: EventMask) -> XResult<()> {
        self.connection.change_window_attributes(window, &ChangeWindowAttributesAux::new().event_mask(mask))?.check()?;
        Ok(())
    }

    pub(super) fn unwatch_idle(&self, window: Window) {
        if window != self.owner && !self.outgoing.keys().any(|(active, _)| *active == window) {
            let _ = self.watch(window, EventMask::NO_EVENT);
        }
    }

    fn send_chunk(&mut self, key @ (window, property): (Window, Atom)) {
        let Some(transfer) = self.outgoing.get_mut(&key) else { return };
        let end = transfer.offset.saturating_add(self.chunk_size).min(transfer.payload.data.len());
        let data = &transfer.payload.data[transfer.offset..end];
        let stored = self
            .connection
            .change_property8(PropMode::APPEND, window, property, transfer.payload.type_, data)
            .is_ok_and(|cookie| cookie.check().is_ok());
        if stored && !data.is_empty() {
            transfer.offset = end;
            transfer.deadline = Instant::now() + TRANSFER_TIMEOUT;
        } else {
            self.outgoing.remove(&key);
            self.unwatch_idle(window);
        }
    }
}
