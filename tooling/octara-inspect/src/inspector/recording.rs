use super::{AgentCommand, AgentReceipt, AgentRequest, App, Input, InspectHost, InspectionState, Inspector, WindowId, codes, replay};
use crate::{
    TraceRecorder as _,
    protocol::repro::{MAX_ARCHIVE_BYTES, ReproRecording},
    replay::{ClockMode, HostEvent, Replay},
    repro::{Archive, CycleRecord, Initial, Reference},
};
use octara::runtime::{
    cycle::CycleReceipt,
    engine::{HostTraceEvent, HostTraceStartup},
};
use octara_core::model::{diagnostics::Diagnostic, telemetry::FrameSample};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    io::{self, Write},
    rc::Rc,
    time::Duration,
};

const MAX_EVENTS: usize = 120_000;

#[derive(Default)]
pub(super) struct Recording {
    name: Option<String>,
    active: Option<Active>,
    automatic: Option<Automatic>,
}

struct Active {
    initial: Initial,
    trace: Rc<RefCell<Replay>>,
    cycles: Vec<CycleRecord>,
}

struct Automatic {
    budget: Option<Duration>,
    diagnostic: Option<String>,
    previous: BTreeMap<WindowId, (u64, u64)>,
    captured: Option<Result<ReproRecording, String>>,
}

impl Inspector {
    /// Identify the startup entry used by the headless replay harness.
    pub fn with_repro_app(mut self, name: impl Into<String>) -> Self {
        self.state.recording.name = Some(name.into());
        self
    }

    /// Arm native recording before preparing the application's definition.
    pub fn start_native_repro(&mut self, app: &mut App, startup: HostTraceStartup<'_>) {
        if self.state.recording.start(app, Some(startup)) {
            self.state.attach_module_trace(app);
        }
    }

    /// Mark the initial window configuration immediately after startup mounts.
    pub fn mount_native_repro(&mut self, app: &mut App) {
        if let Some(active) = &mut self.state.recording.active {
            active.initial.capture_mount(app, active.trace.borrow().entries().len());
            app.runtime_mut().enable_frame_telemetry();
        }
    }

    pub fn is_recording_repro(&self) -> bool {
        self.state.recording.active.is_some()
    }

    /// Record a native operation before it enters the ordinary runtime.
    pub fn record_repro_host_event(&mut self, app: &App, event: HostTraceEvent<'_>) {
        self.state.recording.host_event(app, event);
    }

    pub(crate) fn record_repro_entry(&mut self, entry: replay::Entry) {
        if let Some(active) = &self.state.recording.active {
            append(&active.trace, entry);
        }
    }

    /// Record the outcome of the event above after its cycle has settled.
    pub fn record_repro_cycle(&mut self, app: &App, receipt: CycleReceipt) {
        self.state.recording.cycle(app, receipt);
    }

    /// Evaluate armed conditions against the latest accepted frame history and runtime diagnostics.
    pub fn check_repro_triggers(&mut self, app: &mut App, host: &mut impl InspectHost) {
        self.state.recording.check_trigger(app, host, None);
    }
}

impl InspectionState {
    pub(super) fn repro_control(
        &mut self,
        app: &mut App,
        host: &mut impl InspectHost,
        request: &AgentRequest,
        receipt: &mut AgentReceipt,
    ) -> bool {
        if !host.supports_devtools() || self.recording.name.is_none() {
            receipt.fail(&codes::INSPECT_REPRO_UNAVAILABLE, "recording requires a debug host with a declared replay entry", false);
            return true;
        }
        let result = match &request.command {
            AgentCommand::StartRepro { frame_budget_ms, diagnostic } => {
                match self.recording.configure(app, *frame_budget_ms, diagnostic.as_deref()) {
                    Ok(()) => {
                        if self.recording.start(app, None) {
                            self.attach_module_trace(app);
                        }
                        app.runtime_mut().enable_frame_telemetry();
                        Ok(self.recording.status())
                    }
                    Err(error) => Err(error),
                }
            }
            AgentCommand::CaptureRepro { automatic: true } => self.recording.automatic(),
            AgentCommand::CaptureRepro { automatic: false } => self.recording.capture(app, host, None),
            _ => unreachable!("reproduction command"),
        };
        match result {
            Ok(recording) => receipt.repro = Some(recording),
            Err(error) => receipt.fail(&codes::INSPECT_REPRO_FAILED, error, false),
        }
        true
    }
}

