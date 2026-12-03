use super::{Archive, Initial, InitialWindow, ReproError};
use crate::{
    HeadlessDriver,
    driver::{CaptureProvider, HeadlessCapture, PaintedCapture},
    replay::Event,
};
use octara::{
    App, AppDefinition,
    module::{ModuleCall, ModuleError, ModuleObservation, ModuleObservationKind},
};
use octara_pipeline::NativeEngineConfig;
use serde::Serialize;
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    time::Duration,
};

/// Successful comparisons against the recorded deterministic reference data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Verification {
    pub events: usize,
    pub cycles: usize,
    pub windows: usize,
    pub module_observations: usize,
}

impl Archive {
    pub fn verify(&self, app: &str, definition: AppDefinition) -> Result<Verification, ReproError> {
        self.verify_with(app, definition, |_, _, _| Ok(()))
    }

    /// Replay with an offscreen GPU readback provider to verify recorded pixels.
    pub fn verify_with_capture(&self, app: &str, definition: AppDefinition, capture: PaintedCapture) -> Result<Verification, ReproError> {
        self.verify_configured(app, definition, Some(HeadlessCapture::Legacy(capture)), |_, _, _| Ok(()))
    }

    /// Replay with a persistent provider for direct-frame pixels.
    pub fn verify_with_capture_provider(
        &self,
        app: &str,
        definition: AppDefinition,
        provider: CaptureProvider,
    ) -> Result<Verification, ReproError> {
        self.verify_configured(app, definition, Some(HeadlessCapture::Direct(provider)), |_, _, _| Ok(()))
    }

