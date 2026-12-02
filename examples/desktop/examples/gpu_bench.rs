//! Measure warm native scroll projection, CPU command encoding, and GPU execution.

#[cfg(target_os = "macos")]
use std::process::ExitCode;

#[cfg(target_os = "macos")]
fn main() -> ExitCode {
    match macos::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("This benchmark requires Apple Silicon and Metal 3.2.");
    std::process::exit(1);
}

#[cfg(target_os = "macos")]
mod macos {
    use objc2_metal::{
        MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandQueue, MTLDevice, MTLPixelFormat, MTLStorageMode, MTLTextureDescriptor,
        MTLTextureUsage,
    };
    use octara::model::input::WheelStage;
    use octara::prelude::*;
    use octara::{Input, InteractionEvent, WheelPhase};
    use octara_examples::window_options;
    use octara_inspect::HeadlessDriver;
    use octara_render_metal::{FrameParameters, GpuContext, WindowGpuState};
    use std::{
        alloc::{GlobalAlloc, Layout, System},
        cell::Cell,
        error::Error,
        time::{Duration, Instant},
    };

    const LOGICAL: (usize, usize) = (800, 640);
    const SCALE: usize = 2;
    const ROWS: usize = 480;
    const WARMUP: usize = 30;
    const SAMPLES: usize = 180;
    const SCROLL_STEP: f32 = 4.25;

    struct CountingAllocator;

    #[global_allocator]
    static ALLOCATOR: CountingAllocator = CountingAllocator;

    thread_local! {
        static FRAME_ALLOCATIONS: Cell<Option<usize>> = const { Cell::new(None) };
    }

    fn record_allocation() {
        let _ = FRAME_ALLOCATIONS.try_with(|count| {
            if let Some(allocations) = count.get() {
                count.set(Some(allocations + 1));
            }
        });
    }