impl Recording {
    fn start(&mut self, app: &App, startup: Option<HostTraceStartup<'_>>) -> bool {
        if self.name.is_none() || self.active.is_some() {
            return false;
        }
        let mut initial = Initial::capture(app);
        if let Some(startup) = startup {
            if let Some(restart) = startup.restart {
                initial.restart = restart.clone();
            }
            initial.system_fonts = true;
            initial.supports_window_vibrancy = startup.supports_window_vibrancy;
        }
        let trace = Rc::new(RefCell::new(Replay::new(initial.namespace)));
        self.active = Some(Active { initial, trace, cycles: Vec::new() });
        true
    }

    pub(super) fn trace(&self) -> Option<Rc<RefCell<Replay>>> {
        self.active.as_ref().map(|active| active.trace.clone())
    }

    fn status(&self) -> ReproRecording {
        let events = self.active.as_ref().map_or(0, |active| active.trace.borrow().entries().len());
        ReproRecording { events, trigger: None, archive: None }
    }

    pub(super) fn input(&mut self, app: &App, window: WindowId, input: &Input) {
        if let Some(active) = &self.active {
            append(&active.trace, replay::input_entry(app, window, input));
        }
    }

    pub(super) fn cycle(&mut self, app: &App, receipt: CycleReceipt) {
        if let Some(active) = &mut self.active
            && active.cycles.len() < MAX_EVENTS
        {
            active.cycles.push(CycleRecord::new(app.runtime().now(), receipt));
        }
    }

    pub(super) fn request(&mut self, app: &App, request: &AgentRequest) {
        if let Some(active) = &self.active
            && matches!(request.command, AgentCommand::Act { .. } | AgentCommand::AdvanceClock { .. } | AgentCommand::LivePatch { .. })
        {
            append(&active.trace, replay::request_entry(app, request));
        }
    }

    fn host_event(&mut self, app: &App, event: HostTraceEvent<'_>) {
        let Some(active) = &self.active else { return };
        let entry = match event {
            HostTraceEvent::FrameInputs { window, inputs, time, keyboard_open } => {
                replay::frame_entry(app, window, inputs, time, keyboard_open)
            }
            HostTraceEvent::HostClock { time } => match time {
                Some(time) => replay::clock_entry(app, time, ClockMode::Host),
                None => replay::clock_entry(app, app.runtime().now(), ClockMode::ManualSettle),
            },
            HostTraceEvent::System { window, event } => replay::system_entry(app, window, event),
            HostTraceEvent::Lifecycle(event) => replay::lifecycle_entry(app, event),
            HostTraceEvent::DisplayFrame { window, time, interval } => {
                replay::host_entry(app, HostEvent::DisplayFrame { window, time, interval })
            }
            HostTraceEvent::UseDisplayFrames(window) => replay::host_entry(app, HostEvent::UseDisplayFrames(window)),
            HostTraceEvent::CloseWindow(window) => replay::host_entry(app, HostEvent::CloseWindow(window)),
            HostTraceEvent::Preferences(prefs) => replay::host_entry(app, HostEvent::Preferences(prefs.clone())),
        };
        append(&active.trace, entry);
    }

    fn configure(&mut self, app: &App, frame_budget_ms: Option<f64>, diagnostic: Option<&str>) -> Result<(), String> {
        if frame_budget_ms.is_none() && diagnostic.is_none() {
            return Ok(());
        }
        let budget = frame_budget_ms
            .map(|ms| {
                Duration::try_from_secs_f64(ms / 1_000.0)
                    .ok()
                    .filter(|duration| !duration.is_zero())
                    .ok_or("frame budget must be positive and finite")
            })
            .transpose()?;
        if let Some(diagnostic) = diagnostic
            && codes::lookup(diagnostic).is_none()
        {
            return Err(format!("unknown diagnostic {diagnostic}"));
        }
        let previous = app
            .runtime()
            .windows()
            .filter_map(|(&id, window)| {
                let telemetry = window.frame_telemetry()?.snapshot();
                telemetry.frames.iter().map(frame_key).max().map(|key| (id, key))
            })
            .collect();
        self.automatic = Some(Automatic { budget, diagnostic: diagnostic.map(str::to_owned), previous, captured: None });
        Ok(())
    }

