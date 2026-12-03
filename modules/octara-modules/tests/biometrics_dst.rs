#![cfg(feature = "biometrics")]
#![cfg(not(target_arch = "wasm32"))]

use std::sync::{Arc, Mutex};

use octara::AppDefinition;
use octara::module::{ModuleError, ModuleObservationKind};
use octara_inspect::replay::{Event, Replay, TraceRecorder};
use octara_inspect::{HeadlessDriver, Inspector};
use octara_modules::biometrics::{
    Authenticate, Authentication, BiometricCapability, BiometricKind, GetBiometricCapability, ID, WebAuthnAssertion, WebAuthnRequest, mock,
    module,
};

const REASON: &str = "private authentication reason";
const CHALLENGE: &[u8] = b"private one-time challenge";
const SIGNATURE: &[u8] = b"private signed assertion";

fn native() -> Authenticate {
    Authenticate::Native { reason: REASON.into() }
}

#[test]
fn mock_authentication_and_assertion_are_redacted_from_replay() {
    let assertion = WebAuthnAssertion {
        credential_id: vec![1, 2, 3].into(),
        client_data_json: b"private client data".to_vec().into(),
        authenticator_data: vec![4, 5, 6].into(),
        signature: SIGNATURE.to_vec().into(),
        user_handle: Some(vec![7, 8, 9]).into(),
    };
    let mock = mock()
        .with_capability(BiometricCapability::Available(BiometricKind::Face))
        .with_outcome(Err(ModuleError::Cancelled))
        .with_outcome(Ok(Authentication::WebAuthn(assertion.clone())));
    let replay = Arc::new(Mutex::new(Replay::new([0; 2])));
    let recorded = replay.clone();
    let inspector = Inspector::default().with_trace_recorder(move |entry| recorded.lock().unwrap().record(entry));
    let mut driver = HeadlessDriver::default().with_inspector(inspector);
    driver.launch(AppDefinition::new().with_module(mock)).unwrap();

    driver
        .app_mut()
        .update(move |write| {
            write.call_module(GetBiometricCapability, |_, result| {
                assert_eq!(result, Ok(BiometricCapability::Available(BiometricKind::Face)));
            });
            write.call_module(Authenticate::Native { reason: String::new().into() }, |_, result| {
                assert!(matches!(result, Err(ModuleError::InvalidArgs(_))));
            });
            write.call_module(native(), |_, result| assert_eq!(result, Err(ModuleError::Cancelled)));
            write.call_module(
                Authenticate::WebAuthn(WebAuthnRequest {
                    challenge: CHALLENGE.to_vec().into(),
                    relying_party_id: Some("private.example".into()).into(),
                    allowed_credentials: vec![vec![1, 2, 3]].into(),
                }),
                move |_, result| assert_eq!(result, Ok(Authentication::WebAuthn(assertion))),
            );
            write.call_module(native(), |_, result| assert_eq!(result, Ok(Authentication::NativeVerified)));
        })
        .unwrap();

    let replay = replay.lock().unwrap();
    assert_eq!(replay.entries().len(), 10);
    for entry in replay.entries() {
        let Event::Module(observation) = &entry.event else { panic!("expected module observation") };
        assert_eq!(observation.module, ID.0);
        assert!(matches!(observation.kind, ModuleObservationKind::Call | ModuleObservationKind::Reply));
        assert_eq!(observation.payload.as_ref().and_then(|value| value.as_str()), Some("[REDACTED]"));
    }
    let json = serde_json::to_string(&*replay).unwrap();
    for private in [REASON, "private.example", &serde_json::to_string(CHALLENGE).unwrap(), &serde_json::to_string(SIGNATURE).unwrap()] {
        assert!(!json.contains(private));
    }
}

#[test]
fn platform_authentication_is_unavailable_on_the_headless_host() {
    let mut driver = HeadlessDriver::default();
    driver.launch(AppDefinition::new().with_module(module())).unwrap();
    driver
        .app_mut()
        .update(|write| {
            write.call_module(GetBiometricCapability, |_, result| assert_eq!(result, Ok(BiometricCapability::Unavailable)));
            write.call_module(native(), |_, result| assert_eq!(result, Err(ModuleError::Unavailable)));
        })
        .unwrap();
}
