use crate::webview::protocol::INLINE_ORIGIN;
use crate::webview::{WebViewEvent, emit_result};
use javascriptcore::ValueExt as _;
use octara::module::{ModuleError, NativeViewEmitter};
use serde::Deserialize;
use serde_json::{Value, json};
use std::ptr;
use webkit2gtk::glib::prelude::*;
use webkit2gtk::glib::translate::{IntoGlib, ToGlibPtr};
use webkit2gtk::{UserContentManager, WebView, ffi, glib};

use super::{Shared, State, lock};

const SCRIPT: &str = include_str!("../apple/bridge.js");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    token: String,
    body: Message,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Message {
    Rpc { method: String, args: Value },
    Event { payload: Value },
}

pub(super) fn register(
    manager: &UserContentManager,
    view: &WebView,
    state: &Shared,
    emitter: &NativeViewEmitter,
) -> Result<(), ModuleError> {
    let view = view.downgrade();
    let state = state.clone();
    let emitter = emitter.clone();
    // Register the signal first so document-start messages cannot arrive before its handler.
    manager.connect_local("script-message-with-reply-received::octara", false, move |values| {
        let value = values[1].get::<javascriptcore::Value>().ok();
        // SAFETY: WebKit declares the second signal argument as the borrowed boxed reply.
        // This closure returns it exactly once during synchronous signal dispatch.
        unsafe {
            let reply = glib::gobject_ffi::g_value_get_boxed(values[2].to_glib_none().0).cast();
            let result = view.upgrade().zip(value).ok_or(ModuleError::Cancelled).and_then(|(view, value)| {
                let response = receive(&view, &state, &emitter, &value)?;
                let context = value.context().ok_or(ModuleError::Unavailable)?;
                Ok(javascriptcore::Value::new_string(&context, Some(&response.to_string())))
            });
            match result {
                Ok(result) => ffi::webkit_script_message_reply_return_value(reply, result.to_glib_none().0),
                Err(_) => ffi::webkit_script_message_reply_return_error_message(reply, c"Octara bridge request failed".as_ptr()),
            }
        }
        Some(true.to_value())
    });
    // SAFETY: The live manager owns the named channel. A null world selects the page's default world.
    let registered = unsafe {
        ffi::webkit_user_content_manager_register_script_message_handler_with_reply(
            manager.to_glib_none().0,
            c"octara".as_ptr(),
            ptr::null(),
        ) != false.into_glib()
    };
    if registered { Ok(()) } else { Err(ModuleError::Unavailable) }
}

pub(super) fn script(state: &State) -> String {
    let mut origins = state.props.trusted.clone();
    if matches!(state.props.source, crate::webview::WebViewSource::Html { base_url: None, .. }) || !state.inline.is_empty() {
        origins.insert(INLINE_ORIGIN.into());
    }
    // A mount secret is closed over by the injected main-frame script. Subframes can access
    // the raw WebKit message handler, so Rust must authenticate the envelope separately.
    let transport = format!(
        r#"const current = new URL(window.location.href);
        if (window !== window.top || current.username || current.password ||
            !{}.includes(current.protocol + "//" + current.host)) return;
        const post = window.webkit.messageHandlers.octara.postMessage.bind(window.webkit.messageHandlers.octara);
        const parse = JSON.parse.bind(JSON);
        const encode = JSON.stringify.bind(JSON);
        const message = {{ postMessage: text => post(encode({{ token: {}, body: parse(text) }})) }};"#,
        json!(origins),
        json!(state.token),
    );
    SCRIPT.replace("const message = window.webkit.messageHandlers.octara;", &transport)
}

fn receive(view: &WebView, state: &Shared, emitter: &NativeViewEmitter, value: &javascriptcore::Value) -> Result<Value, ModuleError> {
    if !value.is_string() {
        return Err(ModuleError::PermissionDenied);
    }
    let source = value.to_str();
    if source.len() > 1024 * 1024 {
        return Err(ModuleError::InvalidArgs("bridge message exceeds one MiB".into()));
    }
    let message: Envelope = serde_json::from_str(&source).map_err(|_| ModuleError::InvalidArgs("invalid bridge message".into()))?;
    let handler = {
        let state = lock(state);
        if state.token != message.token || !state.trusts(view) {
            return Err(ModuleError::PermissionDenied);
        }
        match &message.body {
            Message::Rpc { method, .. } => state.props.rpc.get(method.as_str()).cloned(),
            Message::Event { .. } => None,
        }
    };
    match message.body {
        Message::Rpc { args, .. } => handler.ok_or(ModuleError::Unavailable)?(args),
        Message::Event { payload } => {
            emit_result(emitter, WebViewEvent::PostMessage(payload))?;
            Ok(Value::Null)
        }
    }
}

pub(super) fn json_result(result: Result<javascriptcore::Value, glib::Error>) -> Result<Value, ModuleError> {
    let value = result.map_err(|_| ModuleError::Failed("JavaScript execution failed".into()))?;
    if value.is_undefined() {
        return Ok(Value::Null);
    }
    let text = value.to_json(0).ok_or_else(|| ModuleError::Failed("JavaScript result is not JSON".into()))?;
    serde_json::from_str(&text).map_err(|_| ModuleError::Failed("JavaScript result is not JSON".into()))
}
