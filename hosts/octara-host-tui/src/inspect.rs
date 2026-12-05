//! Opt-in semantic inspection over an owner-only Unix socket.

mod connection;
#[cfg(test)]
mod tests;

use crate::{TuiHostEngine, TuiOptions, TuiSession};
use connection::{Connection, PendingAction};
use octara_core::{model::semantic::SemanticSnapshot, runtime::cycle::AppError};
#[cfg(any(
    target_vendor = "apple",
    target_os = "linux",
    target_os = "android",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
use std::os::unix::io::AsRawFd;
use std::{
    fs, io,
    os::unix::{
        fs::{FileTypeExt, MetadataExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const MAX_CLIENTS: usize = 4;
const ACCEPT_BATCH: usize = 8;
const IO_TICK: Duration = Duration::from_millis(40);
const SEMANTIC_REFRESH: Duration = Duration::from_millis(150);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(120);

struct Frame {
    epoch: u64,
    publication: u64,
    number: u64,
    cpu_micros: Option<u64>,
    semantic: SemanticSnapshot,
    bytes: Arc<[u8]>,
}

#[derive(Default)]
struct Frames {
    // Authentication advances the epoch. A session-thread pull can only satisfy clients
    // accepted before that pull began, even if more clients arrive during projection.
    epoch: u64,
    latest: Option<Arc<Frame>>,
}

#[derive(Default)]
struct Shared {
    stopping: AtomicBool,
    watching: AtomicBool,
    wake_io: Condvar,
    frames: Mutex<Frames>,
}

pub(crate) struct Inspector {
    socket: PathBuf,
    identity: (u64, u64),
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
    actions: Receiver<PendingAction>,
    publication: u64,
    refresh_at: Option<Instant>,
}

impl Inspector {
    pub(crate) fn open(options: TuiOptions, wake_host: Arc<dyn Fn() + Send + Sync>) -> io::Result<Option<Self>> {
        let socket = options
            .inspect_socket
            .map(PathBuf::from)
            .or_else(|| options.inspect_from_env.then(|| std::env::var_os("OCTARA_TUI_INSPECT_SOCKET")).flatten().map(PathBuf::from));
        let Some(socket) = socket else { return Ok(None) };
        let allow_actions = options.inspect_actions
            || options.inspect_from_env && std::env::var_os("OCTARA_TUI_INSPECT_ACTIONS").is_some_and(|value| value == "1");
        let socket = private_socket_path(&socket)?;
        let listener = UnixListener::bind(&socket)?;
        let metadata = fs::symlink_metadata(&socket)?;
        let (send, actions) = sync_channel(MAX_CLIENTS);
        let mut inspector = Self {
            socket,
            identity: (metadata.dev(), metadata.ino()),
            shared: Arc::default(),
            worker: None,
            actions,
            publication: 0,
            refresh_at: None,
        };
        fs::set_permissions(&inspector.socket, fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        let state = inspector.shared.clone();
        inspector.worker = Some(
            thread::Builder::new()
                .name("octara-tui-inspector".into())
                .spawn(move || serve(listener, state, wake_host, allow_actions.then_some(send)))?,
        );
        Ok(Some(inspector))
    }

    pub(crate) fn watching(&self) -> bool {
        self.shared.watching.load(Ordering::Acquire)
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.refresh_at.filter(|_| self.watching())
    }

    pub(crate) fn dispatch_actions(&self, session: &mut TuiSession) -> Result<(), AppError> {
        let mut pending = self.actions.try_iter().take(MAX_CLIENTS).peekable();
        if pending.peek().is_some() {
            for action in pending {
                action.dispatch(session)?;
            }
            self.shared.wake_io.notify_one();
        }
        Ok(())
    }

    pub(crate) fn observe(&mut self, session: &mut TuiSession, cpu_micros: Option<u64>) {
        if !self.watching() {
            return;
        }
        let (epoch, previous) = {
            let frames = self.shared.frames.lock().expect("inspector frame lock");
            (frames.epoch, frames.latest.clone())
        };
        let id = session.window();
        let Some(window) = session.app().runtime().window(id) else { return };
        let Some(engine) = window.host_engine::<TuiHostEngine>() else { return };
        let number = engine.frame_number();
        let revision = window.observation_revision();
        let unchanged =
            previous.as_ref().is_some_and(|frame| frame.epoch == epoch && frame.number == number && frame.semantic.revision == revision);
        let now = Instant::now();
        if unchanged && self.refresh_at.is_some_and(|deadline| now < deadline) {
            return;
        }
        self.refresh_at = Some(now + SEMANTIC_REFRESH);
        let Some(semantic) = session.semantic_snapshot() else { return };
        if unchanged && previous.as_ref().is_some_and(|frame| frame.semantic == semantic) {
            return;
        }
        let window = session.app().runtime().window(id).expect("observed window");
        let engine = window.host_engine::<TuiHostEngine>().expect("observed terminal engine");
        let cpu_micros = previous.as_ref().filter(|frame| frame.number == number).map_or(cpu_micros, |frame| frame.cpu_micros);
        let mut snapshot = serde_json::to_value(&semantic).expect("serializable semantic snapshot");
        snapshot["terminal"] = engine.inspect_frame(window.tree(), cpu_micros);
        let mut bytes = serde_json::to_vec(&snapshot).expect("serializable terminal snapshot");
        // The connection adds the closing brace and, on its first frame, its own action session.
        bytes.pop();
        let mut frames = self.shared.frames.lock().expect("inspector frame lock");
        if frames.epoch == epoch && self.watching() {
            self.publication += 1;
            frames.latest =
                Some(Arc::new(Frame { epoch, publication: self.publication, number, cpu_micros, semantic, bytes: bytes.into() }));
            self.shared.wake_io.notify_one();
        }
    }
}

impl Drop for Inspector {
    fn drop(&mut self) {
        self.shared.stopping.store(true, Ordering::Release);
        self.shared.wake_io.notify_one();
        if let Some(worker) = self.worker.take() {
            let deadline = Instant::now() + SHUTDOWN_TIMEOUT;
            while !worker.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(2));
            }
            if worker.is_finished() {
                let _ = worker.join();
            }
        }
        if let Ok(metadata) = fs::symlink_metadata(&self.socket)
            && metadata.file_type().is_socket()
            && (metadata.dev(), metadata.ino()) == self.identity
        {
            let _ = fs::remove_file(&self.socket);
        }
    }
}

fn private_socket_path(socket: &Path) -> io::Result<PathBuf> {
    let parent = socket.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let name = socket.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let parent = parent.canonicalize()?;
    let metadata = parent.metadata()?;
    if !metadata.is_dir() || metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o077 != 0 {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "inspector socket requires an owner-only directory (0700)"));
    }
    Ok(parent.join(name))
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn peer_uid(stream: &UnixStream) -> Option<libc::uid_t> {
    let mut creds = std::mem::MaybeUninit::<libc::ucred>::uninit();
    let mut length = size_of::<libc::ucred>() as libc::socklen_t;
    let result =
        unsafe { libc::getsockopt(stream.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, creds.as_mut_ptr().cast(), &mut length) };
    (result == 0 && length as usize == size_of::<libc::ucred>()).then(|| unsafe { creds.assume_init().uid })
}

#[cfg(any(target_vendor = "apple", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd", target_os = "dragonfly"))]
fn peer_uid(stream: &UnixStream) -> Option<libc::uid_t> {
    let (mut uid, mut gid) = (0, 0);
    (unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) } == 0).then_some(uid)
}

