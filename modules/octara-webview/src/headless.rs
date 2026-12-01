use crate::protocol::{INLINE_ORIGIN, RpcCall};
use crate::{
    CookieId, DownloadDecision, DownloadId, DownloadOutcome, NavigationDecision, NavigationRequest, NavigationState, ScriptInjectionTime,
    WebViewCommand, WebViewCookie, WebViewEvent, WebViewProfile, WebViewProps, WebViewScript, WebViewSource, WebsiteDataKind, emit,
    emit_result, unavailable_snapshot, unsupported_command,
};
use octara::module::{
    CallTicket, ModuleDispatcher, ModuleError, NativePlacement, NativeSnapshotRequest, NativeViewEmitter, NativeViewInstance,
};
use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// A deterministic simulation of the data and callbacks managed by WebKit.
#[derive(Clone, Default)]
pub struct MockWebViewControl(Arc<Mutex<Control>>);

struct Control {
    now: SystemTime,
    profiles: BTreeMap<Option<String>, Profile>,
    downloads: BTreeMap<String, (String, Option<String>)>,
    scripts: Vec<(String, WebViewScript)>,
}

impl Default for Control {
    fn default() -> Self {
        Self { now: UNIX_EPOCH, profiles: BTreeMap::new(), downloads: BTreeMap::new(), scripts: Vec::new() }
    }
}

type Profile = Arc<Mutex<BTreeMap<CookieId, (WebViewCookie, SystemTime)>>>;

impl MockWebViewControl {
    /// Controls cookie modification and expiry times in the simulation.
    pub fn set_time(&self, now: SystemTime) {
        self.0.lock().expect("mock web view control").now = now;
    }

    /// Mark navigations to this URL as downloads in the simulation.
    pub fn intercept_download(&self, url: impl Into<String>, filename: impl Into<String>, mime_type: Option<String>) {
        self.0.lock().expect("mock web view control").downloads.insert(url.into(), (filename.into(), mime_type));
    }

    /// Script injections recorded in navigation order, including their timing.
    pub fn take_script_injections(&self) -> Vec<(String, WebViewScript)> {
        std::mem::take(&mut self.0.lock().expect("mock web view control").scripts)
    }

    fn profile(&self, profile: &WebViewProfile) -> Profile {
        let key = match profile {
            WebViewProfile::Default => None,
            WebViewProfile::Persistent(name) => Some(name.clone()),
            WebViewProfile::Ephemeral => return Profile::default(),
        };
        self.0.lock().expect("mock web view control").profiles.entry(key).or_default().clone()
    }

    fn now(&self) -> SystemTime {
        self.0.lock().expect("mock web view control").now
    }
}

#[derive(Default)]
struct History {
    entries: Vec<String>,
    index: usize,
}

impl History {
    fn push(&mut self, url: String) {
        self.entries.truncate(self.index + 1);
        self.entries.push(url);
        self.index = self.entries.len() - 1;
    }

    fn state(&self) -> NavigationState {
        NavigationState {
            url: self.entries.get(self.index).cloned(),
            can_go_back: self.index > 0,
            can_go_forward: self.index + 1 < self.entries.len(),
            ..Default::default()
        }
    }
}

pub(crate) struct Mock {
    emitter: NativeViewEmitter,
    source: Option<WebViewSource>,
    history: History,
    control: MockWebViewControl,
    props: WebViewProps,
    profile: Profile,
    pending_downloads: BTreeSet<DownloadId>,
    next_download: u64,
}

impl Mock {
    pub(crate) fn new(props: WebViewProps, emitter: NativeViewEmitter, control: MockWebViewControl) -> Self {
        let profile = control.profile(&props.profile);
        let mut view = Self {
            emitter,
            source: None,
            history: History::default(),
            control,
            props: props.clone(),
            profile,
            pending_downloads: BTreeSet::new(),
            next_download: 0,
        };
        view.load(props);
        view
    }

    fn load(&mut self, props: WebViewProps) {
        if props.profile != self.props.profile {
            self.failure("profile", ModuleError::InvalidArgs("a profile is selected when mounting the web view".into()));
            return;
        }
        let same = self.source.as_ref() == Some(&props.source) && self.props.sandbox == props.sandbox;
        self.props = props;
        if same {
            return;
        }
        let url = match &self.props.source {
            WebViewSource::Url(url) => url.clone(),
            WebViewSource::Html { base_url, .. } => base_url.clone().unwrap_or_else(|| format!("{INLINE_ORIGIN}/")),
        };
        let inline = matches!(&self.props.source, WebViewSource::Html { base_url: None, .. });
        let request = NavigationRequest { url, main_frame: true, new_window: false };
        let allowed = self.props.decision(&request, inline) != NavigationDecision::Cancel;
        self.source = Some(self.props.source.clone());
        if allowed {
            let download = self.control.0.lock().expect("mock web view control").downloads.get(&request.url).cloned();
            if let Some((suggested_filename, mime_type)) = download {
                if self.pending_downloads.len() < 32 {
                    self.next_download += 1;
                    let id = DownloadId(self.next_download);
                    if emit_result(&self.emitter, WebViewEvent::DownloadRequested { id, url: request.url, suggested_filename, mime_type })
                        .is_ok()
                    {
                        self.pending_downloads.insert(id);
                    }
                }
                return;
            }
            self.history.push(request.url);
            self.loaded();
        } else {
            emit(&self.emitter, WebViewEvent::NavigationBlocked(request));
        }
    }

