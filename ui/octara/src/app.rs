//! Application and window entry points for author-built views.

use crate::view::{IntoView, View, WindowTooltipLayer};
use octara_core::model::ask::Menu;
use octara_core::model::input::Chord;
use octara_core::model::system::SystemEvent;
use octara_core::model::theme::Theme;
use octara_core::model::window::{StatusBarStyle, WindowLevel, WindowMaterial, WindowPresentation};
use octara_core::runtime::cycle::{AppError, CycleReceipt};
use octara_core::runtime::media::MediaCacheBackend;
use octara_core::runtime::{
    AppRuntime, BuildCx, HostEngine, Input, MountCx, ReadCx, RestartState, WindowId, WindowOptions, WindowRuntime, WriteCx,
};
use std::sync::Arc;
use std::time::Duration;

pub struct App {
    runtime: AppRuntime,
}

impl App {
    pub fn new(engine: impl Fn(WindowId, &WindowOptions) -> Box<dyn HostEngine> + 'static) -> Self {
        Self { runtime: AppRuntime::new(engine) }
    }

    pub fn with_namespace(namespace: [u64; 2], engine: impl Fn(WindowId, &WindowOptions) -> Box<dyn HostEngine> + 'static) -> Self {
        Self { runtime: AppRuntime::with_namespace(namespace, engine) }
    }

    pub fn runtime(&self) -> &AppRuntime {
        &self.runtime
    }
    pub fn runtime_mut(&mut self) -> &mut AppRuntime {
        &mut self.runtime
    }

    pub fn open_window<V: IntoView>(
        &mut self,
        options: WindowOptions,
        build: impl FnOnce(&mut BuildCx<'_>) -> V + 'static,
    ) -> Result<WindowId, AppError> {
        self.runtime.open_window(options, move |mount| {
            mount_view(mount, build);
            WindowTooltipLayer::default().mount(mount);
        })
    }

    pub fn window(&self, id: WindowId) -> Option<Window<'_>> {
        self.runtime.window(id).map(Window)
    }

    /// Pull a compact, host-independent view of the window's semantics.
    pub fn semantic_snapshot(&mut self, id: WindowId) -> Option<crate::SemanticSnapshot> {
        self.runtime.semantic_snapshot(id)
    }

    pub fn close_window(&mut self, id: WindowId) -> Result<(), AppError> {
        self.runtime.close_window(id)
    }

    pub fn build<R>(&mut self, build: impl FnOnce(&mut BuildCx<'_>) -> R) -> Result<R, AppError> {
        self.runtime.build(build)
    }

    pub fn update<R>(&mut self, update: impl FnOnce(&mut WriteCx<'_>) -> R) -> Result<R, AppError> {
        self.runtime.update(None, update)
    }

    pub fn update_window<R>(&mut self, id: WindowId, update: impl FnOnce(&mut WriteCx<'_>) -> R) -> Result<R, AppError> {
        self.runtime.update(Some(id), update)
    }

    pub fn dispatch(&mut self, id: WindowId, input: Input) -> Result<CycleReceipt, AppError> {
        self.runtime.dispatch(id, input)
    }

    pub fn dispatch_system(&mut self, preferred: Option<WindowId>, event: SystemEvent) -> Result<CycleReceipt, AppError> {
        self.runtime.dispatch_system(preferred, event)
    }

    pub fn advance_to(&mut self, time: Duration) -> Result<CycleReceipt, AppError> {
        self.runtime.advance_to(time)
    }

    pub fn export_persisted(&self) -> RestartState {
        self.runtime.export_persisted()
    }

    /// Snapshot this debug application for the development restart loop.
    #[cfg(debug_assertions)]
    pub fn export_dev_restart(&self) -> RestartState {
        self.runtime.export_dev_restart()
    }

    pub fn import_persisted(&mut self, state: RestartState) -> bool {
        self.runtime.import_persisted(state)
    }

    pub fn shutdown(&mut self) {
        self.runtime.shutdown();
    }
}

pub struct Window<'a>(&'a WindowRuntime);

impl<'a> Window<'a> {
    pub fn id(&self) -> WindowId {
        self.0.id()
    }
    pub fn runtime(&self) -> &'a WindowRuntime {
        self.0
    }

    pub fn presentation(&self) -> &'a WindowPresentation {
        self.0.presentation()
    }

