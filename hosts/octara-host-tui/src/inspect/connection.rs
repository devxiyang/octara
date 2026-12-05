use super::Frame;
use crate::TuiSession;
use octara_core::{
    model::{
        identity::TargetGuard,
        semantic::{SEMANTIC_PROTOCOL, SemanticAction},
    },
    runtime::cycle::{AppError, CycleReceipt},
};
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    io::{self, IoSlice, Read, Write},
    net::Shutdown,
    os::unix::{io::AsRawFd, net::UnixStream},
    sync::{
        Arc,
        mpsc::{Receiver, Sender, SyncSender, TryRecvError, channel},
    },
    time::{Duration, Instant},
};

const MAX_REQUEST: usize = 16 * 1024;
const STALL_TIMEOUT: Duration = Duration::from_secs(5);

struct Request {
    session: u64,
    id: u64,
    target: TargetGuard,
    action: SemanticAction,
}

impl Request {
    fn parse(mut bytes: &[u8]) -> Option<Self> {
        bytes = bytes.strip_suffix(b"\n")?;
        let Value::Object(mut request) = serde_json::from_slice(bytes).ok()? else { return None };
        if request.len() != 6 || request.remove("protocol")?.as_str()? != SEMANTIC_PROTOCOL || request.remove("op")?.as_str()? != "act" {
            return None;
        }
        let Value::Object(mut action) = request.remove("action")? else { return None };
        if action.len() != 2 || action.remove("kind")?.as_str()? != "semantic" {
            return None;
        }
        Some(Self {
            session: request.remove("session")?.as_u64()?,
            id: request.remove("id")?.as_u64()?,
            target: serde_json::from_value(request.remove("target")?).ok()?,
            action: serde_json::from_value(action.remove("action")?).ok()?,
        })
    }
}

pub(super) struct PendingAction {
    request: Request,
    peer: UnixStream,
    deadline: Instant,
    reply: Sender<CycleReceipt>,
}

impl PendingAction {
    pub(super) fn dispatch(self, session: &mut TuiSession) -> Result<(), AppError> {
        // Recheck the connection on the session thread. A queued request can outlive a socket poll.
        if Instant::now() >= self.deadline || !peer_idle(&self.peer) {
            return Ok(());
        }
        let Request { target, action, .. } = self.request;
        let receipt =
            if session.accepts_inspected_target(target) { session.dispatch_semantic(target, action)? } else { CycleReceipt::default() };
        let _ = self.reply.send(receipt);
        Ok(())
    }
}

fn transient(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted)
}

fn peer_idle(peer: &UnixStream) -> bool {
    let mut byte = 0u8;
    let count = unsafe { libc::recv(peer.as_raw_fd(), (&mut byte as *mut u8).cast(), 1, libc::MSG_PEEK) };
    count < 0 && io::Error::last_os_error().kind() == io::ErrorKind::WouldBlock
}

struct Control {
    next_id: u64,
    incoming: Vec<u8>,
    reading_until: Option<Instant>,
    pending: Option<(Receiver<CycleReceipt>, Instant)>,
}

impl Control {
    fn new() -> Self {
        Self { next_id: 1, incoming: Vec::new(), reading_until: None, pending: None }
    }

    fn read(&mut self, stream: &mut UnixStream, epoch: u64, queue: &SyncSender<PendingAction>, wake_host: &dyn Fn(), now: Instant) -> bool {
        if self.reading_until.is_some_and(|until| now >= until) {
            return false;
        }
        let mut chunk = [0; MAX_REQUEST];
        let count = match stream.read(&mut chunk[..MAX_REQUEST - self.incoming.len()]) {
            Ok(0) => return false,
            Ok(count) => count,
            Err(error) => return transient(&error),
        };
        let chunk = &chunk[..count];
        self.incoming.extend_from_slice(chunk);
        let Some(end) = chunk.iter().position(|&byte| byte == b'\n') else {
            self.reading_until.get_or_insert(now + STALL_TIMEOUT);
            return self.incoming.len() < MAX_REQUEST;
        };
        if end + 1 != count {
            return false;
        }
        let request = Request::parse(&self.incoming);
        self.incoming.clear();
        let Some(request) = request.filter(|request| request.session == epoch && request.id == self.next_id) else { return false };
        let Some(next_id) = self.next_id.checked_add(1) else { return false };
        let Ok(peer) = stream.try_clone() else { return false };
        let deadline = now + STALL_TIMEOUT;
        let (reply, receive) = channel();
        if queue.try_send(PendingAction { request, peer, deadline, reply }).is_err() {
            return false;
        }
        self.next_id = next_id;
        self.reading_until = None;
        self.pending = Some((receive, deadline));
        wake_host();
        true
    }
}

struct Output {
    bytes: Arc<[u8]>,
    suffix: Cow<'static, str>,
    offset: usize,
    deadline: Instant,
    reply: bool,
}

impl Output {
    fn new(bytes: Arc<[u8]>, suffix: Cow<'static, str>, now: Instant, reply: bool) -> Self {
        Self { bytes, suffix, offset: 0, deadline: now + STALL_TIMEOUT, reply }
    }

