//! GTK 3 native islands using WebKitGTK's 4.1 API.

mod bridge;
mod download;
mod store;

use crate::protocol::{INLINE_ORIGIN, INLINE_SCHEME, RpcCall, canonical_origin};
use crate::{
    HostSurface, NavigationDecision, NavigationRequest, NavigationState, SchemeRequest, SchemeResponse, ScriptInjectionTime,
    WebViewCommand, WebViewEvent, WebViewProps, WebViewSource, emit, unavailable_snapshot,
};
use gtk::{cairo, gdk, prelude::*};
use octara::module::{
    CallTicket, ModuleDispatcher, ModuleError, NativePlacement, NativeSnapshot, NativeSnapshotRequest, NativeViewEmitter,
    NativeViewInstance, RawNativeSurface,
};
use serde_json::json;
use std::any::Any;
use std::collections::{BTreeSet, VecDeque};
use std::ffi::{c_int, c_ulong, c_void};
use std::sync::{Arc, Mutex, MutexGuard};
use url::Url;
use webkit2gtk::glib::translate::{ToGlibPtr, from_glib_full};
use webkit2gtk::{
    FileChooserRequestExt, FindControllerExt, FindOptions, LoadEvent, NavigationPolicyDecision, NavigationPolicyDecisionExt,
    PermissionRequestExt, PolicyDecisionExt, PolicyDecisionType, ResponsePolicyDecision, ResponsePolicyDecisionExt, SnapshotOptions,
    SnapshotRegion, URIRequestExt, URIResponseExt, URISchemeRequest, URISchemeRequestExt, URISchemeResponse, URISchemeResponseExt,
    UserContentInjectedFrames, UserContentManager, UserContentManagerExt, UserScript, UserScriptInjectionTime, WebContext, WebContextExt,
    WebView, WebViewExt, gio, glib,
};

const INLINE_HISTORY: usize = 32;
const DATA: &str = "octara-webview-state";
const SCHEMES: &str = "octara-webview-schemes";
const REVERT_TO_PARENT: c_int = 2;

#[link(name = "X11")]
unsafe extern "C" {
    fn XSetInputFocus(display: *mut c_void, window: c_ulong, revert_to: c_int, timestamp: c_ulong) -> c_int;
}

type Shared = Arc<Mutex<State>>;

struct State {
    props: WebViewProps,
    token: String,
    inline: VecDeque<(String, String)>,
    generation: u64,
    load_failed: bool,
}

impl State {
    fn owns_inline(&self, url: &Url) -> bool {
        self.inline_document(url).is_some()
    }

    fn inline_document(&self, url: &Url) -> Option<&str> {
        if canonical_origin(url).as_deref() != Some(INLINE_ORIGIN) {
            return None;
        }
        let key = url.path().strip_prefix('/')?;
        self.inline.iter().find_map(|(id, html)| (id == key).then_some(html.as_str()))
    }

    fn trusts(&self, view: &WebView) -> bool {
        view.uri().is_some_and(|uri| self.trusts_url(&uri))
    }

    fn trusts_url(&self, uri: &str) -> bool {
        Url::parse(uri).is_ok_and(|uri| self.owns_inline(&uri) || self.props.origin_is_trusted(&uri))
    }
}

fn lock(state: &Shared) -> MutexGuard<'_, State> {
    state.lock().expect("WebKitGTK view state")
}

fn random_id() -> Result<String, ModuleError> {
    let mut entropy = [0; 16];
    getrandom::fill(&mut entropy).map_err(|_| ModuleError::Failed("cannot generate a private WebKit identifier".into()))?;
    Ok(format!("{:032x}", u128::from_ne_bytes(entropy)))
}

