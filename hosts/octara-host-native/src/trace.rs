//! CPU-side presentation receipts for a launch with tracing enabled.

use crate::window::DisplayPulse;
use octara_core::model::capture::FrameReceipt;
use octara_core::model::identity::{FrameStamp, WindowId};
use octara_core::model::input::{InteractionEvent, TimedPacket};
use octara_core::model::telemetry::FrameInputWork;
use octara_render::presentation::FrameProfile;
#[cfg(any(target_os = "macos", target_os = "ios"))]
use octara_render_metal::MetalFrameTimestamps;
use std::time::{Duration, Instant};

pub(crate) fn display_tick(window: WindowId, pulse: DisplayPulse, started: Instant) {
    let record = serde_json::json!({
        "event": "display_tick",
        "window": window,
        "target_ns": pulse.target.saturating_duration_since(started).as_nanos(),
        "received_ns": pulse.received_at.saturating_duration_since(started).as_nanos(),
        "interval_ns": pulse.interval.as_nanos(),
    });
    eprintln!("{record}");
}

pub(crate) fn frame_input(
    window: WindowId,
    packets: &[TimedPacket<InteractionEvent>],
    work: FrameInputWork,
    target: Option<Instant>,
    started: Instant,
) {
    let timestamps = packets.iter().filter_map(|packet| packet.timestamps);
    let record = serde_json::json!({
        "event": "frame_input",
        "window": window,
        "raw_packets": work.raw_packets,
        "raw_pointer_moves": work.raw_pointer_moves,
        "dispatched_packets": work.dispatched_packets,
        "dispatched_pointer_moves": packets.iter().filter(|packet| matches!(packet.event, InteractionEvent::PointerMove { .. })).count(),
        "first_input_ns": timestamps.clone().map(|time| time.first.as_nanos()).min(),
        "last_input_ns": timestamps.map(|time| time.last.as_nanos()).max(),
        "dispatch_ns": started.elapsed().as_nanos(),
        "display_target_ns": target.map(|target| target.saturating_duration_since(started).as_nanos()),
    });
    eprintln!("{record}");
}

pub(crate) fn presented(window: WindowId, receipt: FrameReceipt) {
    let frame = receipt.stamp.frame;
    let record = serde_json::json!({
        "event": "presented",
        "window": window,
        "frame": frame,
        "surface_generation": receipt.stamp.surface_generation,
        "device_generation": receipt.stamp.device_generation,
        "sampled_ns": receipt.stamp.sample.sampled_at.as_nanos(),
        "gpu_complete": receipt.gpu_complete,
    });
    eprintln!("{record}");
}

pub(crate) fn frame_wire(
    window: WindowId,
    stamp: FrameStamp,
    backend: &str,
    storage: &str,
    prepare: Duration,
    profile: FrameProfile,
    present_request_s: Option<f64>,
) {
    let record = serde_json::json!({
        "event": "frame_wire",
        "window": window,
        "frame": stamp.frame,
        "surface_generation": stamp.surface_generation,
        "device_generation": stamp.device_generation,
        "backend": backend,
        "storage": storage,
        "prepare_ns": prepare.as_nanos(),
        "encode_ns": profile.encode.as_nanos(),
        "upload_bytes": profile.upload_bytes,
        "render_passes": profile.render_passes,
        "draw_calls": profile.draw_calls,
        "present_request_s": present_request_s,
    });
    eprintln!("{record}");
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) fn frame_stages(window: WindowId, stamp: FrameStamp, stages: MetalFrameTimestamps) {
    let media_time = |time: Instant| {
        stages.clock_media_s + time.saturating_duration_since(stages.clock_at).as_secs_f64()
            - stages.clock_at.saturating_duration_since(time).as_secs_f64()
    };
    let record = serde_json::json!({
        "event": "frame_stages",
        "window": window,
        "frame": stamp.frame,
        "surface_generation": stamp.surface_generation,
        "tick_s": stages.tick_at.map(media_time),
        "cpu_done_s": media_time(stages.cpu_done_at),
        "encode_done_s": media_time(stages.encode_done_at),
        "gpu_start_s": stages.gpu_start_s,
        "gpu_end_s": stages.gpu_end_s,
        "presented_at_s": stages.presented_at_s,
        "presentation_cancelled": stages.presentation_cancelled,
    });
    eprintln!("{record}");
}
