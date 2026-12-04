use super::Shell;
use crate::ShellHook;
#[cfg(debug_assertions)]
use crate::ShellTraceEvent;
use octara::App;
use octara::module::HostLifecycleEvent;
use octara::runtime::cycle::{AppError, CycleReceipt};
use octara::runtime::{Input, WindowId};
use octara_core::model::input::TimedPacket;
use octara_core::model::system::SystemEvent;
use octara_core::model::window::SystemPreferences;
use std::time::Duration;

#[cfg(debug_assertions)]
pub(super) fn active_hook(hook: &mut Option<Box<dyn ShellHook>>) -> Option<&mut (dyn ShellHook + 'static)> {
    hook.as_deref_mut().filter(|hook| hook.trace_enabled())
}

#[cfg(debug_assertions)]
pub(super) fn cycle(
    app: &mut App,
    hook: &mut dyn ShellHook,
    event: ShellTraceEvent<'_>,
    run: impl FnOnce(&mut App) -> Result<CycleReceipt, AppError>,
) -> Result<CycleReceipt, AppError> {
    hook.before_trace(app, event);
    let receipt = run(app)?;
    hook.after_trace(app, event, Some(&receipt));
    Ok(receipt)
}

#[cfg(debug_assertions)]
pub(super) fn operation(
    app: &mut App,
    hook: &mut dyn ShellHook,
    event: ShellTraceEvent<'_>,
    run: impl FnOnce(&mut App) -> Result<(), AppError>,
) -> Result<(), AppError> {
    hook.before_trace(app, event);
    run(app)?;
    hook.after_trace(app, event, None);
    Ok(())
}

pub(super) fn dispatch_frame_inputs(
    app: &mut App,
    _hook: &mut Option<Box<dyn ShellHook>>,
    window: WindowId,
    inputs: impl IntoIterator<Item = TimedPacket<Input>>,
    time: Option<Duration>,
    _keyboard_open: Option<bool>,
) -> Result<CycleReceipt, AppError> {
    #[cfg(debug_assertions)]
    if let Some(hook) = active_hook(_hook)
        && app.runtime().window(window).is_some()
    {
        // Only retain the batch while recording. The ordinary host path streams
        // the native queue directly into the runtime and keeps its allocation.
        let inputs: Vec<_> = inputs.into_iter().collect();
        let event = ShellTraceEvent::FrameInputs { window, inputs: &inputs, time, keyboard_open: _keyboard_open };
        return cycle(app, hook, event, |app| app.runtime_mut().dispatch_timed_frame_inputs(window, inputs.iter().cloned(), time));
    }
    app.runtime_mut().dispatch_timed_frame_inputs(window, inputs, time)
}

impl Shell {
    pub(super) fn advance_runtime_clock(&mut self) -> Result<CycleReceipt, AppError> {
        let time = self.input_time();
        let advance = |app: &mut App| match time {
            Some(time) => app.runtime_mut().advance_host_to(time),
            None => app.runtime_mut().settle(),
        };
        #[cfg(debug_assertions)]
        if let Some(hook) = active_hook(&mut self.hook) {
            return cycle(&mut self.app, hook, ShellTraceEvent::HostClock { time }, advance);
        }
        advance(&mut self.app)
    }

    pub(super) fn dispatch_runtime_system(&mut self, window: Option<WindowId>, event: SystemEvent) -> Result<CycleReceipt, AppError> {
        #[cfg(debug_assertions)]
        if let Some(hook) = active_hook(&mut self.hook) {
            return cycle(&mut self.app, hook, ShellTraceEvent::System { window, event: &event }, |app| {
                app.dispatch_system(window, event.clone())
            });
        }
        self.app.dispatch_system(window, event)
    }

    pub(super) fn dispatch_runtime_lifecycle(&mut self, event: HostLifecycleEvent) -> Result<CycleReceipt, AppError> {
        #[cfg(debug_assertions)]
        if let Some(hook) = active_hook(&mut self.hook) {
            return cycle(&mut self.app, hook, ShellTraceEvent::Lifecycle(&event), |app| {
                app.runtime_mut().dispatch_lifecycle(event.clone())
            });
        }
        self.app.runtime_mut().dispatch_lifecycle(event)
    }

    pub(super) fn close_runtime_window(&mut self, window: WindowId) -> Result<(), AppError> {
        #[cfg(debug_assertions)]
        if let Some(hook) = active_hook(&mut self.hook) {
            return operation(&mut self.app, hook, ShellTraceEvent::CloseWindow(window), |app| app.close_window(window));
        }
        self.app.close_window(window)
    }

