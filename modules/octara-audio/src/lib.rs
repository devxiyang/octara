//! Device discovery, PCM playback, and microphone recording.
//!
//! Register [module] and read the root [AudioHandle] for session state and
//! metering. The module owns one session at a time and closes it when the
//! app backgrounds or shuts down. Audio samples are excluded from traces.

use std::any::Any;
use std::sync::{Arc, Mutex};

use octara::module::{
    CallTicket, HostLifecycleEvent, HostSurfaceKind, ModuleCall, ModuleCallCx, ModuleDispatcher, ModuleError, ModuleEvent, ModuleId,
    ModuleInstallCx, ModuleLifecycleCx, OctaraModule,
};
use octara::{ReadSignal, Signal};

#[cfg_attr(all(feature = "platform", any(target_os = "macos", target_os = "ios")), path = "apple.rs")]
#[cfg_attr(all(feature = "platform", target_os = "linux"), path = "linux.rs")]
#[cfg_attr(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"), path = "web.rs")]
mod platform;

#[cfg(test)]
mod tests;

pub const ID: ModuleId = ModuleId("octara.audio");

/// Maximum number of interleaved samples stored in one recording (64 MiB).
pub const MAX_RECORDING_SAMPLES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceKind {
    Input,
    Output,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioDevice {
    pub id: String,
    pub label: String,
    pub kind: DeviceKind,
}

/// Interleaved, normalized float PCM. Each frame stores one sample per channel.
#[derive(Clone, PartialEq)]
pub struct AudioPcm {
    sample_rate: u32,
    channels: u16,
    samples: Arc<[f32]>,
}

impl AudioPcm {
    pub fn new(sample_rate: u32, channels: u16, samples: impl Into<Arc<[f32]>>) -> Result<Self> {
        let samples = samples.into();
        if sample_rate == 0
            || !(1..=32).contains(&channels)
            || !samples.len().is_multiple_of(usize::from(channels))
            || !samples.iter().all(|sample| (-1.0..=1.0).contains(sample))
        {
            return Err(ModuleError::InvalidArgs("expected normalized interleaved PCM with 1 to 32 channels".into()));
        }
        Ok(Self { sample_rate, channels, samples })
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn samples(&self) -> &[f32] {
        &self.samples
    }
}

impl std::fmt::Debug for AudioPcm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioPcm")
            .field("sample_rate", &self.sample_rate)
            .field("channels", &self.channels)
            .field("sample_count", &self.samples.len())
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionId(u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionKind {
    Playback,
    Recording,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SessionState {
    #[default]
    Idle,
    Starting {
        id: SessionId,
        kind: SessionKind,
    },
    Running {
        id: SessionId,
        kind: SessionKind,
    },
    Finished(SessionId),
    Failed {
        id: SessionId,
        error: ModuleError,
    },
}

impl SessionState {
    fn is_active(&self, id: SessionId) -> bool {
        matches!(*self, Self::Starting { id: active, .. } | Self::Running { id: active, .. } if active == id)
    }
}

/// Peak and root mean square amplitudes in the interval [0, 1].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AudioLevel {
    pub peak: f32,
    pub rms: f32,
}

impl AudioLevel {
    fn from_samples(samples: impl IntoIterator<Item = f32>) -> Self {
        let (mut peak, mut sum, mut count) = (0.0_f32, 0.0_f64, 0_u64);
        for sample in samples {
            let sample = if sample.is_finite() { sample.abs().min(1.0) } else { 0.0 };
            peak = peak.max(sample);
            sum += f64::from(sample) * f64::from(sample);
            count += 1;
        }
        Self { peak, rms: if count == 0 { 0.0 } else { (sum / count as f64).sqrt() as f32 } }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AudioStatus {
    pub state: SessionState,
    pub level: AudioLevel,
}

#[derive(Clone, Copy)]
pub struct AudioHandle(ReadSignal<AudioStatus>);

impl AudioHandle {
    pub fn status(self) -> ReadSignal<AudioStatus> {
        self.0
    }
}

pub struct ListDevices;

pub struct Play {
    pub pcm: AudioPcm,
    pub device: Option<String>,
}

#[derive(Default)]
pub struct StartRecording {
    pub device: Option<String>,
}

/// Stop the specified session. A microphone session returns its captured PCM
/// when its format is known. Playback and cancelled startup return `None`.
pub struct Stop(pub SessionId);

macro_rules! call {
    ($name:ident, $method:literal, $output:ty) => {
        impl ModuleCall for $name {
            const MODULE: ModuleId = ID;
            const METHOD: &'static str = $method;
            const SENSITIVE: bool = true;
            type Output = $output;
        }
    };
}

call!(ListDevices, "list_devices", Vec<AudioDevice>);
call!(Play, "play", SessionId);
call!(StartRecording, "start_recording", SessionId);
call!(Stop, "stop", Option<AudioPcm>);

#[derive(Clone)]
struct Changed;

impl ModuleEvent for Changed {
    const MODULE: ModuleId = ID;
    const EVENT: &'static str = "audio_changed";
    const SENSITIVE: bool = true;
}

#[derive(Clone, Default)]
struct Feed(Arc<Mutex<FeedState>>);

#[derive(Default)]
struct FeedState {
    status: AudioStatus,
    pending: bool,
    dispatcher: Option<ModuleDispatcher>,
    closed: bool,
}

impl Feed {
    fn install(&self, cx: &mut ModuleInstallCx<'_>) -> Signal<AudioStatus> {
        self.0.lock().expect("audio feed").dispatcher = Some(cx.dispatcher());
        let build = cx.build();
        let signal = build.signal(AudioStatus::default());
        build.provide(AudioHandle(signal.read_only()));
        let feed = self.clone();
        build.on_module_event::<Changed>(move |write, _| {
            let status = {
                let mut feed = feed.0.lock().expect("audio feed");
                feed.pending = false;
                feed.status.clone()
            };
            write.set(signal, status);
        });
        signal
    }

    fn update(&self, change: impl FnOnce(&mut AudioStatus) -> bool) {
        let mut feed = self.0.lock().expect("audio feed");
        if feed.closed || !change(&mut feed.status) {
            return;
        }
        if !feed.pending
            && let Some(dispatcher) = &feed.dispatcher
        {
            feed.pending = dispatcher.emit(Changed).is_ok();
        }
    }

    fn state(&self) -> SessionState {
        self.0.lock().expect("audio feed").status.state.clone()
    }

    fn is_active(&self, id: SessionId) -> bool {
        self.state().is_active(id)
    }

    fn running(&self, id: SessionId) {
        self.update(|status| {
            if let SessionState::Starting { id: started, kind } = status.state
                && id == started
            {
                status.state = SessionState::Running { id, kind };
                return true;
            }
            false
        });
    }

    fn meter(&self, id: SessionId, samples: impl IntoIterator<Item = f32>) {
        let level = AudioLevel::from_samples(samples);
        self.update(|status| {
            if !status.state.is_active(id) || status.level == level {
                return false;
            }
            status.level = level;
            true
        });
    }

    fn end(&self, id: SessionId, result: Result<()>) {
        self.update(|status| {
            if status.state.is_active(id) {
                status.state = match result {
                    Ok(()) => SessionState::Finished(id),
                    Err(error) => SessionState::Failed { id, error },
                };
                status.level = AudioLevel::default();
                return true;
            }
            false
        });
    }

    fn close(&self) {
        let mut feed = self.0.lock().expect("audio feed");
        feed.closed = true;
        feed.dispatcher = None;
        feed.status = AudioStatus::default();
    }
}

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<CaptureBuffer>>);

#[derive(Default)]
struct CaptureBuffer {
    format: Option<(u32, u16)>,
    samples: Vec<f32>,
}

impl Capture {
    fn push(&self, sample_rate: u32, channels: u16, samples: &[f32]) -> Result<()> {
        if channels == 0 || channels > 32 || sample_rate == 0 || !samples.len().is_multiple_of(usize::from(channels)) {
            return Err(ModuleError::Failed("invalid recording buffer".into()));
        }
        let mut buffer = self.0.lock().expect("audio capture buffer");
        let format = (sample_rate, channels);
        if *buffer.format.get_or_insert(format) != format {
            return Err(ModuleError::Failed("the recording format changed".into()));
        }
        if buffer.samples.len().saturating_add(samples.len()) > MAX_RECORDING_SAMPLES {
            return Err(ModuleError::Failed("the recording reached its memory limit".into()));
        }
        buffer.samples.extend(samples.iter().map(|&sample| if sample.is_finite() { sample.clamp(-1.0, 1.0) } else { 0.0 }));
        Ok(())
    }

    fn take(&self) -> Option<AudioPcm> {
        let mut buffer = self.0.lock().expect("audio capture buffer");
        let (sample_rate, channels) = buffer.format.take()?;
        Some(AudioPcm { sample_rate, channels, samples: std::mem::take(&mut buffer.samples).into() })
    }
}

enum Job {
    Playback(Play),
    Recording(StartRecording, Capture),
}

impl Job {
    fn target(&self) -> (DeviceKind, Option<&str>) {
        match self {
            Self::Playback(play) => (DeviceKind::Output, play.device.as_deref()),
            Self::Recording(record, _) => (DeviceKind::Input, record.device.as_deref()),
        }
    }

    fn kind(&self) -> SessionKind {
        match self {
            Self::Playback(_) => SessionKind::Playback,
            Self::Recording(..) => SessionKind::Recording,
        }
    }
}

struct Active {
    id: SessionId,
    capture: Option<Capture>,
    backend: Option<platform::Session>,
}

#[derive(Default)]
struct AudioModule {
    platform: bool,
    mock: Option<MockDevices>,
    sequence: u64,
    feed: Feed,
    active: Option<Active>,
    status: Option<Signal<AudioStatus>>,
}

impl AudioModule {
    fn start(&mut self, job: Job) -> Result<SessionId> {
        if !self.platform && self.mock.is_none() {
            return Err(ModuleError::Unavailable);
        }
        if let Some(active) = &self.active {
            let capturable = active.capture.is_some() && self.feed.state() == SessionState::Finished(active.id);
            if self.feed.is_active(active.id) || capturable {
                return Err(ModuleError::Busy);
            }
        }
        if let Job::Playback(play) = &job
            && play.pcm.samples().is_empty()
        {
            return Err(ModuleError::InvalidArgs("playback requires at least one PCM frame".into()));
        }
        let (kind, target) = job.target();
        if let Some(mock) = &self.mock
            && target.is_some_and(|id| !mock.devices.iter().any(|device| device.id == id && device.kind == kind))
        {
            return Err(ModuleError::InvalidArgs("unknown audio device for this direction".into()));
        }
        drop(self.active.take());
        self.sequence = self.sequence.checked_add(1).expect("audio session identities exhausted");
        let id = SessionId(self.sequence);
        let kind = job.kind();
        self.feed.update(|status| {
            *status = AudioStatus { state: SessionState::Starting { id, kind }, level: AudioLevel::default() };
            true
        });
        let capture = match &job {
            Job::Recording(_, capture) => Some(capture.clone()),
            _ => None,
        };
        let backend = if self.platform {
            match platform::start(job, self.feed.clone(), id) {
                Ok(backend) => Some(backend),
                Err(error) => {
                    self.feed.end(id, Err(error.clone()));
                    return Err(error);
                }
            }
        } else {
            self.feed.running(id);
            match job {
                Job::Playback(play) => self.feed.meter(id, play.pcm.samples().iter().copied()),
                Job::Recording(_, capture) => {
                    if let Some(mock) = &self.mock {
                        *mock.capture.lock().expect("mock audio capture") = Some((id, capture));
                    }
                }
            }
            None
        };
        self.active = Some(Active { id, capture, backend });
        Ok(id)
    }

    fn stop(&mut self, id: SessionId) -> Result<Option<AudioPcm>> {
        if self.active.as_ref().is_none_or(|active| active.id != id) {
            return Err(ModuleError::Cancelled);
        }
        let mut active = self.active.take().expect("checked audio session");
        let mut state = SessionState::Idle;
        self.feed.update(|status| {
            state = std::mem::take(&mut status.state);
            status.level = AudioLevel::default();
            true
        });
        let _ = active.backend.take();
        if let Some(mock) = &self.mock {
            mock.capture.lock().expect("mock audio capture").take();
        }
        if let SessionState::Failed { error, .. } = state {
            return Err(error);
        }
        Ok(active.capture.and_then(|capture| capture.take()))
    }
}

/// Use the audio backend for the running host.
pub fn module() -> impl OctaraModule {
    AudioModule::default()
}

/// A pure Rust module with deterministic devices and sample injection.
pub fn mock() -> MockAudio {
    MockAudio::new(vec![
        AudioDevice { id: "mock-input".into(), label: "Mock microphone".into(), kind: DeviceKind::Input },
        AudioDevice { id: "mock-output".into(), label: "Mock speakers".into(), kind: DeviceKind::Output },
    ])
}

pub struct MockAudio(AudioModule);

struct MockDevices {
    devices: Vec<AudioDevice>,
    capture: MockCapture,
}

type MockCapture = Arc<Mutex<Option<(SessionId, Capture)>>>;

impl MockAudio {
    pub fn new(devices: Vec<AudioDevice>) -> Self {
        Self(AudioModule {
            platform: false,
            mock: Some(MockDevices { devices, capture: MockCapture::default() }),
            sequence: 0,
            feed: Feed::default(),
            active: None,
            status: None,
        })
    }

    pub fn control(&self) -> MockAudioControl {
        let mock = self.0.mock.as_ref().expect("mock audio devices");
        MockAudioControl { feed: self.0.feed.clone(), capture: mock.capture.clone() }
    }
}

/// Controls execution of a mock session from a headless test.
#[derive(Clone)]
pub struct MockAudioControl {
    feed: Feed,
    capture: MockCapture,
}

impl MockAudioControl {
    pub fn record(&self, id: SessionId, pcm: &AudioPcm) -> Result<()> {
        if !self.feed.is_active(id) {
            return Err(ModuleError::Cancelled);
        }
        let guard = self.capture.lock().expect("mock audio capture");
        let (_, capture) = guard.as_ref().filter(|(recording, _)| *recording == id).ok_or(ModuleError::Cancelled)?;
        capture.push(pcm.sample_rate(), pcm.channels(), pcm.samples())?;
        self.feed.meter(id, pcm.samples().iter().copied());
        Ok(())
    }

    pub fn finish_playback(&self, id: SessionId) -> Result<()> {
        if !matches!(self.feed.state(), SessionState::Running { id: active, kind: SessionKind::Playback } if active == id) {
            return Err(ModuleError::Cancelled);
        }
        self.feed.end(id, Ok(()));
        Ok(())
    }
}

impl OctaraModule for AudioModule {
    fn id(&self) -> ModuleId {
        ID
    }

    fn install(&mut self, cx: &mut ModuleInstallCx<'_>) -> Result<()> {
        self.platform = self.mock.is_none() && platform::supports(cx.host_kind());
        self.status = Some(self.feed.install(cx));
        Ok(())
    }

    fn call(&mut self, ticket: CallTicket, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
        match cx.method() {
            ListDevices::METHOD => {
                let result = cx.downcast::<ListDevices>(request).and_then(|_| {
                    if let Some(mock) = &self.mock {
                        cx.reply::<ListDevices>(Ok(mock.devices.clone()))
                    } else if self.platform {
                        platform::list_devices(ticket, cx)
                    } else {
                        Err(ModuleError::Unavailable)
                    }
                });
                if let Err(error) = result {
                    let _ = cx.reply::<ListDevices>(Err(error));
                }
            }
            Play::METHOD => {
                let result = cx.downcast::<Play>(request).and_then(|request| self.start(Job::Playback(request)));
                let _ = cx.reply::<Play>(result);
            }
            StartRecording::METHOD => {
                let result =
                    cx.downcast::<StartRecording>(request).and_then(|request| self.start(Job::Recording(request, Capture::default())));
                let _ = cx.reply::<StartRecording>(result);
            }
            Stop::METHOD => {
                let result = cx.downcast::<Stop>(request).and_then(|request| self.stop(request.0));
                let _ = cx.reply::<Stop>(result);
            }
            _ => {
                let _ = cx.reply_erased(Err(ModuleError::InvalidArgs("unknown audio call".into())));
            }
        }
    }

    fn on_lifecycle(&mut self, event: &HostLifecycleEvent, cx: &mut ModuleLifecycleCx<'_>) {
        if matches!(event, HostLifecycleEvent::AppBackground | HostLifecycleEvent::WillTerminate)
            && let Some(id) = self.active.as_ref().map(|active| active.id)
        {
            let _ = self.stop(id);
            if let Some(status) = self.status {
                cx.write().set(status, AudioStatus::default());
            }
        }
    }

    fn shutdown(&mut self) {
        self.feed.close();
        drop(self.active.take());
        if let Some(mock) = &self.mock {
            mock.capture.lock().expect("mock audio capture").take();
        }
    }
}

impl Drop for AudioModule {
    fn drop(&mut self) {
        self.shutdown();
    }
}

type Result<T, E = ModuleError> = std::result::Result<T, E>;

impl OctaraModule for MockAudio {
    fn id(&self) -> ModuleId {
        ID
    }

    fn install(&mut self, cx: &mut ModuleInstallCx<'_>) -> Result<()> {
        self.0.install(cx)
    }

    fn call(&mut self, ticket: CallTicket, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
        self.0.call(ticket, request, cx);
    }

    fn on_lifecycle(&mut self, event: &HostLifecycleEvent, cx: &mut ModuleLifecycleCx<'_>) {
        self.0.on_lifecycle(event, cx);
    }

    fn shutdown(&mut self) {
        self.0.shutdown();
    }
}
