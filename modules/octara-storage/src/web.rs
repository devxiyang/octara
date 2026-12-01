use std::path::PathBuf;

use js_sys::{Array, Promise, Reflect, Uint8Array};
use wasm_bindgen::{JsCast, JsValue, prelude::wasm_bindgen};
use wasm_bindgen_futures::JsFuture;

use super::{KvClear, KvDelete, KvGet, KvKeys, KvSet, ModuleError, ResolveDir, Result};

#[wasm_bindgen(module = "/src/indexed_db.js")]
extern "C" {
    fn storage_get(namespace: &str, key: &str) -> Promise;
    fn storage_set(namespace: &str, key: &str, value: &Uint8Array) -> Promise;
    fn storage_delete(namespace: &str, key: &str) -> Promise;
    fn storage_keys(namespace: &str) -> Promise;
    fn storage_clear(namespace: &str) -> Promise;
}

pub(super) async fn resolve_dir(_: ResolveDir) -> Result<Option<PathBuf>> {
    Ok(None)
}

pub(super) async fn get(request: KvGet) -> Result<Option<Vec<u8>>> {
    let value = complete(storage_get(&request.namespace, &request.key)).await?;
    if value.is_undefined() {
        return Ok(None);
    }
    let value = value.dyn_into::<Uint8Array>().map_err(|_| invalid_result())?;
    Ok(Some(value.to_vec()))
}

pub(super) async fn set(request: KvSet) -> Result<()> {
    let value = Uint8Array::from(request.value.as_slice());
    complete(storage_set(&request.namespace, &request.key, &value)).await?;
    Ok(())
}

pub(super) async fn delete(request: KvDelete) -> Result<bool> {
    complete(storage_delete(&request.namespace, &request.key)).await?.as_bool().ok_or_else(invalid_result)
}

pub(super) async fn keys(request: KvKeys) -> Result<Vec<String>> {
    let keys = complete(storage_keys(&request.namespace)).await?.dyn_into::<Array>().map_err(|_| invalid_result())?;
    let prefix = request.prefix.as_deref().unwrap_or_default();
    let keys = keys.iter().map(|key| key.as_string().ok_or_else(invalid_result));
    let mut matched = Vec::new();
    for key in keys {
        let key = key?;
        if key.starts_with(prefix) {
            matched.push(key);
        }
    }
    matched.sort_unstable();
    Ok(matched)
}

pub(super) async fn clear(request: KvClear) -> Result<()> {
    complete(storage_clear(&request.namespace)).await?;
    Ok(())
}

fn invalid_result() -> ModuleError {
    ModuleError::Failed("browser storage returned an invalid result".into())
}

async fn complete(promise: Promise) -> Result<JsValue> {
    JsFuture::from(promise).await.map_err(|error| {
        let name = Reflect::get(&error, &JsValue::from_str("name")).ok().and_then(|name| name.as_string());
        match name.as_deref() {
            Some("NotSupportedError") => ModuleError::Unavailable,
            Some("NotAllowedError" | "SecurityError") => ModuleError::PermissionDenied,
            Some("InvalidStateError") => ModuleError::Busy,
            Some("AbortError") => ModuleError::Cancelled,
            _ => ModuleError::Failed("browser storage transaction failed".into()),
        }
    })
}
