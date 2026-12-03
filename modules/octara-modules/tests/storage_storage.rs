#![cfg(feature = "storage")]
#![cfg(not(target_family = "wasm"))]

use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use octara::AppDefinition;
use octara::module::{ModuleCall, ModuleError, ModuleObservationKind};
use octara_inspect::replay::{Entry, Event};
use octara_inspect::{HeadlessDriver, Inspector};
use octara_modules::storage::{
    ID, KvClear, KvDelete, KvGet, KvKeys, KvSet, ResolveDir, StorageDir, load_restart_state, mock, module, save_restart_state,
};

fn call<C: ModuleCall>(driver: &mut HeadlessDriver, request: C) -> Result<C::Output, ModuleError> {
    let (complete, receive) = mpsc::channel();
    driver.app_mut().update(move |w| w.call_module(request, move |_, result| complete.send(result).unwrap())).unwrap();
    receive.try_recv().expect("the mock responds in the current cycle")
}

fn set(driver: &mut HeadlessDriver, namespace: &str, key: &str, value: &[u8]) {
    call(driver, KvSet { namespace: namespace.into(), key: key.into(), value: value.into() }).unwrap();
}

fn get(driver: &mut HeadlessDriver, namespace: &str, key: &str) -> Option<Vec<u8>> {
    call(driver, KvGet { namespace: namespace.into(), key: key.into() }).unwrap()
}

#[test]
fn mock_resolves_logical_directories_and_isolates_namespaces() {
    let mut driver = HeadlessDriver::default();
    driver.launch(AppDefinition::new().with_module(mock())).unwrap();
    for (directory, segment) in
        [(StorageDir::AppData, "data"), (StorageDir::Cache, "cache"), (StorageDir::Temp, "temp"), (StorageDir::Documents, "documents")]
    {
        assert_eq!(call(&mut driver, ResolveDir(directory)), Ok(Some(PathBuf::from("/octara-storage").join(segment))));
    }

    assert_eq!(get(&mut driver, "documents", "first"), None);
    set(&mut driver, "documents", "first", &[0, 255]);
    set(&mut driver, "documents", "first", &[43]);
    set(&mut driver, "documents", "first/child", &[]);
    set(&mut driver, "documents", "second", &[12]);
    set(&mut driver, "preferences", "first", &[68]);
    assert_eq!(get(&mut driver, "documents", "first"), Some(vec![43]));
    assert_eq!(get(&mut driver, "documents", "first/child"), Some(vec![]));
    assert_eq!(
        call(&mut driver, KvKeys { namespace: "documents".into(), prefix: Some("first".into()) }).unwrap(),
        ["first", "first/child"]
    );

    for expected in [true, false] {
        assert_eq!(call(&mut driver, KvDelete { namespace: "documents".into(), key: "second".into() }).unwrap(), expected);
    }
    call(&mut driver, KvClear { namespace: "documents".into() }).unwrap();
    assert!(call(&mut driver, KvKeys { namespace: "documents".into(), prefix: None }).unwrap().is_empty());
    assert_eq!(get(&mut driver, "preferences", "first"), Some(vec![68]));
}

#[test]
fn restart_helpers_preserve_authored_state_across_app_instances() {
    let storage = mock();
    let definition = || AppDefinition::new().state_schema("editor-v1").with_module(storage.clone());
    let mut before = HeadlessDriver::default();
    before.launch(definition()).unwrap();
    let draft = before.app_mut().build(|cx| cx.persisted("draft", String::new)).unwrap();
    before.app_mut().update(|w| w.set(draft, "Ship the next release".into())).unwrap();
    let saved = before.app().export_persisted();
    before.app_mut().update(|w| save_restart_state(w, "editor", &saved).unwrap()).unwrap();
    drop(before);

    let mut after = HeadlessDriver::default();
    after.launch(definition()).unwrap();
    let (send, receive) = mpsc::channel();
    after
        .app_mut()
        .update(|w| {
            w.spawn("load restart state", |task| async move {
                assert_eq!(load_restart_state(&task, "unknown").await.unwrap(), None);
                send.send(load_restart_state(&task, "editor").await.unwrap().unwrap()).unwrap();
            });
        })
        .unwrap();
    after.advance_to(Duration::ZERO).unwrap();
    let restored = receive.try_recv().expect("restart state was loaded");
    assert_eq!(restored, saved);
    assert!(after.app_mut().import_persisted(restored));
    assert_eq!(after.app().export_persisted(), saved);
}

#[test]
fn inspect_trace_redacts_kv_calls_and_replies() {
    let trace = Arc::new(Mutex::new(Vec::<Entry>::new()));
    let recorder = trace.clone();
    let inspector = Inspector::default().with_trace_recorder(move |entry| recorder.lock().unwrap().push(entry));
    let mut driver = HeadlessDriver::default().with_inspector(inspector);
    driver.launch(AppDefinition::new().with_module(mock())).unwrap();
    set(&mut driver, "private namespace", "private key", b"private value");
    assert_eq!(get(&mut driver, "private namespace", "private key").as_deref(), Some(b"private value".as_slice()));

    let trace = trace.lock().unwrap();
    let expected = [
        (ModuleObservationKind::Call, "kv_set"),
        (ModuleObservationKind::Reply, "kv_set"),
        (ModuleObservationKind::Call, "kv_get"),
        (ModuleObservationKind::Reply, "kv_get"),
    ];
    assert_eq!(trace.len(), expected.len());
    for (entry, (kind, method)) in trace.iter().zip(expected) {
        let Event::Module(observation) = &entry.event else { panic!("expected a module observation") };
        assert_eq!(observation.module, ID.0);
        assert_eq!(observation.kind, kind);
        assert_eq!(observation.name, method);
        assert_eq!(observation.payload.as_ref().and_then(|payload| payload.as_str()), Some("[REDACTED]"));
    }
}

#[test]
fn platform_storage_reports_unavailable_on_headless() {
    let mut driver = HeadlessDriver::default();
    driver.launch(AppDefinition::new().with_module(module())).unwrap();
    assert_eq!(call(&mut driver, ResolveDir(StorageDir::AppData)), Err(ModuleError::Unavailable));
}
