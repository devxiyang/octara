use super::{Shell, frame_input, trace, tracing};
use crate::os::{FileDropPhase, OsHost, PlatformKey, PointerPhase};
use crate::window::{FileDrop, HostWindow};
use octara::runtime::cycle::AppError;
use octara::runtime::{Input, WindowId, WindowRuntime};
use octara::tree::editor::EditorSession;
use octara_core::model::geometry::Point;
use octara_core::model::identity::TargetGuard;
use octara_core::model::input::{
    Button, ContactTarget, DroppedFile, EditorEvent, HostReply, InteractionEvent, Modifiers, PointerId, PointerKind, TextEdit, TimedPacket,
    WheelPhase, WheelStage,
};
use std::path::PathBuf;
use std::time::{Duration, Instant};

impl Shell {
    fn event_time(&self, timestamp: Option<Instant>) -> Duration {
        timestamp
            .filter(|_| !self.config.manual_clock)
            .map(|at| at.saturating_duration_since(self.started))
            .or_else(|| self.input_time())
            .unwrap_or_else(|| self.app.runtime().now())
    }

    pub(super) fn dispatch(&mut self, id: WindowId, input: Input) -> Result<bool, String> {
        self.dispatch_at(id, input, None)
    }

    fn dispatch_at(&mut self, id: WindowId, input: Input, event_time: Option<Duration>) -> Result<bool, String> {
        self.flush_frame_input(None)?;
        let time = self.input_time().map(|now| event_time.map_or(now, |at| now.max(at)));
        let resync_editor = matches!(
            input,
            Input::Editor(_) | Input::Interaction(InteractionEvent::WindowActive(_)) | Input::Host(HostReply::FocusChanged { .. })
        );
        let service = match &input {
            Input::Host(HostReply::ServiceReply { id, .. }) => Some(*id),
            _ => None,
        };
        let mut keyboard_open = None;
        if let Some(host) = self.windows.get_mut(&id) {
            let open = host.os.scene().is_some_and(|scene| scene.keyboard_open());
            self.app.runtime_mut().set_keyboard_open(id, open);
            keyboard_open = Some(open);
            if let Some(request) = service {
                host.service_cleanup.remove(&request);
            }
        }
        if let Some(hook) = &mut self.hook {
            hook.before_input(&self.app, id, &input);
        }
        let receipt =
            tracing::dispatch_frame_inputs(&mut self.app, &mut self.hook, id, [TimedPacket::at(input, event_time)], time, keyboard_open);
        if resync_editor
            && let Some(host) = self.windows.get_mut(&id)
            && let Some(runtime) = self.app.runtime().window(id)
        {
            host.synchronize_editor(runtime);
        }
        match receipt {
            Ok(receipt) => Ok(receipt.handled),
            Err(AppError::UnknownWindow(_)) => Ok(false),
            Err(error) => Err(error.to_string()),
        }
    }

    pub(super) fn flush_file_drops(&mut self) -> Result<(), String> {
        let batches: Vec<_> = self.windows.values_mut().filter_map(|host| Some((host.id, host.file_drop.take()?))).collect();
        for (id, batch) in batches {
            if let Some(target) = batch.target {
                self.dispatch(id, Input::Host(HostReply::FilesDropped { target, files: batch.files }))?;
            }
        }
        Ok(())
    }

    fn hit(&self, id: WindowId, at: Point, time: Duration) -> Option<ContactTarget> {
        let runtime = self.app.runtime().window(id)?;
        let host = self.windows.get(&id)?;
        let engine = runtime.host_engine::<octara_pipeline::NativeEngine>()?;
        let epoch = engine.epoch();
        let projected = engine.latest().is_some_and(|frame| frame.epoch == epoch) && !host.resize_pending();
        let hit = projected.then(|| runtime.hit_test_at(at, time)).flatten().filter(|_| engine.epoch() == epoch);
        Some(hit.unwrap_or_else(|| {
            let tree = runtime.tree();
            let hit = if runtime.has_scroll_tracks() { tree.guard(tree.root()) } else { TargetGuard::for_window(tree.id()) };
            ContactTarget { hit, action: None }
        }))
    }

