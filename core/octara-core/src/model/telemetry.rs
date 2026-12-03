//! Bounded, per-window observations of projection and presentation work.

use crate::model::identity::FrameStamp;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
use std::time::Instant;
#[cfg(all(target_arch = "wasm32", target_os = "unknown", feature = "browser-platform"))]
use web_time::Instant;

/// Monotonic elapsed time for synchronous CPU-side work.
/// The clock is independent of the app clock, including deterministic replay.
#[derive(Clone, Copy)]
pub struct CpuTimer {
    #[cfg(any(not(all(target_arch = "wasm32", target_os = "unknown")), feature = "browser-platform"))]
    start: Instant,
}

impl CpuTimer {
    pub fn start() -> Self {
        Self {
            #[cfg(any(not(all(target_arch = "wasm32", target_os = "unknown")), feature = "browser-platform"))]
            start: Instant::now(),
        }
    }

    pub fn elapsed(self) -> Option<Duration> {
        #[cfg(any(not(all(target_arch = "wasm32", target_os = "unknown")), feature = "browser-platform"))]
        {
            Some(self.start.elapsed())
        }
        #[cfg(all(target_arch = "wasm32", target_os = "unknown", not(feature = "browser-platform")))]
        {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutWork {
    /// Taffy computations, including overlay fit passes.
    pub computes: u64,
    /// Window geometry visits across all projected subtrees.
    pub frames: u64,
    /// Anchored overlays considered for placement.
    pub anchors: u64,
    /// Inline links considered for projection.
    pub links: u64,
    /// Relayouts performed using saved boundary constraints.
    pub boundaries_hit: u64,
    /// Local outputs that required recomputing an enclosing container.
    pub escalations: u64,
}

/// Native text work. Engine totals include work done in candidate projections.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextWork {
    pub font_generation: u64,
    /// Glyph-shaping passes performed by the projection thread.
    pub shapes_built: u64,
    /// Paragraph shapes reused from the shared content cache.
    pub shape_cache_hits: u64,
    pub documents_built: u64,
    pub presentations_built: u64,
    /// Measurement results reused from a shape or document probe.
    pub measure_probe_hits: u64,
    /// Parley line-breaking passes, including those used for presentation.
    pub line_breaks: u64,
    /// Text and editor nodes considered by local projection.
    pub nodes_projected: u64,
}

/// Native paint compilation and retained scene sampling work.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaintMetrics {
    pub drawings_compiled: u64,
    pub draw_keys_evaluated: u64,
    pub subtrees_rebuilt: u64,
    /// Persistent child-sequence leaves and branches created by topology or subtree changes.
    pub child_spans_rebuilt: u64,
    /// Scroll placements replaced without recompiling their content.
    pub scroll_wrappers_updated: u64,
    /// Nodes sampled for motion or a caret. Resting spans are shared without sampling their nodes.
    pub timed_nodes_sampled: u64,
    /// Child-sequence leaves and branches examined to assemble timed samples.
    pub timed_child_spans_sampled: u64,
}

impl PaintMetrics {
    pub fn record_sample(&mut self, nodes: u64, spans: u64) {
        self.timed_nodes_sampled = self.timed_nodes_sampled.saturating_add(nodes);
        self.timed_child_spans_sampled = self.timed_child_spans_sampled.saturating_add(spans);
    }
}

/// Packets offered for one host input drain, before and after coalescing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameInputWork {
    pub raw_packets: usize,
    pub dispatched_packets: usize,
    pub raw_pointer_moves: usize,
}

impl FrameInputWork {
    fn accumulate(self, pending: &mut Option<Self>) {
        let total = pending.get_or_insert_default();
        total.raw_packets = total.raw_packets.saturating_add(self.raw_packets);
        total.dispatched_packets = total.dispatched_packets.saturating_add(self.dispatched_packets);
        total.raw_pointer_moves = total.raw_pointer_moves.saturating_add(self.raw_pointer_moves);
    }
}

/// Residency of virtual slot roots in a settled window tree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtualSlotResidency {
    pub active: usize,
    pub parked: usize,
}

