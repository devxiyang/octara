//! PipeWire PCM streams, with ALSA utilities as a fallback.

use std::io::{self, Read, Write};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::Duration;

use octara::module::WorkerQos;
use serde_json::Value;

use super::*;

const RECORD_RATE: u32 = 48_000;

pub(super) fn supports(host: HostSurfaceKind) -> bool {
    host == HostSurfaceKind::Linux
}

pub(super) fn list_devices(ticket: CallTicket, cx: &mut ModuleCallCx<'_>) -> Result<()> {
    cx.run_worker::<ListDevices>(ticket, WorkerQos::Utility, || {
        let mut devices = pipewire_devices();
        devices.extend(alsa_devices(DeviceKind::Input));
        devices.extend(alsa_devices(DeviceKind::Output));
        Ok(devices)
    })
}

fn pipewire_devices() -> Vec<AudioDevice> {
    let nodes = Command::new("pw-dump")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| serde_json::from_slice::<Vec<Value>>(&output.stdout).ok())
        .unwrap_or_default();
    nodes
        .iter()
        .filter_map(|node| {
            let props = &node["info"]["props"];
            let kind = match props["media.class"].as_str()? {
                "Audio/Source" => DeviceKind::Input,
                "Audio/Sink" => DeviceKind::Output,
                _ => return None,
            };
            let name = props["node.name"].as_str()?;
            let label = props["node.description"].as_str().or_else(|| props["node.nick"].as_str()).unwrap_or(name);
            Some(AudioDevice { id: format!("pipewire:{name}"), label: label.into(), kind })
        })
        .collect()
}

fn alsa_devices(kind: DeviceKind) -> Vec<AudioDevice> {
    let Some(list) = Command::new(alsa_tool(kind)).arg("-L").output().ok().filter(|output| output.status.success()) else {
        return Vec::new();
    };
    let mut devices: Vec<AudioDevice> = Vec::new();
    for line in String::from_utf8_lossy(&list.stdout).lines().filter(|line| !line.is_empty()) {
        if line.starts_with(char::is_whitespace) {
            if let Some(device) = devices.last_mut()
                && device.label.is_empty()
            {
                device.label = line.trim().into();
            }
        } else {
            devices.push(AudioDevice { id: format!("alsa:{line}"), label: String::new(), kind });
        }
    }
    for device in &mut devices {
        if device.label.is_empty() {
            device.label = device.id.trim_start_matches("alsa:").into();
        }
    }
    devices
}

fn alsa_tool(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::Input => "arecord",
        DeviceKind::Output => "aplay",
    }
}