    fn move_physical_pointer(&mut self, id: WindowId, pos: Point, mods: Modifiers, at: Duration) -> bool {
        if !self.ready_for_physical_event(id, at)
            || !self.windows.get(&id).is_some_and(|host| host.pointer.is_some() && host.pointer_modifiers == mods)
            || !self.app.runtime_mut().move_pointer_within_hover(id, pos, at)
        {
            return false;
        }
        let host = self.windows.get_mut(&id).expect("checked window");
        host.pointer = Some(pos);
        host.request_frame();
        self.physical_event = true;
        true
    }

    pub(super) fn pointer(
        &mut self,
        os: &mut dyn OsHost,
        id: WindowId,
        phase: PointerPhase,
        (at, timestamp): (Option<Point>, Option<Instant>),
        contact: (PointerId, PointerKind, Button),
        mods: Modifiers,
    ) -> Result<bool, String> {
        let event_time = self.event_time(timestamp);
        let Some(host) = self.windows.get(&id) else { return Ok(false) };
        let (pointer, kind, button) = contact;
        let at = at.or_else(|| self.queued_cursor(id).map(|(pos, _)| pos)).or(host.pointer);
        if let (PointerPhase::Moved, Some(pos)) = (phase, at) {
            let event = InteractionEvent::PointerMove { id: pointer, pos, mods };
            if button == Button::Primary
                && kind != PointerKind::Touch
                && self.app.runtime().window(id).is_some_and(|window| window.will_start_drag_out(pointer, pos))
            {
                // AppKit and Wayland require the native event or grab to remain active.
                self.flush_frame_input(None)?;
                self.update_mouse_position(id, kind, at, mods);
                let handled = self.dispatch_at(id, Input::Interaction(event), Some(event_time))?;
                if self.app.runtime().has_start_drag_out(id, pointer) {
                    self.drain_commands(os)?;
                }
                return Ok(handled);
            }
            if kind == PointerKind::Mouse && self.move_physical_pointer(id, pos, mods, event_time) {
                return Ok(false);
            }
            let cursor = (kind == PointerKind::Mouse).then_some((pos, mods));
            return self.queue_frame_input(os, id, TimedPacket::at(event, Some(event_time)), cursor);
        }
        self.update_mouse_position(id, kind, at, mods);
        let event = match phase {
            PointerPhase::Started => {
                let Some(at) = at else { return Ok(false) };
                let Some(target) = self.hit(id, at, event_time) else { return Ok(false) };
                InteractionEvent::PointerDown { id: pointer, kind, target, pos: at, button, mods }
            }
            PointerPhase::Moved => return Ok(false),
            PointerPhase::Ended => {
                let Some(pos) = at else { return Ok(false) };
                InteractionEvent::PointerUp { id: pointer, target: self.hit(id, pos, event_time), pos, mods }
            }
            PointerPhase::Cancelled => InteractionEvent::PointerCancel { id: pointer },
        };
        let handled = self.dispatch_at(id, Input::Interaction(event), Some(event_time))?;
        if button == Button::Primary && phase == PointerPhase::Started {
            self.drain_commands(os)?;
        }
        Ok(handled)
    }

    fn update_mouse_position(&mut self, id: WindowId, kind: PointerKind, at: Option<Point>, mods: Modifiers) {
        if kind == PointerKind::Mouse
            && at.is_some()
            && let Some(host) = self.windows.get_mut(&id)
        {
            host.pointer = at;
            host.pointer_modifiers = mods;
        }
    }

    pub(super) fn drain_text_input(&mut self, window: WindowId) -> Result<(), String> {
        let mut inputs = Vec::new();
        loop {
            if let Some(host) = self.windows.get_mut(&window) {
                host.os.text_input().drain_text_input(&mut inputs);
            }
            if inputs.is_empty() {
                return Ok(());
            }
            for input in inputs.drain(..) {
                self.dispatch(window, input)?;
            }
        }
    }