/// CPU preparation and resource work for a single render attempt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RenderWork {
    pub prepare: Duration,
    pub retained_prepare: bool,
    pub draw_batches: u32,
    pub render_passes: u32,
    /// Logical capacity of the atlas texture arrays referenced by the frame.
    pub atlas_bytes: u64,
    /// Logical texture-array capacity retained by the atlas.
    pub atlas_resident_bytes: u64,
    pub atlas_upload_bytes: u64,
    pub instance_upload_bytes: u64,
    pub spatial_upload_bytes: u64,
    pub scheduled_chunks_reused: u32,
    pub scheduled_chunks_built: u32,
}

/// Work performed during the cycle and renderer admission.
/// The text counters carry the current font generation alongside their per-frame deltas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameWork {
    pub input: Option<FrameInputWork>,
    /// Total causal rounds in the cycle that published this projection.
    pub cycle_rounds: Option<usize>,
    pub layout: Option<LayoutWork>,
    pub text: Option<TextWork>,
    pub paint: Option<PaintMetrics>,
    pub virtual_slots: Option<VirtualSlotResidency>,
    pub render: Option<RenderWork>,
}

/// An OS display-clock signal or browser animation callback in the host clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameDisplayTick {
    /// The timestamp supplied by the display clock or animation callback.
    pub target: Duration,
    /// When the host handled the tick, using the same clock origin as `target`.
    pub received_at: Duration,
    /// The observed cadence. Zero denotes an unavailable interval.
    pub interval: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuTimingScope {
    Frame,
    MeasuredPasses,
}

/// Elapsed durations by stage. An absent value means the stage did not run,
/// could not be measured, or has not reported yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameStageTimings {
    pub ingress: Option<Duration>,
    /// Total scheduler time for the causal cycle, shared by its projected windows.
    pub react: Option<Duration>,
    /// Tree commit and reconciliation time shared by the cycle's projected windows.
    pub commit: Option<Duration>,
    /// Total window projection and feedback time, including layout, text and paint compilation.
    pub project: Option<Duration>,
    /// Finalizing the window's engine projection and publishing its settled revision.
    pub publish: Option<Duration>,
    /// Layout time excluding the text work performed within layout.
    pub layout: Option<Duration>,
    pub text: Option<Duration>,
    pub paint: Option<Duration>,
    /// CPU time spent recording commands on the render worker.
    pub encode: Option<Duration>,
    /// Time between hardware frame boundaries, when the driver supplies them.
    pub gpu: Option<Duration>,
    pub gpu_scope: Option<GpuTimingScope>,
    /// Elapsed time from GPU completion to the drawable's reported display time.
    pub present: Option<Duration>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameBackend {
    #[default]
    Unknown,
    NativeProjection,
    NativeMetal,
    NativeVulkan,
    NativeWgpu,
    WebDom,
    DstHeadless,
}

/// Stages observable with the current host and device configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameCapabilities {
    pub backend: FrameBackend,
    pub ingress: bool,
    pub react: bool,
    pub commit: bool,
    pub project: bool,
    pub publish: bool,
    pub layout: bool,
    pub text: bool,
    pub paint: bool,
    pub encode: bool,
    pub gpu: bool,
    pub present: bool,
    pub display_tick: bool,
    pub input: bool,
    pub render: bool,
}

impl FrameCapabilities {
    pub const fn for_backend(backend: FrameBackend) -> Self {
        use FrameBackend::*;
        let pipeline = matches!(backend, NativeProjection | NativeMetal | NativeVulkan | NativeWgpu | DstHeadless);
        let native_renderer = matches!(backend, NativeMetal | NativeVulkan | NativeWgpu);
        Self {
            backend,
            ingress: true,
            react: true,
            commit: true,
            project: true,
            publish: true,
            layout: pipeline,
            text: pipeline,
            paint: pipeline,
            encode: native_renderer,
            gpu: matches!(backend, NativeMetal),
            present: matches!(backend, NativeMetal),
            display_tick: matches!(backend, WebDom),
            input: native_renderer,
            render: native_renderer,
        }
    }
}

/// Per-window telemetry history, in admission order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameTelemetrySnapshot {
    pub capabilities: FrameCapabilities,
    pub frames: Vec<FrameSample>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameSample {
    /// The engine's committed projection number.
    pub revision: u64,
    pub observation_rev: Option<u64>,
    /// Native render admission, which may resample an existing projection.
    pub stamp: Option<FrameStamp>,
    pub display_tick: Option<FrameDisplayTick>,
    /// The host accepted this drawable. Actual display timing is independent.
    pub accepted: bool,
    pub stages: FrameStageTimings,
    pub work: FrameWork,
}

