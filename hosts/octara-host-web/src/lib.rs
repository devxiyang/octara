//! Drives an Octara application in a browser element.
//!
//! The optional `webgpu` feature uses web-sys's WebGPU bindings. Set
//! `--cfg=web_sys_unstable_apis` in your Wasm target's Rust flags when building
//! an application outside this workspace.
#![cfg(all(target_arch = "wasm32", target_os = "unknown"))]

mod css;
mod dom;
mod drag_out;
mod driver;
mod edit;
mod engine;
mod events;
mod external_canvas;
mod gestures;
#[cfg(feature = "webgpu")]
mod gpu;
mod image;
mod measure;
mod media;
mod native;
mod navigation;
mod page;
mod preferences;
mod rich;
mod services;
mod undo;

pub use engine::DomEngine;
pub use external_canvas::WebCanvas;
#[cfg(feature = "webgpu")]
pub use gpu::{WebGpuPass, WebGpuPassEncoder, WebGpuRenderer, WebGpuRendererFactory};
pub use measure::MeasureMode;
#[cfg(feature = "webgpu")]
pub use web_sys;

use dom::DomHandle;
use edit::Editor;
use gestures::Gestures;
use js_sys::Array;
use native::NativeViews;
use navigation::{BrowserRoutes, HistoryBridge, location_event};
use octara::module::{HostLifecycleEvent, HostSurfaceKind};
use octara::runtime::cycle::{AppError, CycleReceipt};
use octara::runtime::engine::{HostEngine, ProjectError, ProjectFeedback};
use octara::runtime::{BuildCx, HostCommand, Input, RestartState, WindowId, WindowOptions, WriteCx};
use octara::tree::{NodeFlags, Tree, TreeDelta};
use octara::{App, AppDefinition, IntoView, Router, UrlSource};
use octara_core::model::capture::PaintReceipt;
use octara_core::model::geometry::{LayoutBox, Point, Size, WindowViewport};
use octara_core::model::identity::{NodeId, TargetGuard};
use octara_core::model::input::{Button, ContactTarget, DroppedFile, HostReply, InteractionEvent, Modifiers, PointerId, PointerKind};
use octara_core::model::semantic::{SemanticAction, SemanticSnapshot};
use octara_core::model::telemetry::FrameDisplayTick;
use octara_core::model::theme::ColorToken;
use octara_core::model::window::WindowGeometry;
use page::Page;
use services::Services;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use wasm_bindgen_futures::spawn_local;
use web_sys::{
    AddEventListenerOptions, Document, DragEvent, Element, Event, EventTarget, HtmlElement, MediaQueryList, MessageChannel, MessageEvent,
    MessagePort, MouseEvent, PageTransitionEvent, Performance, PointerEvent, PopStateEvent, ResizeObserver, ResizeObserverEntry,
    Window as Browser,
};

/// Owns one Octara window and its browser event sources. Dropping it unmounts the window.
pub struct WebApp(Rc<Driver>);

