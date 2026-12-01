use super::*;
use octara_model::capture::{FrameReceipt, PaintOutcome, PaintReceipt};
use octara_model::geometry::Size;
use octara_model::identity::{FrameStamp, TreeId};
use octara_model::theme::rgb;
use std::sync::mpsc;

#[test]
fn driver_poll_backs_off_only_while_work_is_pending() {
    let now = Instant::now();
    let mut poll = DriverPoll::default();
    assert_eq!(poll.deadline(false, now), None);
    assert_eq!(poll.deadline(true, now), Some(now + Duration::from_millis(2)));
    for millis in [4, 8, 16, 16] {
        poll.polled(now);
        assert_eq!(poll.deadline(true, now), Some(now + Duration::from_millis(millis)));
    }
    poll.reset();
    assert_eq!(poll.deadline(true, now), Some(now + Duration::from_millis(2)));
    assert_eq!(poll.deadline(false, now), None);
}

fn wait<T>(task: GpuTask<T>, wakes: &mpsc::Receiver<DeviceNotice>) -> T {
    wait_result(task, wakes).unwrap()
}

fn wait_result<T>(mut task: GpuTask<T>, wakes: &mpsc::Receiver<DeviceNotice>) -> Result<T, GpuError> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(result) = task.try_take() {
            return result;
        }
        wakes.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("the worker wakes the host after GPU work");
    }
}

#[test]
fn surface_lease_drains_existing_work_and_excludes_new_gpu_jobs() {
    let Some(renderer) = WgpuRenderer::new() else { return };
    let (wake, wakes) = mpsc::channel();
    let generation = Arc::new(DeviceGeneration::new(
        7,
        Some(Arc::new(move |_, event| {
            let _ = wake.send(event);
        })),
    ));
    let executor = DeviceExecutor::spawn(renderer, generation.clone()).unwrap();
    let (started, recording) = mpsc::channel();
    let first = executor
        .resource(move |_, _| {
            started.send(()).unwrap();
            Ok(21)
        })
        .unwrap();
    recording.recv_timeout(Duration::from_secs(5)).unwrap();
    let surface = wait(executor.drain_surfaces().unwrap(), &wakes);
    assert_eq!(wait(first, &wakes), 21);
    assert_eq!(generation.capacity().pending_submissions, 0);

    let (started, recording) = mpsc::channel();
    let second = executor
        .resource(move |_, _| {
            started.send(()).unwrap();
            Ok(42)
        })
        .unwrap();
    assert!(matches!(recording.recv_timeout(Duration::from_millis(30)), Err(mpsc::RecvTimeoutError::Timeout)));
    let list = Arc::new(FrameScene::new(Size::new(1.0, 1.0), rgb(0), vec![]));
    let capture = executor.capture(list, 1.0, None).unwrap();
    assert!(!generation.capacity().readback_available);
    drop(capture);
    assert!(generation.capacity().readback_available);
    surface.resume();
    assert_eq!(wait(second, &wakes), 42);
    executor.shutdown();
}

#[test]
fn draw_returns_a_stamped_target_with_independent_completion() {
    let Some(renderer) = WgpuRenderer::new() else { return };
    let (wake, wakes) = mpsc::channel();
    let generation = Arc::new(DeviceGeneration::new(
        7,
        Some(Arc::new(move |_, event| {
            let _ = wake.send(event);
        })),
    ));
    let target = renderer.device().create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width: 3, height: 2, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let executor = DeviceExecutor::spawn(renderer, generation).unwrap();
    let stamp = FrameStamp {
        tree: TreeId::new([0, 0], 1),
        frame: 1,
        surface_generation: 2,
        device_generation: 7,
        epoch: Default::default(),
        native_rev: 0,
        sample: PaintSample { revision: 5, sampled_at: Duration::from_millis(16) },
    };
    let list = Arc::new(FrameScene::new(Size::new(3.0, 2.0), rgb(0xff0000), vec![]));
    let work = DrawWork {
        target: (target, OutputColor::SrgbStraight),
        list,
        scale: 1.0,
        stamp,
        fence: None,
        backpressure: Default::default(),
        valid_until: None,
        measure_profile: true,
        report: None,
    };
    let frame = wait(executor.draw(work).unwrap(), &wakes);
    assert_eq!(frame.stamp, stamp);
    let profile = frame.profile.expect("CPU measurements without a GPU callback");
    assert!(profile.render_passes > 0);
    assert!(!profile.gpu_sampled);
    let progress = frame.progress();
    executor.accept_presentation(frame.presentation).unwrap();
    drop(frame.target);
    wait(executor.drain_surfaces().unwrap(), &wakes).resume();
    assert_eq!(progress.receipt(Some(12)), FrameReceipt { stamp, gpu_complete: true, presented_at_ns: Some(12) });
    executor.shutdown();
}

