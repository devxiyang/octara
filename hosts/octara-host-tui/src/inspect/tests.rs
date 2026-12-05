use super::*;
use crate::{Capabilities, testing::TestHarness};
use octara::prelude::{hstack, keyed, text, vstack};
use octara_core::model::{
    identity::TargetGuard,
    semantic::{SEMANTIC_PROTOCOL, SemanticAction},
};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    io::{BufRead, BufReader, Read, Write},
    os::unix::fs::DirBuilderExt,
    rc::Rc,
    sync::atomic::AtomicUsize,
};

const WAIT: Duration = Duration::from_secs(3);

struct Socket {
    dir: PathBuf,
    path: &'static str,
    wakes: Arc<AtomicUsize>,
}

impl Socket {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = PathBuf::from(format!("/tmp/octara-inspect-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let path = dir.join("frame.sock").into_os_string().into_string().unwrap().leak();
        Self { dir, path, wakes: Arc::default() }
    }

    fn open(&self, inspect_actions: bool) -> Inspector {
        let wakes = self.wakes.clone();
        let options = TuiOptions { inspect_socket: Some(self.path), inspect_from_env: false, inspect_actions, ..Default::default() };
        Inspector::open(
            options,
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::Release);
            }),
        )
        .unwrap()
        .unwrap()
    }

    fn connect(&self, inspector: &Inspector, epoch: u64) -> BufReader<UnixStream> {
        let stream = UnixStream::connect(self.path).unwrap();
        stream.set_read_timeout(Some(WAIT)).unwrap();
        wait(|| inspector.shared.frames.lock().unwrap().epoch >= epoch);
        BufReader::new(stream)
    }

    fn wakes(&self) -> usize {
        self.wakes.load(Ordering::Acquire)
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        fs::remove_dir(&self.dir).unwrap();
    }
}

fn wait(condition: impl Fn() -> bool) {
    let until = Instant::now() + WAIT;
    while !condition() {
        assert!(Instant::now() < until, "timed out waiting for the inspector");
        thread::sleep(Duration::from_millis(2));
    }
}

fn line(reader: &mut BufReader<UnixStream>) -> Value {
    let mut bytes = Vec::new();
    assert_ne!(reader.read_until(b'\n', &mut bytes).unwrap(), 0);
    serde_json::from_slice(&bytes).unwrap()
}

fn assert_no_bytes(reader: &mut BufReader<UnixStream>) {
    let socket = reader.get_ref();
    socket.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
    assert!(matches!(reader.read(&mut [0]), Err(error) if matches!(error.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock)));
    reader.get_ref().set_read_timeout(Some(WAIT)).unwrap();
}

fn assert_closed(reader: &mut BufReader<UnixStream>) {
    match reader.read(&mut [0]) {
        Ok(0) => {}
        Err(error) if error.kind() == io::ErrorKind::ConnectionReset => {}
        result => panic!("expected closure, got {result:?}"),
    }
}

fn target(frame: &Value, key: &str) -> TargetGuard {
    let node = frame["nodes"].as_array().unwrap().iter().find(|node| node["key"] == key).unwrap();
    serde_json::from_value(node["target"].clone()).unwrap()
}

fn request(frame: &Value, id: u64, target: TargetGuard, action: SemanticAction) -> Value {
    json!({"protocol": SEMANTIC_PROTOCOL, "op": "act", "session": frame["control"]["session"], "id": id,
        "target": target, "action": {"kind": "semantic", "action": action}})
}

fn write_request(client: &mut BufReader<UnixStream>, request: &Value) {
    writeln!(client.get_mut(), "{request}").unwrap();
}

fn receipt(client: &mut BufReader<UnixStream>) -> Value {
    loop {
        let message = line(client);
        if message["kind"] == "action_result" {
            return message;
        }
    }
}

