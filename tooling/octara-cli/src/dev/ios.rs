use super::{Staged, process};
use crate::{app_package::copy_file, bundle::apple::simctl, modules::Merged};
use octara_cli::harness::Target;
use std::{
    cell::Cell,
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub(super) struct Simulator {
    pub(super) architecture: &'static str,
    device: String,
    bundle: String,
    installed: Cell<bool>,
}

impl Simulator {
    pub(super) fn connect() -> Result<Self, String> {
        if !cfg!(target_os = "macos") {
            return Err("--ios requires macOS with Xcode and a booted iOS Simulator".into());
        }
        let device = simctl_output(simctl("getenv").args(["booted", "SIMULATOR_UDID"]))
            .map_err(|error| format!("selecting the booted iOS Simulator: {error}"))?;
        let architecture = if cfg!(target_arch = "aarch64") { "aarch64-apple-ios-sim" } else { "x86_64-apple-ios" };
        Ok(Self {
            architecture,
            device: device.trim().into(),
            bundle: format!("dev.octara.session-{}", std::process::id()),
            installed: Cell::new(false),
        })
    }

    pub(super) fn bundle(&self, target: &Target, merged: Merged, stage: &Path, executable: &OsStr) -> Result<PathBuf, String> {
        let bundle = stage.join(format!("{}.app", target.package));
        fs::create_dir(&bundle).map_err(|error| format!("{}: {error}", bundle.display()))?;
        let mut info = merged.ios.info_plist;
        for (key, value) in [
            ("CFBundleExecutable", executable.to_string_lossy().as_ref()),
            ("CFBundleIdentifier", &self.bundle),
            ("CFBundleName", &target.package),
            ("CFBundlePackageType", "APPL"),
            ("CFBundleShortVersionString", "1.0"),
            ("CFBundleVersion", "1"),
        ] {
            info.insert(key.into(), value.into());
        }
        info.insert("CFBundleSupportedPlatforms".into(), plist::Value::Array(vec!["iPhoneSimulator".into()]));
        info.insert("LSRequiresIPhoneOS".into(), plist::Value::Boolean(true));
        info.insert("UIDeviceFamily".into(), plist::Value::Array(vec![1_i64.into(), 2_i64.into()]));
        if !info.contains_key("UILaunchScreen") {
            info.insert("UILaunchScreen".into(), plist::Value::Dictionary(plist::Dictionary::new()));
        }
        plist::Value::Dictionary(info)
            .to_file_xml(bundle.join("Info.plist"))
            .map_err(|error| format!("writing Simulator Info.plist: {error}"))?;
        for (path, source) in merged.assets.files {
            copy_file(&source, &bundle.join(path)).map_err(|error| format!("staging {}: {error}", source.display()))?;
        }
        Ok(bundle)
    }

    pub(super) fn launch(&self, staged: &Staged, socket: &Path, state: Option<&Path>) -> Result<Running, String> {
        let app = staged.executable.parent().expect("Simulator executable has an app bundle");
        self.installed.set(true);
        simctl_output(simctl("install").arg(&self.device).arg(app))?;
        let mut launch = simctl("launch");
        launch
            .args(["--terminate-running-process", &self.device, &self.bundle])
            .env("SIMCTL_CHILD_OCTARA_INSPECT", socket)
            .env("SIMCTL_CHILD_OCTARA_INSPECT_BUILD", &staged.digest)
            .env_remove("SIMCTL_CHILD_OCTARA_RESTART_STATE");
        if let Some(state) = state {
            launch.env("SIMCTL_CHILD_OCTARA_RESTART_STATE", state);
        }
        let reply = simctl_output(&mut launch)?;
        let pid = reply
            .trim()
            .split_once(": ")
            .filter(|(bundle, _)| *bundle == self.bundle)
            .and_then(|(_, pid)| pid.parse().ok())
            .ok_or_else(|| format!("reading Simulator application PID: {reply}"))?;
        Ok(Running { pid })
    }
}

impl Drop for Simulator {
    fn drop(&mut self) {
        if self.installed.get() {
            let _ = simctl("uninstall").args([&self.device, &self.bundle]).stdout(Stdio::null()).stderr(Stdio::null()).status();
        }
    }
}

pub(super) struct Running {
    pub(super) pid: u32,
}

impl Running {
    pub(super) fn alive(&self) -> Result<bool, String> {
        // SAFETY: A zero signal checks for an existing local Simulator process without signalling it.
        if unsafe { libc::kill(self.pid as libc::pid_t, 0) } == 0 {
            return Ok(true);
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) { Ok(false) } else { Err(format!("checking Simulator process status: {error}")) }
    }
}

fn simctl_output(command: &mut Command) -> Result<String, String> {
    let output = process::output(command).map_err(|error| format!("running xcrun simctl: {error}"))?;
    if !output.status.success() {
        return Err(format!("xcrun simctl failed ({})\n{}", output.status, String::from_utf8_lossy(&output.stderr).trim_end()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
