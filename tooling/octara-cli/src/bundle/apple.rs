//! Build and stage native Apple application bundles.

mod deploy;
mod icons;
mod signing;

use super::{Config, Context, Target, configured_file, require_artifact, stage_file, tool};
use crate::{
    app_package::{copy_file, invalid},
    modules::{BasePaths, write_plist},
};
use plist::{Dictionary, Value};
use serde::Deserialize;
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

pub(crate) use deploy::run_ios;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Macos {
    info_plist: Option<PathBuf>,
    entitlements: Option<PathBuf>,
    privacy_manifest: Option<PathBuf>,
    metallibs: Vec<PathBuf>,
    signing_identity: Option<String>,
    notary_profile: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Ios {
    info_plist: Option<PathBuf>,
    entitlements: Option<PathBuf>,
    privacy_manifest: Option<PathBuf>,
    metallibs: Vec<PathBuf>,
    signing_identity: Option<String>,
    provisioning_profile: Option<PathBuf>,
}

pub(super) fn bases(config: &Config, app_root: &Path, target: Target) -> Result<BasePaths, String> {
    let resolve = |path: Option<&Path>| path.map(|path| configured_file(app_root, path)).transpose();
    Ok(match target {
        Target::Macos => BasePaths {
            macos_info_plist: resolve(config.macos.info_plist.as_deref())?,
            macos_entitlements: resolve(config.macos.entitlements.as_deref())?,
            ..BasePaths::default()
        },
        Target::Ios | Target::IosSimulator => BasePaths {
            ios_info_plist: resolve(config.ios.info_plist.as_deref())?,
            ios_entitlements: resolve(config.ios.entitlements.as_deref())?,
            ..BasePaths::default()
        },
        Target::Linux | Target::Web => BasePaths::default(),
    })
}

pub(super) fn target(target: Target) -> Result<&'static str, String> {
    require_macos()?;
    Ok(match target {
        Target::Macos => "aarch64-apple-darwin",
        Target::Ios => "aarch64-apple-ios",
        Target::IosSimulator if cfg!(target_arch = "aarch64") => "aarch64-apple-ios-sim",
        Target::IosSimulator => "x86_64-apple-ios",
        _ => unreachable!("expected an Apple packaging target"),
    })
}

fn require_macos() -> Result<(), String> {
    if cfg!(target_os = "macos") { Ok(()) } else { Err("Apple bundling and deployment require macOS with Xcode".into()) }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Platform {
    Macos,
    Ios,
    Simulator,
}

impl Platform {
    fn from_target(target: Target) -> Self {
        match target {
            Target::Macos => Self::Macos,
            Target::Ios => Self::Ios,
            Target::IosSimulator => Self::Simulator,
            _ => unreachable!("expected an Apple packaging target"),
        }
    }

    fn sdk(self) -> &'static str {
        match self {
            Self::Macos => "macosx",
            Self::Ios => "iphoneos",
            Self::Simulator => "iphonesimulator",
        }
    }

    fn supported_platform(self) -> &'static str {
        match self {
            Self::Macos => "MacOSX",
            Self::Ios => "iPhoneOS",
            Self::Simulator => "iPhoneSimulator",
        }
    }

    fn minimum(self) -> (&'static str, &'static str) {
        match self {
            Self::Macos => ("LSMinimumSystemVersion", "15.4"),
            Self::Ios | Self::Simulator => ("MinimumOSVersion", "18.4"),
        }
    }
}

struct Layout {
    app: PathBuf,
    executable: PathBuf,
    plist: PathBuf,
    resources: PathBuf,
}

impl Layout {
    fn new(output: &Path, package: &str, platform: Platform) -> Self {
        let app = output.join(format!("{package}.app"));
        if platform == Platform::Macos {
            let contents = app.join("Contents");
            Self {
                app,
                executable: contents.join("MacOS").join(package),
                plist: contents.join("Info.plist"),
                resources: contents.join("Resources"),
            }
        } else {
            Self { executable: app.join(package), plist: app.join("Info.plist"), resources: app.clone(), app }
        }
    }

    fn create(&self) -> io::Result<()> {
        fs::create_dir_all(&self.resources)?;
        fs::create_dir_all(self.executable.parent().expect("the executable is inside an app"))
    }
}

