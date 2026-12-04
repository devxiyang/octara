//! Run on a desktop session with `OCTARA_TEST_NATIVE_WINDOW=1`.

use octara::model::identity::NativeId;
use octara::model::native::{NativePlacement, NativeSlot, TypedNativeProps};
use octara::model::theme::{Color, ColorToken, Theme};
use octara::module::{
    CallTicket, HostLifecycleEvent, HostSurface, HostSurfaceKind, ModuleCallCx, ModuleDispatcher, ModuleError, ModuleId, ModuleInstallCx,
    ModuleLifecycleCx, NativeViewEmitter, NativeViewFactory, NativeViewInstance, OctaraModule, RawNativeSurface,
};
use octara::prelude::*;
use octara::runtime::WindowId;
use octara_host_native::{ShellError, ShellFrames, ShellHook, run_app_with_hook};
use std::any::Any;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const OPAQUE: &str = "Octara presentation test (opaque)";
const TRANSPARENT: &str = "Octara presentation test (transparent)";
const PROBE: &str = "test.native-window";
const PROBE_FINISHED: &str = "finished";

fn main() -> Result<(), ShellError> {
    if std::env::var_os("OCTARA_TEST_NATIVE_WINDOW").is_none() {
        return Ok(());
    }
    let expected_scale = std::env::var("OCTARA_TEST_NATIVE_SCALE")
        .ok()
        .map(|value| value.parse::<f32>())
        .transpose()
        .map_err(|error| ShellError(error.to_string()))?;
    let transparent = Theme::default().color(ColorToken::Canvas, Color::TRANSPARENT);
    let probe = Rc::new(RefCell::new(Probe::default()));
    let windows = AppDefinition::new()
        .with_module(ProbeModule(probe.clone()))
        .window(WindowDefinition::new(
            WindowOptions {
                presentation: WindowPresentation { title: OPAQUE.into(), ..Default::default() },
                position: Some(Point::new(32.0, 64.0)),
                ..Default::default()
            },
            |_| probe_view("Opaque"),
        ))
        .window(WindowDefinition::new(
            WindowOptions {
                presentation: WindowPresentation { title: TRANSPARENT.into(), theme: transparent, ..Default::default() },
                position: Some(Point::new(128.0, 96.0)),
                ..Default::default()
            },
            |_| probe_view("Transparent"),
        ));
    run_app_with_hook(
        windows,
        TestWindows { started: Instant::now(), observed_first: [false; 2], idle_probe: None, commands_sent: false, expected_scale },
    )?;
    probe.borrow().verify();
    println!("Native cutouts presented and both Always scrollbars stayed idle after the first settled frames");
    if let Some(scale) = expected_scale {
        println!("Both native windows presented at scale {scale}");
    }
    Ok(())
}

fn probe_view(label: &'static str) -> El {
    vstack()
        .child(text(label))
        .child(
            hstack()
                .width(logical_pixels(96.0))
                .height(logical_pixels(64.0))
                .scroll(octara::Axis::Horizontal)
                .scroll(octara::Axis::Vertical)
                .scrollbar(ScrollbarVisibility::Always)
                .child(hstack().width(logical_pixels(192.0)).height(logical_pixels(128.0)).shrink(0.0).background(rgb(0x24_68_ac))),
        )
        .child(
            typed_native_view(PROBE, TypedNativeProps::new(label, None))
                .test_id(PROBE)
                .width(logical_pixels(16.0))
                .height(logical_pixels(16.0))
                .on_typed_native(move |write, event, reply: &&str| {
                    assert_eq!(event, PROBE_FINISHED);
                    assert_eq!(*reply, label);
                    write.close_window(write.window_id().expect("native view event has a window"));
                }),
        )
}

#[derive(Default)]
struct Probe {
    lifecycle: Vec<HostLifecycleEvent>,
    created: BTreeSet<WindowId>,
    placed: BTreeSet<WindowId>,
    dropped: BTreeSet<WindowId>,
}

impl Probe {
    fn verify(&self) {
        assert!(matches!(self.lifecycle.first(), Some(HostLifecycleEvent::AppLaunched { .. })));
        assert_eq!(self.lifecycle.last(), Some(&HostLifecycleEvent::WillTerminate));
        assert_eq!(self.created.len(), 2);
        assert_eq!(self.created, self.placed);
        assert_eq!(self.created, self.dropped);
        for &window in &self.created {
            let attached = HostLifecycleEvent::WindowAttached { window };
            let detached = HostLifecycleEvent::WindowDetached { window };
            let events: Vec<_> = self.lifecycle.iter().filter(|&event| event == &attached || event == &detached).collect();
            assert_eq!(events, [&attached, &detached]);
        }
    }
}

struct ProbeModule(Rc<RefCell<Probe>>);

impl OctaraModule for ProbeModule {
    fn id(&self) -> ModuleId {
        ModuleId(PROBE)
    }

    fn install(&mut self, cx: &mut ModuleInstallCx<'_>) -> Result<(), ModuleError> {
        cx.native_views().register(ProbeFactory(self.0.clone()))
    }

    fn call(&mut self, _: CallTicket, _: Box<dyn Any>, _: &mut ModuleCallCx<'_>) {}

    fn on_lifecycle(&mut self, event: &HostLifecycleEvent, _: &mut ModuleLifecycleCx<'_>) {
        self.0.borrow_mut().lifecycle.push(event.clone());
    }
}

struct ProbeFactory(Rc<RefCell<Probe>>);

impl NativeViewFactory for ProbeFactory {
    fn kind(&self) -> &'static str {
        PROBE
    }

