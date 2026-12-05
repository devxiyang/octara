//! Time-ordered recording over runtime inputs and inspector commands.

use crate::{
    InspectHost, Inspector,
    protocol::{AgentAction, AgentCommand, AgentReceipt, AgentRequest, WindowRef},
};
use octara::{
    App,
    module::{HostLifecycleEvent, ModuleObservation},
    runtime::{
        Input,
        cycle::{AppError, CycleReceipt},
    },
    tree::editor::EditorSession,
};
use octara_core::model::{
    ask::ServiceOutcome,
    identity::{EditorSessionId, TargetGuard, WindowId},
    input::{EditorEvent, HostReply, InputTimestamps, InteractionEvent, Key, KeyEvent, TimedPacket},
    semantic::SemanticAction,
    semantics::TextPosition,
    system::SystemEvent,
    window::SystemPreferences,
};
use serde::{Deserialize, Serialize, Serializer, ser::SerializeStruct};
use std::{cell::RefCell, fmt, rc::Rc, time::Duration};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    Interaction,
    Editor,
    Host,
    System,
    Agent,
}

/// The source category of an individual captured input.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IngressChannel {
    Pointer,
    Key,
    Ime,
    System,
}

impl IngressChannel {
    fn interaction(event: &InteractionEvent) -> Self {
        match event {
            InteractionEvent::Key(_) => Self::Key,
            InteractionEvent::WindowActive(_) => Self::System,
            _ => Self::Pointer,
        }
    }

