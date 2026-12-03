use super::{Platform, Target, ios_devices, minimum_os, path_error, require_macos, simctl, tool, version_tuple};
use crate::{
    AppArgs,
    bundle::{find, with_bundle},
};
use plist::Value;
use serde_json::Value as Json;
use std::{fmt::Write as _, fs, path::Path, process::Command};

pub(crate) fn run_ios(
    app: &AppArgs,
    out_dir: Option<&Path>,
    locked: bool,
    device: Option<&str>,
    simulator: bool,
    out: &mut String,
) -> Result<(), String> {
    require_macos()?;
    let (target, config) = find(app)?;
    let signed = config.ios.signing_identity.is_some() && config.ios.provisioning_profile.is_some();
    if device.is_some() && !signed {
        return Err("deploying to a physical iOS device requires signing_identity and provisioning_profile in [ios]".into());
    }
    let work = tempfile::tempdir().map_err(|error| format!("creating iOS deployment directory: {error}"))?;
    let physical = if let Some(device) = device {
        Some(device.to_owned())
    } else if !simulator && signed {
        connected_device(work.path()).unwrap_or_default()
    } else {
        None
    };
    let platform = if physical.is_some() { Target::Ios } else { Target::IosSimulator };
    let temporary_output = work.path().join("bundle");
    let output =
        with_bundle(platform, &target, &config, locked, Some(out_dir.unwrap_or(&temporary_output)), |cx| super::package(cx, platform))?;
    let layout = super::Layout::new(&output, &target.package, Platform::from_target(platform));
    let plist = Value::from_file(&layout.plist).map_err(|error| path_error(&layout.plist, error))?;
    let info = plist.as_dictionary().ok_or_else(|| path_error(&layout.plist, "expected a dictionary"))?;
    let bundle_id = info.get("CFBundleIdentifier").and_then(Value::as_string).ok_or("missing iOS bundle identifier")?;

    let destination = match physical {
        Some(device) => {
            launch_device(&device, &layout.app, bundle_id)?;
            device
        }
        None => {
            let minimum = minimum_os(info, Platform::Simulator)?;
            launch_simulator(minimum, &ios_devices(info)?, &layout.app, bundle_id)?
        }
    };
    writeln!(out, "Launched {bundle_id} on {destination}").expect("a String can be written");
    if out_dir.is_some() {
        writeln!(out, "Wrote {}", output.display()).expect("a String can be written");
    }
    Ok(())
}

fn connected_device(work: &Path) -> Result<Option<String>, String> {
    let response = work.join("devices.json");
    tool(
        Command::new("xcrun").args(["devicectl", "list", "devices", "--timeout", "5", "--quiet", "--json-output"]).arg(&response),
        "install Xcode with CoreDevice support",
    )?;
    let bytes = fs::read(&response).map_err(|error| path_error(&response, error))?;
    let data: Json = serde_json::from_slice(&bytes).map_err(|error| path_error(&response, error))?;
    Ok(physical_device(&data).map(str::to_owned))
}

fn physical_device(data: &Json) -> Option<&str> {
    data["result"]["devices"]
        .as_array()?
        .iter()
        .filter_map(|device| {
            let hardware = device.pointer("/properties/hardware").unwrap_or(&device["hardwareProperties"]);
            let platform = hardware["platform"].as_str()?;
            let reality = hardware["reality"].as_str()?;
            let state =
                device.pointer("/properties/connection/state").or_else(|| device.pointer("/connectionProperties/tunnelState"))?.as_str()?;
            let connected = matches!(state, "connected" | "available");
            (matches!(platform, "iOS" | "iPadOS") && reality == "physical" && connected).then(|| device["identifier"].as_str()).flatten()
        })
        .min()
}

fn launch_device(device: &str, app: &Path, id: &str) -> Result<(), String> {
    tool(
        Command::new("xcrun").args(["devicectl", "device", "install", "app", "--device", device]).arg(app),
        "connect an unlocked, trusted iOS device with Developer Mode enabled and a matching provisioning profile",
    )?;
    tool(
        Command::new("xcrun").args(["devicectl", "device", "process", "launch", "--terminate-existing", "--device", device, id]),
        "unlock the connected iOS device and enable Developer Mode",
    )
}

