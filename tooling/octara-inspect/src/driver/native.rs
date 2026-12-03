use octara::{
    App, AppError,
    module::{HostSurface, HostSurfaceKind, NativeViewMounts},
    runtime::{Input, WindowRuntime, cycle::WINDOW_ROUNDS},
};
use octara_core::model::{
    identity::{NativeId, WindowId},
    input::HostReply,
    native::NativeChange,
};
use octara_pipeline::{NativeEngine, NativeEngineConfig};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct NativeHost {
    window_ids: Vec<WindowId>,
    windows: BTreeMap<WindowId, WindowViews>,
}

#[derive(Default)]
struct WindowViews {
    mounts: NativeViewMounts,
    changes: Vec<NativeChange>,
    frame: Option<u64>,
}

impl NativeHost {
    pub(super) fn engine_factory(
        config: NativeEngineConfig,
    ) -> impl Fn(WindowId, &octara::WindowOptions) -> Box<dyn octara::HostEngine> + 'static + use<> {
        move |_, _| Box::new(NativeEngine::new(config).with_telemetry_backend(octara_core::model::telemetry::FrameBackend::DstHeadless))
    }

    pub(super) fn sync(&mut self, app: &mut App) -> Result<(), AppError> {
        for _ in 0..WINDOW_ROUNDS {
            if !self.sync_frame(app)? {
                return Ok(());
            }
        }
        Err(AppError::LayoutLoop)
    }

    fn sync_frame(&mut self, app: &mut App) -> Result<bool, AppError> {
        let runtime = app.runtime_mut();
        self.windows.retain(|&id, _| runtime.window(id).is_some());
        self.window_ids.clear();
        self.window_ids.extend(runtime.windows().map(|(&id, _)| id));
        let dispatcher = runtime.module_dispatcher();
        let mut replies = Vec::new();
        let mut called_view = false;
        for &id in &self.window_ids {
            let Some(number) = runtime
                .window(id)
                .and_then(|window| window.host_engine::<NativeEngine>())
                .and_then(NativeEngine::latest)
                .map(|frame| frame.number)
            else {
                continue;
            };
            let views = self.windows.entry(id).or_default();
            if views.frame == Some(number) {
                continue;
            }
            views.frame = Some(number);
            let surface = HostSurface::new(HostSurfaceKind::Headless, Some(id));
            runtime.with_host_engine_mut::<NativeEngine, _>(id, |_, engine| engine.take_native_changes(&mut views.changes));
            for change in views.changes.drain(..) {
                let needs_settle = match &change {
                    NativeChange::Create { .. } | NativeChange::Update { .. } => true,
                    NativeChange::Destroy { id } => views.mounts.contains(*id),
                    NativeChange::Place { placements } => placements.iter().any(|placement| views.mounts.contains(placement.id)),
                };
                match views.mounts.apply_change(&change, surface, runtime.native_views_mut(), &dispatcher) {
                    Ok(()) => called_view |= needs_settle,
                    Err(error) => runtime.report_native_view_mount_error(&error),
                }
            }
            let window = runtime.window(id).expect("live headless window");
            replies.extend(views.live_replies(window).map(|reply| (id, reply)));
            let frame = window.host_engine::<NativeEngine>().and_then(NativeEngine::latest).expect("settled native frame");
            for request in &frame.measurements {
                if views.mounts.contains(request.ticket.id()) {
                    called_view = true;
                    if let Some(size) = views.mounts.measure(request) {
                        replies.push((id, HostReply::NativeMeasurement { ticket: request.ticket, size }));
                    }
                }
            }
        }
        for (window, command) in runtime.take_typed_native_commands() {
            if let Some(views) = self.windows.get_mut(&window) {
                called_view |= views.mounts.command(command, &dispatcher);
            }
        }
        if replies.is_empty() && called_view {
            runtime.settle()?;
        }
        let feedback = !replies.is_empty();
        for (window, reply) in replies {
            if runtime.window(window).is_some() {
                runtime.dispatch(window, Input::Host(reply))?;
            }
        }
        Ok(feedback || called_view)
    }
}

impl WindowViews {
    fn live_replies<'a>(&'a self, window: &'a WindowRuntime) -> impl Iterator<Item = HostReply> + 'a {
        let tree = window.tree();
        tree.native_nodes().filter_map(|node| {
            let native = tree.native(node)?;
            native.props.as_ref()?;
            let live = self.mounts.contains(NativeId::from(node));
            (live != native.live).then(|| HostReply::NativeLive { target: tree.guard(node), live })
        })
    }
}
