#![cfg(feature = "webview")]
#![cfg(not(target_arch = "wasm32"))]

use octara::module::ModuleError;
use octara::{AppDefinition, El, WindowDefinition, WindowId, WindowOptions, vstack};
use octara_inspect::{
    HeadlessDriver, Inspector,
    replay::{Replay, TraceRecorder},
};
use octara_modules::webview::{
    CookieId, DownloadDecision, DownloadId, DownloadOutcome, ScriptInjectionTime, WebViewCommand, WebViewCookie, WebViewEvent,
    WebViewProfile, WebViewProps, WebViewSandboxPolicy, WebViewScript, WebsiteDataKind, mock, mock_with_control, send, view,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

type Events = Arc<Mutex<Vec<(&'static str, WebViewEvent)>>>;

fn observed(id: &'static str, props: WebViewProps, events: &Events) -> El {
    let events = events.clone();
    view(props).test_id(id).on_typed_native::<WebViewEvent>(move |_, _, event| {
        events.lock().unwrap().push((id, event.clone()));
    })
}

fn issue(driver: &mut HeadlessDriver, window: WindowId, target: &str, command: WebViewCommand) {
    driver.app_mut().update_window(window, |write| assert!(send(write, target, command))).unwrap();
    driver.sync_native_views().unwrap();
}

#[test]
fn mock_persistent_profiles_share_cookies_and_redact_replay() {
    let events = Events::default();
    let observed_events = events.clone();
    let recording = Arc::new(Mutex::new(Replay::new([5, 7])));
    let trace = recording.clone();
    let mut driver = HeadlessDriver::with_namespace([5, 7], Default::default())
        .with_inspector(Inspector::default().with_trace_recorder(move |entry| trace.lock().unwrap().record(entry)));
    let (mock, control) = mock_with_control();
    let windows = driver
        .launch(AppDefinition::new().with_module(mock).window(WindowDefinition::new(WindowOptions::default(), move |_| {
            let persistent = WebViewProps::html("").profile(WebViewProfile::Persistent("signed-in".into()));
            let ephemeral = WebViewProps::html("").profile(WebViewProfile::Ephemeral);
            vstack().children([
                observed("writer", persistent.clone(), &observed_events),
                observed("reader", persistent, &observed_events),
                observed("ephemeral", ephemeral, &observed_events),
            ])
        })))
        .unwrap();
    let window = windows[0];
    let id = CookieId { name: "session".into(), domain: "example.test".into(), path: "/".into() };
    let cookie = WebViewCookie { id: id.clone(), value: "private-cookie-value".into(), secure: true, http_only: true, expires: None };
    control.set_time(UNIX_EPOCH + Duration::from_secs(10));
    issue(&mut driver, window, "writer", WebViewCommand::SetCookie(cookie.clone()));
    issue(&mut driver, window, "reader", WebViewCommand::GetCookies);
    issue(&mut driver, window, "ephemeral", WebViewCommand::GetCookies);
    issue(
        &mut driver,
        window,
        "reader",
        WebViewCommand::ClearData {
            kinds: vec![WebsiteDataKind::Cache, WebsiteDataKind::Cookies],
            since: Some(UNIX_EPOCH + Duration::from_secs(11)),
        },
    );
    issue(&mut driver, window, "writer", WebViewCommand::GetCookies);
    issue(
        &mut driver,
        window,
        "reader",
        WebViewCommand::ClearData { kinds: vec![WebsiteDataKind::Cookies], since: Some(UNIX_EPOCH + Duration::from_secs(10)) },
    );
    issue(&mut driver, window, "writer", WebViewCommand::GetCookies);
    issue(&mut driver, window, "writer", WebViewCommand::SetCookie(cookie.clone()));
    issue(&mut driver, window, "reader", WebViewCommand::DeleteCookie(id));
    issue(&mut driver, window, "writer", WebViewCommand::GetCookies);

    let seen = events.lock().unwrap();
    let cookies: Vec<_> = seen
        .iter()
        .filter_map(|(id, event)| match event {
            WebViewEvent::Cookies(cookies) => Some((*id, cookies.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        cookies,
        [("reader", vec![cookie.clone()]), ("ephemeral", vec![]), ("writer", vec![cookie]), ("writer", vec![]), ("writer", vec![]),]
    );
    let replay = serde_json::to_string(&*recording.lock().unwrap()).unwrap();
    assert!(replay.contains("<redacted>"));
    assert!(!replay.contains("private-cookie-value"));
}

#[test]
fn mock_delivers_typed_download_decisions_and_scripts_in_document_order() {
    let events = Events::default();
    let observed_events = events.clone();
    let (mock, control) = mock_with_control();
    let download_url = "https://downloads.example.test/archive";
    control.intercept_download(download_url, "archive.zip", Some("application/zip".into()));
    let mut driver = HeadlessDriver::default();
    let windows = driver
        .launch(AppDefinition::new().with_module(mock).window(WindowDefinition::new(WindowOptions::default(), move |_| {
            let policy = WebViewSandboxPolicy::restrict_to(["https://downloads.example.test"]).unwrap();
            let download = WebViewProps::url(download_url).sandbox(policy.clone());
            let blocked = WebViewProps::url("https://other.example.test/").sandbox(policy.clone());
            let scripted = WebViewProps::html("<p>app HTML</p>")
                .sandbox(policy)
                .with_script(WebViewScript {
                    source: "end()".into(),
                    injection_time: ScriptInjectionTime::DocumentEnd,
                    main_frame_only: true,
                })
                .with_script(WebViewScript {
                    source: "start()".into(),
                    injection_time: ScriptInjectionTime::DocumentStart,
                    main_frame_only: false,
                });
            vstack().children([
                observed("download", download, &observed_events),
                observed("blocked", blocked, &observed_events),
                observed("scripted", scripted, &observed_events),
            ])
        })))
        .unwrap();
    let window = windows[0];
    let id = events
        .lock()
        .unwrap()
        .iter()
        .find_map(|(view, event)| match event {
            WebViewEvent::DownloadRequested { id, url, suggested_filename, mime_type } if *view == "download" => {
                assert_eq!(url, download_url);
                assert_eq!(suggested_filename, "archive.zip");
                assert_eq!(mime_type.as_deref(), Some("application/zip"));
                Some(*id)
            }
            _ => None,
        })
        .expect("download requested");
    issue(
        &mut driver,
        window,
        "download",
        WebViewCommand::RespondToDownload { id, decision: DownloadDecision::Allow("relative.zip".into()) },
    );
    issue(&mut driver, window, "download", WebViewCommand::RespondToDownload { id, decision: DownloadDecision::Cancel });
    issue(&mut driver, window, "scripted", WebViewCommand::Evaluate { script: "1 + 1".into(), request_id: None });

    let events = events.lock().unwrap();
    assert!(events.iter().any(|(view, event)| *view == "blocked" && matches!(event, WebViewEvent::NavigationBlocked(_))));
    assert!(events.iter().any(|(_, event)| matches!(event, WebViewEvent::CommandFailed { error: ModuleError::InvalidArgs(_), .. })));
    assert!(
        events.iter().any(|(_, event)| *event == WebViewEvent::DownloadFinished { id: DownloadId(1), outcome: DownloadOutcome::Cancelled })
    );
    assert!(events.iter().any(|(_, event)| matches!(event, WebViewEvent::JavaScript { result: Err(ModuleError::PermissionDenied), .. })));
    let scripts = control.take_script_injections();
    assert_eq!(scripts.iter().map(|(_, script)| script.source.as_ref()).collect::<Vec<_>>(), ["start()", "end()"]);
}

#[test]
fn default_mock_launches_without_platform_services() {
    HeadlessDriver::default().launch(AppDefinition::new().with_module(mock())).unwrap();
}