    // SAFETY: Forward every request unchanged to the process's System allocator.
    unsafe impl GlobalAlloc for CountingAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            record_allocation();
            unsafe { System.alloc(layout) }
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            record_allocation();
            unsafe { System.alloc_zeroed(layout) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            unsafe { System.dealloc(ptr, layout) }
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
            record_allocation();
            unsafe { System.realloc(ptr, layout, size) }
        }
    }

    pub fn run() -> Result<(), Box<dyn Error>> {
        let context = GpuContext::system_default()?;
        let mut gpu_window = WindowGpuState::new(context.clone())?;
        let (width, height) = (LOGICAL.0 * SCALE, LOGICAL.1 * SCALE);
        let target_desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::BGRA8Unorm_sRGB,
                width,
                height,
                false,
            )
        };
        target_desc.setStorageMode(MTLStorageMode::Private);
        target_desc.setUsage(MTLTextureUsage::RenderTarget);
        let target = context.device().newTextureWithDescriptor(&target_desc).ok_or("cannot create the benchmark target")?;

        let mut driver = HeadlessDriver::default();
        let mut options = window_options("GPU scroll benchmark", LOGICAL.0 as f32, LOGICAL.1 as f32);
        options.viewport.scale = SCALE as f32;
        let window = driver.app_mut().open_window(options, |_| {
            col().size(rel(1.0)).test_id("scroll").overflow_y(Overflow::Scroll).children((0..ROWS).map(|row| {
                el().w(rel(1.0)).h(18).shrink(0.0).bg(if row % 2 == 0 { ColorToken::Surface } else { ColorToken::SurfaceHover })
            }))
        })?;

        let mut app_times = Vec::with_capacity(SAMPLES);
        let mut encode_times = Vec::with_capacity(SAMPLES);
        let mut gpu_times = Vec::with_capacity(SAMPLES);
        let mut worst_allocations = 0;
        let mut worst_projection_allocations = 0;
        for step in 0..WARMUP + SAMPLES {
            let start = Instant::now();
            FRAME_ALLOCATIONS.set(Some(0));
            let sample = Duration::from_secs_f64(step as f64 / 120.0);
            driver.advance_to(sample)?;
            let wheel = InteractionEvent::Wheel {
                pos: Point::new(40.0, 25.0),
                delta: Vec2::new(0.0, SCROLL_STEP),
                phase: WheelPhase::Direct(WheelStage::Move),
                mods: Modifiers::empty(),
            };
            if !driver.dispatch(window, Input::Interaction(wheel))?.handled {
                return Err("the benchmark window did not handle the scroll event".into());
            }
            driver
                .app()
                .runtime()
                .window(window)
                .ok_or("benchmark window closed")?
                .host_engine::<octara_pipeline::NativeEngine>()
                .ok_or("missing benchmark engine")?
                .with_gpu_scene(|projection, _| gpu_window.update_scene(&projection.scene))
                .ok_or("missing benchmark scene")??;
            let projection_allocations = FRAME_ALLOCATIONS.get().expect("active benchmark allocation counter");
            let projected_at = start.elapsed();
            let command = context.queue().commandBuffer().ok_or("cannot create the benchmark command")?;
            let frame = gpu_window.encode(
                &command,
                &target,
                FrameParameters { scale_factor: SCALE as f32, frame_time_s: sample.as_secs_f64(), ..Default::default() },
            )?;
            command.commit();
            let allocations = FRAME_ALLOCATIONS.replace(None).expect("active benchmark frame allocation count");
            command.waitUntilCompleted();
            if command.status() != MTLCommandBufferStatus::Completed {
                return Err(format!("the benchmark command failed: {:?}", command.error()).into());
            }
            let elapsed = command.GPUEndTime() - command.GPUStartTime();
            if !elapsed.is_finite() || elapsed <= 0.0 {
                return Err("Metal did not report valid GPU timestamps".into());
            }
            if step >= WARMUP {
                worst_allocations = worst_allocations.max(allocations);
                worst_projection_allocations = worst_projection_allocations.max(projection_allocations);
                app_times.push(projected_at);
                encode_times.push(frame.encode);
                gpu_times.push(Duration::from_secs_f64(elapsed));
            }
        }

        let tree = driver.app().runtime().window(window).ok_or("benchmark window closed")?.tree();
        let scrollport = tree.test_ids("scroll")[0];
        let offset = tree.scroll(scrollport).ok_or("benchmark scrollport was not mounted")?.offset.y;
        let expected = (WARMUP + SAMPLES) as f32 * SCROLL_STEP;
        if (offset - expected).abs() > 0.01 {
            return Err(format!("benchmark scrolled {offset} px, expected {expected} px").into());
        }
        println!("Metal scroll, {width}×{height}, {ROWS} rows, {WARMUP} warmup frames, {SAMPLES} samples");
        report("CPU dispatch + projection + upload", &mut app_times);
        report("CPU command encoding", &mut encode_times);
        let (median, _) = report("GPU command execution", &mut gpu_times);
        println!("Peak main-thread Rust allocations after warmup: {worst_allocations}");
        println!("Peak main-thread allocations through scene upload: {worst_projection_allocations}");
        if median >= Duration::from_micros(500) {
            return Err("GPU median exceeded the scroll budget of 0.5 ms".into());
        }
        if worst_allocations != 0 {
            return Err("warm scrolling allocated Rust heap memory".into());
        }
        Ok(())
    }

    fn report(label: &str, samples: &mut [Duration]) -> (Duration, Duration) {
        samples.sort_unstable();
        let percentile = |percent: usize| samples[(samples.len() * percent).div_ceil(100) - 1];
        let (median, tail) = (percentile(50), percentile(99));
        println!("{label}: P50 {:.3} ms, P99 {:.3} ms", 1000.0 * median.as_secs_f64(), 1000.0 * tail.as_secs_f64());
        (median, tail)
    }
}
