//! A typed web view with WKWebView, WebKitGTK, sandboxed browser iframe, and mock backends.
//!
//! Register [module] before building a [view], and listen with
//! `El::on_typed_native::<WebViewEvent>`. Only trusted main-frame documents receive
//! native bridge privileges. Inline HTML is app-owned. For an HTML base URL or a
//! remote document, explicitly trust the origin that serves the bridge code.
//!
//! The browser backend isolates its iframe using a sandbox without
//! `allow-same-origin`. Browser framing policy (including CSP and X-Frame-Options)
//! still applies. Iframe load notifications identify the last source requested
//! by the app and can fire for pages blocked by framing policy. The browser
//! supports reloading that source. History, internal navigation policy,
//! custom schemes, dialog/file hooks, evaluation, RPC and snapshots are unavailable.
//! The iframe applies authored CSP to inline HTML. Persistent profiles, cookie
//! access, website data clearing, user scripts and download interception use WebKit.

use octara::WriteCx;
use octara::module::{
    AirspacePolicy, CallTicket, HostSurface, HostSurfaceKind, ModuleCallCx, ModuleError, ModuleId, ModuleInstallCx, NativeId, NativeSlot,
    NativeSnapshot, NativeSnapshotRequest, NativeViewEmitter, NativeViewFactory, NativeViewInstance, OctaraModule, TypedNativeProps,
};
use octara::{El, IntoProp, Prop, typed_native_view};
use std::any::Any;

#[cfg(all(feature = "platform", any(target_os = "macos", target_os = "ios")))]
mod apple;
#[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
mod browser;
mod depth;
mod headless;
#[cfg(all(feature = "platform", target_os = "linux"))]
mod linux;
mod protocol;

pub use depth::{
    CookieId, DownloadDecision, DownloadId, DownloadOutcome, ScriptInjectionTime, WebViewCookie, WebViewProfile, WebViewSandboxPolicy,
    WebViewScript, WebsiteDataKind,
};
pub use headless::MockWebViewControl;
pub use protocol::{
    DialogRequest, DialogResponse, FilePickerRequest, NavigationDecision, NavigationRequest, NavigationState, RpcMethod, RpcReply,
    SchemeRequest, SchemeResponse, WebViewCommand, WebViewEvent, WebViewProps, WebViewSource,
};

pub const ID: ModuleId = ModuleId("octara.webview");
pub const KIND: &str = ID.0;

/// Builds a web view in the platform's default stacking slot. Override with `El::native_slot`.
pub fn view(props: impl IntoProp<WebViewProps>) -> El {
    let slot = if cfg!(any(target_os = "ios", target_os = "linux")) { NativeSlot::Overlay } else { NativeSlot::Underlay };
    typed_native_view(KIND, props.into_prop().map(|props| TypedNativeProps::new(props, Some(serde_json::json!({ "kind": KIND })))))
        .native_slot(slot)
}

impl IntoProp<WebViewProps> for WebViewProps {
    fn into_prop(self) -> Prop<WebViewProps> {
        Prop::Static(self)
    }
}

pub fn send(w: &mut WriteCx<'_>, test_id: &str, command: WebViewCommand) -> bool {
    let inspect = matches!(&command, WebViewCommand::GetCookies | WebViewCommand::SetCookie(_) | WebViewCommand::DeleteCookie(_))
        .then(|| serde_json::Value::from("<redacted>"));
    w.send_typed_native_command(test_id, command, inspect)
}

/// Sends typed input to a Promise handler registered by the page using `octara.handle`.
/// Decode the matching [WebViewEvent::Rpc] with [RpcReply::decode].
pub fn send_rpc<M: RpcMethod>(
    w: &mut WriteCx<'_>,
    test_id: &str,
    request_id: impl Into<String>,
    args: M::Input,
) -> Result<bool, ModuleError> {
    let call = protocol::RpcCall::new::<M>(request_id.into(), args)?;
    Ok(w.send_typed_native_command(test_id, call, None))
}

pub fn module() -> impl OctaraModule {
    WebModule { mock: None }
}

/// Installs a pure Rust view with deterministic source, load and history events.
/// Use `default-features = false` for a dependency without platform bindings.
pub fn mock() -> impl OctaraModule {
    mock_with_control().0
}

/// Install the mock and retain a handle to its deterministic platform inputs.
pub fn mock_with_control() -> (impl OctaraModule, MockWebViewControl) {
    let control = MockWebViewControl::default();
    (WebModule { mock: Some(control.clone()) }, control)
}

