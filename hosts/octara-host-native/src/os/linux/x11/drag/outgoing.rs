//! Drives an outgoing XDND session and its selection transfers.

use super::{Native, Outgoing, OutgoingTransfer, Position, TRANSFER_TIMEOUT, XResult, grab_events, older_timestamp, send, site_at};
use std::collections::HashSet;
use std::time::Instant;
use x11rb::connection::RequestConnection;
use x11rb::errors::ReplyError;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ConnectionExt, EventMask, PropMode, PropertyNotifyEvent, SELECTION_NOTIFY_EVENT,
    SelectionNotifyEvent, SelectionRequestEvent, Window,
};
use x11rb::wrapper::ConnectionExt as _;

impl Outgoing {
    pub(super) fn tracking(&self) -> bool {
        self.release.is_none()
    }

    pub(super) fn position_blocked(&self, stale: &HashSet<(Window, Window)>) -> bool {
        self.waiting_status || self.target.is_some_and(|target| stale.contains(&(self.owner, target.window)))
    }

    pub(super) fn motion(&mut self, native: &Native, position: Position, stale: &mut HashSet<(Window, Window)>) {
        let atoms = &native.atoms;
        let target = site_at(native, position);
        if target != self.target {
            self.leave(native, stale);
            self.target = target;
            self.waiting_status = false;
            self.accepted = false;
            self.latest = None;
            self.update_cursor(native);
            if let Some(target) = target {
                let mut data = [self.owner, (target.version << 24) | u32::from(self.formats.len() > 3), 0, 0, 0];
                for (slot, (atom, _)) in data[2..].iter_mut().zip(&self.formats) {
                    *slot = *atom;
                }
                send(native, target.proxy, target.window, atoms.XdndEnter, data);
            }
        }
        if self.position_blocked(stale) {
            self.latest = Some(position);
        } else {
            self.send_position(native, position);
        }
    }

    pub(super) fn send_position(&mut self, native: &Native, position: Position) {
        if let Some(target) = self.target {
            let packed = (u32::from(position.x as u16) << 16) | u32::from(position.y as u16);
            let data = [self.owner, 0, packed, position.time, native.atoms.XdndActionCopy];
            self.waiting_status = send(native, target.proxy, target.window, native.atoms.XdndPosition, data);
            if !self.waiting_status {
                self.accepted = false;
            }
        }
    }

    pub(super) fn update_cursor(&self, native: &Native) {
        if self.tracking() {
            let cursor = if self.accepted { self.accept_cursor } else { self.reject_cursor };
            let _ = native.conn.change_active_pointer_grab(cursor, x11rb::CURRENT_TIME, grab_events());
        }
    }

    pub(super) fn ungrab(&mut self, native: &Native) {
        let _ = native.conn.ungrab_pointer(x11rb::CURRENT_TIME);
        if std::mem::take(&mut self.keyboard_grabbed) {
            let _ = native.conn.ungrab_keyboard(x11rb::CURRENT_TIME);
        }
    }

    fn leave(&self, native: &Native, stale: &mut HashSet<(Window, Window)>) {
        if let Some(target) = self.target {
            if self.waiting_status {
                stale.insert((self.owner, target.window));
            }
            send(native, target.proxy, target.window, native.atoms.XdndLeave, [self.owner, 0, 0, 0, 0]);
        }
    }

    pub(super) fn drop_on_target(&mut self, native: &Native) -> bool {
        let Some(target) = self.target.filter(|_| self.accepted) else { return false };
        let time = self.release.unwrap_or(x11rb::CURRENT_TIME);
        self.dropped = send(native, target.proxy, target.window, native.atoms.XdndDrop, [self.owner, 0, time, 0, 0]);
        self.deadline = Some(Instant::now() + TRANSFER_TIMEOUT);
        self.dropped
    }

    pub(super) fn cleanup(mut self, native: &Native, stale: &mut HashSet<(Window, Window)>) {
        if self.tracking() {
            self.ungrab(native);
        }
        if !self.dropped {
            self.leave(native, stale);
        }
        for stream in self.streams.drain(..) {
            stream.restore_mask(native);
        }
        for cursor in [self.accept_cursor, self.reject_cursor] {
            if cursor != x11rb::NONE {
                let _ = native.conn.free_cursor(cursor);
            }
        }
        let selection = native.atoms.XdndSelection;
        let conn = &native.conn;
        // A SelectionClear may indicate another client now owns the drag selection.
        if conn.get_selection_owner(selection).ok().and_then(|cookie| cookie.reply().ok()).is_some_and(|reply| reply.owner == self.owner) {
            let _ = conn.set_selection_owner(x11rb::NONE, selection, self.time);
        }
    }