pub(crate) fn create(
    surface: HostSurface<'_>,
    props: WebViewProps,
    emitter: NativeViewEmitter,
) -> Result<Box<dyn NativeViewInstance>, ModuleError> {
    let Some(RawNativeSurface::Xlib { window, .. }) = surface.raw_native() else {
        return Err(ModuleError::Unavailable);
    };
    gtk::init().map_err(|_| ModuleError::Unavailable)?;
    let display =
        gdk::Display::default().and_then(|display| display.downcast::<gdkx11::X11Display>().ok()).ok_or(ModuleError::Unavailable)?;
    let xid = u32::try_from(window).map_err(|_| ModuleError::Unavailable)?.into();
    // SAFETY: The host lends a live X11 window from the display used by this process.
    // The checked C constructor can also report failure if the server removed the window.
    let parent: Option<gdk::Window> =
        unsafe { from_glib_full(gdkx11::ffi::gdk_x11_window_foreign_new_for_display(display.to_glib_none().0, xid)) };
    let parent = parent.ok_or(ModuleError::Unavailable)?;
    let context = store::open(&props.profile)?;
    let manager = UserContentManager::new();
    let view = WebView::builder().web_context(&context).user_content_manager(&manager).build();
    let state = Arc::new(Mutex::new(State {
        props: props.clone(),
        token: random_id()?,
        inline: VecDeque::new(),
        generation: 0,
        load_failed: false,
    }));
    // SAFETY: This private data key is used only for Shared and never replaced.
    unsafe { view.set_data(DATA, state.clone()) };
    register_schemes(&context, &props);
    bridge::register(&manager, &view, &state, &emitter)?;
    connect_signals(&view, &state, &emitter);
    let window = gtk::Window::new(gtk::WindowType::Popup);
    window.add(&view);
    window.set_focus_on_map(false);
    window.realize();
    let child = window.window().ok_or(ModuleError::Unavailable)?;
    child.reparent(&parent, 0, 0);
    let child_for_focus = child.clone().downcast::<gdkx11::X11Window>().map_err(|_| ModuleError::Unavailable)?;
    view.connect_button_press_event(move |view, event| {
        view.grab_focus();
        // GDK's toplevel activation asks the window manager and does not focus an embedded child.
        display.error_trap_push();
        // SAFETY: Both objects belong to the live GDK X11 connection. The timestamp is
        // from the user's event. The error trap covers a child hidden before the request.
        unsafe {
            let connection = gdkx11::ffi::gdk_x11_display_get_xdisplay(display.to_glib_none().0);
            XSetInputFocus(connection.cast(), child_for_focus.xid(), REVERT_TO_PARENT, event.time().into());
        }
        display.error_trap_pop_ignored();
        glib::Propagation::Proceed
    });

    let downloads: download::Downloads = glib::Object::new();
    let download_handler = downloads.connect(&context, &view, &state, &emitter);
    let cancel = gio::Cancellable::new();
    let web = GtkView {
        window,
        child,
        view,
        manager,
        context,
        state,
        emitter,
        downloads,
        download_handler: Some(download_handler),
        cancel,
        visible: false,
        snapshot_hidden: false,
        placement: None,
    };
    web.apply(props, true);
    Ok(Box::new(web))
}

fn register_schemes(context: &WebContext, props: &WebViewProps) {
    // SAFETY: The private key holds a BTreeSet<String> on this context. Everything runs
    // on GTK's UI thread, and no references survive a change to the set.
    let mut schemes = unsafe { context.steal_data::<BTreeSet<String>>(SCHEMES) }.unwrap_or_default();
    for scheme in std::iter::once(INLINE_SCHEME).chain(props.schemes.keys().map(String::as_str)) {
        if schemes.insert(scheme.to_owned()) {
            context.register_uri_scheme(scheme, serve_scheme);
        }
    }
    // SAFETY: See the matching steal_data above.
    unsafe { context.set_data(SCHEMES, schemes) };
}

fn serve_scheme(request: &URISchemeRequest) {
    let response = (|| {
        let view = request.web_view()?;
        // SAFETY: The view is retained for this callback and we clone the Shared value
        // before releasing the reference to its private GObject data.
        let state = unsafe { view.data::<Shared>(DATA)?.as_ref().clone() };
        let uri = request.uri()?;
        let url = Url::parse(&uri).ok()?;
        let (props, inline) = {
            let state = lock(&state);
            let inline = state.inline_document(&url).map(str::to_owned);
            (state.props.clone(), inline)
        };
        let response = if let Some(document) = inline {
            SchemeResponse { content_type: "text/html; charset=utf-8".into(), body: document.into_bytes() }
        } else {
            let handler = props.schemes.get(url.scheme())?;
            handler(SchemeRequest { url: uri.into(), method: request.http_method().map_or_else(|| "GET".into(), |method| method.into()) })
                .ok()?
        };
        if response.content_type.as_bytes().contains(&0) {
            return None;
        }
        let len = i64::try_from(response.body.len()).ok()?;
        let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(response.body));
        let native = URISchemeResponse::new(&stream, len);
        native.set_status(200, None);
        native.set_content_type(&response.content_type);
        if let Some(policy) = props.sandbox {
            let headers = soup::MessageHeaders::new(soup::MessageHeadersType::Response);
            headers.append("Content-Security-Policy", &policy.content_security_policy());
            native.set_http_headers(headers);
        }
        Some(native)
    })();
    if let Some(response) = response {
        request.finish_with_response(&response);
    } else {
        request.finish_error(&mut glib::Error::new(gio::IOErrorEnum::NotFound, "Web view resource is unavailable"));
    }
}

