//! CPU-side presentation receipts for a launch with tracing enabled.

use crate::window::DisplayPulse;
use octara_gpu::MetalFrameTimestamps;
use octara_model::capture::FrameReceipt;
use octara_model::identity::{FrameStamp, WindowId};
use octara_model::input::InteractionEvent;
use octara_model::telemetry::FrameInputWork;
use std::time::Instant;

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

pub(crate) fn frame_input(window: WindowId, packets: &[InteractionEvent], work: FrameInputWork, target: Option<Instant>, started: Instant) {
    let record = serde_json::json!({
        "event": "frame_input",
        "window": window,
        "raw_packets": work.raw_packets,
        "raw_pointer_moves": work.raw_pointer_moves,
        "dispatched_packets": work.dispatched_packets,
        "dispatched_pointer_moves": packets.iter().filter(|event| matches!(event, InteractionEvent::PointerMove { .. })).count(),
        "dispatch_ns": started.elapsed().as_nanos(),
        "display_target_ns": target.map(|target| target.saturating_duration_since(started).as_nanos()),
    });
    eprintln!("{record}");
}

pub(crate) fn input_lead(window: WindowId, stamp: FrameStamp, received: Instant, started: Instant) {
    let record = serde_json::json!({
        "event": "input_lead",
        "window": window,
        "frame": stamp.frame,
        "received_ns": received.saturating_duration_since(started).as_nanos(),
        "enqueued_ns": started.elapsed().as_nanos(),
        "sampled_ns": stamp.sample.sampled_at.as_nanos(),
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