pub(super) struct Session {
    process: Arc<Mutex<Option<Child>>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        terminate(&self.process);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn terminate(process: &Mutex<Option<Child>>) {
    if let Some(mut child) = process.lock().expect("audio process").take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

pub(super) fn start(job: Job, feed: Feed, id: SessionId) -> Result<Session> {
    let process = Arc::new(Mutex::new(None));
    let active = process.clone();
    let worker = thread::Builder::new()
        .name("octara-audio-session".into())
        .spawn(move || {
            let result = run(job, &feed, id, &active);
            terminate(&active);
            feed.end(id, result);
        })
        .map_err(|error| ModuleError::Failed(error.to_string()))?;
    Ok(Session { process, worker: Some(worker) })
}

fn run(job: Job, feed: &Feed, id: SessionId, active: &Mutex<Option<Child>>) -> Result<()> {
    let (kind, target) = job.target();
    let (sample_rate, channels) = match &job {
        Job::Playback(play) => (play.pcm.sample_rate(), play.pcm.channels()),
        Job::Recording(..) => (RECORD_RATE, 1),
    };
    let mut command = command(kind, target, sample_rate, channels)?;
    let (mut stdin, mut stdout) = {
        let mut active = active.lock().expect("audio process");
        if !feed.is_active(id) {
            return Ok(());
        }
        let mut child = command.stderr(Stdio::null()).spawn().map_err(io_error)?;
        let pipes = (child.stdin.take(), child.stdout.take());
        *active = Some(child);
        pipes
    };
    feed.running(id);
    match job {
        Job::Playback(play) => {
            let mut stdin = stdin.take().expect("playback pipe");
            let chunk_len = (sample_rate / 50).max(1) as usize * usize::from(channels);
            let mut bytes = Vec::with_capacity(chunk_len.min(play.pcm.samples().len()) * 4);
            for chunk in play.pcm.samples().chunks(chunk_len) {
                if !feed.is_active(id) {
                    return Ok(());
                }
                bytes.clear();
                bytes.extend(chunk.iter().flat_map(|sample| sample.to_le_bytes()));
                stdin.write_all(&bytes).map_err(io_error)?;
                feed.meter(id, chunk.iter().copied());
            }
            drop(stdin);
            wait(active, feed, id)
        }
        Job::Recording(_, capture) => {
            let mut stdout = stdout.take().expect("recording pipe");
            let mut bytes = [0; (RECORD_RATE / 50) as usize * 4];
            let mut samples = [0.0; (RECORD_RATE / 50) as usize];
            while feed.is_active(id) {
                stdout.read_exact(&mut bytes).map_err(io_error)?;
                for (sample, raw) in samples.iter_mut().zip(bytes.as_chunks::<4>().0) {
                    *sample = f32::from_le_bytes(*raw);
                }
                capture.push(sample_rate, channels, &samples)?;
                feed.meter(id, samples);
            }
            Ok(())
        }
    }
}

fn wait(active: &Mutex<Option<Child>>, feed: &Feed, id: SessionId) -> Result<()> {
    while feed.is_active(id) {
        let status = active.lock().expect("audio process").as_mut().map(Child::try_wait).transpose().map_err(io_error)?.flatten();
        if let Some(status) = status {
            return if status.success() { Ok(()) } else { Err(ModuleError::Failed("audio output stream ended".into())) };
        }
        thread::sleep(Duration::from_millis(30));
    }
    Ok(())
}

fn command(kind: DeviceKind, target: Option<&str>, sample_rate: u32, channels: u16) -> Result<Command> {
    let pipewire = pipewire_devices();
    let hash_target = target.and_then(|id| id.strip_prefix("pipewire:"));
    let alsa_target = target.and_then(|id| id.strip_prefix("alsa:"));
    let use_pipewire = target.map_or_else(|| pipewire.iter().any(|device| device.kind == kind), |_| hash_target.is_some());
    let mut command = if use_pipewire {
        if let Some(target) = target
            && !pipewire.iter().any(|device| device.id == target && device.kind == kind)
        {
            return Err(unknown_device());
        }
        let mut command = Command::new("pw-cat");
        command.arg(if kind == DeviceKind::Input { "--record" } else { "--playback" }).args([
            "--raw",
            "--format",
            "f32",
            "--rate",
            &sample_rate.to_string(),
            "--channels",
            &channels.to_string(),
            "--latency",
            "40ms",
        ]);
        if let Some(target) = hash_target {
            command.args(["--target", target]);
        }
        command.arg("-");
        command
    } else {
        if let Some(target) = target
            && (alsa_target.is_none() || !alsa_devices(kind).iter().any(|device| device.id == target))
        {
            return Err(unknown_device());
        }
        let mut command = Command::new(alsa_tool(kind));
        command.args(["-q", "-t", "raw", "-f", "FLOAT_LE", "-r", &sample_rate.to_string(), "-c", &channels.to_string()]);
        if let Some(device) = alsa_target {
            // The plug layer can convert raw hardware formats to the module's float PCM.
            if device.starts_with("hw:") {
                command.arg("-D").arg(format!("plug:{device}"));
            } else {
                command.args(["-D", device]);
            }
        }
        command
    };
    match kind {
        DeviceKind::Input => command.stdin(Stdio::null()).stdout(Stdio::piped()),
        DeviceKind::Output => command.stdin(Stdio::piped()).stdout(Stdio::null()),
    };
    Ok(command)
}

fn unknown_device() -> ModuleError {
    ModuleError::InvalidArgs("unknown audio device for this direction".into())
}

fn io_error(error: io::Error) -> ModuleError {
    match error.kind() {
        io::ErrorKind::NotFound => ModuleError::Unavailable,
        io::ErrorKind::PermissionDenied => ModuleError::PermissionDenied,
        _ => ModuleError::Failed("the audio device stream ended".into()),
    }
}