    /// Reconstruct the application using the recorded initial state and run the trace.
    /// A fixture can install typed module mocks before the application mounts.
    pub fn verify_with(
        &self,
        app: &str,
        definition: AppDefinition,
        configure: impl FnOnce(&mut App, &Initial, &RecordedMocks<'_>) -> Result<(), ReproError>,
    ) -> Result<Verification, ReproError> {
        self.verify_configured(app, definition, None, configure)
    }

    fn verify_configured(
        &self,
        app: &str,
        definition: AppDefinition,
        capture: Option<HeadlessCapture>,
        configure: impl FnOnce(&mut App, &Initial, &RecordedMocks<'_>) -> Result<(), ReproError>,
    ) -> Result<Verification, ReproError> {
        self.validate()?;
        if self.app != app {
            return Err(ReproError::WrongApp { expected: self.app.clone(), actual: app.into() });
        }
        let redactions = self.trace.entries().iter().map(|entry| entry.event.redactions()).sum();
        if redactions != 0 {
            return Err(ReproError::Redacted { count: redactions });
        }
        if self.initial.system_fonts && !cfg!(feature = "system-fonts") {
            return Err(ReproError::Invalid("replay requires a headless runner built with the system-fonts feature"));
        }

        let expected_modules = self
            .trace
            .entries()
            .iter()
            .filter_map(|entry| match &entry.event {
                Event::Module(observation) => Some(observation),
                _ => None,
            })
            .collect::<Vec<_>>();
        let mut driver = self.initial.driver()?;
        if let Some(capture) = capture {
            driver = driver.with_capture_bridge(capture);
        } else if self.reference.windows.iter().any(|window| window.pixels.is_some()) {
            return Err(ReproError::Invalid("pixel verification requires an offscreen GPU readback provider"));
        }
        configure(driver.app_mut(), &self.initial, &RecordedMocks(&expected_modules))?;

        let actual_modules = Rc::new(RefCell::new(Vec::new()));
        let mut cycles = Vec::with_capacity(self.cycles.len());
        let boundary = self.initial.mount_after_entries.unwrap_or(0);
        let is_startup = self.initial.mount_after_entries.is_some();
        if is_startup {
            observe_modules(driver.app_mut(), &actual_modules);
        }
        let prepared = definition.prepare(driver.app_mut(), Some(self.initial.restart.clone()))?;
        driver.replay_repro_range(&self.trace, 0..boundary, &mut cycles)?;
        let mut windows = self.initial.windows.iter().collect::<Vec<_>>();
        prepared.mount(driver.app_mut(), |options| {
            if let Some(index) = windows.iter().position(|window| window.persistence_key == options.persistence_key) {
                let window = windows.remove(index);
                options.viewport = window.viewport;
                options.touch = window.touch;
            }
        })?;
        let runtime = driver.app_mut().runtime_mut();
        for window in &self.initial.windows {
            if let Some(interval) = window.frame_interval {
                runtime.set_window_frame_interval(window.id, interval);
            }
        }
        driver.sync_native_views()?;
        compare(&self.initial.windows, &InitialWindow::capture(driver.app()), "initial windows")?;
        if !is_startup {
            observe_modules(driver.app_mut(), &actual_modules);
        }

        let events = self.trace.entries().len();
        driver.replay_repro_range(&self.trace, boundary..events, &mut cycles)?;
        compare(&self.cycles, &cycles, "cycle receipts")?;
        self.verify_reference(&mut driver)?;
        compare(&expected_modules, &actual_modules.borrow().iter().collect::<Vec<_>>(), "module observations")?;
        Ok(Verification {
            events,
            cycles: cycles.len(),
            windows: self.reference.windows.len(),
            module_observations: expected_modules.len(),
        })
    }

    fn verify_reference(&self, driver: &mut HeadlessDriver) -> Result<(), ReproError> {
        let now = driver.app().runtime().now();
        if self.reference.at < now {
            return Err(ReproError::Divergence { component: "final virtual clock", index: 0 });
        }
        if self.reference.at > now {
            driver.app_mut().runtime_mut().advance_host_to(self.reference.at)?;
            driver.sync_native_views()?;
        }
        let actual = driver.repro_reference()?;
        let expected = &self.reference.windows;
        let actual = &actual.windows;
        for (index, (expected, actual)) in expected.iter().zip(actual).enumerate() {
            for (matches, component) in [
                (expected.id == actual.id, "final windows"),
                (expected.layout == actual.layout, "layout"),
                (expected.observation == actual.observation, "tree observation"),
                (expected.pixels.is_none() || expected.pixels == actual.pixels, "GPU reference pixels"),
            ] {
                if !matches {
                    return Err(ReproError::Divergence { component, index });
                }
            }
        }
        if expected.len() != actual.len() {
            return Err(ReproError::Divergence { component: "final windows", index: expected.len().min(actual.len()) });
        }
        Ok(())
    }
}

impl Initial {
    fn driver(&self) -> Result<HeadlessDriver, ReproError> {
        let config = NativeEngineConfig {
            system_fonts: self.system_fonts,
            supports_window_vibrancy: self.supports_window_vibrancy,
            ..NativeEngineConfig::default()
        };
        let mut driver = HeadlessDriver::with_namespace(self.namespace, config);
        let runtime = driver.app_mut().runtime_mut();
        if let Some(state) = self.random {
            runtime.restore_deterministic_random(state);
        }
        runtime.set_frame_interval(self.frame_interval);
        if self.clock != Duration::ZERO {
            runtime.advance_host_to(self.clock)?;
        }
        runtime.set_system_preferences(self.preferences.clone())?;
        if self.telemetry {
            runtime.enable_frame_telemetry();
        }
        Ok(driver)
    }
}

fn observe_modules(app: &mut App, log: &Rc<RefCell<Vec<ModuleObservation>>>) {
    let log = Rc::clone(log);
    app.runtime_mut().set_module_observer(Some(Box::new(move |observation| log.borrow_mut().push(observation))));
}

fn compare<T: PartialEq>(expected: &[T], actual: &[T], component: &'static str) -> Result<(), ReproError> {
    if let Some(index) = expected.iter().zip(actual).position(|(expected, actual)| expected != actual) {
        return Err(ReproError::Divergence { component, index });
    }
    if expected.len() != actual.len() {
        return Err(ReproError::Divergence { component, index: expected.len().min(actual.len()) });
    }
    Ok(())
}

/// Module replies recorded as privacy-filtered inspection summaries.
pub struct RecordedMocks<'a>(&'a [&'a ModuleObservation]);

impl RecordedMocks<'_> {
    /// Decode the recorded summaries as synchronous replies for a specific Rust call type.
    /// Use a unique module and method pair for each mocked call type. The caller
    /// chooses a decoder because the summary may omit fields or use another shape.
    pub fn stub<C: ModuleCall>(
        &self,
        app: &mut App,
        mut decode: impl FnMut(Option<&Value>) -> Result<C::Output, ModuleError> + 'static,
    ) -> Result<(), ReproError> {
        if C::SENSITIVE {
            return Err(ReproError::Invalid("sensitive module replies cannot be replayed as mocks"));
        }
        let mut replies = VecDeque::new();
        let matching = self.0.iter().copied().filter(|event| event.module == C::MODULE.0 && event.name == C::METHOD);
        let by_ticket = matching
            .clone()
            .filter(|event| event.kind == ModuleObservationKind::Reply)
            .map(|reply| (reply.ticket, reply))
            .collect::<BTreeMap<_, _>>();
        for call in matching.filter(|event| event.kind == ModuleObservationKind::Call) {
            let Some(reply) = by_ticket.get(&call.ticket).filter(|reply| reply.at == call.at) else {
                return Err(ReproError::Invalid("asynchronous or incomplete module replies require a timed module mock"));
            };
            replies.push_back(reply.payload.clone());
        }
        app.runtime_mut().stub_module_call::<C>(move |_| {
            let payload = replies.pop_front().ok_or(ModuleError::Unavailable)?;
            decode(payload.as_ref())
        });
        Ok(())
    }
}