/// Opaque identity of one render attempt. Retrying the same stamp gets a new ticket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameTelemetryTicket(u64);

pub const FRAME_TELEMETRY_CAPACITY: usize = 128;

/// Window-local ring with shared access for asynchronous renderer callbacks.
#[derive(Clone)]
pub struct FrameTelemetry(Arc<Mutex<History>>);

#[cfg(debug_assertions)]
mod inspection;

struct History {
    capabilities: FrameCapabilities,
    sequence: u64,
    frames: VecDeque<(FrameTelemetryTicket, FrameSample)>,
    pending_input: Option<FrameInputWork>,
    #[cfg(debug_assertions)]
    inspection: Option<inspection::PaintInspection>,
}

impl FrameTelemetry {
    pub fn new(capabilities: FrameCapabilities) -> Self {
        Self(Arc::new(Mutex::new(History {
            capabilities,
            sequence: 0,
            frames: VecDeque::new(),
            pending_input: None,
            #[cfg(debug_assertions)]
            inspection: None,
        })))
    }

    pub fn set_capabilities(&self, capabilities: FrameCapabilities) {
        self.0.lock().expect("frame telemetry").capabilities = capabilities;
    }

    /// Buffer host input until its next published projection or native render admission.
    pub fn record_input(&self, work: FrameInputWork) {
        if work != FrameInputWork::default() {
            work.accumulate(&mut self.0.lock().expect("frame telemetry").pending_input);
        }
    }

    pub fn record_projection(&self, revision: u64, observation_rev: u64, stages: FrameStageTimings, mut work: FrameWork) {
        let mut history = self.0.lock().expect("frame telemetry");
        if let Some(input) = history.pending_input.take() {
            input.accumulate(&mut work.input);
        }
        history.push(FrameSample {
            revision,
            observation_rev: Some(observation_rev),
            stamp: None,
            display_tick: None,
            accepted: false,
            stages,
            work,
        });
    }

    /// Associate the first sample with its projection. Subsequent samples of the same
    /// frame scene have GPU-side work of their own.
    pub fn begin_render(&self, stamp: FrameStamp) -> FrameTelemetryTicket {
        let mut history = self.0.lock().expect("frame telemetry");
        let revision = stamp.sample.revision;
        let input = history.pending_input.take();
        let projection = history.frames.iter_mut().rev().find(|(_, frame)| frame.revision == revision);
        let observation_rev = if let Some((ticket, frame)) = projection {
            if frame.stamp.is_none() {
                frame.stamp = Some(stamp);
                if let Some(input) = input {
                    input.accumulate(&mut frame.work.input);
                }
                return *ticket;
            }
            frame.observation_rev
        } else {
            None
        };
        history.push(FrameSample {
            revision,
            observation_rev,
            stamp: Some(stamp),
            display_tick: None,
            accepted: false,
            stages: FrameStageTimings::default(),
            work: FrameWork { input, ..Default::default() },
        })
    }

    /// Attach a browser callback to the last projection it published, or record a tick-only sample.
    pub fn record_web_frame(&self, revision: u64, observation_rev: u64, previous_observation_rev: u64, tick: FrameDisplayTick) {
        let mut history = self.0.lock().expect("frame telemetry");
        if observation_rev != previous_observation_rev
            && let Some((_, frame)) = history.frames.back_mut()
            && frame.revision == revision
            && frame.observation_rev == Some(observation_rev)
        {
            frame.display_tick = Some(tick);
        } else {
            history.push(FrameSample {
                revision,
                observation_rev: Some(observation_rev),
                stamp: None,
                display_tick: Some(tick),
                accepted: false,
                stages: FrameStageTimings::default(),
                work: FrameWork::default(),
            });
        }
    }

    pub fn record_display_tick(&self, ticket: FrameTelemetryTicket, tick: FrameDisplayTick) {
        self.update(ticket, |frame| frame.display_tick = Some(tick));
    }

    pub fn record_render_work(&self, ticket: FrameTelemetryTicket, work: RenderWork) {
        self.update(ticket, |frame| frame.work.render = Some(work));
    }