#[test]
fn mapped_capture_releases_its_slot_after_unpacking_padded_rows() {
    let Some(renderer) = WgpuRenderer::new() else { return };
    let (wake, wakes) = mpsc::channel();
    let generation = Arc::new(DeviceGeneration::new(
        7,
        Some(Arc::new(move |_, event| {
            let _ = wake.send(event);
        })),
    ));
    let executor = DeviceExecutor::spawn(renderer, generation.clone()).unwrap();
    let list = Arc::new(FrameScene::new(Size::new(3.0, 2.0), rgb(0xff0000), vec![]));
    let capture = executor.capture(list.clone(), 1.0, None).unwrap();
    assert!(matches!(executor.capture(list.clone(), 1.0, None), Err(GpuError::Busy)));
    let pixels = wait(capture, &wakes);
    assert_eq!(pixels.size(), [3, 2]);
    assert!(!generation.capacity().readback_available);
    let result = pixels.finish().unwrap();
    assert_eq!(result.picture.pixel(2, 1), Some([255, 0, 0, 255]));
    assert_eq!(result.picture, octara_render::CpuRenderer::new().render(&list, 1.0));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !generation.capacity().readback_available {
        wakes.recv_timeout(deadline.saturating_duration_since(Instant::now())).unwrap();
    }
    executor.shutdown();
}

#[test]
fn surface_renderer_records_capture_defers_or_reports_an_error() {
    use octara_render::{SurfaceFrame, SurfaceRenderer};

    struct Surface;

    impl SurfaceRenderer for Surface {
        fn record(&mut self, frame: SurfaceFrame<'_>) -> Result<Option<Vec<PaintReceipt>>, String> {
            let Some(sample) = frame.input.sample else {
                return Ok(None);
            };
            if sample.revision == 3 {
                return Err("surface paint failed".into());
            }
            assert_eq!(frame.input.scale, 2.0);
            assert_eq!(frame.target.color, OutputColor::SrgbStraight);
            let view = frame.target.texture.create_view(&Default::default());
            frame.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color { r: 1.0, g: 0.0, b: 1.0, a: 1.0 }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            Ok(Some(vec![PaintReceipt { source: Default::default(), outcome: PaintOutcome::Rendered }]))
        }
    }

    let Some(renderer) = WgpuRenderer::new() else { return };
    let (wake, wakes) = mpsc::channel();
    let generation = Arc::new(DeviceGeneration::new(
        7,
        Some(Arc::new(move |_, event| {
            let _ = wake.send(event);
        })),
    ));
    let factory: SurfaceRendererFactory = Arc::new(|_| Box::new(Surface));
    let (setup, initialized) = mpsc::channel();
    let executor = DeviceExecutor::spawn_for_device_with_thread_setup(
        renderer.device().clone(),
        renderer.queue().clone(),
        generation,
        Some(&factory),
        move || setup.send(thread::current().name().unwrap_or_default().to_owned()).unwrap(),
    )
    .unwrap();
    assert_eq!(initialized.recv_timeout(Duration::from_secs(5)).unwrap(), "octara-device");
    let list = Arc::new(FrameScene::new(Size::new(3.0, 2.0), rgb(0xff0000), vec![]));
    let sample = PaintSample { revision: 2, sampled_at: Duration::from_millis(16) };
    let capture = wait(executor.capture(list.clone(), 2.0, Some(sample)).unwrap(), &wakes).finish().unwrap();
    assert_eq!(capture.picture.pixel(5, 3), Some([255, 0, 255, 255]));
    assert_eq!(capture.effects, [PaintReceipt { source: Default::default(), outcome: PaintOutcome::Rendered }]);
    let fallback = wait(executor.capture(list.clone(), 2.0, None).unwrap(), &wakes).finish().unwrap();
    assert_eq!(fallback.picture.pixel(5, 3), Some([255, 0, 0, 255]));
    assert!(fallback.effects.is_empty());
    let failed = executor.capture(list, 2.0, Some(PaintSample { revision: 3, ..sample })).unwrap();
    assert!(
        matches!(wait_result(failed, &wakes), Err(GpuError::Readback(message)) if message == "cannot record surface: surface paint failed")
    );
    executor.shutdown();
}
