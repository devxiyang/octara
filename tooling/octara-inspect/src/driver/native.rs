use octara::{
    App, AppError,
    module::{HostSurface, HostSurfaceKind, NativeViewMounts},
    runtime::{Input, WindowRuntime, cycle::WINDOW_ROUNDS},
};
use octara_core::model::{
    capture::PaintSample,
    identity::{FrameStamp, NativeId, WindowId},
    input::HostReply,
    native::{NativeChange, NativePlacement},
    telemetry::{CpuTimer, FrameTelemetry},
};
use octara_core::{runtime::ProjectError, tree::Tree};
use octara_pipeline::{EmitError, NativeEngine, NativeEngineConfig, SampleError, SampleStamp, SampledFrame};
use octara_render::frame::assets::GlyphRequest;
use octara_render::frame::{
    CurveSpaceId, FrameView, FrameWriter, NullFrameWriter, RamFrame, RamFrameWriter,
    assets::{
        AssetError, AssetResolver, CpuAssetResolver, CurveBinding, CurveChunk, FontInstanceKey, FrameAssets, GlyphBinding,
        ImageBindingSource,
    },
};
use std::{collections::BTreeMap, sync::Arc, time::Duration};

#[derive(Default)]
pub(super) struct NativeHost {
    window_ids: Vec<WindowId>,
    windows: BTreeMap<WindowId, WindowViews>,
    keep_ram_frames: bool,
}

#[derive(Default)]
struct WindowViews {
    mounts: NativeViewMounts,
    changes: Vec<NativeChange>,
    sample: Option<SampleStamp>,
    submitted: u64,
    deadline: Option<Duration>,
    placements: Vec<NativePlacement>,
    ram_frame: Option<(RamFrame, FrameAssets)>,
}

