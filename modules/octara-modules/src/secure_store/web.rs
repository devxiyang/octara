use js_sys::{Promise, Reflect, Uint8Array};
use octara::module::ModuleError;
use wasm_bindgen::{JsValue, prelude::wasm_bindgen};
use wasm_bindgen_futures::JsFuture;

use octara::SensitiveCx;

use crate::secure_store::{SecureDelete, SecureGet, SecureSet, StoreCall};

#[wasm_bindgen(module = "/src/web.js")]
extern "C" {
    #[wasm_bindgen(js_name = setSecret)]
    fn set_secret(service: &str, account: &str, secret: &Uint8Array) -> Promise;

    #[wasm_bindgen(js_name = getSecret)]
    fn get_secret(service: &str, account: &str) -> Promise;

    #[wasm_bindgen(js_name = deleteSecret)]
    fn delete_secret(service: &str, account: &str) -> Promise;
}

fn map_error(error: JsValue) -> ModuleError {
    let name = Reflect::get(&error, &JsValue::from_str("name")).ok().and_then(|value| value.as_string());
    match name.as_deref() {
        Some("NotSupportedError") => ModuleError::Unavailable,
        Some("NotAllowedError" | "SecurityError") => ModuleError::PermissionDenied,
        Some("InvalidStateError") => ModuleError::Busy,
        _ => ModuleError::Failed("browser secure store operation failed".into()),
    }
}

pub(crate) async fn set(request: SecureSet) -> Result<(), ModuleError> {
    // Web Crypto may run after this Rust call yields. Give JS its own copy.
    let (service, account) = request.identity();
    let bytes =
        SensitiveCx::with("copy the secret into the browser storage request", |cx| Uint8Array::from(cx.expose(&request.secret).as_slice()));
    JsFuture::from(set_secret(service, account, &bytes)).await.map_err(map_error)?;
    Ok(())
}

pub(crate) async fn get(request: SecureGet) -> Result<Option<Vec<u8>>, ModuleError> {
    let (service, account) = request.identity();
    let value = JsFuture::from(get_secret(service, account)).await.map_err(map_error)?;
    Ok((!value.is_undefined()).then(|| Uint8Array::new(&value).to_vec()))
}

pub(crate) async fn delete(request: SecureDelete) -> Result<bool, ModuleError> {
    let (service, account) = request.identity();
    let value = JsFuture::from(delete_secret(service, account)).await.map_err(map_error)?;
    value.as_bool().ok_or_else(|| ModuleError::Failed("browser secure store returned an invalid result".into()))
}
