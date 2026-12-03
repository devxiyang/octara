use super::{Context, Platform, copy_file, invalid, ios_devices, path_error, require_artifact, tool};
use plist::{Dictionary, Value};
use serde_json::{Value as Json, json};
use std::{fs, path::Path, process::Command};

pub(super) fn compile(
    cx: &Context<'_>,
    source: &Path,
    resources: &Path,
    platform: Platform,
    minimum: &str,
    info: &mut Dictionary,
) -> Result<(), String> {
    let catalog = cx.work.join("Assets.xcassets");
    let icons = catalog.join("AppIcon.appiconset");
    let compiled = cx.work.join("compiled-icons");
    let partial = cx.work.join("app-icon.plist");
    fs::create_dir_all(&icons).map_err(|error| path_error(&icons, error))?;
    fs::create_dir(&compiled).map_err(|error| path_error(&compiled, error))?;
    let (images, devices) = if platform == Platform::Macos {
        (mac_icons(source, &icons)?, vec!["mac"])
    } else {
        let filename = "AppIcon.png";
        resize(source, &icons.join(filename), 1024)?;
        (vec![json!({"filename": filename, "idiom": "universal", "platform": "ios", "size": "1024x1024"})], ios_devices(info)?)
    };
    let contents = icons.join("Contents.json");
    fs::write(&contents, json!({"images": images, "info": {"author": "xcode", "version": 1}}).to_string())
        .map_err(|error| path_error(&contents, error))?;

    let mut actool = Command::new("xcrun");
    actool.args(["--sdk", platform.sdk(), "actool", "--output-format", "human-readable-text"]);
    actool.args(["--platform", platform.sdk(), "--minimum-deployment-target", minimum, "--app-icon", "AppIcon"]);
    for device in devices {
        actool.args(["--target-device", device]);
    }
    actool.arg("--output-partial-info-plist").arg(&partial).arg("--compile").arg(&compiled).arg(&catalog);
    tool(&mut actool, "install Xcode with the requested Apple SDK")?;
    require_artifact(&compiled.join("Assets.car"))?;
    if platform == Platform::Macos {
        require_artifact(&compiled.join("AppIcon.icns"))?;
    }

    let metadata = Value::from_file(&partial)
        .map_err(|error| path_error(&partial, error))?
        .into_dictionary()
        .ok_or_else(|| path_error(&partial, "actool output must contain a dictionary"))?;
    for (key, value) in metadata {
        if info.get(&key).is_some_and(|existing| existing != &value) {
            return Err(invalid(format!("the configured application icon conflicts with {key}")).to_string());
        }
        info.insert(key, value);
    }
    for entry in fs::read_dir(&compiled).map_err(|error| path_error(&compiled, error))? {
        let entry = entry.map_err(|error| path_error(&compiled, error))?;
        let source = entry.path();
        if !entry.file_type().map_err(|error| path_error(&source, error))?.is_file() {
            return Err(path_error(&source, "actool output must be a regular file"));
        }
        copy_file(&source, &resources.join(entry.file_name())).map_err(|error| path_error(&source, error))?;
    }
    Ok(())
}

fn mac_icons(source: &Path, icons: &Path) -> Result<Vec<Json>, String> {
    let mut images = Vec::new();
    for size in [16, 32, 128, 256, 512] {
        for scale in [1, 2] {
            let filename = format!("icon_{size}x{size}_{scale}x.png");
            resize(source, &icons.join(&filename), size * scale)?;
            images.push(json!({"filename": filename, "idiom": "mac", "size": format!("{size}x{size}"), "scale": format!("{scale}x")}));
        }
    }
    Ok(images)
}

fn resize(source: &Path, output: &Path, pixels: u32) -> Result<(), String> {
    let size = pixels.to_string();
    tool(
        Command::new("sips").args(["-s", "format", "png", "-z", &size, &size]).arg(source).arg("--out").arg(output),
        "install the macOS sips image utility",
    )
}