    pub(super) fn set_runtime_preferences(&mut self, preferences: SystemPreferences) -> Result<(), AppError> {
        #[cfg(debug_assertions)]
        if let Some(hook) = active_hook(&mut self.hook) {
            return operation(&mut self.app, hook, ShellTraceEvent::Preferences(&preferences), |app| {
                app.runtime_mut().set_system_preferences(preferences.clone())
            });
        }
        self.app.runtime_mut().set_system_preferences(preferences)
    }

    pub(super) fn display_frame(&mut self, window: WindowId, time: Duration, interval: Duration) {
        #[cfg(debug_assertions)]
        let mut hook = active_hook(&mut self.hook);
        #[cfg(debug_assertions)]
        let event = ShellTraceEvent::DisplayFrame { window, time, interval };
        #[cfg(debug_assertions)]
        if let Some(hook) = hook.as_deref_mut() {
            hook.before_trace(&self.app, event);
        }
        self.app.runtime_mut().set_window_frame_interval(window, interval);
        self.app.runtime_mut().display_frame(window, time);
        #[cfg(debug_assertions)]
        if let Some(hook) = hook {
            hook.after_trace(&self.app, event, None);
        }
    }

    pub(super) fn use_display_frames(&mut self, window: WindowId) {
        #[cfg(debug_assertions)]
        let mut hook = active_hook(&mut self.hook);
        #[cfg(debug_assertions)]
        let event = ShellTraceEvent::UseDisplayFrames(window);
        #[cfg(debug_assertions)]
        if let Some(hook) = hook.as_deref_mut() {
            hook.before_trace(&self.app, event);
        }
        self.app.runtime_mut().use_display_frames(window);
        #[cfg(debug_assertions)]
        if let Some(hook) = hook {
            hook.after_trace(&self.app, event, None);
        }
    }
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::*;
    use crate::os::{HostWake, OsHost, OsWindow, OsWindowContext, PlatformEvent, PlatformSender, ShellDriver};
    use crate::{NativeAppOptions, ShellConfig, ShellError, ShellTraceStartup};
    use octara::{AppDefinition, WindowOptions, prelude::hstack};
    use octara_core::model::input::{InputTimestamps, InteractionEvent};
    use octara_pipeline::NativeEngine;
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::sync::Arc;

    #[derive(Debug, PartialEq, Eq)]
    struct Observation {
        now: Duration,
        timestamps: Vec<Option<InputTimestamps>>,
        receipt: Option<CycleReceipt>,
    }

    struct Bridge {
        window: WindowId,
        time: Duration,
        observations: Rc<RefCell<Vec<Observation>>>,
    }

    impl Bridge {
        fn observe(&self, app: &App, event: ShellTraceEvent<'_>, receipt: Option<CycleReceipt>) {
            let ShellTraceEvent::FrameInputs { window, inputs, time, keyboard_open } = event else {
                panic!("Expected a frame input batch");
            };
            assert_eq!(window, self.window);
            assert_eq!(time, Some(self.time));
            assert_eq!(keyboard_open, Some(false));
            assert!(matches!(inputs[0].event, Input::Interaction(InteractionEvent::WindowActive(true))));
            assert!(matches!(inputs[1].event, Input::Interaction(InteractionEvent::PointerLeave)));
            self.observations.borrow_mut().push(Observation {
                now: app.runtime().now(),
                timestamps: inputs.iter().map(|packet| packet.timestamps).collect(),
                receipt,
            });
        }
    }

    impl ShellHook for Bridge {
        fn trace_enabled(&self) -> bool {
            true
        }

        fn before_trace(&mut self, app: &App, event: ShellTraceEvent<'_>) {
            self.observe(app, event, None);
        }

        fn after_trace(&mut self, app: &App, event: ShellTraceEvent<'_>, receipt: Option<&CycleReceipt>) {
            self.observe(app, event, receipt.copied());
        }

        fn tick(&mut self, _: &mut App, _: &crate::ShellFrames<'_>) -> Result<Option<Duration>, ShellError> {
            Ok(None)
        }
    }

