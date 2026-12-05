//! Exercises the AppKit display clock while a native window has active periodic motion.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() -> Result<(), octara_host_native::ShellError> {
    macos::run()
}

#[cfg(target_os = "macos")]
mod macos {
    use objc2::{
        MainThreadMarker, ffi,
        rc::Retained,
        runtime::{AnyClass, AnyObject, Bool, ClassBuilder, Sel},
        sel,
    };
    use objc2_app_kit::{
        NSApplication, NSFloatingWindowLevel, NSWindow, NSWindowDidChangeOcclusionStateNotification, NSWindowOcclusionState,
    };
    use objc2_core_graphics::{CGDisplayIsActive, CGMainDisplayID, CGSessionCopyCurrentDictionary};
    use objc2_foundation::NSNotificationCenter;
    use octara::prelude::*;
    use octara_host_native::{ShellError, ShellFrames, ShellHook, run_app_with_hook};
    use std::time::{Duration, Instant};

    const ANIMATED: &str = "Octara periodic motion clock";
    const COVER: &str = "Octara periodic motion occluder";
    const CHECK: Duration = Duration::from_millis(400);

    pub(super) fn run() -> Result<(), ShellError> {
        let display = CGMainDisplayID();
        if CGSessionCopyCurrentDictionary().is_none() || display == 0 || !CGDisplayIsActive(display) {
            assert!(std::env::var_os("OCTARA_REQUIRE_GPU").is_none(), "AppKit display clock requires a desktop session");
            eprintln!("Skipping AppKit periodic motion test without a desktop display");
            return Ok(());
        }
        let options = |title: &str, width, height| WindowOptions {
            presentation: WindowPresentation { title: title.into(), ..Default::default() },
            viewport: WindowViewport { size: Size::new(width, height), ..Default::default() },
            position: Some(Point::new(120.0, 120.0)),
            ..Default::default()
        };
        let definition = AppDefinition::new()
            .window(WindowDefinition::new(options(ANIMATED, 240.0, 180.0), |_| {
                hstack()
                    .child(hstack().size(44).background(ColorToken::Accent).pulse(0.2..=1.0, Duration::from_millis(700)))
                    .child(hstack().size(36).background(ColorToken::Label).spin(Duration::from_secs(1)))
            }))
            .window(WindowDefinition::new(options(COVER, 320.0, 260.0), |_| hstack().background(ColorToken::Canvas)));
        run_app_with_hook(definition, Probe { started: Instant::now(), state: Stage::Prepare, simulated: None })
    }

    #[derive(Debug)]
    enum Stage {
        Prepare,
        Active(u64),
        WaitMinimized(Instant),
        Minimized(u64, Instant),
        Unminimized(u64),
        WaitOccluded(Instant),
        Occluded { frame: u64, since: Instant, requested: Instant },
        Uncovered(u64),
    }

    struct Probe {
        started: Instant,
        state: Stage,
        simulated: Option<InjectedVisibility>,
    }

    impl ShellHook for Probe {
        fn tick(&mut self, app: &mut App, frames: &ShellFrames<'_>) -> Result<Option<Duration>, ShellError> {
            let Some((&id, _)) = app.runtime().windows().find(|(_, w)| w.presentation().title.as_ref() == ANIMATED) else {
                return Ok(Some(Duration::from_millis(10)));
            };
            let cover_id = app.runtime().windows().find(|(_, w)| w.presentation().title.as_ref() == COVER).map(|(&id, _)| id);
            let (Some(window), Some(cover)) = (window(ANIMATED), window(COVER)) else { return Ok(Some(Duration::from_millis(10))) };
            let frame = frames.presented(id).map_or(0, |frame| frame.stamp.frame);
            let visible = window.occlusionState().contains(NSWindowOcclusionState::Visible);
            assert!(
                self.started.elapsed() < Duration::from_secs(15),
                "periodic motion test stalled in {:?}: visible={}, ordered={}, minimized={}, key={}, frame={frame}",
                self.state,
                visible,
                window.isVisible(),
                window.isMiniaturized(),
                window.isKeyWindow()
            );
            match self.state {
                Stage::Prepare => {
                    let main = MainThreadMarker::new().expect("AppKit test runs on the main thread");
                    NSApplication::sharedApplication(main).activate();
                    app.update_window(id, |write| write.focus_window(id)).unwrap();
                    self.state = Stage::Active(frame);
                }
                Stage::Active(previous) if visible && frame >= previous + 3 => {
                    app.update_window(id, |write| write.minimize_window()).unwrap();
                    self.state = Stage::WaitMinimized(Instant::now());
                }
                Stage::WaitMinimized(_) if window.isMiniaturized() => {
                    self.state = Stage::Minimized(frame, Instant::now());
                }
                Stage::WaitMinimized(start) if start.elapsed() >= Duration::from_secs(1) => {
                    self.simulated = Some(InjectedVisibility::inject(window.clone(), Visibility::Minimized));
                    self.state = Stage::Minimized(frame, Instant::now());
                }
                Stage::Minimized(previous, start) => {
                    assert!(window.isMiniaturized());
                    assert_eq!(frame, previous, "scheduled a frame while minimized");
                    if start.elapsed() >= CHECK {
                        let label = if self.simulated.is_some() { "Simulated AppKit minimized state" } else { "AppKit minimized window" };
                        println!("{label} with active pulse and spin: 0 frames in {} ms", start.elapsed().as_millis());
                        if self.simulated.take().is_none() {
                            window.deminiaturize(None);
                        }
                        window.makeKeyAndOrderFront(None);
                        self.state = Stage::Unminimized(frame);
                    }
                }
                Stage::Unminimized(previous) if visible && frame >= previous + 3 => {
                    let mut bounds = window.frame();
                    bounds.origin.x -= 20.0;
                    bounds.origin.y -= 20.0;
                    bounds.size.width += 40.0;
                    bounds.size.height += 40.0;
                    cover.setFrame_display(bounds, true);
                    cover.setOpaque(true);
                    #[allow(deprecated)]
                    cover.setLevel(NSFloatingWindowLevel);
                    cover.orderFrontRegardless();
                    self.state = Stage::WaitOccluded(Instant::now());
                }
                Stage::WaitOccluded(requested)
                    if requested.elapsed() >= Duration::from_secs(1) && window.isVisible() && covers(&cover, &window) =>
                {
                    self.simulated = Some(InjectedVisibility::inject(window.clone(), Visibility::Occluded));
                    self.state = Stage::Occluded { frame, since: Instant::now(), requested };
                }
                Stage::WaitOccluded(requested) if window.isVisible() && !visible => {
                    self.state = Stage::Occluded { frame, since: Instant::now(), requested };
                }
                Stage::Occluded { requested, .. } if self.simulated.is_none() && (!window.isVisible() || visible) => {
                    // The WindowServer can briefly report occlusion while ordering
                    // the cover. A visible window may present normally until it settles.
                    self.state = Stage::WaitOccluded(requested);
                }
                Stage::Occluded { frame: previous, since, .. } => {
                    assert!(window.isVisible() && !visible);
                    assert!(covers(&cover, &window), "the occluder no longer covers the entire test window");
                    assert_eq!(frame, previous, "scheduled a frame while occluded");
                    if since.elapsed() >= CHECK {
                        let label = if self.simulated.is_some() { "Simulated AppKit occluded state" } else { "AppKit occluded window" };
                        println!("{label} with active pulse and spin: 0 frames in {} ms", since.elapsed().as_millis());
                        self.simulated.take();
                        cover.orderOut(None);
                        window.makeKeyAndOrderFront(None);
                        self.state = Stage::Uncovered(frame);
                    }
                }
                Stage::Uncovered(previous) if visible && frame >= previous + 3 => {
                    println!("Periodic presentation resumed after both visibility transitions");
                    app.close_window(id).unwrap();
                    app.close_window(cover_id.unwrap()).unwrap();
                    return Ok(None);
                }
                _ => {}
            }
            Ok(Some(Duration::from_millis(10)))
        }
    }

