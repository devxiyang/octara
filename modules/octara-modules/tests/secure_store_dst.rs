#![cfg(feature = "secure-store")]
#![cfg(not(target_arch = "wasm32"))]

use std::sync::{Arc, Mutex};

use octara::AppDefinition;
use octara::module::{ModuleError, ModuleObservationKind};
use octara_inspect::replay::{Event, Replay, TraceRecorder};
use octara_inspect::{
    HeadlessDriver, Inspector,
    repro::{Archive, Initial, Reference},
};
use octara_modules::secure_store::{
    AccessPolicy, ID, MacOsKeychain, SecureDelete, SecureGet, SecureSet, mock, module, module_with_macos_keychain,
};

const SERVICE: &str = "example.private-service";
const ACCOUNT: &str = "example.private-account";
const SECRET: &[u8] = b"example.private-value";

fn set(secret: &[u8]) -> SecureSet {
    SecureSet { service: SERVICE.into(), account: ACCOUNT.into(), secret: secret.to_vec().into(), access: AccessPolicy::WhenUnlocked }
}

fn get() -> SecureGet {
    SecureGet { service: SERVICE.into(), account: ACCOUNT.into() }
}

fn delete() -> SecureDelete {
    SecureDelete { service: SERVICE.into(), account: ACCOUNT.into() }
}

#[test]
fn mock_round_trips_credentials_without_recording_them() {
    let replay = Arc::new(Mutex::new(Replay::new([0; 2])));
    let recorded = replay.clone();
    let inspector = Inspector::default().with_trace_recorder(move |entry| recorded.lock().unwrap().record(entry));
    let mut driver = HeadlessDriver::with_namespace([0; 2], Default::default()).with_inspector(inspector);
    driver.launch(AppDefinition::new().with_module(mock())).unwrap();

    driver.app_mut().update(|w| w.call_module(get(), |_, result| assert_eq!(result.unwrap(), None))).unwrap();
    driver.app_mut().update(|w| w.call_module(set(SECRET), |_, result| result.unwrap())).unwrap();
    driver
        .app_mut()
        .update(|w| {
            w.call_module(get(), |_, result| assert_eq!(result.unwrap(), Some(SECRET.to_vec().into())));
            w.call_module(SecureGet { service: "example.other-service".into(), account: ACCOUNT.into() }, |_, result| {
                assert_eq!(result.unwrap(), None);
            });
        })
        .unwrap();
    driver.app_mut().update(|w| w.call_module(set(&[]), |_, result| result.unwrap())).unwrap();
    driver.app_mut().update(|w| w.call_module(get(), |_, result| assert_eq!(result.unwrap(), Some(Vec::new().into())))).unwrap();
    driver.app_mut().update(|w| w.call_module(delete(), |_, result| assert!(result.unwrap()))).unwrap();
    driver.app_mut().update(|w| w.call_module(delete(), |_, result| assert!(!result.unwrap()))).unwrap();
    driver.app_mut().update(|w| w.call_module(get(), |_, result| assert_eq!(result.unwrap(), None))).unwrap();
    driver
        .app_mut()
        .update(|w| {
            w.call_module(SecureGet { service: SERVICE.into(), account: "private\0invalid".into() }, |_, result| {
                assert!(matches!(result, Err(ModuleError::InvalidArgs(_))));
            });
        })
        .unwrap();

    let replay = replay.lock().unwrap();
    let expected_methods = [
        "secure_get",
        "secure_set",
        "secure_get",
        "secure_get",
        "secure_set",
        "secure_get",
        "secure_delete",
        "secure_delete",
        "secure_get",
        "secure_get",
    ];
    assert_eq!(replay.entries().len(), 2 * expected_methods.len());
    for (entries, method) in replay.entries().as_chunks::<2>().0.iter().zip(expected_methods) {
        for (entry, kind) in entries.iter().zip([ModuleObservationKind::Call, ModuleObservationKind::Reply]) {
            let Event::Module(observation) = &entry.event else { panic!("expected module observation") };
            assert_eq!(observation.kind, kind);
            assert_eq!(observation.module, ID.0);
            assert_eq!(observation.name, method);
            assert_eq!(observation.payload.as_ref().and_then(|value| value.as_str()), Some("[REDACTED]"));
        }
    }
    let initial = Initial::capture(driver.app());
    let archive = Archive {
        app: "secure-store-test".into(),
        reference: Reference { at: initial.clock, windows: Vec::new() },
        initial,
        trace: replay.clone(),
        cycles: Vec::new(),
    };
    let mut bytes = Vec::new();
    archive.write(&mut bytes).unwrap();
    let decoded = Archive::read(bytes.as_slice()).unwrap();
    assert_eq!(decoded, archive);
    let repro = serde_json::to_string(&decoded).unwrap();
    for private in [SERVICE, ACCOUNT, std::str::from_utf8(SECRET).unwrap(), "private\\u0000invalid"] {
        assert!(!repro.contains(private));
    }
    assert!(!repro.contains(&serde_json::to_string(SECRET).unwrap()));
}

#[test]
fn platform_module_is_unavailable_in_headless_apps() {
    for app in [
        AppDefinition::new().with_module(module()),
        AppDefinition::new().with_module(module_with_macos_keychain(MacOsKeychain::Login)),
        AppDefinition::new().with_module(module_with_macos_keychain(MacOsKeychain::DataProtectionOrLogin)),
    ] {
        let mut driver = HeadlessDriver::default();
        driver.launch(app).unwrap();
        driver
            .app_mut()
            .update(|w| {
                w.call_module(set(SECRET), |_, result| assert_eq!(result, Err(ModuleError::Unavailable)));
                w.call_module(get(), |_, result| assert_eq!(result, Err(ModuleError::Unavailable)));
                w.call_module(delete(), |_, result| assert_eq!(result, Err(ModuleError::Unavailable)));
            })
            .unwrap();
    }
}

#[test]
fn request_debug_redacts_all_credential_fields() {
    assert_eq!(
        format!("{:?}", set(SECRET)),
        "SecureSet { service: [REDACTED], account: [REDACTED], secret: [REDACTED], access: WhenUnlocked }"
    );
    assert_eq!(format!("{:?}", get()), "SecureGet { service: [REDACTED], account: [REDACTED] }");
    assert_eq!(format!("{:?}", delete()), "SecureDelete { service: [REDACTED], account: [REDACTED] }");
}