fn connect_signals(view: &WebView, state: &Shared, emitter: &NativeViewEmitter) {
    let current = state.clone();
    let events = emitter.clone();
    view.connect_load_changed(move |view, phase| {
        if phase == LoadEvent::Started {
            let mut state = lock(&current);
            state.load_failed = false;
            state.generation = state.generation.wrapping_add(1);
        }
        let nav = navigation(view);
        emit(&events, WebViewEvent::Navigation(nav.clone()));
        if phase == LoadEvent::Finished && !lock(&current).load_failed {
            emit(&events, WebViewEvent::Loaded { url: nav.url });
        }
    });
    let current = state.clone();
    let events = emitter.clone();
    view.connect_load_failed(move |_, _, _, _| {
        lock(&current).load_failed = true;
        emit(&events, WebViewEvent::Failed { error: "WebKit could not load the document".into() });
        true
    });
    let events = emitter.clone();
    view.connect_title_notify(move |view| emit(&events, WebViewEvent::Navigation(navigation(view))));
    let events = emitter.clone();
    view.connect_web_process_terminated(move |_, _| {
        emit(&events, WebViewEvent::Failed { error: "The WebKit web process terminated".into() });
    });
    let current = state.clone();
    let events = emitter.clone();
    view.connect_decide_policy(move |view, choice, kind| {
        if let Some(response) = choice.downcast_ref::<ResponsePolicyDecision>() {
            let download = !response.is_mime_type_supported()
                || response
                    .response()
                    .and_then(|response| response.http_headers())
                    .and_then(|headers| headers.one("Content-Disposition"))
                    .is_some_and(|disposition| {
                        disposition.split(';').next().is_some_and(|kind| kind.trim().eq_ignore_ascii_case("attachment"))
                    });
            if download {
                choice.download();
            } else {
                choice.use_();
            }
            return true;
        }
        let Some(mut action) = choice.downcast_ref::<NavigationPolicyDecision>().and_then(NavigationPolicyDecisionExt::navigation_action)
        else {
            choice.ignore();
            return true;
        };
        let Some(url) = action.request().and_then(|request| request.uri()).map(|uri| uri.to_string()) else {
            choice.ignore();
            return true;
        };
        let new_window = kind == PolicyDecisionType::NewWindowAction;
        // WebKitGTK does not provide source-frame identity in a navigation action.
        let main_frame = new_window || action.frame_name().as_deref() == Some("_top") || view.uri().as_deref() == Some(url.as_str());
        let request = NavigationRequest { url, main_frame, new_window };
        let (props, inline) = {
            let state = lock(&current);
            let inline = Url::parse(&request.url).is_ok_and(|url| state.owns_inline(&url));
            (state.props.clone(), inline)
        };
        let decision = props.decision(&request, inline);
        if new_window {
            emit(&events, WebViewEvent::NewWindowRequested(request.clone()));
        }
        match decision {
            NavigationDecision::Cancel => {
                choice.ignore();
                emit(&events, WebViewEvent::NavigationBlocked(request));
            }
            NavigationDecision::OpenInView if new_window => {
                choice.ignore();
                view.load_uri(&request.url);
            }
            _ if new_window => choice.ignore(),
            _ => choice.use_(),
        }
        true
    });
    // These callbacks have no source-frame identity, so they cannot receive application data.
    view.connect_script_dialog(|_, _| true);
    view.connect_permission_request(|_, request| {
        request.deny();
        true
    });
    view.connect_run_file_chooser(|_, request| {
        request.cancel();
        true
    });
}