pub(super) fn package(cx: &Context<'_>, target: Target) -> Result<(), String> {
    let platform = Platform::from_target(target);
    let (merged, frameworks, metallibs, privacy_manifest) = if platform == Platform::Macos {
        (&cx.merged.macos, &cx.merged.frameworks.macos, &cx.config.macos.metallibs, cx.config.macos.privacy_manifest.as_deref())
    } else {
        (&cx.merged.ios, &cx.merged.frameworks.ios, &cx.config.ios.metallibs, cx.config.ios.privacy_manifest.as_deref())
    };
    let mut info = merged.info_plist.clone();
    let minimum = minimum_os(&info, platform)?.to_owned();
    bundle_info(&mut info, cx, platform)?;
    signing::validate(cx, platform)?;

    let layout = Layout::new(cx.output, &cx.app.package, platform);
    layout.create().map_err(|error| path_error(&layout.app, error))?;
    cx.build(cx.triple, Some(&minimum), frameworks.iter().map(String::as_str), &layout.executable)?;
    cx.assets(&layout.resources)?;
    stage_libraries(cx, metallibs, &layout.resources)?;
    if let Some(icon) = &cx.config.application.icon {
        icons::compile(cx, &cx.path(icon)?, &layout.resources, platform, &minimum, &mut info)?;
    }
    stage_privacy_manifest(cx, privacy_manifest, &layout.resources)?;
    info.sort_keys();
    let bundle_id = info.get("CFBundleIdentifier").and_then(Value::as_string).expect("bundle identifier was validated").to_owned();
    write_plist(&layout.plist, info).map_err(|error| path_error(&layout.plist, error))?;
    signing::sign(cx, platform, &layout.app, &bundle_id, merged.entitlements.clone())?;
    match platform {
        Platform::Macos => disk_image(cx, &layout.app),
        Platform::Ios => ipa(cx, &layout.app),
        Platform::Simulator => Ok(()),
    }
}

fn bundle_info(info: &mut Dictionary, cx: &Context<'_>, platform: Platform) -> Result<(), String> {
    let app = &cx.config.application;
    let version = app.version.split(['-', '+', '~']).next().unwrap_or(&app.version);
    if ["CFBundleShortVersionString", "CFBundleVersion"].into_iter().any(|key| !info.contains_key(key)) && version_tuple(version).is_none()
    {
        return Err(invalid("the Apple bundle version must contain up to three numeric components").to_string());
    }
    for (key, value) in [
        ("CFBundleIdentifier", app.id.as_str()),
        ("CFBundleName", app.name.as_str()),
        ("CFBundleDisplayName", app.name.as_str()),
        ("CFBundleShortVersionString", version),
        ("CFBundleVersion", version),
    ] {
        if !info.contains_key(key) {
            info.insert(key.into(), value.into());
        }
    }
    let id = info.get("CFBundleIdentifier").and_then(Value::as_string);
    if !id.is_some_and(|id| {
        id.split('.').all(|component| !component.is_empty() && component.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'))
    }) {
        return Err(invalid("CFBundleIdentifier must use letters, digits, hyphens, and dot separators").to_string());
    }
    info.insert("CFBundleExecutable".into(), cx.app.package.as_str().into());
    info.insert("CFBundlePackageType".into(), "APPL".into());
    info.insert("CFBundleSupportedPlatforms".into(), Value::Array(vec![platform.supported_platform().into()]));
    if platform != Platform::Macos {
        if !info.get("UIApplicationSceneManifest").is_some_and(|value| value.as_dictionary().is_some()) {
            return Err(invalid("UIApplicationSceneManifest must be a dictionary").to_string());
        }
        if !info.get("CADisableMinimumFrameDurationOnPhone").is_some_and(|value| value.as_boolean().is_some()) {
            return Err(invalid("CADisableMinimumFrameDurationOnPhone must be a boolean").to_string());
        }
        info.insert("LSRequiresIPhoneOS".into(), true.into());
        if !info.contains_key("UIDeviceFamily") {
            info.insert("UIDeviceFamily".into(), Value::Array(vec![1_i64.into(), 2_i64.into()]));
        }
        let ipad_orientations = "UISupportedInterfaceOrientations~ipad";
        if ios_devices(info)?.contains(&"ipad")
            && info.get("UIRequiresFullScreen").and_then(Value::as_boolean) != Some(true)
            && !info.contains_key(ipad_orientations)
        {
            let orientations = [
                "UIInterfaceOrientationPortrait",
                "UIInterfaceOrientationPortraitUpsideDown",
                "UIInterfaceOrientationLandscapeLeft",
                "UIInterfaceOrientationLandscapeRight",
            ];
            info.insert(ipad_orientations.into(), Value::Array(orientations.into_iter().map(Value::from).collect()));
        }
        if !info.contains_key("UILaunchScreen") && !info.contains_key("UILaunchStoryboardName") {
            info.insert("UILaunchScreen".into(), Value::Dictionary(Dictionary::new()));
        }
    }
    Ok(())
}

fn ios_devices(info: &Dictionary) -> Result<Vec<&'static str>, String> {
    let invalid_family = || invalid("UIDeviceFamily must list supported iPhones (1) or iPads (2)").to_string();
    let families =
        info.get("UIDeviceFamily").and_then(Value::as_array).filter(|families| !families.is_empty()).ok_or_else(invalid_family)?;
    let mut devices = Vec::new();
    for family in families {
        let device = match family.as_signed_integer() {
            Some(1) => "iphone",
            Some(2) => "ipad",
            _ => return Err(invalid_family()),
        };
        if !devices.contains(&device) {
            devices.push(device);
        }
    }
    Ok(devices)
}

fn version_tuple(text: &str) -> Option<[u32; 3]> {
    let mut version = [0; 3];
    let mut components = text.split('.');
    for component in &mut version {
        let Some(part) = components.next() else { break };
        if !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        *component = part.parse().ok()?;
    }
    if components.next().is_some() { None } else { Some(version) }
}