    fn write(&mut self, stream: &mut UnixStream, now: Instant) -> Option<bool> {
        if now >= self.deadline {
            return None;
        }
        let parts = [
            IoSlice::new(&self.bytes[self.offset.min(self.bytes.len())..]),
            IoSlice::new(&self.suffix.as_bytes()[self.offset.saturating_sub(self.bytes.len())..]),
        ];
        match stream.write_vectored(&parts) {
            Ok(0) => None,
            Ok(count) => {
                self.offset += count;
                self.deadline = now + STALL_TIMEOUT;
                Some(self.offset == self.bytes.len() + self.suffix.len())
            }
            Err(error) => transient(&error).then_some(false),
        }
    }
}

pub(super) struct Connection {
    stream: UnixStream,
    epoch: u64,
    initial_deadline: Instant,
    initial_sent: bool,
    last_frame: u64,
    output: Option<Output>,
    control: Option<Control>,
}

impl Connection {
    pub(super) fn new(stream: UnixStream, epoch: u64, now: Instant, allow_actions: bool) -> Self {
        Self {
            stream,
            epoch,
            initial_deadline: now + STALL_TIMEOUT,
            initial_sent: false,
            last_frame: 0,
            output: None,
            control: allow_actions.then(Control::new),
        }
    }

    pub(super) fn update(
        &mut self,
        latest: Option<&Frame>,
        actions: Option<&SyncSender<PendingAction>>,
        wake_host: &dyn Fn(),
        now: Instant,
    ) -> bool {
        if !self.initial_sent && self.output.is_none() && now >= self.initial_deadline {
            return false;
        }
        if let Some((control, queue)) = self.control.as_mut().zip(actions)
            && self.initial_sent
            && control.pending.is_none()
            && !self.output.as_ref().is_some_and(|output| output.reply)
        {
            if !control.read(&mut self.stream, self.epoch, queue, wake_host, now) {
                return false;
            }
        } else if !peer_idle(&self.stream) {
            return false;
        }

        if let Some(control) = &mut self.control
            && let Some((response, deadline)) = &control.pending
        {
            if now >= *deadline {
                return false;
            }
            if self.output.is_none() {
                match response.try_recv() {
                    Ok(receipt) => {
                        let line = json!({
                            "protocol": SEMANTIC_PROTOCOL, "kind": "action_result", "id": control.next_id - 1,
                            "delivered": receipt.delivered, "handled": receipt.handled,
                        });
                        self.output = Some(Output::new(line.to_string().into_bytes().into(), "\n".into(), now, true));
                        control.pending = None;
                    }
                    Err(TryRecvError::Disconnected) => return false,
                    Err(TryRecvError::Empty) => {}
                }
            }
        }
        if self.output.is_none()
            && let Some(frame) = latest.filter(|frame| frame.epoch >= self.epoch && frame.publication != self.last_frame)
        {
            let suffix = if !self.initial_sent && self.control.is_some() {
                format!(",\"control\":{{\"session\":{}}}}}\n", self.epoch).into()
            } else {
                "}\n".into()
            };
            self.output = Some(Output::new(frame.bytes.clone(), suffix, now, false));
            self.last_frame = frame.publication;
        }
        let Some(output) = &mut self.output else { return true };
        match output.write(&mut self.stream, now) {
            Some(true) => {
                self.output = None;
                self.initial_sent = true;
                true
            }
            Some(false) => true,
            None => false,
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        // Invalidate any descriptor held for a queued request.
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::sync_channel;

    #[test]
    fn waiting_for_an_initial_frame_expires() {
        let (stream, _peer) = UnixStream::pair().unwrap();
        stream.set_nonblocking(true).unwrap();
        let now = Instant::now();
        let mut client = Connection::new(stream, 1, now, false);
        assert!(client.update(None, None, &|| {}, now));
        assert!(!client.update(None, None, &|| {}, now + STALL_TIMEOUT));
    }

    #[test]
    fn oversize_and_incomplete_requests_do_not_reach_the_session() {
        let (mut stream, mut peer) = UnixStream::pair().unwrap();
        stream.set_nonblocking(true).unwrap();
        let (send, receive) = sync_channel(1);
        let mut control = Control::new();
        let now = Instant::now();
        let wake = || panic!("invalid request queued");
        let chunk = [b'x'; 1024];
        for received in (chunk.len()..=MAX_REQUEST).step_by(chunk.len()) {
            peer.write_all(&chunk).unwrap();
            assert_eq!(control.read(&mut stream, 1, &send, &wake, now), received < MAX_REQUEST);
        }
        let mut control = Control::new();
        peer.write_all(b"{").unwrap();
        assert!(control.read(&mut stream, 1, &send, &wake, now));
        assert!(!control.read(&mut stream, 1, &send, &wake, now + STALL_TIMEOUT));
        assert!(matches!(receive.try_recv(), Err(TryRecvError::Empty)));
    }

    #[test]
    fn an_output_without_progress_expires() {
        let (mut stream, _peer) = UnixStream::pair().unwrap();
        stream.set_nonblocking(true).unwrap();
        let now = Instant::now();
        let mut output = Output::new(vec![0; 1024 * 1024].into(), "".into(), now, false);
        loop {
            let offset = output.offset;
            assert_eq!(output.write(&mut stream, now), Some(false));
            if output.offset == offset {
                break;
            }
        }
        assert_eq!(output.write(&mut stream, now + STALL_TIMEOUT), None);
    }
}