fn navigation(view: &WebView) -> NavigationState {
    NavigationState {
        url: view.uri().map(|uri| uri.to_string()),
        title: view.title().map(|title| title.to_string()),
        loading: view.is_loading(),
        can_go_back: view.can_go_back(),
        can_go_forward: view.can_go_forward(),
    }
}

struct GtkView {
    window: gtk::Window,
    child: gdk::Window,
    view: WebView,
    manager: UserContentManager,
    context: WebContext,
    state: Shared,
    emitter: NativeViewEmitter,
    downloads: download::Downloads,
    download_handler: Option<glib::SignalHandlerId>,
    cancel: gio::Cancellable,
    visible: bool,
    snapshot_hidden: bool,
    placement: Option<NativePlacement>,
}

impl GtkView {
    fn apply(&self, mut props: WebViewProps, initial: bool) {
        let (source, scripts) = {
            let mut state = lock(&self.state);
            if !initial && (state.props.profile != props.profile || state.props.schemes.keys().ne(props.schemes.keys())) {
                emit(
                    &self.emitter,
                    WebViewEvent::CommandFailed {
                        command: "configure",
                        error: ModuleError::InvalidArgs("profile and URL scheme names are fixed for the mounted view".into()),
                    },
                );
                props.profile = state.props.profile.clone();
                props.schemes = state.props.schemes.clone();
            }
            let changed = initial || state.props.source != props.source || state.props.sandbox != props.sandbox;
            let scripts = initial || changed || state.props.trusted != props.trusted || state.props.scripts != props.scripts;
            if scripts {
                state.generation = state.generation.wrapping_add(1);
            }
            state.props = props.clone();
            let source = changed.then_some(props.source.clone());
            (source, scripts.then(|| bridge::script(&state)))
        };
        if let Some(bridge) = scripts {
            self.manager.remove_all_scripts();
            self.manager.add_script(&UserScript::new(
                &bridge,
                UserContentInjectedFrames::TopFrame,
                UserScriptInjectionTime::Start,
                &[],
                &[],
            ));
            for script in &props.scripts {
                if script.source.as_bytes().contains(&0) {
                    self.fail("configure", ModuleError::InvalidArgs("user script contains a NUL byte".into()));
                    continue;
                }
                let frames =
                    if script.main_frame_only { UserContentInjectedFrames::TopFrame } else { UserContentInjectedFrames::AllFrames };
                let when = match script.injection_time {
                    ScriptInjectionTime::DocumentStart => UserScriptInjectionTime::Start,
                    ScriptInjectionTime::DocumentEnd => UserScriptInjectionTime::End,
                };
                self.manager.add_script(&UserScript::new(&script.source, frames, when, &[], &[]));
            }
        }
        match source {
            Some(WebViewSource::Url(url)) => {
                let request = NavigationRequest { url, main_frame: true, new_window: false };
                if request.url.as_bytes().contains(&0) || !Url::parse(&request.url).is_ok_and(|url| props.url_allowed(&url, false)) {
                    emit(&self.emitter, WebViewEvent::NavigationBlocked(request));
                } else {
                    self.view.load_uri(&request.url);
                }
            }
            Some(WebViewSource::Html { document, base_url }) => {
                let document = match &props.sandbox {
                    Some(policy) => policy.document(&document),
                    None => document,
                };
                if let Some(base_url) = base_url {
                    let request = NavigationRequest { url: base_url, main_frame: true, new_window: false };
                    let valid_base = Url::parse(&request.url)
                        .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && canonical_origin(&url).is_some());
                    if !valid_base || request.url.as_bytes().contains(&0) || props.decision(&request, false) == NavigationDecision::Cancel {
                        emit(&self.emitter, WebViewEvent::NavigationBlocked(request));
                    } else {
                        let bytes = glib::Bytes::from_owned(document.into_bytes());
                        self.view.load_bytes(&bytes, Some("text/html"), Some("utf-8"), Some(&request.url));
                    }
                } else {
                    let id = match random_id() {
                        Ok(id) => id,
                        Err(error) => {
                            self.fail("configure", error);
                            return;
                        }
                    };
                    {
                        let mut state = lock(&self.state);
                        if state.inline.len() == INLINE_HISTORY {
                            state.inline.pop_front();
                        }
                        state.inline.push_back((id.clone(), document));
                    }
                    self.view.load_uri(&format!("{INLINE_ORIGIN}/{id}"));
                }
            }
            None => {}
        }
    }

    fn fail(&self, command: &'static str, error: ModuleError) {
        emit(&self.emitter, WebViewEvent::CommandFailed { command, error });
    }

    fn command(&self, command: WebViewCommand) -> Result<(), ModuleError> {
        match command {
            WebViewCommand::GoBack => self.view.go_back(),
            WebViewCommand::GoForward => self.view.go_forward(),
            WebViewCommand::Reload => self.view.reload(),
            WebViewCommand::StopLoading => self.view.stop_loading(),
            WebViewCommand::Find { query, backwards, case_sensitive } => {
                if let Some(find) = self.view.find_controller() {
                    if query.is_empty() {
                        find.search_finish();
                    } else {
                        if query.as_bytes().contains(&0) {
                            return Err(ModuleError::InvalidArgs("search query contains a NUL byte".into()));
                        }
                        let mut options = FindOptions::WRAP_AROUND;
                        options.set(FindOptions::BACKWARDS, backwards);
                        options.set(FindOptions::CASE_INSENSITIVE, !case_sensitive);
                        find.search(&query, options.bits(), u32::MAX);
                    }
                }
            }
            WebViewCommand::ClearFind => {
                if let Some(find) = self.view.find_controller() {
                    find.search_finish();
                }
            }
            WebViewCommand::Evaluate { script, request_id } => {
                self.run_script(&script, false, move |result| WebViewEvent::JavaScript { request_id, result });
            }
            WebViewCommand::ClearData { kinds, since } => return store::clear(&self.context, kinds, since, &self.cancel, &self.emitter),
            WebViewCommand::GetCookies => return store::get(&self.context, &self.cancel, &self.emitter),
            WebViewCommand::SetCookie(cookie) => return store::set(&self.context, cookie, &self.cancel, &self.emitter),
            WebViewCommand::DeleteCookie(id) => return store::delete(&self.context, id, &self.cancel, &self.emitter),
            WebViewCommand::RespondToDownload { id, decision } => return self.downloads.respond(id, decision),
        }
        Ok(())
    }

    fn rpc(&self, call: RpcCall) {
        let args = json!(call.args.to_string());
        let script = format!("return await window.octara.dispatch({}, JSON.parse({args}));", json!(call.method));
        self.run_script(&script, true, move |result| call.reply(result));
    }

    fn run_script(
        &self,
        script: &str,
        await_promise: bool,
        event: impl FnOnce(Result<serde_json::Value, ModuleError>) -> WebViewEvent + 'static,
    ) {
        let current = {
            let state = lock(&self.state);
            self.view
                .uri()
                .filter(|uri| {
                    state.trusts_url(uri) && (await_promise || state.props.sandbox.as_ref().is_none_or(|policy| policy.permits_eval()))
                })
                .map(|uri| (uri, state.generation))
        };
        let Some((uri, generation)) = current else {
            emit(&self.emitter, event(Err(ModuleError::PermissionDenied)));
            return;
        };
        if script.as_bytes().contains(&0) {
            emit(&self.emitter, event(Err(ModuleError::InvalidArgs("evaluation script contains a NUL byte".into()))));
            return;
        }
        // Check the document again when WebKit executes the command. Another page may
        // have loaded since the host checked the active URI.
        let guard = json!(uri.as_str());
        let script = format!("if (window.location.href !== {guard}) throw new Error('Untrusted document');\n{script}");
        let emitter = self.emitter.clone();
        let state = self.state.clone();
        let complete = move |result| {
            let result = if lock(&state).generation == generation { bridge::json_result(result) } else { Err(ModuleError::Cancelled) };
            emit(&emitter, event(result));
        };
        if await_promise {
            self.view.call_async_javascript_function(&script, None, None, None, Some(&self.cancel), complete);
        } else {
            self.view.evaluate_javascript(&script, None, None, Some(&self.cancel), complete);
        }
    }

    fn apply_placement(&mut self) {
        let Some(placement) = self.placement.as_ref() else { return };
        let clip = placement.rect.intersect(&placement.clip);
        let visible = placement.visible && placement.opacity > 0.0 && !clip.is_empty() && !self.snapshot_hidden;
        if visible {
            let rect = placement.rect;
            let width = rect.w.round().max(1.0) as i32;
            let height = rect.h.round().max(1.0) as i32;
            self.window.resize(width, height);
            self.window.set_opacity(f64::from(placement.opacity.clamp(0.0, 1.0)));
            let region = cairo::Region::create_rectangle(&cairo::RectangleInt::new(
                (clip.x - rect.x).round() as i32,
                (clip.y - rect.y).round() as i32,
                clip.w.round() as i32,
                clip.h.round() as i32,
            ));
            self.child.shape_combine_region(Some(&region), 0, 0);
            if !self.visible {
                self.window.show_all();
            }
            self.child.move_resize(rect.x.round() as i32, rect.y.round() as i32, width, height);
        } else if self.visible {
            self.window.hide();
        }
        self.visible = visible;
    }
}

