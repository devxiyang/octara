#![cfg(all(feature = "webview", feature = "platform"))]

//! Run under X11 with `OCTARA_TEST_WEBKITGTK=1`.

#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
fn main() -> Result<(), octara_host_native::ShellError> {
    if std::env::var_os("OCTARA_TEST_WEBKITGTK").is_some_and(|enabled| enabled == "1") {
        linux::run()?;
        println!("Verified WebKitGTK scripts, bridge, cookies, cache clearing and download control");
    }
    Ok(())
}

#[cfg(target_os = "linux")]
mod linux {
    use octara::prelude::*;
    use octara_host_native::{ShellError, ShellFrames, ShellHook, run_app_with_hook};
    use octara_modules::webview::{
        CookieId, DownloadDecision, DownloadOutcome, RpcMethod, ScriptInjectionTime, WebViewCommand, WebViewCookie, WebViewEvent,
        WebViewProfile, WebViewProps, WebViewSandboxPolicy, WebViewScript, WebsiteDataKind,
    };
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    struct Double;

    impl RpcMethod for Double {
        const NAME: &'static str = "double";
        type Input = i32;
        type Output = i32;
    }

    pub(super) fn run() -> Result<(), ShellError> {
        let server = TcpListener::bind("127.0.0.1:0").map_err(|error| ShellError(error.to_string()))?;
        let origin = format!("http://{}", server.local_addr().map_err(|error| ShellError(error.to_string()))?);
        let _server = std::thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            let mut request = [0; 4096];
            let _ = stream.read(&mut request).unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=fixture.bin\r\nContent-Length: 1\r\nConnection: close\r\n\r\nx")
                .unwrap();
        });
        let source = format!(
            "<!doctype html><meta charset=utf-8><title>Linux WebKit test</title><a id=download href=\"{origin}/download\">Download</a>+            <script>octara.call('double', 21).then(value => octara.postMessage(value));</script>"
        );
        let events = Arc::new(Mutex::new(Vec::new()));
        let received = events.clone();
        let app = AppDefinition::new().with_module(octara_modules::webview::module()).window(WindowDefinition::new(
            WindowOptions::default(),
            move |_| {
                let received = received.clone();
                let props = WebViewProps::html(&source)
                    .profile(WebViewProfile::Ephemeral)
                    .sandbox(WebViewSandboxPolicy::restrict_to([&origin]).unwrap().allow_inline_scripts(true).allow_eval(true))
                    .on_rpc::<Double>(|number| Ok(number * 2))
                    .with_script(WebViewScript {
                        source: "octara.handle('double', number => number * 2); window.fixtureScriptLoaded = true;".into(),
                        injection_time: ScriptInjectionTime::DocumentStart,
                        main_frame_only: true,
                    });
                octara_modules::webview::view(props).width(320).height(220).test_id("browser").on_typed_native::<WebViewEvent>(
                    move |_, _, event| {
                        received.lock().unwrap().push(event.clone());
                    },
                )
            },
        ));
        run_app_with_hook(app, Bridge { start: Instant::now(), events, seen: Vec::new(), step: Step::Load })
    }

    #[derive(Debug)]
    enum Step {
        Load,
        CookieWrite,
        CookieRead,
        Clear,
        CookiesCleared,
        Download,
        Cancelled,
    }

    struct Bridge {
        start: Instant,
        events: Arc<Mutex<Vec<WebViewEvent>>>,
        seen: Vec<WebViewEvent>,
        step: Step,
    }

    impl ShellHook for Bridge {
        fn tick(&mut self, app: &mut App, _: &ShellFrames<'_>) -> Result<Option<Duration>, ShellError> {
            self.seen.append(&mut self.events.lock().unwrap());
            if self.start.elapsed() > Duration::from_secs(15) {
                return Err(ShellError(format!("WebKitGTK stalled at {:?}. Events: {:?}", self.step, self.seen)));
            }
            let Some((&window, _)) = app.runtime().windows().next() else { return Ok(None) };
            let seen = &self.seen;
            let has = |event: &WebViewEvent| seen.contains(event);
            let cookie = WebViewCookie {
                id: CookieId { name: "fixture".into(), domain: "example.com".into(), path: "/private".into() },
                value: "value".into(),
                secure: true,
                http_only: true,
                expires: None,
            };
            let command = match self.step {
                Step::Load
                    if seen.iter().any(|event| matches!(event, WebViewEvent::Loaded { .. }))
                        && seen.iter().any(|event| matches!(event, WebViewEvent::PostMessage(value) if value.as_i64() == Some(42))) =>
                {
                    app.update_window(window, |w| octara_modules::webview::send_rpc::<Double>(w, "browser", "double", 21))
                        .map_err(|error| ShellError(error.to_string()))?
                        .map_err(|error| ShellError(error.to_string()))?;
                    self.step = Step::CookieWrite;
                    WebViewCommand::SetCookie(cookie)
                }
                Step::CookieWrite if has(&WebViewEvent::CookieChanged) => {
                    self.step = Step::CookieRead;
                    WebViewCommand::GetCookies
                }
                Step::CookieRead if has(&WebViewEvent::Cookies(vec![cookie])) => {
                    self.step = Step::Clear;
                    WebViewCommand::ClearData { kinds: vec![WebsiteDataKind::Cookies, WebsiteDataKind::Cache], since: None }
                }
                Step::Clear
                    if has(&WebViewEvent::DataCleared { kinds: vec![WebsiteDataKind::Cookies, WebsiteDataKind::Cache] })
                        && seen.iter().any(|event| matches!(event, WebViewEvent::Rpc(reply) if reply.decode::<Double>() == Ok(42))) =>
                {
                    self.step = Step::CookiesCleared;
                    WebViewCommand::GetCookies
                }
                Step::CookiesCleared if has(&WebViewEvent::Cookies(Vec::new())) => {
                    self.step = Step::Download;
                    WebViewCommand::Evaluate { script: "document.getElementById('download').click(); true".into(), request_id: None }
                }
                Step::Download => {
                    let Some(id) = seen.iter().find_map(|event| match event {
                        WebViewEvent::DownloadRequested { id, suggested_filename, .. } if suggested_filename == "fixture.bin" => Some(*id),
                        _ => None,
                    }) else {
                        return Ok(Some(Duration::from_millis(20)));
                    };
                    self.step = Step::Cancelled;
                    WebViewCommand::RespondToDownload { id, decision: DownloadDecision::Cancel }
                }
                Step::Cancelled
                    if seen
                        .iter()
                        .any(|event| matches!(event, WebViewEvent::DownloadFinished { outcome: DownloadOutcome::Cancelled, .. })) =>
                {
                    app.close_window(window).map_err(|error| ShellError(error.to_string()))?;
                    return Ok(None);
                }
                _ => return Ok(Some(Duration::from_millis(20))),
            };
            let queued = app
                .update_window(window, |w| octara_modules::webview::send(w, "browser", command))
                .map_err(|error| ShellError(error.to_string()))?;
            assert!(queued);
            Ok(Some(Duration::from_millis(20)))
        }
    }
}
