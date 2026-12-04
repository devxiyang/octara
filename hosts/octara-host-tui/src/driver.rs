use crate::clipboard::ClipboardFormat;
use crate::tty::{Startup, Terminal};
use crate::{InputDecoder, TerminalEvent, TuiOptions, TuiSession};
use octara::tui::ClipboardOutcome;
use octara::{BuildCx, IntoView, WindowId};
use octara_core::model::ask::{Answer, ClipboardItem, ServiceError, ServiceId, ServiceOutcome, ServiceRequest};
use octara_core::model::input::HostReply;
use octara_core::runtime::{HostCommand, Input};
use std::io;
use std::time::{Duration, Instant};

const ESCAPE_DELAY: Duration = Duration::from_millis(25);
const CLIPBOARD_DELAY: Duration = Duration::from_millis(150);

/// Runs a single Octara window on the controlling terminal.
pub fn run<V: IntoView>(options: TuiOptions, build: impl FnOnce(&mut BuildCx<'_>) -> V + 'static) -> io::Result<()> {
    let Startup { terminal, capabilities, input, cursor_row, pending } = Terminal::open(options)?;
    if pending.closed {
        return Ok(());
    }
    let mut driver = Driver {
        session: TuiSession::start(options, capabilities, terminal.size()?, cursor_row, terminal.output(), build)
            .map_err(io::Error::other)?,
        terminal,
        decoder: InputDecoder::default(),
        events: Vec::new(),
        clipboard: None,
        escape: None,
        cursor_supported: cursor_row.is_some() && !options.alternate(),
    };
    driver.session.app_mut().runtime_mut().set_wake(Some(driver.terminal.wake()));
    driver.decoder.feed(&input, &mut driver.events);
    if pending.interrupt {
        driver.events.insert(0, TerminalEvent::Interrupt);
    }
    if driver.decoder.escape_pending() {
        driver.escape = Some(Instant::now() + ESCAPE_DELAY);
    }
    driver.drive()
}

struct Driver {
    session: TuiSession,
    terminal: Terminal,
    decoder: InputDecoder,
    events: Vec<TerminalEvent>,
    clipboard: Option<(WindowId, ServiceId, Instant)>,
    escape: Option<Instant>,
    cursor_supported: bool,
}

impl Driver {
    fn drive(&mut self) -> io::Result<()> {
        let epoch = Instant::now();
        let mut bytes = [0; 16 * 1024];
        let mut burst = Burst::new(self.session.frame_interval());
        self.deliver()?;
        while self.session.is_open() {
            self.commands()?;
            if let Some(error) = self.session.take_output_error() {
                return Err(error);
            }
            let now = Instant::now();
            let deadline = self.session.app().runtime().next_deadline().and_then(|time| epoch.checked_add(time));
            let timeout = [
                deadline,
                self.escape,
                burst.deadline(),
                self.clipboard.map(|(_, _, until)| until),
                self.session.pending_output().then_some(now),
            ]
            .into_iter()
            .flatten()
            .min()
            .map(|when| when.saturating_duration_since(now));
            let ready = self.terminal.read(timeout, &mut bytes)?;
            if ready.interrupt {
                self.events.push(TerminalEvent::Interrupt);
            }
            if ready.closed {
                self.events.push(TerminalEvent::Close);
            }
            if ready.count > 0 {
                self.decoder.feed(&bytes[..ready.count], &mut self.events);
            }
            if ready.resize && !ready.closed {
                let cursor = self.resized_cursor(&mut bytes)?;
                let (cols, rows) = self.terminal.size()?;
                self.session.resize_at(cols, rows, cursor).map_err(io::Error::other)?;
            }
            let now = Instant::now();
            if self.decoder.escape_pending() {
                if self.escape.is_some_and(|until| now >= until) {
                    self.decoder.expire_escape(&mut self.events);
                    self.escape = None;
                } else {
                    self.escape.get_or_insert(now + ESCAPE_DELAY);
                }
            } else {
                self.escape = None;
            }
            if let Some((window, id, until)) = self.clipboard
                && now >= until
            {
                self.clipboard = None;
                self.reply(window, HostReply::ServiceReply { id, outcome: ServiceOutcome::Error(ServiceError::Unavailable) })?;
            }
            let focus = self.events.iter().take_while(|event| matches!(event, TerminalEvent::Focus(_))).count();
            for event in self.events.drain(..focus) {
                self.session.event(event).map_err(io::Error::other)?;
            }
            let elapsed = now.duration_since(epoch);
            let has_work = self.session.app().runtime().has_host_work_at(elapsed);
            let urgent = ready.count != 0
                || ready.resize
                || ready.interrupt
                || ready.closed
                || deadline.is_some_and(|deadline| now >= deadline)
                || !self.events.is_empty();
            if burst.ready(now, has_work, urgent) {
                self.session.app_mut().runtime_mut().advance_host_to(elapsed).map_err(io::Error::other)?;
            }
            self.deliver()?;
            self.session.flush_history().map_err(io::Error::other)?;
        }
        if let Some(error) = self.session.take_output_error() {
            return Err(error);
        }
        Ok(())
    }

    fn resized_cursor(&mut self, bytes: &mut [u8]) -> io::Result<Option<usize>> {
        if !self.cursor_supported || !self.decoder.request_cursor() {
            return Ok(None);
        }
        let until = Instant::now() + ESCAPE_DELAY;
        let result = self.cursor_reply(until, bytes);
        self.decoder.cancel_cursor();
        result
    }

    fn cursor_reply(&mut self, until: Instant, bytes: &mut [u8]) -> io::Result<Option<usize>> {
        match self.terminal.query_cursor(until) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::TimedOut => return Ok(None),
            Err(error) => return Err(error),
        }
        loop {
            let remaining = until.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(None);
            }
            let ready = self.terminal.read(Some(remaining), bytes)?;
            if ready.closed {
                self.events.push(TerminalEvent::Close);
                return Ok(None);
            }
            if ready.interrupt {
                self.events.push(TerminalEvent::Interrupt);
            }
            self.decoder.feed(&bytes[..ready.count], &mut self.events);
            if let Some(index) = self.events.iter().position(|event| matches!(event, TerminalEvent::CursorPosition { .. }))
                && let TerminalEvent::CursorPosition { row, .. } = self.events.remove(index)
            {
                return Ok(Some(row));
            }
        }
    }

    fn deliver(&mut self) -> io::Result<()> {
        let mut events = std::mem::take(&mut self.events);
        for event in events.drain(..) {
            if let TerminalEvent::Clipboard(text) = event {
                if let Some((window, id, _)) = self.clipboard.take() {
                    let outcome = ServiceOutcome::Clipboard(vec![ClipboardItem::Text(text)]);
                    self.reply(window, HostReply::ServiceReply { id, outcome })?;
                }
            } else {
                self.session.event(event).map_err(io::Error::other)?;
            }
        }
        self.events = events;
        Ok(())
    }

    fn commands(&mut self) -> io::Result<()> {
        // Replies can enqueue further commands within the same runtime cycle.
        loop {
            let commands = self.session.app_mut().runtime_mut().take_host_commands();
            if commands.is_empty() {
                return Ok(());
            }
            for command in commands {
                match command {
                    HostCommand::Service { window, id, request } => self.service(window, id, request)?,
                    HostCommand::Ask { window, id, ask } => {
                        self.reply(window, HostReply::AskAnswer { id, answer: Answer::dismissed(&ask) })?
                    }
                    _ => {}
                }
            }
        }
    }

    fn service(&mut self, window: WindowId, id: ServiceId, request: ServiceRequest) -> io::Result<()> {
        let outcome = match request {
            ServiceRequest::WriteClipboard { items } => {
                if let Some(text) = items.into_iter().find_map(|item| match item {
                    ClipboardItem::Text(text) => Some(text),
                    _ => None,
                }) {
                    match self.session.copy(&text) {
                        ClipboardOutcome::Confirmed => ServiceOutcome::ClipboardWritten,
                        ClipboardOutcome::SentOsc52 => ServiceOutcome::ClipboardSentOsc52,
                        ClipboardOutcome::Unsupported => ServiceOutcome::Error(ServiceError::Unavailable),
                    }
                } else {
                    ServiceOutcome::Error(ServiceError::Unavailable)
                }
            }
            ServiceRequest::ReadClipboard { accept } if accept.contains(octara_core::model::ask::ClipboardKinds::TEXT) => {
                if self.clipboard.is_some() {
                    ServiceOutcome::Error(ServiceError::Busy)
                } else {
                    self.terminal.send(&ClipboardFormat::detect().read_request())?;
                    self.clipboard = Some((window, id, Instant::now() + CLIPBOARD_DELAY));
                    return Ok(());
                }
            }
            _ => ServiceOutcome::Error(ServiceError::Unavailable),
        };
        self.reply(window, HostReply::ServiceReply { id, outcome })
    }

    fn reply(&mut self, window: WindowId, reply: HostReply) -> io::Result<()> {
        if self.session.app().window(window).is_some() {
            self.session.app_mut().dispatch(window, Input::Host(reply)).map_err(io::Error::other)?;
        }
        Ok(())
    }
}

/// The first asynchronous update after idle renders immediately. Wakes that
/// arrive within the same frame share its next deadline.
struct Burst {
    interval: Duration,
    next: Option<Instant>,
    pending: bool,
}

impl Burst {
    fn new(interval: Duration) -> Self {
        Self { interval, next: None, pending: false }
    }

    fn deadline(&self) -> Option<Instant> {
        self.next.filter(|_| self.pending)
    }

    fn ready(&mut self, now: Instant, work: bool, urgent: bool) -> bool {
        self.pending = work;
        if urgent || work && self.next.is_none_or(|next| now >= next) {
            self.pending = false;
            if work {
                self.next = Some(now + self.interval);
            }
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asynchronous_bursts_wait_for_cadence_but_input_always_advances_the_clock() {
        let start = Instant::now();
        let interval = Duration::from_millis(8);
        let mut burst = Burst::new(interval);
        assert!(burst.ready(start, false, true));
        assert_eq!(burst.deadline(), None);
        assert!(burst.ready(start, true, false));
        assert!(!burst.ready(start + Duration::from_millis(1), true, false));
        assert_eq!(burst.deadline(), Some(start + interval));
        assert!(burst.ready(start + interval, true, false));
        assert_eq!(burst.deadline(), None);
    }
}
