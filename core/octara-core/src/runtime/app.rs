//! Owns reactive state, window lifetimes, and queued platform requests.

mod random;
mod restart;
mod window;
mod write;

pub use random::{DeterministicRandom, RandomState};
pub use restart::{DevRestartState, RestartState};

use crate::model::ask::{Answer, Ask, AskId, Menu, ServiceId, ServiceOutcome, ServiceRequest};
use crate::model::diagnostics::Diagnostic;
use crate::model::geometry::Vec2;
use crate::model::identity::{TreeId, WindowId};
use crate::model::input::{DragItem, EditorEvent, HostReply, InteractionEvent, PasteEvent};
use crate::model::memory::MemoryPressure;
use crate::model::native::TypedNativeCommand;
use crate::model::system::SystemEvent;
use crate::model::theme::{ColorScheme, Theme};
use crate::model::window::{
    StatusBarStyle, SystemPreferences, UserAttention, WindowGeometry, WindowGeometryRequest, WindowLevel, WindowMaterial,
    WindowPresentation,
};
use crate::runtime::HostEngine;
use crate::runtime::arena::{ReactiveWorld, ScopeId};
use crate::runtime::cx::{BuildCx, WriteCx};
use crate::runtime::cycle::{AppError, CycleReceipt};
use crate::runtime::graph::value::Signal;
use crate::runtime::media::{MediaCacheBackend, MediaLoader, MediaScheduler};
use crate::runtime::task::{TaskScheduler, WorkerPool};
use crate::runtime::window::{DEFAULT_FRAME_INTERVAL, EngineFactory, WindowOptions, WindowRoot, WindowRuntime};
use crate::tree::NodeId;
use serde::{Deserialize, Serialize};
use slotmap::SlotMap;
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Input {
    Interaction(InteractionEvent),
    Editor(EditorEvent),
    Host(HostReply),
    System(SystemEvent),
}