impl WebApp {
    /// Mounts a view into a connected browser element with a size defined by its page.
    pub fn mount<V: IntoView>(mount: HtmlElement, build: impl FnOnce(&mut BuildCx<'_>) -> V + 'static) -> Result<Self, JsValue> {
        Self::mount_with_options(mount, WindowOptions::default(), build)
    }

    /// Mounts a view with application window options and the element's browser viewport.
    pub fn mount_with_options<V: IntoView>(
        mount: HtmlElement,
        mut options: WindowOptions,
        build: impl FnOnce(&mut BuildCx<'_>) -> V + 'static,
    ) -> Result<Self, JsValue> {
        Self::start(mount, DomEngine::new, |app, viewport| {
            options.viewport = viewport;
            app.open_window(options, build).map(|_| ())
        })
    }

    /// Launches a shared single-window application definition, optionally restoring its persisted state.
    pub fn launch(mount: HtmlElement, definition: AppDefinition, restart: Option<RestartState>) -> Result<Self, JsValue> {
        Self::start(mount, DomEngine::new, |app, viewport| {
            definition.launch_with_window_options(app, restart, |options| options.viewport = viewport.clone()).map(|_| ())
        })
    }

    /// Launches an application with a backend for its local WebGPU canvases.
    #[cfg(feature = "webgpu")]
    pub fn launch_with_gpu_renderer(
        mount: HtmlElement,
        definition: AppDefinition,
        restart: Option<RestartState>,
        factory: WebGpuRendererFactory,
    ) -> Result<Self, JsValue> {
        Self::start(
            mount,
            |mount| DomEngine::with_gpu_renderer(mount, factory),
            |app, viewport| definition.launch_with_window_options(app, restart, |options| options.viewport = viewport.clone()).map(|_| ()),
        )
    }

    fn start(
        mount: HtmlElement,
        engine: impl FnOnce(HtmlElement) -> Result<DomEngine, JsValue>,
        open: impl FnOnce(&mut App, WindowViewport) -> Result<(), AppError>,
    ) -> Result<Self, JsValue> {
        let document = mount.owner_document().ok_or("Octara needs a browser document")?;
        let browser = document.default_view().ok_or("Octara needs a browser window")?;
        let clock = browser.performance().ok_or("Octara needs a browser monotonic clock")?;
        if !mount.is_connected() {
            return Err("the Octara mount element must be connected".into());
        }
        let clock_start = clock.now();
        let engine = engine(mount.clone())?.with_browser_display_ticks(clock_start);
        let dom = engine.dom();
        #[cfg(feature = "webgpu")]
        let gpu = engine.gpu();
        let channel = MessageChannel::new()?;
        let receiver = channel.port1();
        let sender = channel.port2();
        let pending = Arc::new(AtomicBool::new(false));
        let wake = {
            let sender = sender.clone();
            let pending = pending.clone();
            move || {
                if !pending.swap(true, Ordering::Relaxed) && sender.post_message(&JsValue::UNDEFINED).is_err() {
                    pending.store(false, Ordering::Relaxed);
                }
            }
        };
        let dark_mode = browser.match_media("(prefers-color-scheme: dark)")?;
        let reduced_motion = browser.match_media("(prefers-reduced-motion: reduce)")?;
        let reduced_transparency = browser.match_media("(prefers-reduced-transparency: reduce)")?;
        let high_contrast = browser.match_media("(prefers-contrast: more), (forced-colors: active)")?;
        let host = Self(Rc::new_cyclic(|owner: &std::rc::Weak<Driver>| {
            let weak = owner.clone();
            let on_wake = Closure::new(move |_: MessageEvent| {
                pending.store(false, Ordering::Relaxed);
                if let Some(driver) = weak.upgrade() {
                    driver.tick();
                }
            });
            receiver.set_onmessage(Some(on_wake.as_ref().unchecked_ref()));
            let weak = owner.clone();
            let on_alarm = Closure::new(move || {
                if let Some(driver) = weak.upgrade() {
                    driver.alarm.set(None);
                    driver.tick();
                }
            });
            let weak = owner.clone();
            let on_frame = Closure::new(move |timestamp: f64| {
                if let Some(driver) = weak.upgrade() {
                    driver.frame.set(None);
                    driver.tick_frame(timestamp);
                }
            });
            Driver {
                services: RefCell::new(Services::new(browser.clone(), document.clone(), mount.clone(), owner.clone())),
                page: Page::new(browser.clone(), owner.clone()),
                browser,
                document,
                mount,
                dom,
                #[cfg(feature = "webgpu")]
                gpu,
                clock_start,
                clock,
                app: RefCell::default(),
                window: Cell::default(),
                attached: Cell::default(),
                visible: Cell::default(),
                native_views: RefCell::default(),
                dark_mode,
                reduced_motion,
                reduced_transparency,
                high_contrast,
                refresh_preferences: Cell::default(),
                stopped: Cell::default(),
                editor: Editor::default(),
                pointer: Cell::default(),
                gestures: Gestures::default(),
                refresh: Cell::default(),
                history: RefCell::default(),
                listeners: RefCell::default(),
                resolution_watch: Cell::default(),
                resize: Cell::default(),
                alarm: Cell::default(),
                frame: Cell::default(),
                #[cfg(feature = "webgpu")]
                runtime_frame: Cell::default(),
                last_frame: Cell::default(),
                receiver,
                sender,
                _on_wake: on_wake,
                on_alarm,
                on_frame,
            }
        }));
        let window = {
            let mut slot = host.0.app.borrow_mut();
            let app = slot.insert(App::new({
                let engine = Cell::new(Some(engine));
                move |_, _| match engine.take() {
                    Some(engine) => Box::new(engine),
                    None => Box::new(ExtraWindow),
                }
            }));
            app.runtime_mut().set_module_host_kind(HostSurfaceKind::Web);
            app.runtime_mut().set_realtime_cache_budget();
            app.runtime_mut().set_media_loader(media::BrowserMediaLoader::new(host.0.document.base_uri()?));
            app.runtime_mut().set_wake(Some(Arc::new(wake)));
            app.runtime_mut().set_system_preferences(host.0.system_preferences()).map_err(js_error)?;
            open(app, host.0.viewport()).map_err(js_error)?;
            let mut windows = app.runtime().windows();
            let Some((&window, _)) = windows.next() else { return Err("an Octara web app needs one window".into()) };
            if windows.next().is_some() {
                return Err("an Octara web app owns one browser mount element".into());
            }
            window
        };
        host.0.window.set(Some(window));
        host.0.connect()?;
        host.0
            .cycle(|app, id| {
                app.runtime_mut().use_display_frames(id);
                app.runtime_mut().dispatch_lifecycle(HostLifecycleEvent::AppLaunched { files: Vec::new() })?;
                if app.runtime().window(id).is_none() {
                    return Ok(());
                }
                host.0.attached.set(true);
                app.runtime_mut().dispatch_lifecycle(HostLifecycleEvent::WindowAttached { window: id })?;
                if app.runtime().window(id).is_none() {
                    return Ok(());
                }
                location_event(app, id, host.0.browser.location().href().ok(), UrlSource::BrowserLocation)?;
                if app.runtime().window(id).is_none() {
                    return Ok(());
                }
                if !host.0.document.has_focus().unwrap_or(true) {
                    app.dispatch(id, Input::Interaction(InteractionEvent::WindowActive(false)))?;
                }
                host.0.set_visibility(app, !host.0.document.hidden())
            })
            .map_err(js_error)?;
        if !host.0.stopped.get() {
            host.0.schedule_frame();
        }
        Ok(host)
    }

    pub fn window_id(&self) -> WindowId {
        self.0.window.get().expect("a mounted web application has a window identity")
    }

    /// Returns the latest outcomes of committed author paint sites.
    pub fn paint_receipts(&self) -> Vec<PaintReceipt> {
        self.0.dom.paint_receipts()
    }

    pub fn with_app<R>(&self, read: impl FnOnce(&App) -> R) -> Option<R> {
        let slot = self.0.app.try_borrow().ok()?;
        let app = slot.as_ref()?;
        let value = read(app);
        // A Window handle can register a new close guard without running a cycle.
        let watching = self.0.window.get().is_some_and(|id| app.runtime().has_window_close_request(id));
        drop(slot);
        self.0.watch_page_close(watching);
        Some(value)
    }

    pub fn update<R>(&self, write: impl FnOnce(&mut WriteCx<'_>) -> R) -> Result<R, AppError> {
        self.0.cycle(|app, id| app.update_window(id, write))
    }

    pub fn dispatch(&self, input: Input) -> Result<CycleReceipt, AppError> {
        self.0.cycle(|app, id| app.dispatch(id, input))
    }

    /// Pull the same semantic outline as a native or terminal Octara window.
    pub fn semantic_snapshot(&self) -> Option<SemanticSnapshot> {
        let mut slot = self.0.app.try_borrow_mut().ok()?;
        slot.as_mut()?.semantic_snapshot(self.0.window.get()?)
    }

    /// Deliver a semantic action against an observed target guard.
    pub fn dispatch_semantic(&self, target: TargetGuard, action: SemanticAction) -> Result<CycleReceipt, AppError> {
        self.dispatch(Input::Host(HostReply::SemanticAction { target, action }))
    }

    /// Enables collection for subsequent DOM projections and animation callbacks.
    pub fn enable_frame_telemetry(&self) -> Result<(), AppError> {
        let mut slot = self.0.app.try_borrow_mut().map_err(|_| AppError::AppFailed)?;
        slot.as_mut().ok_or(AppError::AppFailed)?.runtime_mut().enable_frame_telemetry();
        Ok(())
    }

    /// Synchronizes the mounted router with browser URLs and same-document history.
    /// This binding owns the history state for the lifetime of this web application.
    pub fn bind_history<R: Clone + 'static>(&self, router: Router<R>) -> Result<(), JsValue> {
        if self.0.history.borrow().is_some() {
            return Err("Octara already owns this web application's history".into());
        }
        let mut history = BrowserRoutes::new(&self.0.browser, router)?;
        self.with_app(|app| history.seed(app)).ok_or("the Octara web app is unavailable")??;
        self.0.history.replace(Some(Box::new(history)));
        Ok(())
    }

    pub fn viewport(&self) -> WindowViewport {
        self.0.viewport()
    }

    pub fn set_measure_mode(&self, mode: MeasureMode) {
        self.0.dom.set_measure_mode(mode);
        self.refresh();
    }

    /// Schedules a layout refresh after changes made outside the Octara tree.
    pub fn refresh(&self) {
        self.0.dom.request_full_measure();
        self.0.refresh.set(true);
        self.0.schedule_frame();
    }
}

impl Drop for WebApp {
    fn drop(&mut self) {
        self.0.stop();
    }
}

struct Driver {
    browser: Browser,
    document: Document,
    mount: HtmlElement,
    dom: DomHandle,
    #[cfg(feature = "webgpu")]
    gpu: std::rc::Weak<crate::gpu::Canvases>,
    services: RefCell<Services>,
    page: Page,
    clock: Performance,
    clock_start: f64,
    app: RefCell<Option<App>>,
    window: Cell<Option<WindowId>>,
    attached: Cell<bool>,
    visible: Cell<Option<bool>>,
    native_views: RefCell<NativeViews>,
    dark_mode: Option<MediaQueryList>,
    reduced_motion: Option<MediaQueryList>,
    reduced_transparency: Option<MediaQueryList>,
    high_contrast: Option<MediaQueryList>,
    refresh_preferences: Cell<bool>,
    stopped: Cell<bool>,
    editor: Editor,
    pointer: Cell<Option<PointerId>>,
    gestures: Gestures,
    refresh: Cell<bool>,
    history: RefCell<Option<Box<dyn HistoryBridge>>>,
    listeners: RefCell<Vec<Listener>>,
    resolution_watch: Cell<Option<Listener>>,
    resize: Cell<Option<Resize>>,
    alarm: Cell<Option<(Duration, i32)>>,
    frame: Cell<Option<i32>>,
    #[cfg(feature = "webgpu")]
    runtime_frame: Cell<bool>,
    last_frame: Cell<Option<f64>>,
    receiver: MessagePort,
    sender: MessagePort,
    _on_wake: Closure<dyn FnMut(MessageEvent)>,
    on_alarm: Closure<dyn FnMut()>,
    on_frame: Closure<dyn FnMut(f64)>,
}

fn modifiers(shift: bool, ctrl: bool, alt: bool, meta: bool) -> Modifiers {
    let mut modifiers = Modifiers::empty();
    modifiers.set(Modifiers::SHIFT, shift);
    modifiers.set(Modifiers::CTRL, ctrl);
    modifiers.set(Modifiers::ALT, alt);
    modifiers.set(Modifiers::META, meta);
    modifiers
}

fn event_element(event: &Event) -> Option<Element> {
    event.target()?.dyn_into().ok()
}

fn js_error(error: impl std::fmt::Display) -> JsValue {
    JsValue::from_str(&error.to_string())
}

struct Listener {
    target: EventTarget,
    name: &'static str,
    capture: bool,
    callback: Closure<dyn Fn(Event)>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self.target.remove_event_listener_with_callback_and_bool(self.name, self.callback.as_ref().unchecked_ref(), self.capture);
    }
}

struct Resize {
    observer: ResizeObserver,
    text_scale_probe: HtmlElement,
    _callback: Closure<dyn FnMut(Array)>,
}

impl Drop for Resize {
    fn drop(&mut self) {
        self.observer.disconnect();
        self.text_scale_probe.remove();
    }
}

struct ExtraWindow;

impl HostEngine for ExtraWindow {
    fn project(&mut self, _: &Tree, _: &TreeDelta, _: WindowViewport, _: f64) -> Result<ProjectFeedback, ProjectError> {
        Err(ProjectError("a web app owns one browser mount element".into()))
    }
    fn commit(&mut self, _: &mut Tree, _: WindowViewport, _: std::time::Duration) -> octara::runtime::CommitOutput {
        unreachable!("an extra browser window cannot publish a projection")
    }
    fn rollback(&mut self) {}
    fn hit_test(&self, _: &Tree, _: Point) -> Option<ContactTarget> {
        None
    }
    fn geometry(&self, _: NodeId) -> Option<LayoutBox> {
        None
    }
}