    fn redacted(channel: Channel) -> Option<Self> {
        match channel {
            Channel::Interaction => Some(Self::Key),
            Channel::Editor => Some(Self::Ime),
            Channel::Host | Channel::System => Some(Self::System),
            Channel::Agent => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClockMode {
    Host,
    Settle,
    ManualSettle,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostEvent {
    DisplayFrame { window: WindowId, time: Duration, interval: Duration },
    UseDisplayFrames(WindowId),
    CloseWindow(WindowId),
    Preferences(SystemPreferences),
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct TimedInput {
    at: Option<Duration>,
    #[serde(default)]
    first_at: Option<Duration>,
    input: RecordedInput,
}

impl TimedInput {
    pub fn channel(&self) -> Option<IngressChannel> {
        match &self.input {
            RecordedInput::Input(input) => Some(match &**input {
                Input::Interaction(event) => IngressChannel::interaction(event),
                Input::Editor(_) => IngressChannel::Ime,
                Input::Host(_) | Input::System(_) => IngressChannel::System,
            }),
            RecordedInput::Redacted(channel) => IngressChannel::redacted(*channel),
        }
    }
}

impl Serialize for TimedInput {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let channel = serializer.is_human_readable().then(|| self.channel()).flatten();
        let mut state =
            serializer.serialize_struct("TimedInput", 2 + usize::from(channel.is_some()) + usize::from(self.first_at.is_some()))?;
        state.serialize_field("at", &self.at)?;
        if let Some(first_at) = self.first_at {
            state.serialize_field("first_at", &first_at)?;
        }
        if let Some(channel) = channel {
            state.serialize_field("channel", &channel)?;
        }
        state.serialize_field("input", &self.input)?;
        state.end()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RecordedInput {
    Input(Box<Input>),
    Redacted(Channel),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    Interaction { window: WindowId, event: InteractionEvent },
    Editor { window: WindowId, event: EditorEvent },
    Host { window: WindowId, reply: HostReply },
    System { window: WindowId, event: SystemEvent },
    Agent(AgentRequest),
    Module(ModuleObservation),
    Frame { window: WindowId, inputs: Vec<TimedInput>, time: Option<Duration>, keyboard_open: Option<bool> },
    Clock { to: Duration, mode: ClockMode },
    SystemDispatch { preferred: Option<WindowId>, event: SystemEvent },
    Lifecycle(HostLifecycleEvent),
    HostEvent(HostEvent),
    Redacted(Channel),
}

impl Event {
    #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
    pub(crate) fn redactions(&self) -> usize {
        match self {
            Self::Frame { inputs, .. } => inputs.iter().filter(|input| matches!(input.input, RecordedInput::Redacted(_))).count(),
            Self::Redacted(_) => 1,
            Self::Module(observation)
                if matches!(
                    observation.payload.as_ref().and_then(serde_json::Value::as_str),
                    Some(octara_core::model::privacy::REDACTION_MARKER | "<redacted>")
                ) =>
            {
                1
            }
            _ => 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Entry {
    pub at: Duration,
    pub event: Event,
}

impl Entry {
    pub fn channel(&self) -> Option<IngressChannel> {
        match &self.event {
            Event::Interaction { event, .. } => Some(IngressChannel::interaction(event)),
            Event::Editor { .. } => Some(IngressChannel::Ime),
            Event::Host { .. } | Event::System { .. } | Event::SystemDispatch { .. } | Event::Lifecycle(_) | Event::HostEvent(_) => {
                Some(IngressChannel::System)
            }
            Event::Redacted(channel) => IngressChannel::redacted(*channel),
            _ => None,
        }
    }
}

impl Serialize for Entry {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let channel = serializer.is_human_readable().then(|| self.channel()).flatten();
        let mut state = serializer.serialize_struct("Entry", 2 + usize::from(channel.is_some()))?;
        state.serialize_field("at", &self.at)?;
        if let Some(channel) = channel {
            state.serialize_field("channel", &channel)?;
        }
        state.serialize_field("event", &self.event)?;
        state.end()
    }
}

/// A sequential sink for timestamped, privacy-filtered inspection events.
pub trait TraceRecorder {
    fn record(&mut self, entry: Entry);
}

impl<F: FnMut(Entry)> TraceRecorder for F {
    fn record(&mut self, entry: Entry) {
        self(entry);
    }
}

/// A recorder stores elapsed app time and filters private payloads before appending an entry.
/// Recreate the application with the recorded namespace and the same initial window state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Replay {
    namespace: [u64; 2],
    entries: Vec<Entry>,
}

impl TraceRecorder for Replay {
    fn record(&mut self, entry: Entry) {
        self.entries.push(entry);
    }
}

/// Share the in-memory recording with its caller while an inspector appends events.
impl TraceRecorder for Rc<RefCell<Replay>> {
    fn record(&mut self, entry: Entry) {
        self.borrow_mut().record(entry);
    }
}

impl Replay {
    pub fn new(namespace: [u64; 2]) -> Self {
        Self { namespace, entries: Vec::new() }
    }

    pub fn namespace(&self) -> [u64; 2] {
        self.namespace
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Observe the input immediately before its ordinary dispatch.
    pub fn record_input(&mut self, app: &App, window: WindowId, input: &Input) {
        self.record(input_entry(app, window, input));
    }

    /// Record the outer command only. Its translated input is regenerated during playback.
    pub fn record_request(&mut self, app: &App, request: &AgentRequest) {
        self.record(request_entry(app, request));
    }

    /// Replay recorded inputs and return module observations and redaction markers as steps.
    /// Subsequent events may depend on payloads omitted from the recording.
    pub fn play(&self, app: &mut App, inspector: &mut Inspector, host: &mut impl InspectHost) -> Result<Vec<Step>, ReplayError> {
        let observer = app.runtime_mut().set_module_observer(None);
        let result = self.play_entries(app, inspector, host);
        app.runtime_mut().set_module_observer(observer);
        result
    }

    fn play_entries(&self, app: &mut App, inspector: &mut Inspector, host: &mut impl InspectHost) -> Result<Vec<Step>, ReplayError> {
        let mut steps = Vec::with_capacity(self.entries.len());
        self.play_range(app, inspector, host, 0..self.entries.len(), |_, step| steps.push(step))?;
        Ok(steps)
    }

    pub(crate) fn play_range(
        &self,
        app: &mut App,
        inspector: &mut Inspector,
        host: &mut impl InspectHost,
        range: std::ops::Range<usize>,
        mut observe: impl FnMut(Duration, Step),
    ) -> Result<(), ReplayError> {
        if app.runtime().namespace() != self.namespace {
            return Err(ReplayError::WrongNamespace);
        }
        for index in range {
            let entry = &self.entries[index];
            let now = app.runtime().now();
            if entry.at < now {
                return Err(ReplayError::TimeWentBackwards { index });
            }
            if entry.at > now {
                host.advance_clock(app, entry.at - now).map_err(|error| ReplayError::Cycle { index, error })?;
            }
            let delivery = match &entry.event {
                Event::Interaction { window, event } => raw(app, host, index, *window, Input::Interaction(*event))?,
                Event::Editor { window, event } => raw(app, host, index, *window, Input::Editor(event.clone()))?,
                Event::Host { window, reply } => raw(app, host, index, *window, Input::Host(reply.clone()))?,
                Event::System { window, event } => raw(app, host, index, *window, Input::System(event.clone()))?,
                Event::Agent(request) => Step::Agent(Box::new(inspector.execute_replayed(app, host, request.clone()))),
                Event::Module(observation) => Step::Module(observation.clone()),
                Event::Frame { window, inputs, time, keyboard_open } => {
                    check_time(app, index, *time)?;
                    if let Some(open) = keyboard_open {
                        app.runtime_mut().set_keyboard_open(*window, *open);
                    }
                    let inputs = inputs.iter().filter_map(|TimedInput { at, first_at, input }| match input {
                        RecordedInput::Input(input) => Some(TimedPacket {
                            event: (**input).clone(),
                            timestamps: at.map(|last| InputTimestamps::new(first_at.unwrap_or(last), last)),
                        }),
                        RecordedInput::Redacted(_) => None,
                    });
                    let result = app.runtime_mut().dispatch_timed_frame_inputs(*window, inputs, *time);
                    input_step(app, host, index, result)?
                }
                Event::Clock { to, mode } => {
                    check_time(app, index, Some(*to))?;
                    let result = match mode {
                        ClockMode::Host => app.runtime_mut().advance_host_to(*to),
                        ClockMode::Settle => app.advance_to(*to),
                        ClockMode::ManualSettle => app.runtime_mut().settle(),
                    };
                    input_step(app, host, index, result)?
                }
                Event::SystemDispatch { preferred, event } => {
                    let result = app.dispatch_system(*preferred, event.clone());
                    input_step(app, host, index, result)?
                }
                Event::Lifecycle(event) => {
                    let result = app.runtime_mut().dispatch_lifecycle(event.clone());
                    input_step(app, host, index, result)?
                }
                Event::HostEvent(event) => {
                    play_host_event(app, event).map_err(|error| ReplayError::Cycle { index, error })?;
                    Step::HostMutation
                }
                Event::Redacted(channel) => Step::Redacted(*channel),
            };
            observe(app.runtime().now(), delivery);
        }
        Ok(())
    }
}

pub(crate) fn input_entry(app: &App, window: WindowId, input: &Input) -> Entry {
    let event = if let Some(channel) = private_input(app, window, input, false) {
        Event::Redacted(channel)
    } else {
        match input {
            Input::Interaction(event) => Event::Interaction { window, event: *event },
            Input::Editor(event) => Event::Editor { window, event: event.clone() },
            Input::Host(reply) => Event::Host { window, reply: reply.clone() },
            Input::System(event) => Event::System { window, event: event.clone() },
        }
    };
    Entry { at: app.runtime().now(), event }
}

#[cfg(all(feature = "native", not(target_arch = "wasm32"), any(debug_assertions, test)))]
pub(crate) fn frame_entry(
    app: &App,
    window: WindowId,
    inputs: &[TimedPacket<Input>],
    time: Option<Duration>,
    keyboard_open: Option<bool>,
) -> Entry {
    let pending_work = app.runtime().has_host_work_at(time.unwrap_or_else(|| app.runtime().now()));
    let inputs = inputs
        .iter()
        .enumerate()
        .map(|(index, packet)| TimedInput {
            at: packet.timestamps.map(|time| time.last),
            first_at: packet.timestamps.filter(|time| time.first != time.last).map(|time| time.first),
            input: private_input(app, window, &packet.event, pending_work || index != 0)
                .map_or_else(|| RecordedInput::Input(Box::new(packet.event.clone())), RecordedInput::Redacted),
        })
        .collect();
    Entry { at: app.runtime().now(), event: Event::Frame { window, inputs, time, keyboard_open } }
}

#[cfg(all(feature = "native", not(target_arch = "wasm32"), any(debug_assertions, test)))]
pub(crate) fn clock_entry(app: &App, to: Duration, mode: ClockMode) -> Entry {
    Entry { at: app.runtime().now(), event: Event::Clock { to, mode } }
}

#[cfg(all(feature = "native", not(target_arch = "wasm32"), any(debug_assertions, test)))]
pub(crate) fn system_entry(app: &App, preferred: Option<WindowId>, event: &SystemEvent) -> Entry {
    let event = match event {
        SystemEvent::OpenUrl(_) => Event::Redacted(Channel::System),
        _ => Event::SystemDispatch { preferred, event: event.clone() },
    };
    Entry { at: app.runtime().now(), event }
}

#[cfg(all(feature = "native", not(target_arch = "wasm32"), any(debug_assertions, test)))]
pub(crate) fn lifecycle_entry(app: &App, event: &HostLifecycleEvent) -> Entry {
    use HostLifecycleEvent::*;
    let event = match event {
        AppLaunched { files } if files.is_empty() => Event::Lifecycle(event.clone()),
        AppForeground | AppBackground | DockReopen { .. } | WindowAttached { .. } | WindowDetached { .. } | WillTerminate => {
            Event::Lifecycle(event.clone())
        }
        _ => Event::Redacted(Channel::System),
    };
    Entry { at: app.runtime().now(), event }
}

#[cfg(all(feature = "native", not(target_arch = "wasm32"), any(debug_assertions, test)))]
pub(crate) fn host_entry(app: &App, event: HostEvent) -> Entry {
    Entry { at: app.runtime().now(), event: Event::HostEvent(event) }
}

fn private_input(app: &App, window: WindowId, input: &Input, routing_may_change: bool) -> Option<Channel> {
    // Frame packets are recorded before dispatch. An earlier handler can move
    // focus, mount a private editor, or change the sensitivity of a live node.
    let channel = match input {
        Input::Interaction(event)
            if private_interaction(app, window, event)
                || routing_may_change && matches!(event, InteractionEvent::Key(key) if printable_key(key)) =>
        {
            Channel::Interaction
        }
        Input::Editor(event) if routing_may_change || private_editor(app, window, event.session()) => Channel::Editor,
        Input::Host(reply) if private_reply(app, window, reply) || routing_may_change && carries_private_arguments(reply) => Channel::Host,
        Input::System(SystemEvent::OpenUrl(_)) => Channel::System,
        _ => return None,
    };
    Some(channel)
}

fn carries_private_arguments(reply: &HostReply) -> bool {
    match reply {
        HostReply::SemanticAction { action, .. } => semantic_arguments(action),
        HostReply::DocumentSelection { selection } => selection.is_some(),
        _ => false,
    }
}

pub(crate) fn request_entry(app: &App, request: &AgentRequest) -> Entry {
    let event = if private_request(app, request) { Event::Redacted(Channel::Agent) } else { Event::Agent(request.clone()) };
    Entry { at: app.runtime().now(), event }
}

fn raw(app: &mut App, host: &mut impl InspectHost, index: usize, window: WindowId, input: Input) -> Result<Step, ReplayError> {
    let result = app.dispatch(window, input);
    input_step(app, host, index, result)
}

fn input_step(
    app: &mut App,
    host: &mut impl InspectHost,
    index: usize,
    result: Result<CycleReceipt, AppError>,
) -> Result<Step, ReplayError> {
    let result = result.and_then(|receipt| {
        host.synchronize(app)?;
        Ok(Step::Input(receipt))
    });
    result.map_err(|error| ReplayError::Cycle { index, error })
}

fn check_time(app: &App, index: usize, time: Option<Duration>) -> Result<(), ReplayError> {
    if time.is_some_and(|time| time < app.runtime().now()) { Err(ReplayError::TimeWentBackwards { index }) } else { Ok(()) }
}

fn play_host_event(app: &mut App, event: &HostEvent) -> Result<(), AppError> {
    let runtime = app.runtime_mut();
    match event {
        HostEvent::DisplayFrame { window, time, interval } => {
            runtime.set_window_frame_interval(*window, *interval);
            runtime.display_frame(*window, *time);
        }
        HostEvent::UseDisplayFrames(window) => runtime.use_display_frames(*window),
        HostEvent::CloseWindow(window) => runtime.close_window(*window)?,
        HostEvent::Preferences(preferences) => runtime.set_system_preferences(preferences.clone())?,
    }
    Ok(())
}

#[derive(Debug, PartialEq)]
pub enum Step {
    Input(CycleReceipt),
    Agent(Box<AgentReceipt>),
    /// A trace summary whose opaque Rust payload cannot be reconstructed for delivery.
    Module(ModuleObservation),
    HostMutation,
    Redacted(Channel),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplayError {
    WrongNamespace,
    TimeWentBackwards { index: usize },
    Cycle { index: usize, error: AppError },
}

impl fmt::Display for ReplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongNamespace => f.write_str("replay requires the recorded application's namespace"),
            Self::TimeWentBackwards { index } => write!(f, "recorded time precedes the current clock at event {index}"),
            Self::Cycle { index, error } => write!(f, "replay event {index} failed: {error}"),
        }
    }
}

impl std::error::Error for ReplayError {}

fn private_editor(app: &App, window: WindowId, session: EditorSessionId) -> bool {
    app.runtime().window(window).is_none_or(|window| {
        let tree = window.tree();
        EditorSession::active(tree).is_none_or(|editor| editor.id() != session || tree.is_semantically_sensitive(session.node))
    })
}

fn printable_key(key: &KeyEvent) -> bool {
    matches!(key.key, Key::Char(_) | Key::Space) || key.code.is_some()
}

fn private_interaction(app: &App, window: WindowId, event: &InteractionEvent) -> bool {
    let InteractionEvent::Key(key) = event else { return false };
    printable_key(key)
        && app.runtime().window(window).is_none_or(|window| {
            let tree = window.tree();
            tree.focus().is_some_and(|node| tree.is_semantically_sensitive(node))
        })
}

fn private_reply(app: &App, window: WindowId, reply: &HostReply) -> bool {
    match reply {
        HostReply::FilesDropped { .. } | HostReply::Paste(_) | HostReply::ServiceReply { outcome: ServiceOutcome::Clipboard(_), .. } => {
            true
        }
        HostReply::SemanticAction { target, action } => private_semantic(app, Some(window), *target, action),
        HostReply::DocumentSelection { selection: Some((target, positions)) } => private_selection(app, Some(window), *target, positions),
        _ => false,
    }
}

fn private_request(app: &App, request: &AgentRequest) -> bool {
    let AgentCommand::Act { target, action } = &request.command else { return false };
    let window_ref = request.window.unwrap_or(WindowRef(target.tree.window));
    let window = app.runtime().windows().find_map(|(&id, _)| (WindowRef::from(id) == window_ref).then_some(id));
    match action {
        AgentAction::Editor { event } => window.is_none_or(|id| private_editor(app, id, event.session())),
        AgentAction::Key { event } => {
            printable_key(event) && window.is_none_or(|id| private_interaction(app, id, &InteractionEvent::Key(*event)))
        }
        AgentAction::Semantic { action } => private_semantic(app, window, *target, action),
        AgentAction::DocumentSelection { positions: Some(positions) } => private_selection(app, window, *target, positions),
        _ => false,
    }
}

fn private_semantic(app: &App, window: Option<WindowId>, target: TargetGuard, action: &SemanticAction) -> bool {
    semantic_arguments(action) && private_target(app, window, target)
}

fn semantic_arguments(action: &SemanticAction) -> bool {
    matches!(action, SemanticAction::SetText(_) | SemanticAction::Select(_) | SemanticAction::Invoke { .. })
}

fn private_target(app: &App, window: Option<WindowId>, target: TargetGuard) -> bool {
    window.and_then(|id| app.runtime().window(id)).is_none_or(|window| {
        let tree = window.tree();
        !tree.contains_target(target) || target.node().is_none_or(|node| tree.is_semantically_sensitive(node))
    })
}

fn private_selection(app: &App, window: Option<WindowId>, target: TargetGuard, positions: &[TextPosition; 2]) -> bool {
    private_target(app, window, target)
        || positions.iter().any(|position| private_target(app, window, TargetGuard::for_node(target.tree, position.node)))
}