    fn create(
        &mut self,
        surface: HostSurface<'_>,
        _: NativeId,
        slot: NativeSlot,
        props: Box<dyn Any>,
        emitter: NativeViewEmitter,
    ) -> Result<Box<dyn NativeViewInstance>, ModuleError> {
        assert!(matches!(
            (surface.kind(), surface.raw_native()),
            (HostSurfaceKind::MacOs, Some(RawNativeSurface::AppKit { .. }))
                | (HostSurfaceKind::Ios, Some(RawNativeSurface::UiKit { .. }))
                | (HostSurfaceKind::Windows, Some(RawNativeSurface::Win32 { .. }))
                | (HostSurfaceKind::Linux, Some(RawNativeSurface::Wayland { .. } | RawNativeSurface::Xlib { .. }))
        ));
        let window = surface.window().expect("native view has an attached window");
        assert_eq!(slot, NativeSlot::Overlay);
        let label = *props.downcast::<&'static str>().expect("typed props");
        assert!(matches!(label, "Opaque" | "Transparent"));
        self.0.borrow_mut().created.insert(window);
        Ok(Box::new(ProbeView { state: self.0.clone(), window, label, emitter, callback: None }))
    }
}

struct ProbeView {
    state: Rc<RefCell<Probe>>,
    window: WindowId,
    label: &'static str,
    emitter: NativeViewEmitter,
    callback: Option<JoinHandle<()>>,
}

impl NativeViewInstance for ProbeView {
    fn update(&mut self, _: Box<dyn Any>) {}

    fn place(&mut self, _: &NativePlacement) {
        self.state.borrow_mut().placed.insert(self.window);
    }

    fn call(&mut self, _: CallTicket, command: Box<dyn Any>, _: ModuleDispatcher) {
        command.downcast::<()>().expect("typed close command");
        let emitter = self.emitter.clone();
        let label = self.label;
        self.callback = Some(std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            emitter.emit(PROBE_FINISHED, label, None).expect("send a native view event from the worker");
        }));
    }
}

impl Drop for ProbeView {
    fn drop(&mut self) {
        if let Some(callback) = self.callback.take() {
            callback.join().expect("native view callback finished");
        }
        self.state.borrow_mut().dropped.insert(self.window);
    }
}

struct TestWindows {
    started: Instant,
    observed_first: [bool; 2],
    idle_probe: Option<([u64; 2], Instant)>,
    commands_sent: bool,
    expected_scale: Option<f32>,
}

impl ShellHook for TestWindows {
    fn tick(&mut self, app: &mut App, frames: &ShellFrames<'_>) -> Result<Option<Duration>, ShellError> {
        if self.commands_sent {
            return Err(ShellError("native view callbacks did not close both windows".into()));
        }
        let mut finished = Vec::new();
        let mut ready = 0;
        let mut submitted_frames = [0; 2];
        for (&id, window) in app.runtime().windows() {
            let title = window.presentation().title.as_ref();
            let index = usize::from(title == TRANSPARENT);
            let receipt = frames.presented(id);
            if receipt.is_some()
                && let Some((visible, opaque)) = appkit_window(title)
            {
                assert!(visible, "{title}");
                assert!(!opaque, "{title} displays a native cutout");
            }
            if let Some(receipt) = receipt {
                submitted_frames[index] = receipt.stamp.frame;
                if !self.observed_first[index] {
                    assert_eq!(receipt.stamp.frame, 1, "{title}");
                    self.observed_first[index] = true;
                }
                let scale_matches = self.expected_scale.is_none_or(|scale| window.options().viewport.scale == scale);
                let scanout_settled = frames.last_scanout(id).is_some_and(|scanout| scanout.presented_at_ns.is_some());
                ready += usize::from(receipt.gpu_complete && receipt.presented_at_ns.is_some() && scanout_settled && scale_matches);
            }
            finished.push(id);
        }
        if ready == 2 {
            let now = Instant::now();
            if self.idle_probe.is_none_or(|(frames, _)| frames != submitted_frames) {
                self.idle_probe = Some((submitted_frames, now));
            }
            let (_, idle_since) = self.idle_probe.unwrap();
            if now.duration_since(idle_since) < Duration::from_millis(200) {
                if self.started.elapsed() > Duration::from_secs(15) {
                    return Err(ShellError("idle windows kept submitting frames with Always scrollbars".into()));
                }
                return Ok(Some(Duration::from_millis(8)));
            }
            for id in finished {
                app.update_window(id, |write| assert!(write.send_typed_native_command(PROBE, (), None)))
                    .map_err(|error| ShellError(error.to_string()))?;
            }
            self.commands_sent = true;
            // The callbacks wake the host while this hook waits. Its next tick is a timeout.
            return Ok(Some(Duration::from_secs(15)));
        }
        self.idle_probe = None;
        if self.started.elapsed() > Duration::from_secs(15) {
            return Err(ShellError(format!("only {ready} of two windows presented a first frame")));
        }
        Ok(Some(Duration::from_millis(8)))
    }
}

#[cfg(target_os = "macos")]
fn appkit_window(title: &str) -> Option<(bool, bool)> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;
    NSApplication::sharedApplication(MainThreadMarker::new().expect("main thread"))
        .windows()
        .iter()
        .find(|window| window.title().to_string() == title)
        .map(|window| (window.isVisible(), window.isOpaque()))
}

#[cfg(not(target_os = "macos"))]
fn appkit_window(_: &str) -> Option<(bool, bool)> {
    None
}