impl NativeHost {
    pub(super) fn engine_factory(
        config: NativeEngineConfig,
    ) -> impl Fn(WindowId, &octara::WindowOptions) -> Box<dyn octara::HostEngine> + 'static + use<> {
        move |_, _| Box::new(NativeEngine::new(config).with_telemetry_backend(octara_core::model::telemetry::FrameBackend::DstHeadless))
    }

    pub(super) fn keep_ram_frames(&mut self) {
        self.keep_ram_frames = true;
    }

    pub(super) fn ram_frame(&self, id: WindowId) -> Option<(FrameView<'_>, &FrameAssets)> {
        let (frame, assets) = self.windows.get(&id)?.ram_frame.as_ref()?;
        Some((frame.view(), assets))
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
        let now = runtime.now();
        let keep_ram_frames = self.keep_ram_frames;
        let mut replies = Vec::new();
        let mut called_view = false;
        for &id in &self.window_ids {
            let views = self.windows.entry(id).or_default();
            let telemetry = runtime.window(id).and_then(WindowRuntime::frame_telemetry).cloned();
            let sampled = runtime
                .with_host_engine_mut::<NativeEngine, _>(id, |tree, engine| {
                    views.sample_frame(id, tree, engine, now, keep_ram_frames, telemetry.as_ref())
                })
                .transpose()?
                .flatten();
            let Some((placements, committed)) = sampled else { continue };
            let surface = HostSurface::new(HostSurfaceKind::Headless, Some(id));
            for change in views.changes.drain(..) {
                let needs_settle = match &change {
                    NativeChange::Create { .. } | NativeChange::Update { .. } => true,
                    NativeChange::Destroy { id } => views.mounts.contains(*id),
                    NativeChange::Place { .. } => continue,
                };
                match views.mounts.apply_change(&change, surface, runtime.native_views_mut(), &dispatcher) {
                    Ok(()) => called_view |= needs_settle,
                    Err(error) => runtime.report_native_view_mount_error(&error),
                }
            }
            for placement in &placements {
                if views.mounts.contains(placement.id)
                    && views
                        .placements
                        .binary_search_by_key(&placement.id.node(), |entry| entry.id.node())
                        .ok()
                        .is_none_or(|index| &views.placements[index] != placement)
                {
                    views.mounts.place(placement);
                    called_view = true;
                }
            }
            views.placements = placements;
            if !committed {
                continue;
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
    fn sample_frame(
        &mut self,
        id: WindowId,
        tree: &Tree,
        engine: &mut NativeEngine,
        now: Duration,
        keep_ram: bool,
        telemetry: Option<&FrameTelemetry>,
    ) -> Result<Option<(Vec<NativePlacement>, bool)>, AppError> {
        let Some(frame) = engine.latest() else { return Ok(None) };
        let committed = self.sample.is_none_or(|sample| sample.native_revision != frame.number);
        let tick = self.deadline.is_some_and(|deadline| deadline <= now) && self.sample.is_some_and(|sample| sample.sampled_at < now);
        if !committed && !tick && (!keep_ram || self.ram_frame.is_some()) {
            return Ok(None);
        }
        let paint = telemetry.filter(|_| committed).map(|history| (history, CpuTimer::start(), engine.drawings_compiled()));
        let sample = engine.sample(tree, frame.viewport.clone(), now).map_err(|error| project_error(id, error))?;
        let ram_frame = emit(&sample, keep_ram).map_err(|error| project_error(id, error))?;
        let paint = paint.map(|(history, timer, before)| (history, timer.elapsed(), before));
        let sample_stamp = sample.stamp;
        let deadline = sample.next_deadline();
        let frame = self.submitted.checked_add(1).ok_or_else(|| project_error(id, "headless frame counter exhausted"))?;
        let stamp = FrameStamp {
            tree: sample_stamp.tree,
            frame,
            surface_generation: 1,
            device_generation: 1,
            native_rev: sample_stamp.native_revision,
            epoch: sample_stamp.epoch,
            sample: PaintSample { revision: sample_stamp.native_revision, sampled_at: sample_stamp.sampled_at },
        };
        let placements = sample.placement_plan.placements.clone();
        let publication = sample.into_publication();
        if !engine.install_submitted(stamp, publication) {
            return Err(project_error(id, "the sampled headless frame was not accepted"));
        }
        self.submitted = frame;
        if let Some((history, duration, before)) = paint {
            let drawings_compiled = engine.drawings_compiled().saturating_sub(before);
            history.record_headless_paint(sample_stamp.native_revision, duration, drawings_compiled);
        }
        self.ram_frame = ram_frame;
        self.sample = Some(sample_stamp);
        self.deadline = deadline;
        if committed {
            engine.take_native_changes(&mut self.changes);
        }
        Ok(Some((placements, committed)))
    }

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

pub(super) fn with_sampled_frame<R>(app: &mut App, id: WindowId, read: impl FnOnce(&SampledFrame<'_>) -> R) -> Result<R, AppError> {
    let now = app.runtime().now();
    with_sampled_frame_at(app, id, now, read)
}

pub(super) fn with_sampled_frame_at<R>(
    app: &mut App,
    id: WindowId,
    sampled_at: Duration,
    read: impl FnOnce(&SampledFrame<'_>) -> R,
) -> Result<R, AppError> {
    app.runtime_mut()
        .with_host_engine_mut::<NativeEngine, _>(id, |tree, engine| {
            let viewport = engine.latest().ok_or(SampleError::Uncommitted)?.viewport.clone();
            engine.sample_capture(tree, viewport, sampled_at).map(|sample| read(&sample))
        })
        .ok_or(AppError::UnknownWindow(id))?
        .map_err(|error| project_error(id, error))
}

fn project_error(window: WindowId, error: impl std::fmt::Display) -> AppError {
    AppError::Project { window, error: ProjectError(error.to_string()) }
}

fn emit(sample: &SampledFrame<'_>, keep_ram: bool) -> Result<Option<(RamFrame, FrameAssets)>, EmitError> {
    let extent = sample.viewport_px();
    let scale = sample.viewport.scale;
    if keep_ram {
        let mut writer = RamFrameWriter::new(extent, scale);
        let mut resolver = CpuAssetResolver::default();
        sample.emit(&mut writer, &mut resolver)?;
        Ok(Some((writer.finish()?, resolver.finish())))
    } else {
        let mut writer = NullFrameWriter::new(extent, scale);
        sample.emit(&mut writer, &mut LogicAssets)?;
        writer.seal()?;
        Ok(None)
    }
}

/// Reserves no image memory or glyph outlines while validating logical frame emission.
struct LogicAssets;

impl AssetResolver for LogicAssets {
    fn resolve_glyph(&mut self, _: &FontInstanceKey, _: GlyphRequest) -> Result<GlyphBinding, AssetError> {
        Ok(GlyphBinding::Missing)
    }

    fn resolve_image(&mut self, _: &ImageBindingSource) -> Result<Option<u32>, AssetError> {
        Ok(None)
    }

    fn resolve_curve(&mut self, chunk: Arc<CurveChunk>) -> Result<CurveBinding, AssetError> {
        let range = chunk.range;
        Ok(CurveBinding {
            space_id: CurveSpaceId(1),
            first_band: range.first_band,
            band_count: range.band_count,
            bounds: range.bounds,
            flags: range.flags,
        })
    }
}