    pub(super) fn text_key(&mut self, id: WindowId, event: PlatformKey) -> Result<bool, String> {
        self.drain_text_input(id)?;
        let session = |shell: &Self| {
            let session = EditorSession::active(shell.app.runtime().window(id)?.tree())?;
            Some((session.id(), session.editor().document_rev(), session.editor().composition().is_some()))
        };
        let active = session(self);
        if let Some(host) = self.windows.get_mut(&id) {
            let input = host.os.text_input();
            if input.is_composing() || active.is_some_and(|(_, _, composing)| composing) {
                input.on_unhandled_key(&event);
                return Ok(true);
            }
        }
        if let Some(key) = event.event {
            let input = match active {
                Some((session, expected_rev, _)) => Input::Editor(EditorEvent::KeyIntercept { session, expected_rev, key }),
                None => Input::Interaction(InteractionEvent::Key(key)),
            };
            if self.dispatch(id, input)? {
                return Ok(true);
            }
        }
        if self.windows.get_mut(&id).is_some_and(|host| host.os.text_input().on_unhandled_key(&event)) {
            return Ok(true);
        }
        let Some((session, expected_rev, false)) = session(self) else { return Ok(false) };
        if let Some(command) = event.event.and_then(octara::tree::editor::command_for_key) {
            return self.dispatch(id, Input::Editor(EditorEvent::Command { session, expected_rev, command }));
        }
        let plain_key = event.event.is_none_or(|key| !key.modifiers.intersects(Modifiers::CTRL | Modifiers::META));
        if plain_key && let Some(text) = event.text.filter(|text| !text.is_empty() && !text.chars().any(char::is_control)) {
            let edit = TextEdit::Insert { text, replacement: None };
            return self.dispatch(id, Input::Editor(EditorEvent::Edit { session, expected_rev, edit }));
        }
        Ok(false)
    }

    pub(super) fn cursor(
        &mut self,
        os: &mut dyn OsHost,
        id: WindowId,
        at: Option<Point>,
        modifiers: Modifiers,
        timestamp: Option<Instant>,
    ) -> Result<bool, String> {
        let Some(host) = self.windows.get(&id) else { return Ok(false) };
        if let Some(at) = at {
            let previous = self.queued_cursor(id).or_else(|| host.pointer.map(|pos| (pos, host.pointer_modifiers)));
            if previous != Some((at, modifiers)) {
                let time = self.event_time(timestamp);
                if self.move_physical_pointer(id, at, modifiers, time) {
                    return Ok(false);
                }
                let packet = TimedPacket::at(frame_input::cursor(at, modifiers), Some(time));
                return self.queue_frame_input(os, id, packet, Some((at, modifiers)));
            }
            return Ok(false);
        }
        self.flush_frame_input(None)?;
        let Some(host) = self.windows.get_mut(&id) else { return Ok(false) };
        host.pointer = None;
        host.pointer_modifiers = modifiers;
        let handled = self.dispatch(id, Input::Interaction(InteractionEvent::PointerLeave))?;
        if let (Some(host), Some(runtime)) = (self.windows.get_mut(&id), self.app.runtime().window(id)) {
            host.synchronize_cursor(runtime);
        }
        Ok(handled)
    }

    pub(super) fn interaction(
        &mut self,
        os: &mut dyn OsHost,
        id: WindowId,
        event: InteractionEvent,
        timestamp: Option<Instant>,
    ) -> Result<bool, String> {
        let event_time = Some(self.event_time(timestamp));
        if frame_input::continuous(event) {
            return self.queue_frame_input(os, id, TimedPacket::at(event, event_time), None);
        }
        let lead = matches!(
            event,
            InteractionEvent::Wheel { phase: WheelPhase::Direct(WheelStage::Start) | WheelPhase::Momentum(WheelStage::Start), .. }
        ) && self.windows.get_mut(&id).is_some_and(HostWindow::begin_frame_input);
        let handled = self.dispatch_at(id, Input::Interaction(event), event_time)?;
        if lead {
            self.drain_commands(os)?;
        }
        Ok(handled)
    }

    pub(super) fn file_drop(
        &mut self,
        id: WindowId,
        phase: FileDropPhase,
        position: Option<Point>,
        paths: Vec<PathBuf>,
    ) -> Result<bool, String> {
        if phase != FileDropPhase::Dropped {
            self.flush_file_drops()?;
        }
        let Some(host) = self.windows.get_mut(&id) else { return Ok(false) };
        let target = position.or(host.pointer).and_then(|point| self.app.runtime().window(id)?.file_drop_target(point));
        if phase == FileDropPhase::Dropped {
            let batch = host.file_drop.get_or_insert_with(|| FileDrop { target, files: Vec::new() });
            batch.files.extend(paths.into_iter().map(DroppedFile::Path));
            return Ok(batch.target.is_some());
        }
        Ok(phase == FileDropPhase::Entered && target.is_some())
    }

