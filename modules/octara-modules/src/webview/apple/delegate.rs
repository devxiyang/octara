use super::download::{self, Downloads};
use super::{Events, WKWebView, request_url, url};
use crate::webview::protocol::INLINE_SCHEME;
use crate::webview::{
    DialogRequest, DialogResponse, FilePickerRequest, NavigationDecision, NavigationRequest, SchemeRequest, SchemeResponse, WebViewEvent,
};
use block2::DynBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AllocAnyThread, DefinedClass, MainThreadOnly, define_class};
use objc2_foundation::{
    NSArray, NSData, NSDictionary, NSError, NSHTTPURLResponse, NSKeyValueChangeKey, NSString, NSURL, NSURLResponse, ns_string,
};
use objc2_web_kit::{
    WKDownload, WKDownloadDelegate, WKDownloadRedirectPolicy, WKFrameInfo, WKNavigation, WKNavigationAction, WKNavigationActionPolicy,
    WKNavigationDelegate, WKNavigationResponse, WKNavigationResponsePolicy, WKOpenPanelParameters, WKScriptMessage,
    WKScriptMessageHandlerWithReply, WKUIDelegate, WKURLSchemeHandler, WKURLSchemeTask, WKUserContentController, WKWebViewConfiguration,
    WKWindowFeatures,
};
use octara::module::ModuleError;
use serde::Deserialize;
use serde_json::Value;
use std::ffi::{CString, c_void};
use std::os::unix::ffi::OsStrExt;
use std::ptr::{NonNull, null_mut};
use std::sync::Arc;
use url::Url;

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Message {
    Call { method: String, args: Value },
    Event { payload: Value },
}

pub(super) struct DelegateState {
    events: Arc<Events>,
    pub(super) downloads: Downloads,
}