    fn covers(cover: &NSWindow, window: &NSWindow) -> bool {
        let outer = cover.frame();
        let inner = window.frame();
        cover.isVisible()
            && cover.isOpaque()
            && cover.level() > window.level()
            && outer.origin.x <= inner.origin.x
            && outer.origin.y <= inner.origin.y
            && outer.origin.x + outer.size.width >= inner.origin.x + inner.size.width
            && outer.origin.y + outer.size.height >= inner.origin.y + inner.size.height
    }

    enum Visibility {
        Minimized,
        Occluded,
    }

    struct InjectedVisibility {
        window: Retained<NSWindow>,
        original: &'static AnyClass,
    }

    impl InjectedVisibility {
        fn inject(window: Retained<NSWindow>, visibility: Visibility) -> Self {
            let object = Retained::as_ptr(&window).cast_mut().cast::<AnyObject>();
            // SAFETY: This window is live on the AppKit thread and class lookup does not mutate it.
            let original = unsafe { &*ffi::object_getClass(object) };
            let name = match visibility {
                Visibility::Minimized => c"OctaraMiniaturizedTestWindow",
                Visibility::Occluded => c"OctaraOccludedTestWindow",
            };
            let mut builder = ClassBuilder::new(name, original).unwrap();
            extern "C-unwind" fn minimized(_: &AnyObject, _: Sel) -> Bool {
                Bool::YES
            }
            extern "C-unwind" fn occluded(_: &AnyObject, _: Sel) -> NSWindowOcclusionState {
                NSWindowOcclusionState::empty()
            }
            // SAFETY: The test subclass adds no ivars and matches the NSWindow getter ABIs.
            // Only this fixture window receives the subclass and Drop restores its original class.
            unsafe {
                match visibility {
                    Visibility::Minimized => builder.add_method(sel!(isMiniaturized), minimized as extern "C-unwind" fn(_, _) -> _),
                    Visibility::Occluded => builder.add_method(sel!(occlusionState), occluded as extern "C-unwind" fn(_, _) -> _),
                }
                ffi::object_setClass(object, builder.register());
                NSNotificationCenter::defaultCenter()
                    .postNotificationName_object(NSWindowDidChangeOcclusionStateNotification, Some(&*object));
            }
            Self { window, original }
        }
    }

    impl Drop for InjectedVisibility {
        fn drop(&mut self) {
            let object = Retained::as_ptr(&self.window).cast_mut().cast::<AnyObject>();
            // SAFETY: The retained window is still live on the AppKit thread. Restore its original
            // class before posting the visibility change through the normal native delegate.
            unsafe {
                ffi::object_setClass(object, self.original);
                NSNotificationCenter::defaultCenter()
                    .postNotificationName_object(NSWindowDidChangeOcclusionStateNotification, Some(&*object));
            }
        }
    }

    fn window(title: &str) -> Option<Retained<NSWindow>> {
        let main = MainThreadMarker::new().expect("AppKit test runs on the main thread");
        NSApplication::sharedApplication(main).windows().iter().find(|window| window.title().to_string() == title)
    }
}