    /// Return true to allow a host close request or false to keep the window open.
    /// A deferred action can close the window with `WriteCx::close_window`.
    pub fn on_close_request(&self, run: impl Fn(&mut WriteCx<'_>) -> bool + 'static) {
        self.0.on_close_request(run);
    }
}

type Startup = Box<dyn FnOnce(&mut App) -> Result<(), AppError>>;

#[derive(Default)]
pub struct AppDefinition {
    state_schema: String,
    startup: Option<Startup>,
    windows: Vec<WindowDefinition>,
    media_cache: Option<Arc<dyn MediaCacheBackend>>,
    modules: Vec<Box<dyn crate::module::OctaraModule>>,
}

/// An application whose modules and persisted state are ready to mount windows.
#[doc(hidden)]
pub struct PreparedApp {
    owner: crate::module::ModuleDispatcher,
    startup: Option<Startup>,
    windows: Vec<WindowDefinition>,
    #[cfg(debug_assertions)]
    dev_restart: Option<Box<octara_core::runtime::app::DevRestartState>>,
}

impl AppDefinition {
    pub fn new() -> Self {
        Self::default()
    }

    /// Install a module before application startup and window construction.
    pub fn with_module(mut self, module: impl crate::module::OctaraModule) -> Self {
        self.modules.push(Box::new(module));
        self
    }

    pub fn state_schema(mut self, schema: impl Into<String>) -> Self {
        self.state_schema = schema.into();
        self
    }

    pub fn startup(mut self, startup: impl FnOnce(&mut App) -> Result<(), AppError> + 'static) -> Self {
        self.startup = Some(Box::new(startup));
        self
    }

    pub fn window(mut self, window: WindowDefinition) -> Self {
        self.windows.push(window);
        self
    }

    /// Decorate the windows already declared on this application.
    pub fn map_windows(mut self, map: impl FnMut(WindowDefinition) -> WindowDefinition) -> Self {
        self.windows = self.windows.into_iter().map(map).collect();
        self
    }

    pub fn with_media_cache_backend(mut self, backend: Arc<dyn MediaCacheBackend>) -> Self {
        self.media_cache = Some(backend);
        self
    }

    pub fn launch(self, app: &mut App, restart: Option<RestartState>) -> Result<Vec<WindowId>, AppError> {
        self.launch_with_window_options(app, restart, |_| {})
    }

    /// Launch with host overrides applied before each declared window builds its view.
    pub fn launch_with_window_options(
        self,
        app: &mut App,
        restart: Option<RestartState>,
        configure: impl FnMut(&mut WindowOptions),
    ) -> Result<Vec<WindowId>, AppError> {
        self.prepare(app, restart)?.mount(app, configure)
    }