type AnswerCallback = Box<dyn FnOnce(&mut WriteCx<'_>, Answer)>;
type ServiceCallback = Box<dyn FnOnce(&mut WriteCx<'_>, ServiceOutcome)>;

#[derive(Debug)]
pub enum HostCommand {
    Opened(WindowId),
    Closed(WindowId),
    Menus(Vec<Menu>),
    Ask {
        window: WindowId,
        id: AskId,
        ask: Ask,
    },
    WithdrawAsk {
        window: WindowId,
        id: AskId,
    },
    Service {
        window: WindowId,
        id: ServiceId,
        request: ServiceRequest,
    },
    OpenUrl {
        url: String,
    },
    UpdateWindowPresentation {
        window: WindowId,
        title: Arc<str>,
        color_scheme: ColorScheme,
        material: WindowMaterial,
        status_bar: StatusBarStyle,
        level: WindowLevel,
    },
    SetAppBadge {
        badge: Option<Arc<str>>,
    },
    RequestUserAttention {
        window: Option<WindowId>,
        attention: UserAttention,
    },
    SetWindowGeometry {
        window: WindowId,
        geometry: WindowGeometryRequest,
    },
    FocusWindow {
        window: WindowId,
    },
    MinimizeWindow {
        window: WindowId,
    },
    ToggleMaximizeWindow {
        window: WindowId,
    },
    StartWindowDrag {
        window: WindowId,
    },
    StartDragOut {
        window: WindowId,
        contact: Option<crate::model::input::PointerId>,
        items: Vec<DragItem>,
    },
    TypedNativeCommand {
        window: WindowId,
        command: TypedNativeCommand,
    },
}

pub(crate) enum AppCommand {
    Open { id: WindowId, options: Box<WindowOptions>, root: WindowRoot },
    Close(WindowId),
    Focus { window: WindowId, test_id: Option<String> },
    WindowControl { window: WindowId, command: HostCommand },
    WindowPresentation { window: WindowId, update: PresentationUpdate },
    SetAppBadge(Option<Arc<str>>),
    RequestUserAttention { window: Option<WindowId>, attention: UserAttention },
    Command { window: WindowId, name: String, after_commit: bool },
    Scroll { window: WindowId, node: NodeId, offset: Vec2 },
    ScrollEnd { window: WindowId, container: String },
    Reveal { window: WindowId, container: String, key: Box<dyn std::any::Any> },
    Ask { window: WindowId, scope: ScopeId, ask: Ask, done: AnswerCallback },
    Service { window: WindowId, scope: ScopeId, request: ServiceRequest, done: ServiceCallback },
    SearchMarks(WindowId, NodeId, Vec<crate::tree::search::SearchMark>),
    EditorEdit { window: WindowId, event: EditorEvent },
    Paste { window: WindowId, target: crate::runtime::cycle::PasteTarget, event: PasteEvent },
    TypedNativeCommand { window: WindowId, command: TypedNativeCommand },
}

pub(crate) enum PresentationUpdate {
    Title(Arc<str>),
    Theme(Box<Theme>),
    Material(WindowMaterial),
    StatusBar(StatusBarStyle),
    Level(WindowLevel),
    All(Box<WindowPresentation>),
}

impl PresentationUpdate {
    pub(crate) fn apply(self, presentation: &mut WindowPresentation) {
        match self {
            Self::Title(title) => presentation.title = title,
            Self::Theme(theme) => presentation.theme = *theme,
            Self::Material(material) => presentation.material = material,
            Self::StatusBar(status_bar) => presentation.status_bar = status_bar,
            Self::Level(level) => presentation.level = level,
            Self::All(next) => *presentation = *next,
        }
    }
}

#[derive(Default)]
pub struct AppCommands {
    pub(crate) queued: VecDeque<AppCommand>,
    pub(crate) windows: SlotMap<WindowId, ()>,
}

pub(crate) struct PendingAsk {
    pub window: WindowId,
    pub scope: ScopeId,
    pub ask: Ask,
    pub done: AnswerCallback,
}

pub(crate) struct PendingService {
    pub window: WindowId,
    pub scope: ScopeId,
    pub done: ServiceCallback,
}

#[derive(Clone, Copy)]
pub(crate) struct FramePressureSignal(pub(crate) crate::runtime::ReadSignal<crate::model::frame_pacing::FrameBackpressure>);

pub struct AppRuntime {
    pub(crate) world: ReactiveWorld,
    pub(crate) frame_cycle: crate::runtime::telemetry::FrameCycleTimings,
    pub(crate) frame_telemetry_enabled: bool,
    pub(crate) modules: crate::runtime::module::ModuleRegistry,
    pub(crate) env: crate::runtime::env::EnvSignals,
    host_preferences: Option<SystemPreferences>,
    memory_pressure: MemoryPressure,
    memory_pressure_signal: Signal<MemoryPressure>,
    pub(crate) realtime_cache_budget: bool,
    frame_backpressure: Signal<crate::model::frame_pacing::FrameBackpressure>,
    pub(crate) windows: BTreeMap<WindowId, WindowRuntime>,
    pub(crate) tasks: TaskScheduler,
    pub(crate) media: MediaScheduler,
    text_stream_ready_at: Duration,
    text_stream_interval: Duration,
    default_frame_interval: Duration,
    text_stream_deadline: Option<Duration>,
    pub(crate) commands: AppCommands,
    pub(crate) routed: VecDeque<crate::runtime::cycle::Routed>,
    pub(crate) diagnostics: Vec<Diagnostic>,
    pub(crate) failed: bool,
    pub(crate) engine: EngineFactory,
    pub(crate) namespace: [u64; 2],
    pub(crate) asks: BTreeMap<u64, PendingAsk>,
    pub(crate) services: BTreeMap<u64, PendingService>,
    pub(crate) request_seq: u64,
    pub(crate) staged_host: Vec<HostCommand>,
    pub(crate) published_host: Vec<HostCommand>,
    pub(crate) menu_window: Option<WindowId>,
    pub(crate) pending_urls: VecDeque<crate::runtime::module::PendingUrl>,
    pub(crate) published_menus: Vec<Menu>,
    pub(crate) app_badge: Option<Arc<str>>,
    pub(crate) published_badge: Option<Arc<str>>,
    pub(crate) window_geometry: BTreeMap<String, WindowGeometry>,
    pub(crate) normal_window_geometry: BTreeMap<String, WindowGeometry>,
    state_schema: String,
}

impl AppRuntime {
    pub fn new(engine: impl Fn(WindowId, &WindowOptions) -> Box<dyn HostEngine> + 'static) -> Self {
        Self::with_namespace(TreeId::fresh_namespace(), engine)
    }

    pub fn with_namespace(namespace: [u64; 2], engine: impl Fn(WindowId, &WindowOptions) -> Box<dyn HostEngine> + 'static) -> Self {
        let mut world = ReactiveWorld::new();
        let env = crate::runtime::env::EnvSignals::install_root(&mut world.build(world.root_scope(), None));
        let memory_pressure_signal = world.build(world.root_scope(), None).signal(MemoryPressure::Normal);
        world.provide(world.root_scope(), crate::runtime::memory::PressureSignal(memory_pressure_signal.read_only()));
        let frame_backpressure = world.build(world.root_scope(), None).signal(crate::model::frame_pacing::FrameBackpressure::Normal);
        world.provide(world.root_scope(), FramePressureSignal(frame_backpressure.read_only()));
        let media = MediaScheduler::default();
        media.register_cache(&world.caches);
        Self {
            world,
            modules: crate::runtime::module::ModuleRegistry::default(),
            env,
            host_preferences: None,
            memory_pressure: MemoryPressure::Normal,
            memory_pressure_signal,
            realtime_cache_budget: false,
            frame_backpressure,
            frame_cycle: Default::default(),
            frame_telemetry_enabled: false,
            windows: BTreeMap::new(),
            tasks: TaskScheduler::new(),
            media,
            text_stream_ready_at: Duration::ZERO,
            text_stream_interval: DEFAULT_FRAME_INTERVAL,
            default_frame_interval: Duration::ZERO,
            text_stream_deadline: None,
            commands: AppCommands::default(),
            routed: VecDeque::new(),
            diagnostics: Vec::new(),
            failed: false,
            engine: Box::new(engine),
            namespace,
            asks: BTreeMap::new(),
            services: BTreeMap::new(),
            request_seq: 0,
            staged_host: Vec::new(),
            published_host: Vec::new(),
            menu_window: None,
            pending_urls: VecDeque::new(),
            published_menus: Vec::new(),
            app_badge: None,
            published_badge: None,
            window_geometry: BTreeMap::new(),
            normal_window_geometry: BTreeMap::new(),
            state_schema: String::new(),
        }
    }

    /// Installs the transport and decoder before opening the application's windows.
    pub fn set_media_loader(&mut self, loader: impl MediaLoader) {
        self.media.loader = Arc::new(loader);
    }

    /// Selects the worker mode for blocking tasks and retired application data.
    pub fn set_worker_pool(&mut self, workers: WorkerPool) {
        self.tasks.set_worker_pool(workers);
    }

    pub fn worker_pool(&self) -> WorkerPool {
        self.tasks.worker_pool()
    }

    /// Installs the optional public HTTP response cache.
    pub fn set_media_cache_backend(&mut self, backend: Arc<dyn MediaCacheBackend>) {
        self.media.disk_cache = Some(backend);
    }

    pub fn world(&self) -> &ReactiveWorld {
        &self.world
    }

    pub fn namespace(&self) -> [u64; 2] {
        self.namespace
    }

    pub fn cache_coordinator(&self) -> &Arc<crate::runtime::memory::CacheCoordinator> {
        &self.world.caches
    }

    /// Real-time hosts also cap ordinary eviction by CPU time.
    pub fn set_realtime_cache_budget(&mut self) {
        self.realtime_cache_budget = true;
    }

    pub fn set_frame_backpressure(&mut self, pressure: crate::model::frame_pacing::FrameBackpressure) {
        self.world.write(self.world.root_scope(), None).set_if_changed(self.frame_backpressure, pressure);
    }

    pub(crate) fn defer_frame_background_work(&mut self) -> bool {
        self.world.read().get(self.frame_backpressure).defer_background()
    }

    pub fn memory_pressure(&self) -> MemoryPressure {
        self.memory_pressure
    }

    /// Reclaim optional caches and mark mounted consumers for the next cycle.
    pub fn set_memory_pressure(&mut self, pressure: MemoryPressure) {
        self.memory_pressure = pressure;
        self.media.set_pressure(pressure);
        self.world.write(self.world.root_scope(), None).set_if_changed(self.memory_pressure_signal, pressure);
        if pressure != MemoryPressure::Normal {
            self.maintain_caches();
        }
    }

    pub(crate) fn maintain_caches(&self) {
        let workers = self.worker_pool();
        let defer_drop = |value| {
            if let Err(value) = workers.try_defer_drop(value) {
                drop(value);
            }
        };
        self.world.caches.trim(self.memory_pressure, self.realtime_cache_budget, workers.is_native().then_some(&defer_drop));
    }

    /// Supplies the current preferences before the first native or web window builds.
    pub fn set_system_preferences(&mut self, preferences: SystemPreferences) -> Result<(), AppError> {
        self.require_active()?;
        self.guarded(|app| app.update_system_preferences(preferences));
        self.run_cycle(None)?;
        Ok(())
    }

    #[doc(hidden)]
    pub fn host_system_preferences(&self) -> SystemPreferences {
        self.host_preferences.clone().unwrap_or_default()
    }

    pub(crate) fn host_color_scheme(&self) -> Option<crate::model::theme::ColorScheme> {
        self.host_preferences.as_ref().map(|preferences| preferences.color_scheme)
    }

    pub(crate) fn prefers_reduced_motion(&self) -> bool {
        self.host_preferences.as_ref().is_some_and(|preferences| preferences.reduced_motion)
    }

    pub(crate) fn update_system_preferences(&mut self, mut preferences: SystemPreferences) {
        if !preferences.text_scale.is_finite() || preferences.text_scale <= 0.0 {
            preferences.text_scale = 1.0;
        }
        preferences.glass_opacity = crate::model::theme::normalize_glass_opacity(preferences.glass_opacity);
        let previous = self.host_preferences.as_ref();
        if previous == Some(&preferences) {
            return;
        }
        let scheme_changed = previous.is_none_or(|previous| previous.color_scheme != preferences.color_scheme);
        for window in self.windows.values_mut() {
            if scheme_changed && window.options.presentation.theme.follows_system_color_scheme {
                window.pending_presentation.get_or_insert_with(|| window.options.presentation.clone());
            }
            window.set_style_preferences(&preferences);
            if previous.is_none_or(|previous| previous.reduced_motion != preferences.reduced_motion) {
                window.engine.set_reduced_motion(preferences.reduced_motion);
                window.force_project = true;
            }
        }
        self.env.update_preferences(&mut self.world.write(self.world.root_scope(), None), &preferences);
        self.host_preferences = Some(preferences);
    }

    pub fn is_failed(&self) -> bool {
        self.failed
    }
    pub fn now(&self) -> Duration {
        self.tasks.now()
    }

    pub fn next_deadline(&self) -> Option<Duration> {
        self.tasks
            .next_deadline()
            .into_iter()
            .chain(self.text_stream_deadline)
            .chain(self.windows.values().flat_map(|window| {
                [window.next_deadline, window.tooltip.deadline(), window.arbiter.gesture_deadline(), window.scroll_engine.deadline()]
                    .into_iter()
                    .flatten()
            }))
            .min()
    }

    pub(crate) fn coalesce_text_streams(&mut self, now: Duration) {
        self.text_stream_deadline = None;
        if !self.world.has_pending_text_stream() {
            return;
        }
        if now < self.text_stream_ready_at {
            self.text_stream_deadline = Some(self.text_stream_ready_at);
        } else if self.world.drain_text_streams() {
            // Respect the app clock in tests and publish at most once per frame.
            self.text_stream_ready_at = now.saturating_add(self.text_stream_interval);
        }
    }

    /// Shared text stream cadence, derived from the fastest known window cadence.
    pub fn frame_interval(&self) -> Duration {
        self.text_stream_interval
    }

    /// Default cadence for windows that have yet to receive a display cadence.
    pub fn host_frame_interval(&self) -> Duration {
        self.default_frame_interval
    }

    /// Sets the default cadence for simulated windows without a display cadence.
    pub fn set_frame_interval(&mut self, interval: Duration) {
        if interval.is_zero() || interval == self.default_frame_interval {
            return;
        }
        self.default_frame_interval = interval;
        for window in self.windows.values_mut().filter(|window| !window.has_host_frame_interval) {
            window.update_frame_interval(interval);
        }
        self.update_text_stream_interval();
    }

    fn update_text_stream_interval(&mut self) {
        let interval = self.windows.values().map(|window| window.frame_interval).filter(|interval| !interval.is_zero()).min();
        let interval = interval.unwrap_or(self.default_frame_interval);
        let interval = if interval.is_zero() { DEFAULT_FRAME_INTERVAL } else { interval };
        if interval != self.text_stream_interval {
            if self.text_stream_ready_at != Duration::ZERO {
                self.text_stream_ready_at = self.text_stream_ready_at.saturating_sub(self.text_stream_interval).saturating_add(interval);
                if self.text_stream_deadline.is_some() {
                    self.text_stream_deadline = Some(self.text_stream_ready_at);
                }
            }
            self.text_stream_interval = interval;
        }
    }

    pub fn set_wake(&mut self, wake: Option<Arc<dyn Fn() + Send + Sync>>) {
        self.tasks.set_wake(wake.clone());
        self.module_dispatcher().set_wake(wake);
    }

    pub fn take_host_commands(&mut self) -> Vec<HostCommand> {
        std::mem::take(&mut self.published_host)
    }

    /// Allow an embedded host to mount registered views while leaving its other commands for the caller.
    pub fn take_typed_native_commands(&mut self) -> Vec<(WindowId, TypedNativeCommand)> {
        self.published_host
            .extract_if(.., |command| matches!(command, HostCommand::TypedNativeCommand { .. }))
            .map(|command| match command {
                HostCommand::TypedNativeCommand { window, command } => (window, command),
                _ => unreachable!("selected typed native command"),
            })
            .collect()
    }

    pub fn shutdown(&mut self) {
        let ids: Vec<_> = self.windows.keys().copied().collect();
        for id in ids {
            self.remove_window(id);
        }
        self.world.dispose(self.world.root_scope());
        self.shutdown_modules();
        self.media.clear(&mut self.tasks);
        self.tasks.shutdown();
        self.commands.queued.clear();
        self.pending_urls.clear();
        self.failed = true;
        self.published_host.append(&mut self.staged_host);
    }

    pub(crate) fn cancel_platform_work(&mut self) {
        self.cancel_retired_module_work();
        self.asks.retain(|&id, pending| {
            if self.world.is_scope_alive(pending.scope) {
                return true;
            }
            self.staged_host.push(HostCommand::WithdrawAsk { window: pending.window, id: AskId(id) });
            false
        });
        self.services.retain(|_, pending| self.world.is_scope_alive(pending.scope));
    }

    pub fn dispatch(&mut self, window: WindowId, input: Input) -> Result<CycleReceipt, AppError> {
        self.run_cycle(Some((window, input)))
    }

    /// Routes launch and live URLs to the preferred window, the menu window or the first mounted
    /// window. URLs arriving before a window opens are delivered after its first projection.
    pub fn dispatch_system(&mut self, preferred: Option<WindowId>, event: SystemEvent) -> Result<CycleReceipt, AppError> {
        self.require_active()?;
        if let Some(window) = self.system_window(preferred) {
            return self.dispatch(window, Input::System(event));
        }
        match event {
            SystemEvent::OpenUrl(url) => {
                self.queue_open_url(preferred, url);
                Ok(CycleReceipt::default())
            }
            SystemEvent::MemoryPressure(pressure) => {
                self.guarded(|app| app.set_memory_pressure(pressure));
                self.run_cycle(None).map(|receipt| CycleReceipt { delivered: true, handled: true, ..receipt })
            }
        }
    }

    pub(crate) fn system_window(&self, preferred: Option<WindowId>) -> Option<WindowId> {
        preferred
            .filter(|window| self.windows.contains_key(window))
            .or_else(|| self.menu_window.filter(|window| self.windows.contains_key(window)))
            .or_else(|| self.windows.keys().next().copied())
    }

    pub fn settle(&mut self) -> Result<CycleReceipt, AppError> {
        self.run_cycle(None)
    }

    pub fn advance_to(&mut self, deadline: Duration) -> Result<CycleReceipt, AppError> {
        self.require_active()?;
        self.guarded(|app| app.tasks.advance_to(deadline));
        self.run_cycle(None)
    }

    /// Whether a native display update needs a logical cycle.
    pub fn has_host_work_at(&self, now: Duration) -> bool {
        self.next_deadline().is_some_and(|deadline| deadline <= now) || self.has_ready_host_work()
    }

    fn has_ready_host_work(&self) -> bool {
        self.tasks.has_ready()
            || self.has_module_messages()
            || self.has_module_requests()
            || self.world.has_pending_work()
            || self.text_stream_deadline.is_none() && self.world.has_pending_text_stream()
            || !self.commands.queued.is_empty()
            || !self.staged_host.is_empty()
            || self.windows.values().any(WindowRuntime::has_pending_work)
    }

    /// Advance the native host clock, entering a cycle only when runtime work is ready.
    pub fn advance_host_to(&mut self, now: Duration) -> Result<CycleReceipt, AppError> {
        self.require_active()?;
        let needs_cycle = self.guarded(|app| {
            let deadline_due = app.next_deadline().is_some_and(|deadline| deadline <= now);
            app.tasks.advance_to(now);
            deadline_due || app.has_ready_host_work()
        });
        if needs_cycle { self.run_cycle(None) } else { Ok(CycleReceipt::default()) }
    }

    pub fn build<R>(&mut self, f: impl FnOnce(&mut BuildCx<'_>) -> R) -> Result<R, AppError> {
        self.require_active()?;
        let scope = self.world.root_scope();
        let value = self.guarded(|app| {
            let mut cx = app.world.build(scope, None).with_tasks(app.tasks.spawner());
            f(&mut cx)
        });
        self.run_cycle(None)?;
        Ok(value)
    }

    pub fn update<R>(&mut self, window: Option<WindowId>, f: impl FnOnce(&mut WriteCx<'_>) -> R) -> Result<R, AppError> {
        self.require_active()?;
        let scope = match window {
            Some(id) => self.windows.get(&id).ok_or(AppError::UnknownWindow(id))?.scope,
            None => self.world.root_scope(),
        };
        let value = self.guarded(|app| {
            let mut cx = app.world.write(scope, window).with_tasks(app.tasks.spawner()).with_commands(&mut app.commands);
            cx.tree = window.and_then(|id| app.windows.get(&id)).map(|window| &window.tree);
            f(&mut cx)
        });
        self.run_cycle(None)?;
        Ok(value)
    }

    pub(crate) fn next_request(&mut self) -> u64 {
        self.request_seq = self.request_seq.checked_add(1).expect("platform request identity exhausted");
        self.request_seq
    }
}