    pub fn record_paint_sample(&self, ticket: FrameTelemetryTicket, duration: Duration, nodes: u64, spans: u64) {
        self.update(ticket, |frame| {
            frame.stages.paint = Some(frame.stages.paint.unwrap_or_default().saturating_add(duration));
            frame.work.paint.get_or_insert_default().record_sample(nodes, spans);
        });
    }

    pub fn record_gpu(&self, ticket: FrameTelemetryTicket, duration: Duration, scope: GpuTimingScope) {
        self.update(ticket, |frame| {
            frame.stages.gpu = Some(duration);
            frame.stages.gpu_scope = Some(scope);
        });
    }

    pub fn record_present(&self, ticket: FrameTelemetryTicket, duration: Duration) {
        self.update(ticket, |frame| frame.stages.present = Some(duration));
    }

    pub fn record_encode(&self, ticket: FrameTelemetryTicket, duration: Duration) {
        self.update(ticket, |frame| frame.stages.encode = Some(duration));
    }

    pub fn accept_render(&self, ticket: FrameTelemetryTicket) {
        self.update(ticket, |frame| frame.accepted = true);
    }

    fn update(&self, ticket: FrameTelemetryTicket, update: impl FnOnce(&mut FrameSample)) {
        let mut history = self.0.lock().expect("frame telemetry");
        if let Some((_, frame)) = history.frames.iter_mut().rev().find(|(existing, _)| *existing == ticket) {
            update(frame);
        }
    }

    pub fn snapshot(&self) -> FrameTelemetrySnapshot {
        let history = self.0.lock().expect("frame telemetry");
        FrameTelemetrySnapshot { capabilities: history.capabilities, frames: history.frames.iter().map(|(_, frame)| *frame).collect() }
    }
}

impl History {
    fn push(&mut self, frame: FrameSample) -> FrameTelemetryTicket {
        self.sequence = self.sequence.checked_add(1).expect("frame telemetry identity exhausted");
        let ticket = FrameTelemetryTicket(self.sequence);
        if self.frames.len() == FRAME_TELEMETRY_CAPACITY {
            self.frames.pop_front();
        }
        self.frames.push_back((ticket, frame));
        ticket
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::capture::PaintSample;
    use crate::model::identity::TreeId;

    #[test]
    fn backend_capabilities_follow_the_phases_each_host_owns() {
        use FrameBackend::*;
        for (backend, layout, encode, gpu, present) in [
            (NativeMetal, true, true, true, true),
            (NativeVulkan, true, true, false, false),
            (NativeWgpu, true, true, false, false),
            (WebDom, false, false, false, false),
            (DstHeadless, true, false, false, false),
        ] {
            assert_eq!(
                FrameCapabilities::for_backend(backend),
                FrameCapabilities {
                    backend,
                    ingress: true,
                    react: true,
                    commit: true,
                    project: true,
                    publish: true,
                    layout,
                    text: layout,
                    paint: layout,
                    encode,
                    gpu,
                    present,
                    display_tick: backend == WebDom,
                    input: encode,
                    render: encode,
                },
            );
        }
    }

    fn stamp() -> FrameStamp {
        FrameStamp {
            tree: TreeId::new([1, 2], 1),
            frame: 1,
            surface_generation: 1,
            device_generation: 1,
            epoch: Default::default(),
            native_rev: 1,
            sample: PaintSample { revision: 1, sampled_at: Duration::ZERO },
        }
    }

    #[test]
    fn late_reports_only_update_their_retained_render_attempt() {
        let history = FrameTelemetry::new(FrameCapabilities::for_backend(FrameBackend::NativeMetal));
        let duration = Duration::from_micros(50);
        history.record_projection(1, 1, FrameStageTimings { layout: Some(duration), ..Default::default() }, FrameWork::default());
        let stamp = stamp();
        let first = history.begin_render(stamp);
        let retry = history.begin_render(stamp);
        let tick = FrameDisplayTick { target: duration, received_at: duration, interval: duration };
        let work = RenderWork { prepare: duration, retained_prepare: true, draw_batches: 2, render_passes: 1, ..RenderWork::default() };
        history.record_display_tick(first, tick);
        history.record_render_work(retry, work);
        history.record_encode(retry, duration);
        history.record_paint_sample(retry, duration, 2, 3);
        history.record_gpu(first, duration, GpuTimingScope::Frame);
        history.accept_render(retry);
        let frames = history.snapshot().frames;
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].stages.layout, Some(duration));
        assert_eq!(frames[0].stages.gpu, Some(duration));
        assert_eq!(frames[0].stages.gpu_scope, Some(GpuTimingScope::Frame));
        assert_eq!(frames[0].display_tick, Some(tick));
        assert_eq!(frames[0].work.render, None);
        assert!(!frames[0].accepted);
        assert_eq!(frames[1].stages.layout, None);
        assert_eq!(frames[1].stages.gpu, None);
        assert_eq!(frames[1].stages.encode, Some(duration));
        assert_eq!(frames[1].stages.paint, Some(duration));
        assert_eq!(frames[1].display_tick, None);
        assert_eq!(frames[1].work.render, Some(work));
        assert_eq!(frames[1].work.paint.unwrap().timed_nodes_sampled, 2);
        assert_eq!(frames[1].work.paint.unwrap().timed_child_spans_sampled, 3);
        assert!(frames[1].accepted);