impl DelegateState {
    pub(super) fn new(events: Arc<Events>) -> Self {
        Self { events, downloads: Downloads::default() }
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements. WebKit calls these delegates on the main thread.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OctaraModuleWebViewDelegate"]
    #[ivars = DelegateState]
    pub(super) struct WebDelegate;

    unsafe impl NSObjectProtocol for WebDelegate {}
    unsafe impl WKNavigationDelegate for WebDelegate {}
    unsafe impl WKUIDelegate for WebDelegate {}

    // The UIKit bindings omit protocol selectors containing WKWebView.
    impl WebDelegate {
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn observe(
            &self,
            _key_path: Option<&NSString>,
            object: Option<&AnyObject>,
            _change: Option<&NSDictionary<NSKeyValueChangeKey, AnyObject>>,
            _context: *mut c_void,
        ) {
            if let Some(web) = object.and_then(|object| object.downcast_ref::<WKWebView>()) {
                self.events().navigation(web);
            }
        }

        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn navigation_action(
            &self,
            _web: &WKWebView,
            action: &WKNavigationAction,
            complete: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            // SAFETY: WebKit provides a valid action and completion during the callback.
            let (target, request) = unsafe { (action.targetFrame(), action.request()) };
            // SAFETY: The action is valid throughout this callback.
            let is_download = unsafe { action.shouldPerformDownload() };
            let policy = if is_download || target.is_some() {
                let request = NavigationRequest {
                    url: request_url(&request).unwrap_or_default(),
                    // SAFETY: The target was returned by this navigation action.
                    main_frame: target.as_ref().is_none_or(|target| unsafe { target.isMainFrame() }),
                    new_window: false,
                };
                if self.allow(&request) {
                    if is_download {
                        WKNavigationActionPolicy::Download
                    } else {
                        if request.main_frame {
                            *self.events().main_request.lock().expect("WebKit main request") = Some(request.url);
                        }
                        WKNavigationActionPolicy::Allow
                    }
                } else {
                    WKNavigationActionPolicy::Cancel
                }
            } else {
                // The UI delegate handles window.open and target=_blank exactly once.
                WKNavigationActionPolicy::Allow
            };
            complete.call((policy,));
        }

        #[unsafe(method(webView:decidePolicyForNavigationResponse:decisionHandler:))]
        fn navigation_response(
            &self,
            _web: &WKWebView,
            response: &WKNavigationResponse,
            complete: &DynBlock<dyn Fn(WKNavigationResponsePolicy)>,
        ) {
            // SAFETY: WebKit provides a valid response and completion during the callback.
            let (main_frame, native, can_show) = unsafe {
                (response.isForMainFrame(), response.response(), response.canShowMIMEType())
            };
            let url = native.URL().and_then(|url| url.absoluteString()).map(|url| url.to_string()).unwrap_or_default();
            // An HTTP redirect can present a distinct URL without a new navigation action.
            let approved = main_frame && self.events().main_request.lock().expect("WebKit main request").as_deref() == Some(&url);
            let allowed = if approved {
                self.events().permits(&url)
            } else {
                self.allow(&NavigationRequest { url, main_frame, new_window: false })
            };
            let attachment = native.downcast_ref::<NSHTTPURLResponse>()
                .and_then(|response| response.valueForHTTPHeaderField(ns_string!("Content-Disposition")))
                .is_some_and(|value| value.to_string().split(';').next().is_some_and(|kind| kind.trim().eq_ignore_ascii_case("attachment")));
            let policy = if !allowed {
                WKNavigationResponsePolicy::Cancel
            } else if !can_show || attachment {
                WKNavigationResponsePolicy::Download
            } else {
                WKNavigationResponsePolicy::Allow
            };
            complete.call((policy,));
        }

        #[unsafe(method(webView:navigationAction:didBecomeDownload:))]
        fn action_download(&self, _web: &WKWebView, _action: &WKNavigationAction, download: &WKDownload) {
            self.begin_download(download);
        }

        #[unsafe(method(webView:navigationResponse:didBecomeDownload:))]
        fn response_download(&self, _web: &WKWebView, _response: &WKNavigationResponse, download: &WKDownload) {
            self.begin_download(download);
        }

        #[unsafe(method(webView:didStartProvisionalNavigation:))]
        fn start(&self, web: &WKWebView, _navigation: Option<&WKNavigation>) {
            self.events().bump_generation();
            self.events().navigation(web);
        }

        #[unsafe(method(webView:didFinishNavigation:))]
        fn finish(&self, web: &WKWebView, _navigation: Option<&WKNavigation>) {
            self.events().navigation(web);
            self.events().send(WebViewEvent::Loaded { url: url(web) });
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn fail(&self, web: &WKWebView, _navigation: Option<&WKNavigation>, error: &NSError) {
            self.failure(web, error);
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn fail_provisional(&self, web: &WKWebView, _navigation: Option<&WKNavigation>, error: &NSError) {
            self.failure(web, error);
        }

        #[unsafe(method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn open(
            &self,
            web: &WKWebView,
            _configuration: &WKWebViewConfiguration,
            action: &WKNavigationAction,
            _features: &WKWindowFeatures,
        ) -> Option<Retained<WKWebView>> {
            // SAFETY: WebKit supplies the request and web view on the UI thread.
            let native = unsafe { action.request() };
            let request = NavigationRequest { url: request_url(&native).unwrap_or_default(), main_frame: true, new_window: true };
            self.events().send(WebViewEvent::NewWindowRequested(request.clone()));
            if self.events().decision(&request) == NavigationDecision::OpenInView {
                // SAFETY: Loading in the originating view implements the chosen popup route.
                unsafe { web.loadRequest(&native) };
            } else {
                self.events().send(WebViewEvent::NavigationBlocked(request));
            }
            None
        }

        #[unsafe(method(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn alert(&self, _web: &WKWebView, message: &NSString, frame: &WKFrameInfo, done: &DynBlock<dyn Fn()>) {
            self.dialog(frame, DialogRequest::Alert { message: message.to_string() });
            done.call(());
        }

        #[unsafe(method(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn confirm(
            &self, _web: &WKWebView, message: &NSString, frame: &WKFrameInfo, done: &DynBlock<dyn Fn(Bool)>
        ) {
            let response = self.dialog(frame, DialogRequest::Confirm { message: message.to_string() });
            done.call((Bool::new(response == DialogResponse::Confirm(true)),));
        }

        #[unsafe(method(webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:))]
        fn prompt(
            &self, _web: &WKWebView, message: &NSString, default: Option<&NSString>, frame: &WKFrameInfo,
            done: &DynBlock<dyn Fn(*mut NSString)>
        ) {
            let request = DialogRequest::Prompt { message: message.to_string(), default_text: default.map(ToString::to_string) };
            let text = match self.dialog(frame, request) {
                DialogResponse::Text(Some(text)) => Some(NSString::from_str(&text)),
                _ => None,
            };
            done.call((text.as_ref().map_or(null_mut(), |text| Retained::as_ptr(text).cast_mut()),));
        }

        #[unsafe(method(webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:))]
        fn pick_files(
            &self, _web: &WKWebView, params: &WKOpenPanelParameters, frame: &WKFrameInfo,
            done: &DynBlock<dyn Fn(*mut NSArray<NSURL>)>
        ) {
            let urls = self.picked_urls(frame, params);
            done.call((urls.as_ref().map_or(null_mut(), |urls| Retained::as_ptr(urls).cast_mut()),));
        }

    }