impl NativeViewInstance for GtkView {
    fn update(&mut self, props: Box<dyn Any>) {
        if let Ok(props) = props.downcast::<WebViewProps>() {
            self.apply(*props, false);
        }
    }

    fn place(&mut self, placement: &NativePlacement) {
        self.placement = Some(placement.clone());
        self.apply_placement();
    }

    fn call(&mut self, _ticket: CallTicket, command: Box<dyn Any>, _reply: ModuleDispatcher) {
        match command.downcast::<WebViewCommand>() {
            Ok(command) => {
                let name = command.name();
                if let Err(error) = self.command(*command) {
                    self.fail(name, error);
                }
            }
            Err(command) => {
                if let Ok(call) = command.downcast::<RpcCall>() {
                    self.rpc(*call);
                }
            }
        }
    }

    fn snapshot(&mut self, request: NativeSnapshotRequest, _reply: ModuleDispatcher) {
        let emitter = self.emitter.clone();
        self.view.snapshot(SnapshotRegion::Visible, SnapshotOptions::NONE, Some(&self.cancel), move |result| {
            let picture = result.ok().and_then(|surface| cairo::ImageSurface::try_from(surface).ok()).and_then(picture);
            if let Some(picture) = picture {
                let snapshot = NativeSnapshot { picture, misses: vec!["WebKit snapshots may omit hardware-decoded video".into()] };
                let _ = emitter.finish_snapshot(request, snapshot);
            } else {
                unavailable_snapshot(&emitter, request, "WebKitGTK snapshot failed".into());
            }
        });
    }