    fn automatic(&self) -> Result<ReproRecording, String> {
        self.automatic.as_ref().and_then(|auto| auto.captured.clone()).unwrap_or_else(|| Ok(self.status()))
    }

    pub(super) fn check_trigger(&mut self, app: &mut App, host: &mut impl InspectHost, diagnostics: Option<&[Diagnostic]>) {
        let Some(auto) = self.automatic.as_ref().filter(|auto| auto.captured.is_none()) else { return };
        let diagnostics = diagnostics.unwrap_or_else(|| app.runtime().pending_diagnostics());
        let diagnostic = auto.diagnostic.as_ref().filter(|name| diagnostics.iter().any(|d| d.code.id == *name));
        let trigger = diagnostic.map(|code| format!("diagnostic {code}")).or_else(|| auto.over_budget(app));
        if let Some(trigger) = trigger {
            let captured = self.capture(app, host, Some(trigger));
            self.automatic.as_mut().expect("armed automatic capture").captured = Some(captured);
        }
    }

    fn capture(&self, app: &mut App, host: &mut impl InspectHost, trigger: Option<String>) -> Result<ReproRecording, String> {
        let active = self.active.as_ref().ok_or("start recording before capturing a reproduction")?;
        let events = active.trace.borrow().entries().len();
        if events >= MAX_EVENTS {
            return Err("the recording exceeded its event limit; restart the development session to record again".into());
        }
        let reference = Reference::capture(app, host).map_err(|error| error.to_string())?;
        let archive = Archive {
            app: self.name.clone().expect("active recording has an entry"),
            initial: active.initial.clone(),
            trace: active.trace.borrow().clone(),
            cycles: active.cycles.clone(),
            reference,
        };
        let mut encoded = Limited(Vec::new());
        archive.write(&mut encoded).map_err(|error| error.to_string())?;
        Ok(ReproRecording::captured(events, trigger, &encoded.0))
    }
}

impl Automatic {
    fn over_budget(&self, app: &App) -> Option<String> {
        let budget = self.budget?;
        app.runtime().windows().find_map(|(&id, window)| {
            let telemetry = window.frame_telemetry()?.snapshot();
            let before = self.previous.get(&id).copied().unwrap_or_default();
            let frame = telemetry.frames.iter().find(|frame| frame_key(frame) > before && frame_duration(frame) > budget)?;
            Some(format!("frame {} exceeded {:.2} ms", frame.revision, budget.as_secs_f64() * 1000.0))
        })
    }
}

fn frame_key(frame: &FrameSample) -> (u64, u64) {
    (frame.revision, frame.stamp.map_or(0, |stamp| stamp.frame))
}

fn frame_duration(frame: &FrameSample) -> Duration {
    let stages = frame.stages;
    [
        stages.ingress,
        stages.react,
        stages.commit,
        stages.project,
        stages.publish,
        frame.work.render.map(|render| render.prepare),
        stages.encode,
        stages.gpu,
        stages.present,
    ]
    .into_iter()
    .flatten()
    .fold(Duration::ZERO, Duration::saturating_add)
}

pub(super) fn append(trace: &RefCell<Replay>, entry: replay::Entry) {
    let mut trace = trace.borrow_mut();
    if trace.entries().len() < MAX_EVENTS {
        trace.record(entry);
    }
}

struct Limited(Vec<u8>);

impl Write for Limited {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_ARCHIVE_BYTES - self.0.len() {
            return Err(io::Error::new(io::ErrorKind::FileTooLarge, "compressed reproduction exceeds the Inspector size limit"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
