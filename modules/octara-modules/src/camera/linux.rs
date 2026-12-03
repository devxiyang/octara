//! PipeWire and V4L2 preview using the GStreamer command-line runtime.

use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::process::{Child, Command, Stdio};
use std::thread;

use octara::module::WorkerQos;
use serde_json::Value;

use super::*;

const WIDTH: u32 = 640;
const HEIGHT: u32 = 480;

pub(super) fn supports(host: HostSurfaceKind) -> bool {
    host == HostSurfaceKind::Linux
}

pub(super) fn permission() -> PermissionStatus {
    PermissionStatus::NotDetermined
}

pub(super) fn request_permission(complete: impl FnOnce(Result<PermissionStatus>) + Send + 'static) {
    let complete = Arc::new(Mutex::new(Some(complete)));
    let callback = complete.clone();
    let worker = thread::Builder::new().name("octara-camera-permission".into()).spawn(move || {
        let status = if element_exists("pipewiresrc") && !pipewire_devices().is_empty() {
            PermissionStatus::Granted
        } else if element_exists("v4l2src") {
            v4l_permission()
        } else {
            PermissionStatus::Unavailable
        };
        if let Some(complete) = callback.lock().expect("camera permission callback").take() {
            complete(Ok(status));
        }
    });
    if let Err(error) = worker
        && let Some(complete) = complete.lock().expect("camera permission callback").take()
    {
        complete(Err(ModuleError::Failed(error.to_string())));
    }
}

fn v4l_permission() -> PermissionStatus {
    let mut denied = false;
    for device in v4l_devices() {
        let path = device.id.trim_start_matches("v4l2:");
        match OpenOptions::new().read(true).open(path) {
            Ok(_) => return PermissionStatus::Granted,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => denied = true,
            Err(_) => {}
        }
    }
    if denied { PermissionStatus::Denied } else { PermissionStatus::Unavailable }
}

pub(super) fn list_devices(ticket: CallTicket, cx: &mut ModuleCallCx<'_>) -> Result<()> {
    cx.run_worker::<ListDevices>(ticket, WorkerQos::Utility, || Ok(devices()))
}

fn devices() -> Vec<CameraDevice> {
    let mut devices = pipewire_devices();
    devices.extend(v4l_devices());
    devices
}

fn pipewire_devices() -> Vec<CameraDevice> {
    let list = Command::new("pw-dump")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| serde_json::from_slice::<Vec<Value>>(&output.stdout).ok())
        .unwrap_or_default();
    list.iter()
        .filter_map(|node| {
            let props = &node["info"]["props"];
            if props["media.class"] != "Video/Source" || props["media.role"] == "Screen" {
                return None;
            }
            let serial = props["object.serial"].as_u64()?;
            let label = props["node.description"].as_str().or_else(|| props["node.nick"].as_str()).unwrap_or("PipeWire camera");
            Some(CameraDevice { id: format!("pipewire:{serial}"), label: label.into() })
        })
        .collect()
}

fn v4l_devices() -> Vec<CameraDevice> {
    let Some(entries) = fs::read_dir("/sys/class/video4linux").ok() else { return Vec::new() };
    let mut devices: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = entry.file_name().into_string().ok()?;
            let number = name.strip_prefix("video")?;
            number.parse::<u32>().ok()?;
            // Drivers expose metadata and auxiliary nodes after the primary capture node.
            if fs::read_to_string(path.join("index")).ok()?.trim() != "0" {
                return None;
            }
            let label = fs::read_to_string(path.join("name")).ok()?;
            Some(CameraDevice { id: format!("v4l2:/dev/{name}"), label: label.trim().into() })
        })
        .collect();
    devices.sort_by(|a, b| a.id.cmp(&b.id));
    devices
}

fn element_exists(name: &str) -> bool {
    Command::new("gst-inspect-1.0").arg(name).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|status| status.success())
}

pub(super) struct Preview {
    child: Arc<Mutex<Option<Child>>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Drop for Preview {
    fn drop(&mut self) {
        terminate(&self.child);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn terminate(child: &Mutex<Option<Child>>) {
    if let Some(mut child) = child.lock().expect("camera process").take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

pub(super) fn start(request: StartPreview, feed: Feed, id: PreviewId) -> Result<Preview> {
    let child = Arc::new(Mutex::new(None));
    let active = child.clone();
    let worker = thread::Builder::new()
        .name("octara-camera-preview".into())
        .spawn(move || {
            if let Err(error) = capture(request, &feed, id, &active) {
                feed.fail(id, error);
            }
            terminate(&active);
        })
        .map_err(|error| ModuleError::Failed(error.to_string()))?;
    Ok(Preview { child, worker: Some(worker) })
}

fn capture(request: StartPreview, feed: &Feed, id: PreviewId, active: &Mutex<Option<Child>>) -> Result<()> {
    let list = devices();
    let source = match request.device {
        Some(requested) => list
            .into_iter()
            .find(|device| device.id == requested)
            .ok_or_else(|| ModuleError::InvalidArgs("unknown camera device".into()))?,
        None => list
            .into_iter()
            .find(|device| {
                let element = if device.id.starts_with("pipewire:") { "pipewiresrc" } else { "v4l2src" };
                element_exists(element)
            })
            .ok_or(ModuleError::Unavailable)?,
    };
    let mut command = Command::new("gst-launch-1.0");
    command.arg("-q");
    if let Some(target) = source.id.strip_prefix("pipewire:") {
        command.arg("pipewiresrc").arg(format!("target-object={target}"));
    } else {
        let path = source.id.trim_start_matches("v4l2:");
        command.arg("v4l2src").arg(format!("device={path}"));
    }
    let mut stdout = {
        let mut active = active.lock().expect("camera process");
        if !feed.is_current(id) {
            return Ok(());
        }
        let caps = format!("video/x-raw,format=RGBA,width={WIDTH},height={HEIGHT},framerate=30/1");
        let mut child = command
            .args([
                "!",
                "decodebin",
                "!",
                "videoconvert",
                "!",
                "videoscale",
                "!",
                "videorate",
                "!",
                &caps,
                "!",
                "fdsink",
                "fd=1",
                "sync=false",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(io_error)?;
        let stdout = child.stdout.take().expect("camera pipeline stdout");
        *active = Some(child);
        stdout
    };
    let mut pixels = vec![0; (WIDTH * HEIGHT * 4) as usize];
    while feed.is_current(id) {
        stdout.read_exact(&mut pixels).map_err(io_error)?;
        feed.rgba(id, WIDTH, HEIGHT, pixels.as_slice())?;
    }
    Ok(())
}

fn io_error(error: io::Error) -> ModuleError {
    match error.kind() {
        io::ErrorKind::NotFound => ModuleError::Unavailable,
        io::ErrorKind::PermissionDenied => ModuleError::PermissionDenied,
        _ => ModuleError::Failed("camera capture pipeline ended".into()),
    }
}
