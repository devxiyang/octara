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
    let next =
        FrameDisplayTick { target: Duration::from_millis(20), received_at: Duration::from_millis(21), interval: Duration::from_millis(16) };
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