    #[test]
    fn traces_a_timed_batch_as_one_runtime_operation() {
        let mut app = App::new(|_, _| Box::new(NativeEngine::new(Default::default())));
        let window = app.open_window(WindowOptions::default(), |_| hstack()).unwrap();
        let observations = Rc::new(RefCell::new(Vec::new()));
        let time = Duration::from_millis(20);
        let timestamps =
            [(10, 10), (12, 15)].map(|(first, last)| Some(InputTimestamps::new(Duration::from_millis(first), Duration::from_millis(last))));
        let mut hook: Option<Box<dyn ShellHook>> = Some(Box::new(Bridge { window, time, observations: observations.clone() }));
        let inputs = [
            TimedPacket { event: Input::Interaction(InteractionEvent::WindowActive(true)), timestamps: timestamps[0] },
            TimedPacket { event: Input::Interaction(InteractionEvent::PointerLeave), timestamps: timestamps[1] },
        ];
        let receipt = dispatch_frame_inputs(&mut app, &mut hook, window, inputs, Some(time), Some(false)).unwrap();
        assert!(receipt.delivered);
        assert_eq!(
            *observations.borrow(),
            [
                Observation { now: Duration::ZERO, timestamps: timestamps.to_vec(), receipt: None },
                Observation { now: time, timestamps: timestamps.to_vec(), receipt: Some(receipt) },
            ]
        );
    }

    struct LaunchHost;

    impl OsHost for LaunchHost {
        fn run(self: Box<Self>, _: Box<dyn ShellDriver>) -> Result<(), String> {
            unreachable!("The test drives the shell directly");
        }

        fn wake(&self) -> HostWake {
            Arc::new(|| {})
        }

        fn reduced_motion(&self) -> Option<bool> {
            Some(true)
        }

        fn take_launch_items(&mut self) -> (Vec<String>, Vec<PathBuf>) {
            (vec!["octara:launch".to_owned()], Vec::new())
        }

        fn create_window(&mut self, _: WindowId, _: &WindowOptions, _: OsWindowContext<'_>) -> Result<Box<dyn OsWindow>, String> {
            unreachable!("The test application has no native windows");
        }
    }

    struct LaunchBridge(Rc<RefCell<Vec<&'static str>>>);

    impl ShellHook for LaunchBridge {
        fn trace_started(&mut self, app: &mut App, startup: ShellTraceStartup<'_>) {
            assert!(app.runtime().host_system_preferences().reduced_motion);
            assert!(startup.restart.is_none());
            self.0.borrow_mut().push("initial");
        }

        fn trace_mounted(&mut self, _: &mut App) {
            self.0.borrow_mut().push("mounted");
        }

        fn trace_enabled(&self) -> bool {
            true
        }

        fn after_trace(&mut self, _: &App, event: ShellTraceEvent<'_>, receipt: Option<&CycleReceipt>) {
            let operation = match event {
                ShellTraceEvent::System { window: None, event: SystemEvent::OpenUrl(url) } => {
                    assert_eq!(url.as_str(), "octara:launch");
                    assert_eq!(receipt, Some(&CycleReceipt::default()));
                    "launch URL"
                }
                ShellTraceEvent::Lifecycle(HostLifecycleEvent::AppLaunched { .. }) => "launched",
                ShellTraceEvent::Lifecycle(HostLifecycleEvent::AppForeground) => "foreground",
                ShellTraceEvent::HostClock { time: None } => "settle",
                _ => panic!("Unexpected startup operation"),
            };
            self.0.borrow_mut().push(operation);
        }

        fn tick(&mut self, _: &mut App, _: &crate::ShellFrames<'_>) -> Result<Option<Duration>, ShellError> {
            Ok(None)
        }
    }

    #[test]
    fn anchors_startup_around_cold_urls_and_before_lifecycle_dispatch() {
        let operations = Rc::new(RefCell::new(Vec::new()));
        let startup = operations.clone();
        let mut driver = super::super::Driver::new(
            AppDefinition::new().startup(move |_| {
                startup.borrow_mut().push("startup");
                Ok(())
            }),
            NativeAppOptions {
                config: Some(ShellConfig { manual_clock: true, ..Default::default() }),
                hook: Some(Box::new(LaunchBridge(operations.clone()))),
                ..Default::default()
            },
        );
        let mut host = LaunchHost;
        driver.start(&mut host, PlatformSender::new(|_| {})).unwrap();
        driver.event(&mut host, PlatformEvent::Lifecycle(HostLifecycleEvent::AppForeground)).unwrap();
        driver.event(&mut host, PlatformEvent::Launched).unwrap();
        assert_eq!(*operations.borrow(), ["initial", "launch URL", "startup", "mounted", "launched", "foreground", "settle"]);
    }
}
