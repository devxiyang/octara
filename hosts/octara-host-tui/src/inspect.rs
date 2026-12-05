//! Opt-in read-only semantic inspection over a Unix socket.

use crate::{TuiHostEngine, TuiOptions, TuiSession};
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
    fs,
    io::{self, Read, Write},
    os::unix::{
        fs::{FileTypeExt, MetadataExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const MAX_CLIENTS: usize = 4;
const ACCEPT_BATCH: usize = 8;
const IO_TICK: Duration = Duration::from_millis(40);
const STALL_TIMEOUT: Duration = Duration::from_secs(5);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(120);

#[derive(Default)]
struct Shared {
    stopping: AtomicBool,
    watching: AtomicBool,
    wake_io: Condvar,
    latest: Mutex<Option<Arc<[u8]>>>,
}

pub(crate) struct Inspector {
    socket: PathBuf,
    identity: (u64, u64),
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
    observed: Option<(u64, u64)>,
}

impl Inspector {
    pub(crate) fn open(options: TuiOptions, wake_host: Arc<dyn Fn() + Send + Sync>) -> io::Result<Option<Self>> {
        let socket = options
            .inspect_socket
            .map(PathBuf::from)
            .or_else(|| options.inspect_from_env.then(|| std::env::var_os("OCTARA_TUI_INSPECT_SOCKET")).flatten().map(PathBuf::from));
        let Some(socket) = socket else { return Ok(None) };
        let socket = private_socket_path(&socket)?;
        let listener = UnixListener::bind(&socket)?;
        let metadata = fs::symlink_metadata(&socket)?;
        let mut inspector =
            Self { socket, identity: (metadata.dev(), metadata.ino()), shared: Arc::default(), worker: None, observed: None };
        fs::set_permissions(&inspector.socket, fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        let state = inspector.shared.clone();
        inspector.worker =
            Some(thread::Builder::new().name("octara-tui-inspector".into()).spawn(move || serve(listener, state, wake_host))?);
        Ok(Some(inspector))
    }

    pub(crate) fn watching(&self) -> bool {
        self.shared.watching.load(Ordering::Acquire)
    }

    pub(crate) fn observe(&mut self, session: &mut TuiSession, cpu_micros: Option<u64>) {
        if !self.watching() {
            return;
        }
        let id = session.window();
        let runtime = session.app().runtime();
        let Some(window) = runtime.window(id) else { return };
        let Some(engine) = window.host_engine::<TuiHostEngine>() else { return };
        let observation = (window.observation_revision(), engine.frame_number());
        if self.observed == Some(observation) {
            return;
        }
        let Some(semantic) = session.semantic_snapshot() else { return };
        let window = session.app().runtime().window(id).expect("observed window");
        let engine = window.host_engine::<TuiHostEngine>().expect("observed terminal engine");
        let mut snapshot = serde_json::to_value(semantic).expect("serializable semantic snapshot");
        snapshot["terminal"] = engine.inspect_frame(window.tree(), cpu_micros);
        let mut bytes = snapshot.to_string().into_bytes();
        bytes.push(b'\n');
        self.shared.latest.lock().expect("inspector frame lock poisoned").replace(bytes.into());
        self.observed = Some(observation);
        self.shared.wake_io.notify_one();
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

struct Connection {
    stream: UnixStream,
    sent: Option<Arc<[u8]>>,
    offset: usize,
    deadline: Instant,
}

impl Connection {
    fn update(&mut self, latest: Option<&Arc<[u8]>>, now: Instant) -> bool {
        // The endpoint has no inbound protocol. A closed or writing peer is retired.
        if !matches!(self.stream.read(&mut [0]), Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted))
        {
            return false;
        }
        if let Some(latest) = latest
            && self.sent.as_ref().is_none_or(|sent| self.offset == sent.len() && !Arc::ptr_eq(sent, latest))
        {
            self.deadline = now + STALL_TIMEOUT;
            self.sent = Some(latest.clone());
            self.offset = 0;
        }
        let Some(bytes) = &self.sent else { return now < self.deadline };
        if self.offset >= bytes.len() {
            return true;
        }
        if now >= self.deadline {
            return false;
        }
        match self.stream.write(&bytes[self.offset..]) {
            Ok(0) => false,
            Ok(count) => {
                self.offset += count;
                self.deadline = now + STALL_TIMEOUT;
                true
            }
            Err(error) => matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted),
        }
    }
}

fn serve(listener: UnixListener, shared: Arc<Shared>, wake_host: Arc<dyn Fn() + Send + Sync>) {
    let mut clients = Vec::<Connection>::new();
    while !shared.stopping.load(Ordering::Acquire) {
        let now = Instant::now();
        for _ in 0..ACCEPT_BATCH {
            let Ok((stream, _)) = listener.accept() else { break };
            if clients.len() < MAX_CLIENTS && peer_uid(&stream) == Some(unsafe { libc::geteuid() }) && stream.set_nonblocking(true).is_ok()
            {
                clients.push(Connection { stream, sent: None, offset: 0, deadline: now + STALL_TIMEOUT });
                shared.watching.store(true, Ordering::Release);
                wake_host();
            }
        }
        let guard = shared.latest.lock().expect("inspector frame lock poisoned");
        let latest = guard.clone();
        drop(guard);
        clients.retain_mut(|client| client.update(latest.as_ref(), now));
        shared.watching.store(!clients.is_empty(), Ordering::Release);
        let state = shared.latest.lock().expect("inspector frame lock poisoned");
        drop(shared.wake_io.wait_timeout(state, IO_TICK));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Capabilities, testing::TestHarness};
    use std::{io::BufRead, os::unix::fs::DirBuilderExt};

    #[test]
    fn shared_socket_directory_is_rejected() {
        assert_eq!(private_socket_path(Path::new("/tmp/octara-public.sock")).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn stalled_connection_expires_and_inbound_bytes_are_rejected() {
        let (stream, mut peer) = UnixStream::pair().unwrap();
        stream.set_nonblocking(true).unwrap();
        let now = Instant::now();
        let mut client = Connection { stream, sent: None, offset: 0, deadline: now };
        assert!(!client.update(None, now));
        client.deadline = now + STALL_TIMEOUT;
        peer.write_all(b"unexpected").unwrap();
        assert!(!client.update(None, now));
    }

    #[test]
    fn terminal_session_dispatches_the_same_guarded_semantic_action() {
        use octara::prelude::*;
        use octara_core::model::semantic::SemanticAction;

        let mut harness = TestHarness::new(TuiOptions::default(), Capabilities::default(), (24, 6), |build| {
            let active = build.signal(false);
            vstack().child((
                hstack().semantic_key("activate").semantic_label("Activate").on_tap(move |write| write.set(active, true)),
                text(move |read: &mut ReadCx<'_>| if read.get(active) { "Active" } else { "Inactive" }),
            ))
        })
        .unwrap();
        let target = harness
            .session_mut()
            .semantic_snapshot()
            .unwrap()
            .nodes
            .into_iter()
            .find(|node| node.key.as_deref() == Some("activate"))
            .unwrap()
            .target;
        let stale = octara_core::model::identity::TargetGuard { tree: target.tree.next_generation().unwrap(), ..target };
        let receipt = harness.session_mut().dispatch_semantic(stale, SemanticAction::Activate).unwrap();
        assert!(!receipt.delivered && !receipt.handled);
        let receipt = harness.session_mut().dispatch_semantic(target, SemanticAction::Activate).unwrap();
        assert!(receipt.delivered && receipt.handled);
        let outline = harness.session_mut().semantic_snapshot().unwrap();
        assert!(outline.nodes.iter().any(|node| node.text.as_deref() == Some("Active")));
    }

    #[test]
    fn socket_serves_read_only_hit_grid_and_removes_its_own_endpoint() {
        let name = format!(
            "/tmp/octara-inspect-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos()
        );
        fs::DirBuilder::new().mode(0o700).create(&name).unwrap();
        let socket = format!("{name}/frame.sock");
        let options =
            TuiOptions { inspect_socket: Some(Box::leak(socket.clone().into_boxed_str())), inspect_from_env: false, ..Default::default() };
        let mut inspector = Inspector::open(options, Arc::new(|| {})).unwrap().unwrap();
        let mut harness = TestHarness::new(options, Capabilities::default(), (12, 5), |_| {
            octara::vstack().child(octara::text("Inspect")).child(octara::text("private terminal text").sensitive())
        })
        .unwrap();
        let stream = UnixStream::connect(&socket).unwrap();
        assert_eq!(fs::metadata(&socket).unwrap().mode() & 0o777, 0o600);
        assert_eq!(peer_uid(&stream), Some(unsafe { libc::geteuid() }));
        stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let until = Instant::now() + Duration::from_secs(2);
        while !inspector.watching() {
            assert!(Instant::now() < until);
            thread::sleep(Duration::from_millis(4));
        }
        inspector.observe(harness.session_mut(), Some(7));
        let mut line = String::new();
        std::io::BufReader::new(stream).read_line(&mut line).unwrap();
        let json: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(json["terminal"]["grid"]["columns"], 12);
        assert_eq!(json["terminal"]["grid"]["cell_bytes"], 16);
        assert_eq!(json["terminal"]["cpu_us"], 7);
        let semantic: octara_core::model::semantic::SemanticSnapshot = serde_json::from_str(&line).unwrap();
        assert_eq!(semantic.protocol, octara_core::model::semantic::SEMANTIC_PROTOCOL);
        assert!(semantic.nodes.iter().any(|node| node.text.as_deref() == Some("Inspect")));
        assert!(semantic.nodes.iter().any(|node| node.sensitive && node.text.as_deref() == Some("<redacted>")));
        assert!(!line.contains("private terminal text"));
        assert!(!json["terminal"]["hits"].as_array().unwrap().is_empty());
        drop(inspector);
        assert!(!Path::new(&socket).exists());
        fs::remove_dir(name).unwrap();
    }
}
