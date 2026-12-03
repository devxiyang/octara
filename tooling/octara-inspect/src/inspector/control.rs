use super::{AgentCommand, AgentReceipt, AgentRequest, App, InspectHost, InspectionState, codes, replay};

impl InspectionState {
    pub(super) fn attach_module_trace(&self, app: &mut App) {
        let recorder = self.recorder.clone();
        #[cfg(all(debug_assertions, feature = "native", not(target_arch = "wasm32")))]
        let repro = self.recording.trace();
        let active = recorder.is_some();
        #[cfg(all(debug_assertions, feature = "native", not(target_arch = "wasm32")))]
        let active = active || repro.is_some();
        let observer = active.then(move || {
            let record = move |observation: octara::module::ModuleObservation| {
                let entry = replay::Entry { at: observation.at, event: replay::Event::Module(observation) };
                if let Some(recorder) = &recorder {
                    recorder.borrow_mut().record(entry.clone());
                }
                #[cfg(all(debug_assertions, feature = "native", not(target_arch = "wasm32")))]
                if let Some(repro) = &repro {
                    super::recording::append(repro, entry);
                }
            };
            Box::new(record) as Box<dyn FnMut(_)>
        });
        app.runtime_mut().set_module_observer(observer);
    }

    pub(super) fn control(
        &mut self,
        app: &mut App,
        host: &mut impl InspectHost,
        request: &AgentRequest,
        receipt: &mut AgentReceipt,
    ) -> bool {
        let repro = matches!(request.command, AgentCommand::StartRepro { .. } | AgentCommand::CaptureRepro { .. });
        if !repro && !matches!(request.command, AgentCommand::ExportRestartState | AgentCommand::Shutdown) {
            return false;
        }
        if request.window.is_some() {
            receipt.fail(&codes::INSPECT_REQUEST, "application commands cannot specify a window", false);
            return true;
        }
        if repro {
            #[cfg(all(debug_assertions, feature = "native", not(target_arch = "wasm32")))]
            return self.repro_control(app, host, request, receipt);
            #[cfg(not(all(debug_assertions, feature = "native", not(target_arch = "wasm32"))))]
            {
                receipt.fail(&codes::INSPECT_REPRO_UNAVAILABLE, "this host cannot record reproductions", false);
                return true;
            }
        }
        match request.command {
            AgentCommand::ExportRestartState if host.supports_restart_state() => {
                if app.runtime().is_failed() {
                    receipt.fail(&codes::APP_FAILED, "application stopped after a failed cycle", false);
                } else {
                    #[cfg(debug_assertions)]
                    let state = app.export_dev_restart();
                    #[cfg(not(debug_assertions))]
                    let state = app.export_persisted();
                    receipt.restart_state = Some(state);
                }
            }
            AgentCommand::Shutdown if host.request_shutdown() => {}
            _ => receipt.fail(&codes::INSPECT_RESTART_UNAVAILABLE, "restart commands require a dev host", false),
        }
        true
    }
}
