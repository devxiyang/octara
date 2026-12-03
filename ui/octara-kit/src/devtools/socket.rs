use crate::devtools::{Observation, State, geometry};
use octara::prelude::*;
use octara_inspect::{
    AgentCommand, AgentReceipt, AgentRequest,
    protocol::{WindowRef, events::EventBatch},
};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};

const IO_TIMEOUT: Duration = Duration::from_secs(1);
const REPRO_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(100);
const MAX_RECEIPT_BYTES: u64 = 32 * 1024 * 1024;

pub(crate) fn poll(build: &mut BuildCx<'_>, state: State, path: Arc<PathBuf>) {
    let owner = build.window_id();
    build.spawn("Read Inspector socket", move |task| async move {
        // One request can be outstanding. The task can retire immediately
        // without joining a worker blocked on its own host's socket.
        let (poll, requests) = mpsc::sync_channel(1);
        let (respond, mut receipts) = bounded_channel(1);
        let request = AgentRequest::new(Some(state.target), AgentCommand::InspectDevtools);
        let worker = thread::Builder::new().name("octara-devtools".into()).spawn(move || {
            let mut cursor = None;
            while requests.recv().is_ok() {
                let receipt = read_changes(&path, &request, &mut cursor)
                    .map(|receipt| receipt.map(Arc::new))
                    .map_err(|error| format!("Inspector socket: {error}"));
                if respond.send(receipt).is_err() {
                    break;
                }
            }
        });
        if let Err(error) = worker {
            task.write(|write| write.set(state.observation, Some(Err(format!("Inspector worker: {error}")))));
            return;
        }
        while poll.try_send(()).is_ok() {
            let Some(receipt) = task.recv(&mut receipts).await else { break };
            if task.write(|write| update(write, state, owner, receipt.transpose())) != Some(true) {
                break;
            }
            task.sleep_with_slack(POLL_INTERVAL, 7).await;
        }
    });
}

fn update(write: &mut WriteCx<'_>, state: State, owner: Option<WindowId>, receipt: Option<Observation>) -> bool {
    if write.try_get(state.mode).is_none() {
        if let Some(owner) = owner.filter(|&owner| owner != state.target) {
            write.close_window(owner);
        }
        return false;
    }
    let Some(receipt) = receipt else { return true };
    if let Ok(receipt) = &receipt
        && let Some(target) = geometry::app_hover(receipt)
    {
        write.set_if_changed(state.picked, Some(target));
    }
    write.set_if_changed(state.observation, Some(receipt));
    true
}

fn read_changes(path: &Path, snapshot: &AgentRequest, cursor: &mut Option<u64>) -> io::Result<Option<AgentReceipt>> {
    if let Some(last_seen_seq) = *cursor {
        let poll = AgentRequest::new(None, AgentCommand::PollEvents { last_seen_seq: Some(last_seen_seq) });
        let target: Option<WindowRef> = snapshot.window;
        if let Some(EventBatch::Items { current_seq, items }) = exchange(path, &poll)?.events
            && items.iter().all(|item| Some(item.window) != target)
        {
            *cursor = Some(current_seq);
            return Ok(None);
        }
    }
    let receipt = exchange(path, snapshot)?;
    *cursor = receipt.event_sequence;
    Ok(Some(receipt))
}

pub(crate) fn exchange(path: &Path, request: &AgentRequest) -> io::Result<AgentReceipt> {
    let mut stream = UnixStream::connect(path)?;
    let read_timeout = match request.command {
        AgentCommand::StartRepro { .. } | AgentCommand::CaptureRepro { .. } => REPRO_TIMEOUT,
        _ => IO_TIMEOUT,
    };
    stream.set_read_timeout(Some(read_timeout))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    serde_json::to_writer(&mut stream, request)?;
    stream.write_all(b"\n")?;
    let mut line = Vec::new();
    BufReader::new(stream).take(MAX_RECEIPT_BYTES + 1).read_until(b'\n', &mut line)?;
    if line.len() as u64 > MAX_RECEIPT_BYTES || line.last() != Some(&b'\n') {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "incomplete or oversized Inspector receipt"));
    }
    let receipt: AgentReceipt = serde_json::from_slice(&line)?;
    if receipt.protocol != request.protocol || (receipt.ok && receipt.window != request.window) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Inspector receipt does not match the request"));
    }
    Ok(receipt)
}