#[cfg(not(any(
    target_vendor = "apple",
    target_os = "linux",
    target_os = "android",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
)))]
fn peer_uid(_: &UnixStream) -> Option<libc::uid_t> {
    None
}

fn serve(listener: UnixListener, shared: Arc<Shared>, wake_host: Arc<dyn Fn() + Send + Sync>, actions: Option<SyncSender<PendingAction>>) {
    let mut clients = Vec::<Connection>::new();
    while !shared.stopping.load(Ordering::Acquire) {
        let now = Instant::now();
        for _ in 0..ACCEPT_BATCH {
            let Ok((stream, _)) = listener.accept() else { break };
            if clients.len() < MAX_CLIENTS && peer_uid(&stream) == Some(unsafe { libc::geteuid() }) && stream.set_nonblocking(true).is_ok()
            {
                let mut frames = shared.frames.lock().expect("inspector frame lock");
                frames.epoch += 1;
                clients.push(Connection::new(stream, frames.epoch, now, actions.is_some()));
                shared.watching.store(true, Ordering::Release);
                drop(frames);
                wake_host();
            }
        }
        let latest = shared.frames.lock().expect("inspector frame lock").latest.clone();
        clients.retain_mut(|client| client.update(latest.as_deref(), actions.as_ref(), &*wake_host, now));
        drop(latest);
        let mut frames = shared.frames.lock().expect("inspector frame lock");
        if clients.is_empty() {
            shared.watching.store(false, Ordering::Release);
            frames.latest = None;
        }
        drop(shared.wake_io.wait_timeout(frames, IO_TICK));
    }
}

pub(crate) fn thread_cpu_micros() -> Option<u64> {
    let mut cpu = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // Thread CPU time excludes reads blocked in poll and time off-core.
    if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut cpu) } == 0 {
        Some((cpu.tv_sec as u64).saturating_mul(1_000_000).saturating_add(cpu.tv_nsec as u64 / 1000))
    } else {
        None
    }
}
