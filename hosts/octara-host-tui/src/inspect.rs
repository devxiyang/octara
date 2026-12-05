//! Opt-in read-only terminal frame inspection over a Unix socket.

use crate::{TuiHostEngine, TuiOptions, TuiSession};
use std::{
    fs,
    io::{self, Read, Write},
    os::unix::{
        fs::{FileTypeExt, MetadataExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

const MAX_CLIENTS: usize = 4;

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
    frame: Option<u64>,
}

impl Inspector {
    pub(crate) fn open(options: TuiOptions, wake_host: Arc<dyn Fn() + Send + Sync>) -> io::Result<Option<Self>> {
        let socket = options
            .inspect_socket
            .map(PathBuf::from)
            .or_else(|| options.inspect_from_env.then(|| std::env::var_os("OCTARA_TUI_INSPECT_SOCKET")).flatten().map(PathBuf::from));
        let Some(socket) = socket else { return Ok(None) };
        let listener = UnixListener::bind(&socket)?;
        let metadata = fs::symlink_metadata(&socket)?;
        let mut inspector = Self { socket, identity: (metadata.dev(), metadata.ino()), shared: Arc::default(), worker: None, frame: None };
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

    pub(crate) fn observe(&mut self, session: &TuiSession, cpu_micros: Option<u64>) {
        if !self.watching() {
            return;
        }
        let Some(window) = session.app().runtime().window(session.window()) else { return };
        let Some(engine) = window.host_engine::<TuiHostEngine>() else { return };
        let frame = engine.frame_number();
        if self.frame == Some(frame) {
            return;
        }
        let mut bytes = engine.inspect_frame(window.tree(), cpu_micros).to_string().into_bytes();
        bytes.push(b'\n');
        self.shared.latest.lock().expect("inspector frame lock poisoned").replace(bytes.into());
        self.frame = Some(frame);
        self.shared.wake_io.notify_one();
    }
}

impl Drop for Inspector {
    fn drop(&mut self) {
        self.shared.stopping.store(true, Ordering::Release);
        self.shared.wake_io.notify_one();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        if let Ok(metadata) = fs::symlink_metadata(&self.socket)
            && metadata.file_type().is_socket()
            && (metadata.dev(), metadata.ino()) == self.identity
        {
            let _ = fs::remove_file(&self.socket);
        }
    }
}

struct Connection {
    stream: UnixStream,
    sent: Option<Arc<[u8]>>,
    offset: usize,
}

impl Connection {
    fn update(&mut self, latest: Option<&Arc<[u8]>>) -> bool {
        // The endpoint has no inbound protocol. A closed or writing peer is retired.
        if !matches!(self.stream.read(&mut [0]), Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted))
        {
            return false;
        }
        if let Some(latest) = latest
            && self.sent.as_ref().is_none_or(|sent| self.offset == sent.len() && !Arc::ptr_eq(sent, latest))
        {
            self.sent = Some(latest.clone());
            self.offset = 0;
        }
        let Some(bytes) = &self.sent else { return true };
        if self.offset >= bytes.len() {
            return true;
        }
        match self.stream.write(&bytes[self.offset..]) {
            Ok(0) => false,
            Ok(count) => {
                self.offset += count;
                true
            }
            Err(error) => matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted),
        }
    }
}

fn serve(listener: UnixListener, shared: Arc<Shared>, wake_host: Arc<dyn Fn() + Send + Sync>) {
    let mut clients = Vec::<Connection>::new();
    while !shared.stopping.load(Ordering::Acquire) {
        while let Ok((stream, _)) = listener.accept() {
            if clients.len() < MAX_CLIENTS && stream.set_nonblocking(true).is_ok() {
                clients.push(Connection { stream, sent: None, offset: 0 });
                shared.watching.store(true, Ordering::Release);
                wake_host();
            }
        }
        let guard = shared.latest.lock().expect("inspector frame lock poisoned");
        let latest = guard.clone();
        drop(guard);
        clients.retain_mut(|client| client.update(latest.as_ref()));
        shared.watching.store(!clients.is_empty(), Ordering::Release);
        let state = shared.latest.lock().expect("inspector frame lock poisoned");
        drop(shared.wake_io.wait_timeout(state, Duration::from_millis(40)));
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
    use std::{io::BufRead, time::Instant};

    #[test]
    fn socket_serves_read_only_hit_grid_and_removes_its_own_endpoint() {
        let name = format!(
            "/tmp/octara-inspect-test-{}-{}.sock",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos()
        );
        let options =
            TuiOptions { inspect_socket: Some(Box::leak(name.clone().into_boxed_str())), inspect_from_env: false, ..Default::default() };
        let mut inspector = Inspector::open(options, Arc::new(|| {})).unwrap().unwrap();
        let harness = TestHarness::new(options, Capabilities::default(), (12, 5), |_| octara::text("Inspect")).unwrap();
        let stream = UnixStream::connect(&name).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let until = Instant::now() + Duration::from_secs(2);
        while !inspector.watching() {
            assert!(Instant::now() < until);
            thread::sleep(Duration::from_millis(4));
        }
        inspector.observe(harness.session(), Some(7));
        let mut line = String::new();
        std::io::BufReader::new(stream).read_line(&mut line).unwrap();
        let json: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(json["grid"]["columns"], 12);
        assert_eq!(json["grid"]["cell_bytes"], 16);
        assert_eq!(json["cpu_us"], 7);
        assert!(!json["nodes"].as_array().unwrap().is_empty());
        assert!(!json["hits"].as_array().unwrap().is_empty());
        drop(inspector);
        assert!(!std::path::Path::new(&name).exists());
    }
}
