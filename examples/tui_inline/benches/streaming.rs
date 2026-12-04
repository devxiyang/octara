//! Release acceptance workload. Runs 600 updates on a 120 Hz wall cadence.
#[cfg(not(unix))]
fn main() {
    println!("The PTY performance gate runs on POSIX hosts.");
}

#[cfg(unix)]
fn main() -> std::io::Result<()> {
    posix::run()
}

#[cfg(unix)]
mod posix {
    use octara::prelude::*;
    use octara_host_tui::{Capabilities, ColorTier, FrameWriter, InputDecoder, TuiOptions, TuiSession, UnitScale};
    use octara_markdown::{
        Completion, DocumentCache, DocumentPrefetch, MarkdownComposer, MarkdownTheme, ParseOptions, StreamingFilter, terminal_history,
    };
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;
    use std::io::{self, Read};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::rc::Rc;
    use std::thread;
    use std::time::{Duration, Instant};

    const FRAMES: usize = 600;
    const WARM: usize = 120;
    const PERIOD: Duration = Duration::from_nanos(1_000_000_000 / 120);

    thread_local! { static ALLOCS: Cell<u64> = const { Cell::new(0) }; }

    struct CountAlloc;

    // Every operation forwards the original pointer and layout to System.
    unsafe impl GlobalAlloc for CountAlloc {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            ALLOCS.with(|n| n.set(n.get() + 1));
            unsafe { System.alloc(layout) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            unsafe { System.dealloc(ptr, layout) };
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, len: usize) -> *mut u8 {
            ALLOCS.with(|n| n.set(n.get() + 1));
            unsafe { System.realloc(ptr, layout, len) }
        }
    }

    #[global_allocator]
    static ALLOCATOR: CountAlloc = CountAlloc;

    #[derive(Clone)]
    struct PtyWriter(Rc<OwnedFd>, Rc<Cell<u64>>);

    impl FrameWriter for PtyWriter {
        fn write_frame(&mut self, bytes: &[u8]) -> io::Result<()> {
            assert!(bytes.starts_with(b"\x1b[?2026h") && bytes.ends_with(b"\x1b[?2026l"));
            // This is the same single write as the production POSIX backend.
            let count = unsafe { libc::write(self.0.as_raw_fd(), bytes.as_ptr().cast(), bytes.len()) };
            self.1.set(self.1.get() + 1);
            if count == bytes.len() as isize { Ok(()) } else { Err(io::Error::last_os_error()) }
        }
    }

