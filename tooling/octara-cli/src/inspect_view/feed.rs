use crate::{receipt, session::Session};
use octara::prelude::*;
use octara_core::model::semantic::{SEMANTIC_PROTOCOL, SemanticSnapshot};
use octara_inspect::{
    AgentCommand, AgentRequest,
    protocol::{WindowRef, events::EventBatch},
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    path::Path,
    sync::{Arc, Mutex, Weak},
    thread,
    time::Duration,
};

#[derive(Deserialize, PartialEq)]
pub(super) struct Frame {
    #[serde(flatten)]
    pub semantic: SemanticSnapshot,
    pub terminal: Option<Value>,
}

type Update = Result<Arc<Frame>, String>;
type Latest = Mutex<Option<Update>>;

pub(super) struct Feed {
    initial: Option<Arc<Frame>>,
    updates: Option<(Arc<Latest>, Receiver<()>)>,
}

impl Feed {
    pub(super) fn terminal(path: &Path) -> Result<Self, String> {
        use std::{
            io::{BufRead, BufReader, Read},
            os::unix::net::UnixStream,
        };

        const MAX_FRAME: usize = 32 * 1024 * 1024;
        let stream = UnixStream::connect(path).map_err(|error| format!("{}: {error}", path.display()))?;
        stream.set_read_timeout(Some(Duration::from_millis(250))).map_err(|error| error.to_string())?;
        Self::stream(None, move |reader| {
            let mut reader_stream = BufReader::new(stream);
            let mut line = Vec::new();
            while reader.active() {
                let remaining = (MAX_FRAME + 1).saturating_sub(line.len());
                match reader_stream.by_ref().take(remaining as u64).read_until(b'\n', &mut line) {
                    Err(error)
                        if matches!(
                            error.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted
                        ) =>
                    {
                        continue;
                    }
                    Err(error) => return Err(error.to_string()),
                    Ok(0) if line.is_empty() => return Ok(()),
                    Ok(_) if line.last() != Some(&b'\n') => return Err("incomplete terminal snapshot or snapshot exceeds 32 MiB".into()),
                    Ok(_) => {}
                }
                let frame: Frame = serde_json::from_slice(&line).map_err(|error| format!("invalid terminal snapshot: {error}"))?;
                if frame.semantic.protocol != SEMANTIC_PROTOCOL {
                    return Err(format!("unsupported semantic protocol {}", frame.semantic.protocol));
                }
                reader.publish(Ok(Arc::new(frame)));
                line.clear();
            }
            Ok(())
        })
    }

    pub(super) fn session(mut session: Session, window: Option<u64>, build: Option<receipt::Receipt>, live: bool) -> Result<Self, String> {
        let (frame, window, mut cursor) = observe(&mut session, window.map(WindowRef), build.as_ref())?;
        if !live {
            return Ok(Self { initial: Some(frame), updates: None });
        }
        Self::stream(Some(frame), move |reader| {
            while reader.active() {
                thread::sleep(Duration::from_millis(150));
                let reply = session.command(None, AgentCommand::PollEvents { last_seen_seq: Some(cursor) })?;
                match reply.events.ok_or_else(|| reply.message.unwrap_or_else(|| "no inspection events received".into()))? {
                    EventBatch::Items { current_seq, items } if !items.iter().any(|item| item.window == window) => {
                        cursor = current_seq;
                    }
                    _ => {
                        let (frame, _, sequence) = observe(&mut session, Some(window), build.as_ref())?;
                        cursor = sequence;
                        reader.publish(Ok(frame));
                    }
                }
            }
            Ok(())
        })
    }

    fn stream(initial: Option<Arc<Frame>>, read: impl FnOnce(&Publisher) -> Result<(), String> + Send + 'static) -> Result<Self, String> {
        let (send, receive) = bounded_channel(1);
        let latest = Arc::new(Mutex::new(None));
        let sender = Publisher { latest: Arc::downgrade(&latest), send };
        thread::Builder::new()
            .name("octara-inspector-feed".into())
            .spawn(move || {
                if let Err(error) = read(&sender) {
                    sender.publish(Err(error));
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(Self { initial, updates: Some((latest, receive)) })
    }

    pub(super) fn subscribe(self, build: &mut BuildCx<'_>) -> (Signal<Option<Arc<Frame>>>, Signal<Option<String>>) {
        let frame = build.signal(self.initial);
        let state = build.signal(None::<String>);
        if let Some((latest, mut wake)) = self.updates {
            build.spawn("inspection snapshots", move |task| async move {
                while wake.recv().await.is_some() {
                    let update = latest.lock().expect("inspection feed lock").take();
                    if let Some(update) = update {
                        let failed = update.is_err();
                        task.write(|write| match update {
                            Ok(next) => {
                                write.set_if_changed(frame, Some(next));
                            }
                            Err(error) => {
                                write.set(state, Some(super::clean(&error)));
                            }
                        });
                        if failed {
                            return;
                        }
                    }
                }
                task.write(|write| write.set(state, Some("Disconnected".into())));
            });
        }
        (frame, state)
    }
}

fn observe(
    session: &mut Session,
    window: Option<WindowRef>,
    build: Option<&receipt::Receipt>,
) -> Result<(Arc<Frame>, WindowRef, u64), String> {
    let mut reply = session.exchange(AgentRequest::semantic(window, AgentCommand::Observe))?;
    if let Some(refusal) = build.and_then(|expected| expected.mismatch(&reply)) {
        reply = refusal;
    }
    if !reply.ok {
        return Err(reply.message.unwrap_or_else(|| "inspection request failed".into()));
    }
    let semantic =
        reply.semantic.filter(|snapshot| snapshot.protocol == SEMANTIC_PROTOCOL).ok_or("host did not return a semantic snapshot")?;
    let window = reply.window.ok_or("host did not identify the observed window")?;
    let sequence = reply.event_sequence.ok_or("host did not return an observation cursor")?;
    Ok((Arc::new(Frame { semantic, terminal: None }), window, sequence))
}

struct Publisher {
    latest: Weak<Latest>,
    send: Sender<()>,
}

impl Publisher {
    fn active(&self) -> bool {
        self.latest.strong_count() != 0
    }

    fn publish(&self, event: Update) {
        if let Some(latest) = self.latest.upgrade() {
            *latest.lock().expect("inspection feed lock") = Some(event);
            let _ = self.send.send(());
        }
    }
}