fn minimum_os(info: &Dictionary, platform: Platform) -> Result<&str, String> {
    let (key, floor) = platform.minimum();
    let floor_version = version_tuple(floor).expect("the supported OS floor has a numeric version");
    if let Some(value) = info.get(key).and_then(Value::as_string)
        && version_tuple(value).is_some_and(|version| version >= floor_version)
    {
        return Ok(value);
    }
    Err(invalid(format!("{key} must be an OS version of at least {floor}")).to_string())
}

fn stage_libraries(cx: &Context<'_>, libraries: &[PathBuf], resources: &Path) -> Result<(), String> {
    for relative in libraries {
        let source = cx.path(relative)?;
        let name = relative.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        if !name.ends_with(".metallib") {
            return Err(invalid(format!("{} must name a custom .metallib resource", relative.display())).to_string());
        }
        copy_file(&source, &resources.join(name)).map_err(|error| path_error(&source, error))?;
    }
    Ok(())
}

fn stage_privacy_manifest(cx: &Context<'_>, configured: Option<&Path>, resources: &Path) -> Result<(), String> {
    let name = "PrivacyInfo.xcprivacy";
    let destination = resources.join(name);
    if let Some(configured) = configured {
        return stage_file(&cx.path(configured)?, &destination);
    }
    let project_manifest = cx.app.manifest_dir.join(name);
    match fs::symlink_metadata(&project_manifest) {
        Ok(_) => return stage_file(&cx.path(Path::new(name))?, &destination),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(path_error(&project_manifest, error)),
    }

    let reasons = [
        ("NSPrivacyAccessedAPICategoryFileTimestamp", "C617.1"),
        ("NSPrivacyAccessedAPICategorySystemBootTime", "35F9.1"),
        ("NSPrivacyAccessedAPICategoryUserDefaults", "CA92.1"),
    ];
    let entries = reasons
        .into_iter()
        .map(|(category, reason)| {
            Value::Dictionary(
                [("NSPrivacyAccessedAPIType", category.into()), ("NSPrivacyAccessedAPITypeReasons", Value::Array(vec![reason.into()]))]
                    .into_iter()
                    .collect(),
            )
        })
        .collect();
    let manifest = [("NSPrivacyAccessedAPITypes", Value::Array(entries))].into_iter().collect();
    write_plist(&destination, manifest).map_err(|error| path_error(&destination, error))
}

fn archive_app(app: &Path, folder: &Path, archive: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    fs::create_dir(folder).map_err(|error| path_error(folder, error))?;
    let staged = folder.join(app.file_name().expect("the app has a bundle name"));
    fs::rename(app, &staged).map_err(|error| path_error(app, error))?;
    archive()?;
    fs::rename(&staged, app).map_err(|error| path_error(app, error))
}

fn disk_image(cx: &Context<'_>, app: &Path) -> Result<(), String> {
    let folder = cx.work.join("disk-image");
    let image = cx.output.join(format!("{}.dmg", cx.app.package));
    archive_app(app, &folder, || {
        #[cfg(target_os = "macos")]
        std::os::unix::fs::symlink("/Applications", folder.join("Applications")).map_err(|error| path_error(&folder, error))?;
        tool(
            Command::new("hdiutil")
                .args(["create", "-quiet", "-format", "UDZO", "-fs", "HFS+", "-volname"])
                .arg(&cx.config.application.name)
                .arg("-srcfolder")
                .arg(&folder)
                .arg(&image),
            "install macOS disk image utilities",
        )
    })?;
    require_artifact(&image)?;
    signing::notarize(&cx.config.macos, &image)
}

fn ipa(cx: &Context<'_>, app: &Path) -> Result<(), String> {
    let payload = cx.work.join("Payload");
    let archive = cx.output.join(format!("{}.ipa", cx.app.package));
    archive_app(app, &payload, || {
        tool(Command::new("ditto").args(["-c", "-k", "--keepParent", "--norsrc"]).arg(&payload).arg(&archive), "install macOS ditto")
    })?;
    require_artifact(&archive)
}

pub(crate) fn simctl(action: &str) -> Command {
    let mut command = Command::new("xcrun");
    command.args(["simctl", action]);
    command
}

fn path_error(path: &Path, error: impl std::fmt::Display) -> String {
    format!("{}: {error}", path.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apple_minimums_preserve_newer_versions_and_reject_older_or_invalid_ones() {
        let version = |key: &str, value: &str| [(key, Value::from(value))].into_iter().collect::<Dictionary>();
        for (key, platform, older, floor, newer) in [
            ("LSMinimumSystemVersion", Platform::Macos, "15.3.10", "15.4", "15.10"),
            ("MinimumOSVersion", Platform::Ios, "18.3.10", "18.4", "19.0.1"),
        ] {
            assert!(minimum_os(&version(key, older), platform).is_err());
            assert_eq!(minimum_os(&version(key, floor), platform).unwrap(), floor);
            assert_eq!(minimum_os(&version(key, newer), platform).unwrap(), newer);
            assert!(minimum_os(&version(key, "18.4beta"), platform).is_err());
        }
    }
}