    unsafe impl WKDownloadDelegate for WebDelegate {
        #[unsafe(method(download:decideDestinationUsingResponse:suggestedFilename:completionHandler:))]
        fn download_destination(
            &self, native: &WKDownload, response: &NSURLResponse, filename: &NSString, done: &DynBlock<dyn Fn(*mut NSURL)>
        ) {
            download::accept_destination(self, native, response, filename, done);
        }

        #[unsafe(method(download:willPerformHTTPRedirection:newRequest:decisionHandler:))]
        fn download_redirect(
            &self, native: &WKDownload, response: &NSHTTPURLResponse, request: &objc2_foundation::NSURLRequest,
            done: &DynBlock<dyn Fn(WKDownloadRedirectPolicy)>
        ) {
            download::redirect(self, native, response, request, done);
        }

        #[unsafe(method(downloadDidFinish:))]
        fn download_finished(&self, native: &WKDownload) {
            download::finished(self, native);
        }

        #[unsafe(method(download:didFailWithError:resumeData:))]
        fn download_failed(&self, native: &WKDownload, error: &NSError, resume: Option<&NSData>) {
            download::failed(self, native, error, resume);
        }
    }

    unsafe impl WKURLSchemeHandler for WebDelegate {
        #[unsafe(method(webView:startURLSchemeTask:))]
        fn start_scheme_task(&self, _web: &WKWebView, task: &ProtocolObject<dyn WKURLSchemeTask>) {
            // SAFETY: WebKit holds the task alive and expects exactly one terminal callback. This
            // handler completes synchronously, so stopURLSchemeTask has no in-flight work to cancel.
            unsafe {
                let request = task.request();
                let native_url = request.URL();
                if let (Some(url), Ok(mut response)) = (native_url, self.scheme_response(&request)) {
                    let mime = NSString::from_str(&response.content_type);
                    let sandbox = self.events().props.lock().expect("WebKit properties").sandbox.clone();
                    let native = if let Some(policy) = sandbox {
                        if response.content_type.split(';').next().is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/html"))
                            && let Ok(document) = std::str::from_utf8(&response.body)
                        {
                            response.body = policy.document(document).into_bytes();
                        }
                        let csp = NSString::from_str(&policy.content_security_policy());
                        let headers = NSDictionary::from_slices(
                            &[ns_string!("Content-Type"), ns_string!("Content-Security-Policy")],
                            &[&*mime, &*csp],
                        );
                        NSHTTPURLResponse::initWithURL_statusCode_HTTPVersion_headerFields(
                            NSHTTPURLResponse::alloc(), &url, 200, Some(ns_string!("HTTP/1.1")), Some(&headers),
                        ).map(Retained::into_super)
                    } else {
                        Some(NSURLResponse::initWithURL_MIMEType_expectedContentLength_textEncodingName(
                            NSURLResponse::alloc(), &url, Some(&mime), isize::try_from(response.body.len()).unwrap_or(-1),
                            Some(ns_string!("utf-8")),
                        ))
                    };
                    let Some(native) = native else {
                        let error = NSError::errorWithDomain_code_userInfo(ns_string!("OctaraWebViewScheme"), 1, None);
                        task.didFailWithError(&error);
                        return;
                    };
                    task.didReceiveResponse(&native);
                    task.didReceiveData(&NSData::from_vec(response.body));
                    task.didFinish();
                } else {
                    let error = NSError::errorWithDomain_code_userInfo(ns_string!("OctaraWebViewScheme"), 1, None);
                    task.didFailWithError(&error);
                }
            }
        }

        #[unsafe(method(webView:stopURLSchemeTask:))]
        fn stop_scheme_task(&self, _web: &WKWebView, _task: &ProtocolObject<dyn WKURLSchemeTask>) {}
    }

    unsafe impl WKScriptMessageHandlerWithReply for WebDelegate {
        #[unsafe(method(userContentController:didReceiveScriptMessage:replyHandler:))]
        fn receive(
            &self, _controller: &WKUserContentController, message: &WKScriptMessage, done: &DynBlock<dyn Fn(*mut AnyObject, *mut NSString)>
        ) {
            match self.message(message) {
                Ok(reply) => {
                    let reply = NSString::from_str(&reply.to_string());
                    done.call((Retained::as_ptr(&reply).cast::<AnyObject>().cast_mut(), null_mut()));
                }
                Err(error) => {
                    let error = NSString::from_str(&error.to_string());
                    done.call((null_mut(), Retained::as_ptr(&error).cast_mut()));
                }
            }
        }
    }
);