    /// Install modules before platform launch completes, so platform delegates
    /// can accept cold-start callbacks before the first window is available.
    #[doc(hidden)]
    pub fn prepare(self, app: &mut App, restart: Option<RestartState>) -> Result<PreparedApp, AppError> {
        app.runtime.set_state_schema(self.state_schema);
        if let Some(backend) = self.media_cache {
            app.runtime.set_media_cache_backend(backend);
        }
        #[cfg(debug_assertions)]
        let dev_restart = restart.and_then(|restart| app.runtime.prepare_dev_restart(restart));
        #[cfg(not(debug_assertions))]
        if let Some(restart) = restart {
            app.import_persisted(restart);
        }
        app.runtime.install_modules(self.modules)?;
        Ok(PreparedApp {
            owner: app.runtime.module_dispatcher(),
            startup: self.startup,
            windows: self.windows,
            #[cfg(debug_assertions)]
            dev_restart,
        })
    }
}

impl PreparedApp {
    /// Run application startup and mount the declared windows.
    pub fn mount(self, app: &mut App, mut configure: impl FnMut(&mut WindowOptions)) -> Result<Vec<WindowId>, AppError> {
        if !self.owner.is_same_app(&app.runtime.module_dispatcher()) {
            return Err(AppError::PreparedAppMismatch);
        }
        if let Some(startup) = self.startup {
            startup(app)?;
        }
        let windows = self
            .windows
            .into_iter()
            .map(|mut window| {
                configure(&mut window.options);
                let WindowDefinition { options, root, declarations, tooltip } = window;
                app.runtime.open_window(options, move |mount| {
                    if !declarations.is_empty() {
                        mount.build(|build| {
                            for declare in declarations {
                                declare(build);
                            }
                        });
                    }
                    mount_view(mount, root);
                    if let Some(tooltip) = tooltip {
                        tooltip.mount(mount);
                    }
                })
            })
            .collect::<Result<_, _>>()?;
        #[cfg(debug_assertions)]
        if let Some(restart) = self.dev_restart {
            app.runtime.apply_dev_restart(*restart)?;
        }
        Ok(windows)
    }
}

type Declare = Box<dyn FnOnce(&mut BuildCx<'_>)>;
type BuildView = Box<dyn FnOnce(&mut BuildCx<'_>) -> View>;

pub struct WindowDefinition {
    options: WindowOptions,
    root: BuildView,
    declarations: Vec<Declare>,
    tooltip: Option<WindowTooltipLayer>,
}

impl WindowDefinition {
    pub fn new<V: IntoView>(options: WindowOptions, build: impl FnOnce(&mut BuildCx<'_>) -> V + 'static) -> Self {
        Self {
            options,
            root: Box::new(move |cx| build(cx).into_view()),
            declarations: Vec::new(),
            tooltip: Some(WindowTooltipLayer::default()),
        }
    }

    /// Replace the shared tooltip renderer or disable the automatic layer with `None`.
    pub fn tooltip_layer(mut self, layer: Option<WindowTooltipLayer>) -> Self {
        self.tooltip = layer;
        self
    }

    /// Mount an additional view after the window's primary view under the same root.
    /// Use an out-of-flow view to leave the primary view's layout untouched.
    pub fn with_layer<V: IntoView>(mut self, build: impl FnOnce(&mut BuildCx<'_>) -> V + 'static) -> Self {
        let root = self.root;
        self.root = Box::new(move |cx| View::fragment([root(cx), build(cx).into_view()]));
        self
    }

    /// Add reactive menus to this window's root scope before building its view.
    pub fn menus(mut self, source: impl FnMut(&mut ReadCx<'_>) -> Vec<Menu> + 'static) -> Self {
        self.declarations.push(Box::new(move |build| build.menus(source)));
        self
    }

    /// Bind the complete presentation to reactive state in this window's root scope.
    pub fn presentation_with(mut self, source: impl FnMut(&mut ReadCx<'_>) -> WindowPresentation + 'static) -> Self {
        self.declarations.push(Box::new(move |build| build.bind_window_presentation(source)));
        self
    }

    /// Bind the window title to reactive state.
    pub fn title_with<T>(mut self, source: impl FnMut(&mut ReadCx<'_>) -> T + 'static) -> Self
    where
        T: Into<Arc<str>> + Clone + PartialEq + 'static,
    {
        self.declarations.push(Box::new(move |build| build.bind_window_title(source)));
        self
    }

    /// Bind the window theme to reactive state.
    pub fn theme_with(mut self, source: impl FnMut(&mut ReadCx<'_>) -> Theme + 'static) -> Self {
        self.declarations.push(Box::new(move |build| build.bind_window_theme(source)));
        self
    }

    /// Bind the window material to reactive state.
    pub fn material_with(mut self, source: impl FnMut(&mut ReadCx<'_>) -> WindowMaterial + 'static) -> Self {
        self.declarations.push(Box::new(move |build| build.bind_window_material(source)));
        self
    }

    /// Bind the iOS status bar style to reactive state.
    pub fn status_bar_with(mut self, source: impl FnMut(&mut ReadCx<'_>) -> StatusBarStyle + 'static) -> Self {
        self.declarations.push(Box::new(move |build| build.bind_window_status_bar(source)));
        self
    }

    /// Bind the desktop stacking priority to reactive state.
    pub fn level_with(mut self, source: impl FnMut(&mut ReadCx<'_>) -> WindowLevel + 'static) -> Self {
        self.declarations.push(Box::new(move |build| build.bind_window_level(source)));
        self
    }

    /// Register a shortcut in this window's root scope.
    pub fn on_chord(mut self, chord: Chord, run: impl Fn(&mut WriteCx<'_>) + 'static) -> Self {
        self.declarations.push(Box::new(move |build| build.on_chord(chord, run)));
        self
    }

    /// Intercept host close requests for this window. Return true to allow closing.
    pub fn on_close_request(mut self, run: impl Fn(&mut WriteCx<'_>) -> bool + 'static) -> Self {
        self.declarations.push(Box::new(move |build| build.on_close_request(run)));
        self
    }
}

/// Open another window from an event, watch or task write context.
pub trait WindowActions {
    fn open_window<V: IntoView>(&mut self, options: WindowOptions, build: impl FnOnce(&mut BuildCx<'_>) -> V + 'static) -> WindowId;
}

impl WindowActions for WriteCx<'_> {
    fn open_window<V: IntoView>(&mut self, options: WindowOptions, build: impl FnOnce(&mut BuildCx<'_>) -> V + 'static) -> WindowId {
        self.request_window(options, move |mount| {
            mount_view(mount, build);
            WindowTooltipLayer::default().mount(mount);
        })
    }
}

fn mount_view<V: IntoView>(mount: &mut MountCx<'_>, build: impl FnOnce(&mut BuildCx<'_>) -> V) {
    let root = mount.root();
    let view = mount.build(build).into_view();
    view.mount(mount, root, 0);
}