        for revision in 2..=(FRAME_TELEMETRY_CAPACITY as u64 + 1) {
            history.record_projection(revision, revision, FrameStageTimings::default(), FrameWork::default());
        }
        history.record_present(retry, duration);
        let frames = history.snapshot().frames;
        assert_eq!(frames.len(), FRAME_TELEMETRY_CAPACITY);
        assert_eq!(frames[0].revision, 2);
        assert!(frames.iter().all(|frame| frame.stages.present.is_none()));
    }

    #[test]
    fn input_work_drains_once_across_projections_admissions_and_retries() {
        let history = FrameTelemetry::new(FrameCapabilities::for_backend(FrameBackend::NativeMetal));
        let first = FrameInputWork { raw_packets: 8, dispatched_packets: 3, raw_pointer_moves: 7 };
        let next = FrameInputWork { raw_packets: 4, dispatched_packets: 1, raw_pointer_moves: 0 };
        history.record_input(first);
        history.record_projection(1, 1, FrameStageTimings::default(), FrameWork::default());
        assert_eq!(history.snapshot().frames[0].work.input, Some(first));

        history.record_input(next);
        history.begin_render(stamp());
        history.begin_render(stamp());
        history.record_input(next);
        history.begin_render(stamp());
        history.record_projection(2, 2, FrameStageTimings::default(), FrameWork::default());

        let samples = history.snapshot().frames;
        assert_eq!(samples[0].work.input, Some(FrameInputWork { raw_packets: 12, dispatched_packets: 4, raw_pointer_moves: 7 }));
        assert_eq!(samples[1].work.input, None);
        assert_eq!(samples[2].work.input, Some(next));
        assert_eq!(samples[3].work.input, None);
    }

    #[test]
    fn browser_ticks_report_idle_callbacks_without_reusing_projection_work() {
        let history = FrameTelemetry::new(FrameCapabilities::for_backend(FrameBackend::WebDom));
        let stages = FrameStageTimings { project: Some(Duration::from_micros(30)), ..FrameStageTimings::default() };
        let work = FrameWork { cycle_rounds: Some(3), ..FrameWork::default() };
        history.record_projection(2, 2, stages, work);
        let tick = FrameDisplayTick { target: Duration::from_millis(4), received_at: Duration::from_millis(5), interval: Duration::ZERO };
        history.record_web_frame(2, 2, 1, tick);
        let next = FrameDisplayTick {
            target: Duration::from_millis(20),
            received_at: Duration::from_millis(21),
            interval: Duration::from_millis(16),
        };
        history.record_web_frame(2, 2, 2, next);

        let samples = history.snapshot().frames;
        assert_eq!(samples.len(), 2);
        assert_eq!(samples[0].display_tick, Some(tick));
        assert_eq!(samples[0].stages, stages);
        assert_eq!(samples[0].work, work);
        assert_eq!(samples[1].display_tick, Some(next));
        assert_eq!(samples[1].stages, FrameStageTimings::default());
        assert_eq!(samples[1].work, FrameWork::default());

        for _ in 0..FRAME_TELEMETRY_CAPACITY {
            history.record_web_frame(2, 2, 2, next);
        }
        let samples = history.snapshot().frames;
        assert_eq!(samples.len(), FRAME_TELEMETRY_CAPACITY);
        assert!(samples.iter().all(|frame| frame.display_tick == Some(next) && frame.work == FrameWork::default()));
    }
}