    fn busy_reason(&self) -> Option<String> {
        self.view.is_loading().then(|| "WebKitGTK is loading".into())
    }

    fn set_occluded_by_snapshot(&mut self, hidden: bool) {
        self.snapshot_hidden = hidden;
        self.apply_placement();
    }
}

impl Drop for GtkView {
    fn drop(&mut self) {
        if let Some(handler) = self.download_handler.take() {
            self.context.disconnect(handler);
        }
        self.downloads.cancel_all();
        self.cancel.cancel();
        self.view.stop_loading();
        // SAFETY: The mount owns the container and no later code uses its widgets.
        unsafe { self.window.destroy() };
    }
}

fn picture(surface: cairo::ImageSurface) -> Option<octara::Picture> {
    let (width, height, stride) = (surface.width() as u32, surface.height() as u32, surface.stride() as usize);
    if width == 0 || height == 0 || stride == 0 {
        return None;
    }
    let has_alpha = match surface.format() {
        cairo::Format::ARgb32 => true,
        cairo::Format::Rgb24 => false,
        _ => return None,
    };
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    surface
        .with_data(|data| {
            for row in data.chunks_exact(stride).take(height as usize) {
                for pixel in row.as_chunks::<4>().0.iter().take(width as usize) {
                    let [alpha, red, green, blue] = u32::from_ne_bytes(*pixel).to_be_bytes();
                    let alpha = if has_alpha { alpha } else { 255 };
                    let straight = |component: u8| {
                        if alpha == 0 { 0 } else { ((u32::from(component) * 255 + u32::from(alpha) / 2) / u32::from(alpha)).min(255) as u8 }
                    };
                    rgba.extend_from_slice(&[straight(red), straight(green), straight(blue), alpha]);
                }
            }
        })
        .ok()?;
    octara::Picture::new(width, height, rgba)
}
