use objc2::rc::Retained;
use objc2_avf_audio::{AVAudioSession, AVAudioSessionCategoryPlayback, AVAudioSessionCategoryRecord, AVAudioSessionPortDescription};

use super::*;

pub(super) fn list() -> Result<Vec<AudioDevice>> {
    // SAFETY: These are read-only AVAudioSession route and port snapshots.
    unsafe {
        let session = AVAudioSession::sharedInstance();
        let route = session.currentRoute();
        let inputs = session.availableInputs().unwrap_or_else(|| route.inputs());
        let outputs = route.outputs();
        Ok(inputs
            .iter()
            .map(|port| describe(&port, DeviceKind::Input))
            .chain(outputs.iter().map(|port| describe(&port, DeviceKind::Output)))
            .collect())
    }
}

fn describe(port: &AVAudioSessionPortDescription, kind: DeviceKind) -> AudioDevice {
    // SAFETY: The caller holds a live route port description.
    unsafe { AudioDevice { id: port.UID().to_string(), label: port.portName().to_string(), kind } }
}

pub(super) struct Route(Retained<AVAudioSession>);

impl Drop for Route {
    fn drop(&mut self) {
        // SAFETY: The engine has stopped and the module owns this activation.
        let _ = unsafe { self.0.setActive_error(false) };
    }
}

pub(super) fn configure(_: &AVAudioEngine, kind: DeviceKind, device: Option<&str>) -> Result<Route> {
    // SAFETY: The module configures its session category before creating an I/O
    // node. A preferred input must be in the session's current input list.
    unsafe {
        let category = match kind {
            DeviceKind::Input => AVAudioSessionCategoryRecord,
            DeviceKind::Output => AVAudioSessionCategoryPlayback,
        }
        .ok_or(ModuleError::Unavailable)?;
        let session = AVAudioSession::sharedInstance();
        session.setCategory_error(category).map_err(|_| failure())?;
        session.setActive_error(true).map_err(|_| failure())?;
        let route = Route(session);
        if let Some(device) = device {
            match kind {
                DeviceKind::Input => {
                    let inputs = route.0.availableInputs().ok_or(ModuleError::Unavailable)?;
                    let port = inputs
                        .iter()
                        .find(|port| port.UID().to_string() == device)
                        .ok_or_else(|| ModuleError::InvalidArgs("unknown audio input".into()))?;
                    route.0.setPreferredInput_error(Some(&port)).map_err(|_| failure())?;
                }
                DeviceKind::Output => {
                    // iOS owns route choice through the system audio route picker.
                    if !route.0.currentRoute().outputs().iter().any(|port| port.UID().to_string() == device) {
                        return Err(ModuleError::Unavailable);
                    }
                }
            }
        }
        Ok(route)
    }
}