struct WebModule {
    mock: Option<MockWebViewControl>,
}

impl OctaraModule for WebModule {
    fn id(&self) -> ModuleId {
        ID
    }

    fn install(&mut self, cx: &mut ModuleInstallCx<'_>) -> Result<(), ModuleError> {
        cx.native_views().register(Factory { mock: self.mock.clone() })
    }

    fn call(&mut self, _ticket: CallTicket, _request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
        let _ = cx.reply_erased(Err(ModuleError::Unavailable));
    }
}

struct Factory {
    mock: Option<MockWebViewControl>,
}

impl NativeViewFactory for Factory {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn airspace_policy(&self) -> AirspacePolicy {
        if cfg!(any(target_os = "macos", target_os = "ios", target_os = "linux")) && self.mock.is_none() {
            AirspacePolicy::SnapshotOnOcclude
        } else {
            AirspacePolicy::UnderlayPreferred
        }
    }

    fn supports_slot(&self, surface: HostSurfaceKind, slot: NativeSlot) -> bool {
        match surface {
            HostSurfaceKind::Headless => self.mock.is_some(),
            HostSurfaceKind::MacOs => self.mock.is_none() && cfg!(feature = "platform") && cfg!(target_os = "macos"),
            HostSurfaceKind::Ios => {
                self.mock.is_none() && cfg!(feature = "platform") && cfg!(target_os = "ios") && slot == NativeSlot::Overlay
            }
            HostSurfaceKind::Linux => {
                self.mock.is_none() && cfg!(feature = "platform") && cfg!(target_os = "linux") && slot == NativeSlot::Overlay
            }
            HostSurfaceKind::Web => self.mock.is_none() && cfg!(all(feature = "platform", target_arch = "wasm32", target_os = "unknown")),
            _ => false,
        }
    }

    fn create(
        &mut self,
        surface: HostSurface<'_>,
        _id: NativeId,
        slot: NativeSlot,
        props: Box<dyn Any>,
        emitter: NativeViewEmitter,
    ) -> Result<Box<dyn NativeViewInstance>, ModuleError> {
        if !self.supports_slot(surface.kind(), slot) {
            return Err(ModuleError::Unavailable);
        }
        let props = props.downcast::<WebViewProps>().map_err(|_| ModuleError::InvalidArgs("expected WebViewProps".into()))?;
        match surface.kind() {
            HostSurfaceKind::Headless => {
                let control = self.mock.clone().ok_or(ModuleError::Unavailable)?;
                Ok(Box::new(headless::Mock::new(*props, emitter, control)))
            }
            #[cfg(all(feature = "platform", any(target_os = "macos", target_os = "ios")))]
            HostSurfaceKind::MacOs | HostSurfaceKind::Ios => apple::create(surface, slot, *props, emitter),
            #[cfg(all(feature = "platform", target_os = "linux"))]
            HostSurfaceKind::Linux => linux::create(surface, *props, emitter),
            #[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
            HostSurfaceKind::Web => browser::create(surface, *props, emitter),
            _ => Err(ModuleError::Unavailable),
        }
    }
}

fn emit(emitter: &NativeViewEmitter, event: WebViewEvent) {
    let _ = emit_result(emitter, event);
}

fn emit_result(emitter: &NativeViewEmitter, event: WebViewEvent) -> Result<(), ModuleError> {
    let inspect = matches!(&event, WebViewEvent::Cookies(_) | WebViewEvent::CookieChanged | WebViewEvent::DownloadRequested { .. })
        .then(|| serde_json::Value::from("<redacted>"));
    emitter.emit(event.name(), event, inspect)
}

fn unavailable_snapshot(emitter: &NativeViewEmitter, request: NativeSnapshotRequest, reason: String) {
    let picture = octara::Picture::new(1, 1, vec![0; 4]).expect("one transparent pixel");
    let _ = emitter.finish_snapshot(request, NativeSnapshot { picture, misses: vec![reason] });
}

fn unsupported_command(emitter: &NativeViewEmitter, command: WebViewCommand) {
    emit(
        emitter,
        match command {
            WebViewCommand::Evaluate { request_id, .. } => WebViewEvent::JavaScript { request_id, result: Err(ModuleError::Unavailable) },
            command => WebViewEvent::CommandFailed { command: command.name(), error: ModuleError::Unavailable },
        },
    );
}