#[test]
fn shared_socket_directory_is_rejected() {
    assert_eq!(private_socket_path(Path::new("/tmp/octara-public.sock")).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
}

#[test]
fn socket_stays_read_only_and_preserves_public_diagnostics() {
    let socket = Socket::new();
    let mut inspector = socket.open(false);
    let mut harness = TestHarness::new(TuiOptions::default(), Capabilities::default(), (12, 5), |_| {
        vstack().child(text("Inspect")).child(text("private terminal text").sensitive())
    })
    .unwrap();
    let mut client = socket.connect(&inspector, 1);
    assert_eq!(fs::metadata(socket.path).unwrap().mode() & 0o777, 0o600);
    assert_eq!(peer_uid(client.get_ref()), Some(unsafe { libc::geteuid() }));
    inspector.observe(harness.session_mut(), Some(7));
    let json = line(&mut client);
    assert!(json.get("control").is_none());
    assert_eq!(json["terminal"]["grid"]["columns"], 12);
    assert_eq!(json["terminal"]["grid"]["cell_bytes"], 16);
    assert_eq!(json["terminal"]["cpu_us"], 7);
    let semantic: SemanticSnapshot = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(semantic.protocol, SEMANTIC_PROTOCOL);
    assert!(semantic.nodes.iter().any(|node| node.text.as_deref() == Some("Inspect")));
    let private = semantic.nodes.iter().find(|node| node.sensitive).unwrap();
    assert_eq!(private.text.as_deref(), Some("<redacted>"));
    assert!(!json.to_string().contains("private terminal text"));
    let private_id = format!("{:?}", private.target.node().unwrap());
    let hits = json["terminal"]["hits"].as_array().unwrap();
    assert!(!hits.is_empty());
    assert!(hits.iter().all(|hit| hit[3] != private_id));
    write_request(&mut client, &request(&json, 1, private.target, SemanticAction::Activate));
    assert_closed(&mut client);
    drop(inspector);
    assert!(!Path::new(socket.path).exists());
}

#[test]
fn every_connection_waits_for_its_own_fresh_snapshot() {
    let socket = Socket::new();
    let mut inspector = socket.open(false);
    let privacy = Rc::new(Cell::new(None));
    let signal = privacy.clone();
    let mut harness = TestHarness::new(TuiOptions::default(), Capabilities::default(), (24, 6), move |build| {
        let private = build.signal(false);
        signal.set(Some(private));
        keyed(
            move |read| read.get(private),
            |_, &private| {
                let view = text("formerly public");
                if private { view.sensitive() } else { view }
            },
        )
    })
    .unwrap();
    let mut existing = socket.connect(&inspector, 1);
    inspector.observe(harness.session_mut(), None);
    assert!(line(&mut existing).to_string().contains("formerly public"));
    let disconnected = socket.connect(&inspector, 2);
    inspector.observe(harness.session_mut(), None);
    drop(disconnected);
    let window = harness.session().window();
    harness.session_mut().app_mut().update_window(window, |write| write.set(privacy.get().unwrap(), true)).unwrap();
    let mut replacement = socket.connect(&inspector, 3);
    assert_no_bytes(&mut replacement);
    inspector.observe(harness.session_mut(), None);
    let current = line(&mut replacement).to_string();
    assert!(current.contains("<redacted>"));
    assert!(!current.contains("formerly public"));
    drop(existing);
    drop(replacement);
    wait(|| !inspector.watching());
    assert!(inspector.shared.frames.lock().unwrap().latest.is_none());
}

#[test]
fn refresh_pulls_semantic_only_changes_with_no_render_or_idle_projection() {
    let socket = Socket::new();
    let mut inspector = socket.open(false);
    let reads = Rc::new(Cell::new(0));
    let state = Rc::new(Cell::new(None));
    let captures = (reads.clone(), state.clone());
    let mut harness = TestHarness::new(TuiOptions::default(), Capabilities::default(), (24, 6), move |build| {
        let value = build.signal(1u32);
        captures.1.set(Some(value));
        let reads = captures.0;
        text("stable").semantic_key("value").semantic_data(move |read| {
            reads.set(reads.get() + 1);
            read.get(value).into()
        })
    })
    .unwrap();
    inspector.observe(harness.session_mut(), None);
    assert_eq!(reads.get(), 0);
    assert!(inspector.deadline().is_none());
    let mut client = socket.connect(&inspector, 1);
    inspector.observe(harness.session_mut(), Some(9));
    let first = line(&mut client);
    let window = harness.session().window();
    harness.session_mut().app_mut().update_window(window, |write| write.set(state.get().unwrap(), 2)).unwrap();
    wait(|| inspector.deadline().is_some_and(|deadline| Instant::now() >= deadline));
    inspector.observe(harness.session_mut(), Some(17));
    let second = line(&mut client);
    assert_eq!(first["revision"], second["revision"]);
    assert_eq!(first["terminal"], second["terminal"]);
    assert!(second["nodes"].as_array().unwrap().iter().any(|node| node["key"] == "value" && node["data"] == 2));
    drop(client);
    wait(|| !inspector.watching());
    assert!(inspector.deadline().is_none());
    inspector.observe(harness.session_mut(), None);
    assert_eq!(reads.get(), 2);
}

#[test]
fn typed_actions_are_guarded_dispatched_once_and_replied_to_privately() {
    let socket = Socket::new();
    let mut inspector = socket.open(true);
    let count = Rc::new(Cell::new(0));
    let deliveries = count.clone();
    let mut harness = TestHarness::new(TuiOptions::default(), Capabilities::default(), (24, 6), move |_| {
        vstack().child((
            hstack().semantic_key("safe").semantic_action("increment", "Increment", move |_, args| {
                assert_eq!(args.and_then(Value::as_str), Some("private request argument"));
                deliveries.set(deliveries.get() + 1);
                true
            }),
            hstack().sensitive().semantic_key("private").on_tap(|_| panic!("sensitive handler must never run")),
        ))
    })
    .unwrap();
    let mut observer = socket.connect(&inspector, 1);
    let mut writer = socket.connect(&inspector, 2);
    inspector.observe(harness.session_mut(), None);
    let observed = line(&mut observer);
    let snapshot = line(&mut writer);
    assert_ne!(observed["control"]["session"], snapshot["control"]["session"]);
    let valid = target(&snapshot, "safe");
    let stale = TargetGuard { tree: valid.tree.next_generation().unwrap(), ..valid };
    let sensitive = snapshot["nodes"].as_array().unwrap().iter().find(|node| node["sensitive"] == true).unwrap();
    let sensitive = serde_json::from_value(sensitive["target"].clone()).unwrap();

    for (id, target) in [(1, stale), (2, sensitive)] {
        let before = socket.wakes();
        write_request(&mut writer, &request(&snapshot, id, target, SemanticAction::Activate));
        wait(|| socket.wakes() > before);
        inspector.dispatch_actions(harness.session_mut()).unwrap();
        let rejected = receipt(&mut writer);
        assert_eq!(rejected["id"], id);
        assert_eq!(rejected["delivered"], false);
        assert_eq!(rejected["handled"], false);
    }

    let command =
        request(&snapshot, 3, valid, SemanticAction::Invoke { command: "increment".into(), args: Some(json!("private request argument")) });
    let before = socket.wakes();
    let command_bytes = command.to_string();
    let split = command_bytes.len() / 2;
    writer.get_mut().write_all(&command_bytes.as_bytes()[..split]).unwrap();
    writeln!(writer.get_mut(), "{}", &command_bytes[split..]).unwrap();
    wait(|| socket.wakes() > before);
    assert_eq!(count.get(), 0);
    inspector.dispatch_actions(harness.session_mut()).unwrap();
    assert_eq!(
        receipt(&mut writer),
        json!({"protocol": SEMANTIC_PROTOCOL, "kind": "action_result", "id": 3, "delivered": true, "handled": true})
    );
    assert_eq!(count.get(), 1);
    assert_no_bytes(&mut observer);

    write_request(&mut writer, &command);
    assert_closed(&mut writer);
    let mut other = socket.connect(&inspector, 3);
    inspector.observe(harness.session_mut(), None);
    let _ = line(&mut other);
    let mut replay = command;
    replay["id"] = 1.into();
    write_request(&mut other, &replay);
    assert_closed(&mut other);
    inspector.dispatch_actions(harness.session_mut()).unwrap();
    assert_eq!(count.get(), 1);
}

#[test]
fn disconnected_request_is_discarded_before_dispatch() {
    let socket = Socket::new();
    let mut inspector = socket.open(true);
    let mut harness = TestHarness::new(TuiOptions::default(), Capabilities::default(), (24, 6), |_| {
        hstack().semantic_key("safe").on_tap(|_| panic!("disconnected request dispatched"))
    })
    .unwrap();
    let mut writer = socket.connect(&inspector, 1);
    inspector.observe(harness.session_mut(), None);
    let snapshot = line(&mut writer);
    let before = socket.wakes();
    write_request(&mut writer, &request(&snapshot, 1, target(&snapshot, "safe"), SemanticAction::Activate));
    wait(|| socket.wakes() > before);
    writer.get_mut().shutdown(std::net::Shutdown::Both).unwrap();
    inspector.dispatch_actions(harness.session_mut()).unwrap();
}