fn launch_simulator(minimum: &str, families: &[&str], app: &Path, id: &str) -> Result<String, String> {
    let output =
        simctl("list").args(["devices", "available", "--json"]).output().map_err(|error| format!("running xcrun simctl: {error}"))?;
    if !output.status.success() {
        return Err(format!("xcrun simctl list failed ({})\n{}", output.status, String::from_utf8_lossy(&output.stderr).trim_end()));
    }
    let data = serde_json::from_slice(&output.stdout).map_err(|error| format!("reading iOS Simulator devices: {error}"))?;
    let device = simulator_device(&data, minimum, families)
        .ok_or_else(|| format!("no available iOS Simulator matches the app's device families and {minimum} minimum OS version"))?;
    let uuid = device["udid"].as_str().expect("the selected simulator has an identifier");
    let hint = "install and configure an iOS Simulator runtime in Xcode";
    tool(simctl("bootstatus").args([uuid, "-b"]), hint)?;
    tool(simctl("install").arg(uuid).arg(app), hint)?;
    tool(simctl("launch").args(["--terminate-running-process", uuid, id]), hint)?;
    Ok(device["name"].as_str().unwrap_or(uuid).to_owned())
}

fn simulator_device<'a>(data: &'a Json, minimum: &str, families: &[&str]) -> Option<&'a Json> {
    let minimum = version_tuple(minimum)?;
    data["devices"]
        .as_object()?
        .iter()
        .filter_map(|(runtime, devices)| {
            let version = version_tuple(&runtime.strip_prefix("com.apple.CoreSimulator.SimRuntime.iOS-")?.replace('-', "."))?;
            (version >= minimum).then_some((version, devices.as_array()?))
        })
        .flat_map(|(version, devices)| devices.iter().map(move |device| (version, device)))
        .filter_map(|(version, device)| {
            if device["isAvailable"].as_bool() != Some(true) {
                return None;
            }
            if let [family] = families {
                let kind = device["deviceTypeIdentifier"].as_str()?.rsplit('.').next()?;
                if !kind.get(..family.len()).is_some_and(|kind| kind.eq_ignore_ascii_case(family)) {
                    return None;
                }
            }
            let booted = device["state"].as_str()? == "Booted";
            let uuid = device["udid"].as_str()?;
            Some(((booted, version, uuid), device))
        })
        .max_by_key(|(preference, _)| *preference)
        .map(|(_, device)| device)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn simulator_prefers_a_booted_compatible_ios_runtime() {
        let data = json!({"devices": {
            "com.apple.CoreSimulator.SimRuntime.iOS-18-3": [{"udid": "too-old", "isAvailable": true, "state": "Booted"}],
            "com.apple.CoreSimulator.SimRuntime.iOS-18-4": [{"udid": "ready", "isAvailable": true, "state": "Booted"}],
            "com.apple.CoreSimulator.SimRuntime.iOS-27-0": [
                {"udid": "next", "isAvailable": true, "state": "Shutdown", "deviceTypeIdentifier": "com.apple.CoreSimulator.SimDeviceType.iPad-mini"},
                {"udid": "invalid", "isAvailable": false, "state": "Booted"}
            ],
            "com.apple.CoreSimulator.SimRuntime.tvOS-27-0": [{"udid": "tv", "isAvailable": true, "state": "Booted"}]
        }});
        let families = ["iphone", "ipad"];
        assert_eq!(simulator_device(&data, "18.4", &families).unwrap()["udid"], "ready");
        assert_eq!(simulator_device(&data, "27", &families).unwrap()["udid"], "next");
        assert!(simulator_device(&data, "28", &families).is_none());
        assert_eq!(simulator_device(&data, "18.4", &["ipad"]).unwrap()["udid"], "next");
    }

    #[test]
    fn physical_deploy_filters_simulators_and_other_apple_platforms() {
        let data = json!({"result": {"devices": [
            {"identifier": "sim", "properties": {"hardware": {"reality": "simulated", "platform": "iOS"}, "connection": {"state": "connected"}}},
            {"identifier": "watch", "hardwareProperties": {"reality": "physical", "platform": "watchOS"}, "connectionProperties": {"tunnelState": "connected"}},
            {"identifier": "gone", "hardwareProperties": {"reality": "physical", "platform": "iOS"}, "connectionProperties": {"tunnelState": "unavailable"}},
            {"identifier": "phone", "hardwareProperties": {"reality": "physical", "platform": "iOS"}, "connectionProperties": {"tunnelState": "connected"}}
        ]}});
        assert_eq!(physical_device(&data), Some("phone"));
    }
}