    fn pty() -> io::Result<(OwnedFd, OwnedFd)> {
        let (mut master, mut slave) = (-1, -1);
        // openpty initializes both descriptors on success.
        let result = unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        // Both descriptors have been transferred to this process.
        let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
        let fd = slave.as_raw_fd();
        let mut attributes = std::mem::MaybeUninit::uninit();
        // Match the production transport, including disabling output postprocessing.
        unsafe {
            if libc::tcgetattr(fd, attributes.as_mut_ptr()) != 0 {
                return Err(io::Error::last_os_error());
            }
            let mut attributes = attributes.assume_init();
            libc::cfmakeraw(&mut attributes);
            if libc::tcsetattr(fd, libc::TCSANOW, &attributes) != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok((master, slave))
    }

    fn cpu_ns() -> u64 {
        let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // The output points to a stack-allocated timespec.
        assert_eq!(unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) }, 0);
        time.tv_sec as u64 * 1_000_000_000 + time.tv_nsec as u64
    }

    pub fn run() -> io::Result<()> {
        #[cfg(target_os = "macos")]
        if std::env::var_os("OCTARA_TUI_BENCH_INTERACTIVE").is_some() {
            // Sample the same scheduling class that foreground UI work may use.
            let result = unsafe { libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0) };
            assert_eq!(result, 0);
        }
        let cell_profile = std::env::var_os("OCTARA_TUI_BENCH_CELL_PROFILE").is_some();
        let quiescent = std::env::var_os("OCTARA_TUI_BENCH_QUIESCENT").is_some();
        assert!(!quiescent || std::env::var_os("OCTARA_TUI_BENCH_INTERACTIVE").is_none());
        let (master, slave) = pty()?;
        let reader = thread::spawn(move || {
            let mut master = std::fs::File::from(master);
            let mut buffer = [0_u8; 16 * 1024];
            while master.read(&mut buffer).is_ok_and(|count| count != 0) {}
        });

        let writes = Rc::new(Cell::new(0));
        let captured = Rc::new(Cell::new(None));
        let captured_build = captured.clone();
        let history = Rc::new(std::cell::RefCell::new(None::<octara::tui::ScrollbackCommit>));
        let history_build = history.clone();
        let mut session = TuiSession::new(
            TuiOptions {
                units: if cell_profile { UnitScale::Cell } else { UnitScale::LogicalPx },
                mouse: Some(cell_profile),
                screen: octara_host_tui::ScreenMode::SplitFooter { max_live_rows: 18, exit: Default::default() },
                target_fps: 120,
                reduce_motion: true,
                ..TuiOptions::default()
            },
            Capabilities { color: ColorTier::TrueColor, grapheme_clusters: true, repeat: true, ..Capabilities::default() },
            (200, 60),
            PtyWriter(Rc::new(slave), writes.clone()),
            move |build| {
                let tail = build.signal(Rich::default());
                let input = build.signal(String::new());
                captured_build.set(Some((tail, input)));
                *history_build.borrow_mut() = build.env_key::<octara::tui::TuiScrollbackKey>();
                let composer = MarkdownComposer::bind(build, input);
                let area = if cell_profile {
                    octara_tui_kit::text_area(input).rows(3, 5)
                } else {
                    octara_kit::text_area(input.into()).rows(3, 5).build()
                }
                .fill_width()
                .autofocus();
                fn suggestions(_: &mut ReadCx<'_>, query: &octara_markdown::TriggerQuery) -> Vec<Completion> {
                    match query.trigger {
                        '@' => vec![Completion::new("README", "local://README")],
                        '/' => vec![Completion::action("help", "help")],
                        _ => Vec::new(),
                    }
                }
                let editor = if cell_profile {
                    composer.editor_with_completion_menu(
                        build,
                        area,
                        suggestions,
                        |_, _| {},
                        |_, item, _| text(move |read: &mut ReadCx<'_>| read.with(item, |item| item.label.clone())).height(1),
                        octara_tui_kit::completion_menu(),
                    )
                } else {
                    composer.editor(build, area, suggestions)
                };
                vstack()
                    .fill_width()
                    .child(
                        vstack()
                            .fill_width()
                            .height(if cell_profile { 6 } else { 96 })
                            .min_height(0)
                            .contain_strict()
                            .scroll(Axis::Vertical)
                            .follow_tail()
                            .child(text(move |read: &mut ReadCx<'_>| read.get(tail)).fill_width().min_width(0)),
                    )
                    .child(editor)
            },
        )
        .map_err(io::Error::other)?;
        let (tail, input) = captured.get().unwrap();
        let sink = history.borrow_mut().take().unwrap();
        let mut stream = DocumentPrefetch::new(DocumentCache::new(8, 8), MarkdownTheme::compact(), ParseOptions::default())
            .streaming_store(StreamingFilter::default());
        const INITIAL: &str = "**Analysis** 中 👩‍💻 e\u{301} ";
        let mut pending = INITIAL.to_owned();
        let origin = Instant::now();
        let mut times = Vec::with_capacity(FRAMES);
        let mut allocations = Vec::with_capacity(FRAMES);
        let mut by_work = [Vec::with_capacity(FRAMES), Vec::with_capacity(FRAMES), Vec::with_capacity(FRAMES)];
        let mut misses = 0;
        for i in 0..WARM + FRAMES {
            let deadline = origin + PERIOD * i as u32;
            thread::sleep(deadline.saturating_duration_since(Instant::now()));
            let before = writes.get();
            let before_allocs = ALLOCS.with(Cell::get);
            let cpu = cpu_ns();
            if i % 32 == 31 {
                if let Some(paragraph) = stream.finish_paragraph(&pending) {
                    assert!(sink.commit_paragraph(paragraph));
                } else {
                    let finalized = stream.update(&pending, true);
                    for index in 0..finalized.blocks().len() {
                        assert!(sink.commit(terminal_history(finalized.block(index).unwrap())));
                    }
                }
                pending.clear();
                pending.push_str(INITIAL);
            } else {
                pending.push_str([" streaming", " Markdown", " results", " ✓"][i % 4]);
            }
            let preview = stream.update_preview(&pending).1.expect("streaming paragraph");
            session
                .app_mut()
                .update(move |write| {
                    write.set(tail, preview);
                    if i % 12 == 0 {
                        write.set(input, format!("Review these changes\nFile {i}"));
                    }
                })
                .map_err(io::Error::other)?;
            if let Some(error) = session.take_output_error() {
                return Err(error);
            }
            let elapsed = cpu_ns() - cpu;
            assert_eq!(writes.get() - before, 1, "writes on iteration {i}");
            if i >= WARM {
                let missed = Instant::now() > deadline + PERIOD;
                misses += usize::from(missed);
                times.push(elapsed);
                let class = if i % 32 == 31 {
                    2
                } else if i % 12 == 0 {
                    1
                } else {
                    0
                };
                let allocs = ALLOCS.with(Cell::get) - before_allocs;
                by_work[class].push((elapsed, allocs, missed));
                allocations.push(allocs);
            }
        }
        let wall = origin.elapsed();
        times.sort_unstable();
        allocations.sort_unstable();
        let percentile = |p: usize| rank(FRAMES, p);
        println!("cell_profile={cell_profile}, quiescent={quiescent}");
        println!("frames={FRAMES}, warmup={WARM}, requested_hz=120, wall={wall:?}, deadline_misses={misses}");
        println!(
            "thread_cpu_us p50={:.2} p95={:.2} p99={:.2} max={:.2}",
            times[percentile(50)] as f64 / 1000.0,
            times[percentile(95)] as f64 / 1000.0,
            times[percentile(99)] as f64 / 1000.0,
            times[FRAMES - 1] as f64 / 1000.0
        );
        println!(
            "total_frame_allocations p50={} p95={} (includes Markdown AST, runtime, and committed views)",
            allocations[percentile(50)],
            allocations[percentile(95)]
        );
        for (label, samples) in ["stream", "stream-and-composer-update", "history-commit"].into_iter().zip(&mut by_work) {
            let count = samples.len();
            samples.sort_unstable_by_key(|sample| sample.0);
            let p95 = samples[rank(count, 95)].0;
            let p99 = samples[rank(count, 99)].0;
            samples.sort_unstable_by_key(|sample| sample.1);
            let allocs = samples[rank(count, 95)].1;
            let deadline_misses = samples.iter().filter(|sample| sample.2).count();
            println!(
                "{label}: frames={count}, p95_cpu_us={:.2}, p99_cpu_us={:.2}, p95_allocs={allocs}, deadline_misses={deadline_misses}",
                p95 as f64 / 1000.0,
                p99 as f64 / 1000.0
            );
        }
        println!("frame_write_syscalls=1 ({} checked updates)", WARM + FRAMES);
        supplementary(&mut session, &sink, tail, input, &writes)?;
        drop(session);
        reader.join().expect("PTY reader");
        if quiescent {
            assert_eq!(misses, 0, "quiescent workload missed a frame deadline");
            assert!(times[percentile(50)] < 120_000, "quiescent streaming frame exceeded the P50 CPU threshold");
            assert!(times[percentile(95)] <= 250_000, "quiescent streaming frame exceeded 250 µs P95 CPU");
        } else {
            assert!(times[percentile(95)] <= 200_000, "streaming frame exceeded 200 µs P95 CPU");
        }
        Ok(())
    }

    fn rank(samples: usize, percent: usize) -> usize {
        (samples * percent).div_ceil(100) - 1
    }

    fn supplementary(
        session: &mut TuiSession,
        sink: &octara::tui::ScrollbackCommit,
        tail: Signal<Rich>,
        input: Signal<String>,
        writes: &Cell<u64>,
    ) -> io::Result<()> {
        session.app_mut().update(|write| write.set(input, String::new())).map_err(io::Error::other)?;
        let mut decoder = InputDecoder::default();
        let mut events = Vec::new();
        let before = writes.get();
        let start = cpu_ns();
        for bytes in b"Draft @re\r /he\r".chunks(1) {
            decoder.feed(bytes, &mut events);
            for event in events.drain(..) {
                session.event(event).map_err(io::Error::other)?;
            }
        }
        println!("typing-and-completion: writes={}, thread_cpu_us={:.2}", writes.get() - before, (cpu_ns() - start) as f64 / 1000.0);

        let before = writes.get();
        let start = cpu_ns();
        for entry in 0..40 {
            assert!(sink.commit(text(format!("Finalized {entry:02}"))));
        }
        for _ in 0..3 {
            session.event(octara_host_tui::TerminalEvent::Focus(true)).map_err(io::Error::other)?;
            session.app_mut().runtime_mut().settle().map_err(io::Error::other)?;
        }
        println!("history-burst: 40 blocks, writes={}, thread_cpu_us={:.2}", writes.get() - before, (cpu_ns() - start) as f64 / 1000.0);

        let before = writes.get();
        let start = cpu_ns();
        let raw = format!("~~~text\n{}", "A long unfinished code line 中 👩‍💻\n".repeat(1000));
        let mut store = DocumentPrefetch::new(DocumentCache::new(8, 8), MarkdownTheme::compact(), ParseOptions::default())
            .streaming_store(StreamingFilter::default());
        if let Some(preview) = store.update_preview(&raw).1 {
            session.app_mut().update(|write| write.set(tail, preview)).map_err(io::Error::other)?;
        }
        println!("unfinished-code: 1000 lines, writes={}, thread_cpu_us={:.2}", writes.get() - before, (cpu_ns() - start) as f64 / 1000.0);
        if let Some(error) = session.take_output_error() {
            return Err(error);
        }
        Ok(())
    }
}