    pub(super) fn selection_request(&mut self, native: &Native, event: &SelectionRequestEvent) {
        let property = if event.property == x11rb::NONE { event.target } else { event.property };
        let accepted = !older_timestamp(event.time, self.time) && self.write_selection(native, event, property).is_ok();
        let response = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: event.time,
            requestor: event.requestor,
            selection: event.selection,
            target: event.target,
            property: if accepted { property } else { x11rb::NONE },
        };
        let _ = native.conn.send_event(false, event.requestor, EventMask::NO_EVENT, response);
    }

    fn write_selection(&mut self, native: &Native, event: &SelectionRequestEvent, property: Atom) -> XResult<()> {
        let conn = &native.conn;
        let atoms = &native.atoms;
        let requestor = event.requestor;
        let target = event.target;
        if target == atoms.TARGETS {
            let mut targets = vec![atoms.TARGETS, atoms.TIMESTAMP];
            targets.extend(self.formats.iter().map(|(atom, _)| *atom));
            conn.change_property32(PropMode::REPLACE, requestor, property, AtomEnum::ATOM, &targets)?.check()?;
        } else if target == atoms.TIMESTAMP {
            conn.change_property32(PropMode::REPLACE, requestor, property, AtomEnum::INTEGER, &[self.time])?.check()?;
        } else {
            let format = self.formats.iter().position(|(atom, _)| *atom == target).ok_or("Unsupported XDND selection target")?;
            let data = &self.formats[format].1;
            if data.len() <= chunk_size(native) {
                conn.change_property8(PropMode::REPLACE, requestor, property, target, data)?.check()?;
            } else {
                // Serialize incremental streams per requestor so its event mask has one owner.
                if self.streams.iter().any(|stream| stream.requestor == requestor) {
                    return Err("Requestor already has an incremental XDND transfer".into());
                }
                let previous_mask = conn.get_window_attributes(requestor)?.reply()?.your_event_mask;
                let mask = previous_mask | EventMask::PROPERTY_CHANGE;
                conn.change_window_attributes(requestor, &ChangeWindowAttributesAux::new().event_mask(mask))?.check()?;
                let stream = OutgoingTransfer { requestor, property, format, offset: 0, previous_mask };
                let result = conn
                    .change_property32(PropMode::REPLACE, requestor, property, atoms.INCR, &[data.len() as u32])
                    .map_err(ReplyError::from)
                    .and_then(|cookie| cookie.check());
                if let Err(error) = result {
                    stream.restore_mask(native);
                    return Err(error.into());
                }
                self.streams.push(stream);
            }
        }
        if self.dropped {
            self.deadline = Some(Instant::now() + TRANSFER_TIMEOUT);
        }
        Ok(())
    }

    pub(super) fn send_chunk(&mut self, native: &Native, event: &PropertyNotifyEvent) -> bool {
        let Some(index) = self.streams.iter().position(|stream| stream.requestor == event.window && stream.property == event.atom) else {
            return false;
        };
        let stream = &mut self.streams[index];
        let (target, data) = &self.formats[stream.format];
        let end = (stream.offset + chunk_size(native)).min(data.len());
        let chunk = &data[stream.offset..end];
        let sent = native
            .conn
            .change_property8(PropMode::REPLACE, event.window, event.atom, *target, chunk)
            .ok()
            .is_some_and(|cookie| cookie.check().is_ok());
        stream.offset = end;
        if !sent || chunk.is_empty() {
            self.streams.swap_remove(index).restore_mask(native);
        }
        if self.dropped {
            self.deadline = Some(Instant::now() + TRANSFER_TIMEOUT);
        }
        true
    }
}

impl OutgoingTransfer {
    fn restore_mask(&self, native: &Native) {
        let _ = native.conn.change_window_attributes(self.requestor, &ChangeWindowAttributesAux::new().event_mask(self.previous_mask));
    }
}

fn chunk_size(native: &Native) -> usize {
    native.conn.maximum_request_bytes().saturating_sub(64).clamp(1, 64 * 1024)
}