    fn queued_cursor(&self, id: WindowId) -> Option<(Point, Modifiers)> {
        self.frame_input.cursor.filter(|_| self.frame_input.window == Some(id))
    }

    fn queue_frame_input(
        &mut self,
        os: &mut dyn OsHost,
        id: WindowId,
        packet: TimedPacket<InteractionEvent>,
        cursor: Option<(Point, Modifiers)>,
    ) -> Result<bool, String> {
        if self.frame_input.window.is_some_and(|window| window != id)
            || matches!(packet.event, InteractionEvent::Wheel { phase, .. }
                if self.frame_input.wheel_phase().is_some_and(|previous| previous != phase))
        {
            self.flush_frame_input(None)?;
        }
        let Some(host) = self.windows.get_mut(&id) else { return Ok(false) };
        let lead = if self.frame_input.window.is_none() {
            self.frame_input.work = (self.config.trace_frame_clock || self.app.runtime().frame_telemetry_enabled()).then(Default::default);
            host.begin_frame_input()
        } else {
            false
        };
        self.frame_input.window = Some(id);
        if cursor.is_some() {
            self.frame_input.cursor = cursor;
        }
        // Native contacts keep every position sample used to estimate release velocity.
        self.frame_input.push_packet(packet, cursor.is_some(), |pos| {
            self.app.runtime().window(id).is_some_and(|runtime| runtime.can_coalesce_wheel(pos))
        });
        if lead {
            let handled = self.flush_frame_input(None)?.unwrap_or(false);
            self.drain_commands(os)?;
            return Ok(handled);
        }
        Ok(false)
    }

    pub(super) fn flush_frame_input(&mut self, display_target: Option<Instant>) -> Result<Option<bool>, String> {
        let Some(id) = self.frame_input.window.take() else { return Ok(None) };
        let cursor = self.frame_input.cursor.take();
        let work = self.frame_input.take_work();
        let time = self.input_time().map(|now| {
            self.frame_input.packets.iter().filter_map(|packet| packet.timestamps.map(|time| time.last)).fold(now, Duration::max)
        });
        let Some(host) = self.windows.get_mut(&id) else {
            drop(self.frame_input.drain());
            return Ok(None);
        };
        let previous = host.pointer;
        if let Some((position, modifiers)) = cursor {
            host.pointer = Some(position);
            host.pointer_modifiers = modifiers;
        }
        let keyboard_open = host.os.scene().is_some_and(|scene| scene.keyboard_open());
        self.app.runtime_mut().set_keyboard_open(id, keyboard_open);
        if let Some(hook) = self.hook.as_mut() {
            for packet in &self.frame_input.packets {
                hook.before_input(&self.app, id, &Input::Interaction(packet.event));
            }
        }
        if let Some(work) = work {
            if let Some(telemetry) = self.app.runtime().window(id).and_then(WindowRuntime::frame_telemetry) {
                telemetry.record_input(work);
            }
            if self.config.trace_frame_clock {
                trace::frame_input(id, &self.frame_input.packets, work, display_target, self.started);
            }
        }
        let events = self.frame_input.drain().map(|packet| packet.map(Input::Interaction));
        let result = tracing::dispatch_frame_inputs(&mut self.app, &mut self.hook, id, events, time, Some(keyboard_open));
        if host.pointer != previous
            && let Some(runtime) = self.app.runtime().window(id)
        {
            host.synchronize_cursor(runtime);
        }
        match result {
            Ok(receipt) => Ok(Some(receipt.handled)),
            Err(AppError::UnknownWindow(_)) => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }

    pub(super) fn flush_unpaced_input(&mut self, window: Option<WindowId>) -> Result<bool, String> {
        if let Some(id) = self.frame_input.window
            && window.is_none_or(|window| window == id)
            && self.windows.get_mut(&id).is_some_and(HostWindow::unpaced_input_ready)
        {
            return Ok(self.flush_frame_input(None)?.is_some());
        }
        Ok(false)
    }
}
