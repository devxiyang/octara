use js_sys::{Array, Reflect, Uint8Array};
use octara::SensitiveCx;
use octara::module::ModuleError;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    AbortController, AuthenticatorAssertionResponse, CredentialRequestOptions, DomException, PublicKeyCredential,
    PublicKeyCredentialDescriptor, PublicKeyCredentialRequestOptions, PublicKeyCredentialType, UserVerificationRequirement, Window,
};

use crate::biometrics::{Authentication, BiometricCapability, BiometricKind, WebAuthnAssertion, WebAuthnRequest};

fn window() -> Result<Window, ModuleError> {
    let window = web_sys::window().ok_or(ModuleError::Unavailable)?;
    let available = window.is_secure_context()
        && Reflect::get(&window, &JsValue::from_str("PublicKeyCredential")).is_ok_and(|credential| credential.is_function());
    available.then_some(window).ok_or(ModuleError::Unavailable)
}

pub(crate) async fn capability() -> Result<BiometricCapability, ModuleError> {
    let Ok(window) = window() else { return Ok(BiometricCapability::Unavailable) };
    let credential = Reflect::get(&window, &JsValue::from_str("PublicKeyCredential")).map_err(map_error)?;
    if !Reflect::get(&credential, &JsValue::from_str("isUserVerifyingPlatformAuthenticatorAvailable"))
        .is_ok_and(|method| method.is_function())
    {
        return Ok(BiometricCapability::Unavailable);
    }
    let available = JsFuture::from(PublicKeyCredential::is_user_verifying_platform_authenticator_available()).await.map_err(map_error)?;
    Ok(if available.as_bool() == Some(true) {
        BiometricCapability::Available(BiometricKind::WebAuthn)
    } else {
        BiometricCapability::Unavailable
    })
}

pub(crate) struct Pending {
    future: JsFuture,
    abort: AbortController,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

pub(crate) fn begin(request: WebAuthnRequest) -> Result<Pending, ModuleError> {
    let navigator = window()?.navigator();
    let activation = navigator.user_activation();
    if !activation.is_undefined() && !activation.is_active() {
        return Err(ModuleError::ActivationRequired);
    }

    let key = SensitiveCx::with("build browser credential request options", |cx| {
        let key = PublicKeyCredentialRequestOptions::new(&Uint8Array::from(cx.expose(&request.challenge).as_slice()));
        key.set_user_verification(UserVerificationRequirement::Required);
        if let Some(id) = cx.expose(&request.relying_party_id) {
            key.set_rp_id(id);
        }
        let credentials = cx.expose(&request.allowed_credentials);
        if !credentials.is_empty() {
            let allowed: Array = credentials
                .iter()
                .map(|id| PublicKeyCredentialDescriptor::new(&Uint8Array::from(id.as_slice()), PublicKeyCredentialType::PublicKey))
                .collect();
            key.set_allow_credentials(&allowed);
        }
        key
    });

    let abort = AbortController::new().map_err(map_error)?;
    let options = CredentialRequestOptions::new();
    options.set_public_key(&key);
    options.set_signal(&abort.signal());
    // Start the browser operation in the user gesture's original stack.
    let future = JsFuture::from(navigator.credentials().get_with_options(&options).map_err(map_error)?);
    Ok(Pending { future, abort })
}

impl Pending {
    pub(crate) async fn complete(mut self) -> Result<Authentication, ModuleError> {
        let credential =
            (&mut self.future).await.map_err(map_error)?.dyn_into::<PublicKeyCredential>().map_err(|_| ModuleError::Cancelled)?;
        let response = credential
            .response()
            .dyn_into::<AuthenticatorAssertionResponse>()
            .map_err(|_| ModuleError::Failed("browser returned an invalid WebAuthn assertion".into()))?;
        Ok(Authentication::WebAuthn(WebAuthnAssertion {
            credential_id: Uint8Array::new(&credential.raw_id()).to_vec().into(),
            client_data_json: Uint8Array::new(&response.client_data_json()).to_vec().into(),
            authenticator_data: Uint8Array::new(&response.authenticator_data()).to_vec().into(),
            signature: Uint8Array::new(&response.signature()).to_vec().into(),
            user_handle: response.user_handle().map(|handle| Uint8Array::new(&handle).to_vec()).into(),
        }))
    }
}

fn map_error(value: JsValue) -> ModuleError {
    match value.dyn_ref::<DomException>().map(DomException::name).as_deref() {
        Some("AbortError" | "NotAllowedError") => ModuleError::Cancelled,
        Some("SecurityError") => ModuleError::PermissionDenied,
        Some("NotSupportedError") => ModuleError::Unavailable,
        _ => ModuleError::Failed("browser WebAuthn operation failed".into()),
    }
}
