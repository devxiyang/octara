use crate::devtools::socket;
use octara::prelude::*;
use octara_inspect::{AgentCommand, AgentRequest};
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
    thread,
};

#[derive(Clone, Copy)]
enum Action {
    Start,
    Capture,
}

#[derive(Clone, Default)]
pub(crate) struct Status {
    armed: bool,
    pending: Option<Action>,
    saved: Option<PathBuf>,
    error: Option<String>,
}

impl Status {
    pub(crate) fn pending(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn button_label(&self) -> &'static str {
        if !self.armed && self.error.is_some() { "Retry Recording" } else { "Capture Repro" }
    }

    pub(crate) fn message(self) -> Option<String> {
        match (self.pending, self.error, self.saved) {
            (Some(Action::Start), _, _) => Some("Starting repro recording…".into()),
            (Some(Action::Capture), _, _) => Some("Saving repro…".into()),
            (None, Some(error), _) => Some(error),
            (None, None, Some(path)) => Some(format!("Saved repro to {}", path.display())),
            (None, None, None) => None,
        }
    }
}

#[derive(Clone)]
pub(crate) struct Control {
    pub(crate) status: Signal<Status>,
    send: Sender<Action>,
}

impl Control {
    pub(crate) fn mount(build: &mut BuildCx<'_>, socket: Arc<PathBuf>, output_dir: Arc<PathBuf>) -> Self {
        let status = build.signal(Status::default());
        let (send, mut requests) = channel();
        build.spawn("Capture DevTools repro", move |task| async move {
            while let Some(action) = task.recv(&mut requests).await {
                let (send, mut results) = channel();
                let socket = socket.clone();
                let output_dir = output_dir.clone();
                // The owning host pumps this socket, so the work must run off its thread.
                let worker = thread::Builder::new().name("octara-devtools-repro".into()).spawn(move || {
                    let _ = send.send(perform(action, &socket, &output_dir));
                });
                let result = match worker {
                    Ok(_) => task.recv(&mut results).await.unwrap_or_else(|| Err("Repro worker stopped".into())),
                    Err(error) => Err(format!("Starting repro worker: {error}")),
                };
                task.write(|write| {
                    let mut state = write.get(status);
                    state.pending = None;
                    match result {
                        Ok(Some(path)) => state.saved = Some(path),
                        Ok(None) => state.armed = true,
                        Err(error) => state.error = Some(error),
                    }
                    write.set(status, state);
                });
            }
        });
        Self { status, send }
    }

    pub(crate) fn arm(&self, write: &mut WriteCx<'_>) {
        if let Some(status) = write.try_get(self.status)
            && !status.armed
        {
            self.request(write, status, Action::Start);
        }
    }

    pub(crate) fn press(&self, write: &mut WriteCx<'_>) {
        let Some(status) = write.try_get(self.status) else { return };
        let action = if status.armed { Action::Capture } else { Action::Start };
        self.request(write, status, action);
    }

    fn request(&self, write: &mut WriteCx<'_>, mut status: Status, action: Action) {
        if status.pending() {
            return;
        }
        status.error = None;
        if self.send.send(action).is_ok() {
            status.pending = Some(action);
        } else {
            status.error = Some("Repro worker is unavailable".into());
        }
        write.set(self.status, status);
    }
}

fn perform(action: Action, socket: &Path, output_dir: &Path) -> Result<Option<PathBuf>, String> {
    let command = match action {
        Action::Start => AgentCommand::StartRepro { frame_budget_ms: None, diagnostic: None },
        Action::Capture => AgentCommand::CaptureRepro { automatic: false },
    };
    let request = AgentRequest::new(None, command);
    let receipt = socket::exchange(socket, &request).map_err(|error| format!("Inspector socket: {error}"))?;
    if !receipt.ok {
        return Err(receipt.message.unwrap_or_else(|| "Inspector refused the repro request".into()));
    }
    let recording = receipt.repro.ok_or("Inspector did not return repro data")?;
    if matches!(action, Action::Start) {
        return Ok(None);
    }
    let archive = recording.decode_archive()?.ok_or("Inspector did not return a repro archive")?;
    save_archive(output_dir, &archive).map(Some).map_err(|error| format!("Saving repro in {}: {error}", output_dir.display()))
}

fn save_archive(output_dir: &Path, archive: &[u8]) -> io::Result<PathBuf> {
    let directory = output_dir.canonicalize()?;
    let mut staged = tempfile::Builder::new().prefix("octara-").suffix(".tmp").tempfile_in(directory)?;
    let path = staged.path().with_extension("octara-repro");
    staged.write_all(archive)?;
    staged.as_file().sync_all()?;
    staged.persist_noclobber(&path)?;
    Ok(path)
}