impl WebDelegate {
    pub(super) fn events(&self) -> &Arc<Events> {
        &self.ivars().events
    }

    fn allow(&self, request: &NavigationRequest) -> bool {
        if self.events().decision(request) == NavigationDecision::Cancel {
            self.events().send(WebViewEvent::NavigationBlocked(request.clone()));
            return false;
        }
        true
    }

    fn failure(&self, web: &WKWebView, error: &NSError) {
        self.events().navigation(web);
        // NSURLErrorCancelled also accompanies application policy cancellations.
        if error.code() != -999 || error.domain().to_string() != "NSURLErrorDomain" {
            self.events().send(WebViewEvent::Failed { error: error.localizedDescription().to_string() });
        }
    }

    fn dialog(&self, frame: &WKFrameInfo, request: DialogRequest) -> DialogResponse {
        if self.events().trusted_frame(frame)
            && let Some(handler) = self.events().props.lock().expect("WebKit properties").dialog.clone()
        {
            return handler(request);
        }
        DialogResponse::Dismiss
    }

    fn picked_urls(&self, frame: &WKFrameInfo, params: &WKOpenPanelParameters) -> Option<Retained<NSArray<NSURL>>> {
        if !self.events().trusted_frame(frame) {
            return None;
        }
        let handler = self.events().props.lock().expect("WebKit properties").picker.clone()?;
        // SAFETY: WebKit calls this method only on supported versions and supplies its open panel parameters.
        let request = unsafe {
            FilePickerRequest { allows_multiple: params.allowsMultipleSelection(), allows_directories: params.allowsDirectories() }
        };
        let paths = handler(request)?;
        let limit = if request.allows_multiple { usize::MAX } else { 1 };
        let urls: Vec<_> = paths
            .into_iter()
            .filter_map(|path| {
                let directory = path.is_dir();
                if !path.is_absolute() || (directory && !request.allows_directories) {
                    return None;
                }
                let path = CString::new(path.as_os_str().as_bytes()).ok()?;
                let raw = NonNull::new(path.as_ptr().cast_mut())?;
                // SAFETY: The C string is valid for the duration of the call and Foundation copies it.
                Some(unsafe { NSURL::fileURLWithFileSystemRepresentation_isDirectory_relativeToURL(raw, directory, None) })
            })
            .take(limit)
            .collect();
        (!urls.is_empty()).then(|| NSArray::from_retained_slice(&urls))
    }

    fn scheme_response(&self, request: &objc2_foundation::NSURLRequest) -> Result<SchemeResponse, ModuleError> {
        let events = self.events();
        if !events.is_active() {
            return Err(ModuleError::Cancelled);
        }
        let url = request_url(request).ok_or(ModuleError::Unavailable)?;
        let parsed = Url::parse(&url).map_err(|error| ModuleError::InvalidArgs(error.to_string()))?;
        if parsed.scheme() == INLINE_SCHEME {
            let docs = events.inline.lock().expect("WebKit inline documents");
            let document = docs.iter().find(|(known, _)| known == &url).ok_or(ModuleError::Unavailable)?;
            return Ok(SchemeResponse { content_type: "text/html".into(), body: document.1.as_bytes().to_vec() });
        }
        let handler =
            events.props.lock().expect("WebKit properties").schemes.get(parsed.scheme()).cloned().ok_or(ModuleError::Unavailable)?;
        let method = request.HTTPMethod().map_or_else(|| "GET".into(), |method| method.to_string());
        handler(SchemeRequest { url, method })
    }

    fn message(&self, message: &WKScriptMessage) -> Result<Value, ModuleError> {
        let events = self.events();
        // SAFETY: WebKit supplies a live message and frame on the main thread.
        let frame = unsafe { message.frameInfo() };
        if !events.trusted_frame(&frame) {
            return Err(ModuleError::PermissionDenied);
        }
        // SAFETY: WebKit retains the returned body.
        let body = unsafe { message.body() };
        let text = body.downcast_ref::<NSString>().ok_or_else(|| ModuleError::InvalidArgs("expected a JSON string".into()))?.to_string();
        match serde_json::from_str(&text).map_err(|error| ModuleError::InvalidArgs(error.to_string()))? {
            Message::Call { method, args } => {
                let handler =
                    events.props.lock().expect("WebKit properties").rpc.get(method.as_str()).cloned().ok_or(ModuleError::Unavailable)?;
                handler(args)
            }
            Message::Event { payload } => {
                events.emitter.emit("post_message", WebViewEvent::PostMessage(payload), None)?;
                Ok(Value::Null)
            }
        }
    }
}
