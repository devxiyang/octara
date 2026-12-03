use js_sys::{Array, Function, Promise, Reflect, Uint8Array};
use octara::module::{CallTicket, ModuleCallCx, ModuleError};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{File, FilePropertyBag, ShareData};

use super::{PresentShare, Result, ShareOutcome, SharePayload};

pub(super) fn present(ticket: CallTicket, payload: SharePayload, cx: &mut ModuleCallCx<'_>) -> Result<()> {
    let pending = JsFuture::from(initiate(payload)?);
    cx.run_async::<PresentShare, _>(ticket, move |_| async move {
        match pending.await {
            Ok(_) => Ok(ShareOutcome::Completed),
            Err(error) => outcome(&error),
        }
    })
}

fn initiate(payload: SharePayload) -> Result<Promise> {
    let window = web_sys::window().ok_or(ModuleError::Unavailable)?;
    let navigator = window.navigator();
    let share = Reflect::get(&navigator, &"share".into())
        .ok()
        .and_then(|value| value.dyn_into::<Function>().ok())
        .ok_or(ModuleError::Unavailable)?;
    let active = Reflect::get(&navigator, &"userActivation".into())
        .ok()
        .and_then(|state| Reflect::get(&state, &"isActive".into()).ok())
        .and_then(|value| value.as_bool());
    if active == Some(false) {
        return Err(ModuleError::ActivationRequired);
    }

    let data = ShareData::new();
    if let Some(title) = payload.title {
        data.set_title(&title);
    }
    if let Some(text) = payload.text {
        data.set_text(&text);
    }
    if let Some(url) = payload.url {
        data.set_url(&url);
    }
    if !payload.files.is_empty() {
        let files = Array::new();
        for file in payload.files {
            let options = FilePropertyBag::new();
            options.set_type(&file.media_type);
            let parts = Array::of1(&Uint8Array::from(file.bytes.as_slice()));
            let file = File::new_with_u8_array_sequence_and_options(&parts, &file.name, &options)
                .map_err(|_| ModuleError::InvalidArgs("the browser rejected a shared file".into()))?;
            files.push(&file);
        }
        let can_share = Reflect::get(&navigator, &"canShare".into())
            .ok()
            .and_then(|value| value.dyn_into::<Function>().ok())
            .ok_or(ModuleError::Unavailable)?;
        // Older browsers can silently drop the files property when other
        // supported fields remain. Check the files independently.
        let file_data = ShareData::new();
        file_data.set_files(&files);
        if can_share.call1(&navigator, &file_data).ok().and_then(|value| value.as_bool()) != Some(true) {
            return Err(ModuleError::Unavailable);
        }
        data.set_files(&files);
    }

    // Invoke during the user input cycle, before yielding to the task scheduler.
    share.call1(&navigator, &data).map_err(|error| share_error(&error))?.dyn_into::<Promise>().map_err(|_| ModuleError::Unavailable)
}

fn outcome(error: &JsValue) -> Result<ShareOutcome> {
    if error_name(error).as_deref() == Some("AbortError") { Ok(ShareOutcome::Dismissed) } else { Err(share_error(error)) }
}

fn share_error(error: &JsValue) -> ModuleError {
    match error_name(error).as_deref() {
        Some("AbortError") => ModuleError::Cancelled,
        Some("NotAllowedError") => ModuleError::PermissionDenied,
        Some("InvalidStateError") => ModuleError::Busy,
        Some("NotSupportedError") => ModuleError::Unavailable,
        Some("TypeError") => ModuleError::InvalidArgs("the browser rejected the share payload".into()),
        _ => ModuleError::Failed("the browser could not share the content".into()),
    }
}

fn error_name(error: &JsValue) -> Option<String> {
    Reflect::get(error, &"name".into()).ok()?.as_string()
}