    fn loaded(&self) {
        let state = self.history.state();
        let url = state.url.clone();
        if let Some(url) = &url {
            let mut control = self.control.0.lock().expect("mock web view control");
            for timing in [ScriptInjectionTime::DocumentStart, ScriptInjectionTime::DocumentEnd] {
                control.scripts.extend(
                    self.props.scripts.iter().filter(|script| script.injection_time == timing).cloned().map(|script| (url.clone(), script)),
                );
            }
        }
        emit(&self.emitter, WebViewEvent::Navigation(state));
        emit(&self.emitter, WebViewEvent::Loaded { url });
    }

    fn failure(&self, command: &'static str, error: ModuleError) {
        emit(&self.emitter, WebViewEvent::CommandFailed { command, error });
    }

    fn data_command(&mut self, command: WebViewCommand) -> Result<(), ModuleError> {
        let event = match command {
            WebViewCommand::ClearData { mut kinds, since } => {
                kinds.sort_unstable();
                kinds.dedup();
                if kinds.contains(&WebsiteDataKind::Cookies) {
                    self.profile
                        .lock()
                        .expect("mock website profile")
                        .retain(|_, (_, modified)| since.is_some_and(|since| *modified < since));
                }
                WebViewEvent::DataCleared { kinds }
            }
            WebViewCommand::GetCookies => {
                let now = self.control.now();
                let mut profile = self.profile.lock().expect("mock website profile");
                profile.retain(|_, (cookie, _)| cookie.expires.is_none_or(|expires| expires > now));
                WebViewEvent::Cookies(profile.values().map(|(cookie, _)| cookie.clone()).collect())
            }
            WebViewCommand::SetCookie(mut cookie) => {
                cookie.validate()?;
                cookie.id.domain.make_ascii_lowercase();
                let now = self.control.now();
                self.profile.lock().expect("mock website profile").insert(cookie.id.clone(), (cookie, now));
                WebViewEvent::CookieChanged
            }
            WebViewCommand::DeleteCookie(mut id) => {
                id.validate()?;
                id.domain.make_ascii_lowercase();
                self.profile.lock().expect("mock website profile").remove(&id);
                WebViewEvent::CookieChanged
            }
            WebViewCommand::RespondToDownload { id, decision } => {
                decision.validate()?;
                if !self.pending_downloads.remove(&id) {
                    return Err(ModuleError::InvalidArgs("no pending download with that ID".into()));
                }
                let outcome = match decision {
                    DownloadDecision::Allow(_) => DownloadOutcome::Completed,
                    DownloadDecision::Cancel => DownloadOutcome::Cancelled,
                };
                WebViewEvent::DownloadFinished { id, outcome }
            }
            command => {
                unsupported_command(&self.emitter, command);
                return Ok(());
            }
        };
        emit(&self.emitter, event);
        Ok(())
    }
}

impl NativeViewInstance for Mock {
    fn update(&mut self, props: Box<dyn Any>) {
        if let Ok(props) = props.downcast::<WebViewProps>() {
            self.load(*props);
        }
    }

    fn place(&mut self, _placement: &NativePlacement) {}

    fn call(&mut self, _ticket: CallTicket, command: Box<dyn Any>, _reply: ModuleDispatcher) {
        match command.downcast::<WebViewCommand>() {
            Ok(command) => match *command {
                WebViewCommand::GoBack if self.history.index > 0 => {
                    self.history.index -= 1;
                    self.loaded();
                }
                WebViewCommand::GoForward if self.history.state().can_go_forward => {
                    self.history.index += 1;
                    self.loaded();
                }
                WebViewCommand::Reload if !self.history.entries.is_empty() => self.loaded(),
                WebViewCommand::GoBack | WebViewCommand::GoForward | WebViewCommand::Reload | WebViewCommand::StopLoading => {}
                WebViewCommand::Evaluate { request_id, .. } if self.props.sandbox.as_ref().is_some_and(|policy| !policy.permits_eval()) => {
                    emit(&self.emitter, WebViewEvent::JavaScript { request_id, result: Err(ModuleError::PermissionDenied) });
                }
                command => {
                    let name = command.name();
                    if let Err(error) = self.data_command(command) {
                        self.failure(name, error);
                    }
                }
            },
            Err(command) => {
                if let Ok(call) = command.downcast::<RpcCall>() {
                    emit(&self.emitter, call.reply(Err(ModuleError::Unavailable)));
                }
            }
        }
    }

    fn snapshot(&mut self, request: NativeSnapshotRequest, _reply: ModuleDispatcher) {
        unavailable_snapshot(&self.emitter, request, "The headless web view mock has no pixels".into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_discards_forward_entries_after_navigation() {
        let mut history = History::default();
        history.push("https://first.example".into());
        history.push("https://second.example".into());
        history.index -= 1;
        assert!(history.state().can_go_forward);
        history.push("https://third.example".into());
        let state = history.state();
        assert_eq!(state.url.as_deref(), Some("https://third.example"));
        assert!(state.can_go_back);
        assert!(!state.can_go_forward);
    }
}
