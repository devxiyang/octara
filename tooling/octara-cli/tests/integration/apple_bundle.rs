//! Exercise Apple packaging and deployment without signing or modifying a real device.

use plist::{Dictionary, Value};
use serde_json::{Value as Json, json};
use std::{
    fs,
    os::unix::{fs::PermissionsExt, fs::symlink},
    path::{Path, PathBuf},
    process::Command,
};

const IPAD_ORIENTATIONS_KEY: &str = "UISupportedInterfaceOrientations~ipad";

const STUB: &str = r#"#!/usr/bin/env python3
import json
import os
from pathlib import Path
import plistlib
import sys

program = Path(sys.argv[0]).name
args = sys.argv[1:]
root = Path(os.environ["OCTARA_APPLE_FIXTURE"])
with (root / "commands.jsonl").open("a") as log:
    log.write(json.dumps([program, *args]) + "\n")

def value(option):
    return args[args.index(option) + 1]

if program == "cargo-fixture":
    if args[0] == "metadata":
        print((root / "metadata.json").read_text())
    else:
        manifest = Path(value("--manifest-path"))
        target = manifest.parent.name
        if "--bin" in args:
            assert args[0] == "rustc" and value("--package") == "fixture"
            assert manifest == root / "Cargo.toml"
            target = value("--bin")
            assert target == "custom-entry"
        if "[application]\nshell_hook" in (root / "octara.toml").read_text():
            assert "run_app_with_hook(fixture::startup(),fixture::hook())" in (manifest.parent / "main.rs").read_text().replace(" ", "")
        print(json.dumps({
            "reason": "compiler-artifact", "package_id": "fixture 0.0.0",
            "target": {"name": target, "kind": ["bin"]}, "executable": str(root / "executable")
        }))
elif program == "sips":
    Path(value("--out")).write_bytes(b"icon source")
elif program == "xcrun" and args[0] == "--sdk":
    catalog = Path(value("--compile"))
    (catalog / "Assets.car").write_bytes(b"compiled catalog")
    if args[1] == "macosx":
        (catalog / "AppIcon.icns").write_bytes(b"compiled mac icon")
    path = Path(value("--output-partial-info-plist"))
    path.write_bytes(plistlib.dumps({"CFBundleIconName": "AppIcon"}))
elif program == "hdiutil":
    app = Path(value("-srcfolder")) / "fixture.app"
    assert (app / "Contents" / "Info.plist").is_file()
    assert (app / "Contents" / "Resources" / "PrivacyInfo.xcprivacy").is_file()
    assert (app.parent / "Applications").is_symlink()
    Path(args[-1]).write_bytes(b"disk image")
elif program == "ditto":
    app = Path(args[-2]) / "fixture.app"
    assert (app / "Info.plist").is_file()
    assert (app / "PrivacyInfo.xcprivacy").is_file()
    Path(args[-1]).write_bytes(b"ipa")
elif program == "security":
    sys.stdout.buffer.write(Path(value("-i")).read_bytes())
elif program == "xcrun" and args[:3] == ["devicectl", "list", "devices"]:
    Path(value("--json-output")).write_text("{}")
elif program == "xcrun" and args[:2] == ["simctl", "list"]:
    print(json.dumps({"devices": {"com.apple.CoreSimulator.SimRuntime.iOS-18-4": [
        {"udid": "fixture-simulator", "name": "Fixture Simulator", "isAvailable": True, "state": "Shutdown"}
    ]}}))
"#;

struct Fixture(tempfile::TempDir);

impl Fixture {
    fn create() -> Self {
        let fixture = Self(tempfile::tempdir().unwrap());
        let root = fixture.0.path().canonicalize().unwrap();
        let app = fixture.path("Cargo.toml");
        let module = fixture.path("module/Cargo.toml");
        fs::create_dir(root.join("module")).unwrap();
        fs::create_dir(root.join("resources")).unwrap();
        fs::write(&app, "").unwrap();
        fs::write(root.join("executable"), b"app executable").unwrap();
        set_executable(&root.join("executable"));
        fs::write(root.join("resources/picture.png"), b"asset").unwrap();
        fs::write(root.join("icon.png"), b"icon").unwrap();
        fs::write(root.join("paint.metallib"), b"custom library").unwrap();
        fs::write(
            root.join("module/octara-module.toml"),
            r#"[module]
id = "fixture.module"
schema = 1

[macos.info_plist]
NSCameraUsageDescription = "Use the camera in the fixture."

[ios.info_plist]
NSCameraUsageDescription = "Use the camera in the fixture."

[apple.frameworks]
macos = ["AVFoundation"]
ios = ["UIKit"]
"#,
        )
        .unwrap();
        let application = json!({
            "id": "fixture 0.0.0",
            "name": "fixture",
            "version": "1.2.3",
            "manifest_path": app,
            "metadata": {"octara": {"entry": "fixture::startup"}},
            "targets": [{"name": "fixture", "kind": ["lib"]}],
            "dependencies": [{"name": "octara", "kind": null, "req": "*"}]
        });
        let metadata = json!({
            "packages": [application, {"id": "module 0.0.0", "name": "module", "manifest_path": module}],
            "workspace_root": root,
            "target_directory": root.join("target"),
            "workspace_default_members": ["fixture 0.0.0"],
            "resolve": {"nodes": [
                {"id": "fixture 0.0.0", "deps": [{"pkg": "module 0.0.0", "dep_kinds": [{"kind": null}]}]},
                {"id": "module 0.0.0", "deps": []}
            ]}
        });
        fs::write(root.join("metadata.json"), metadata.to_string()).unwrap();
        let stub = root.join("cargo-fixture");
        fs::write(&stub, STUB).unwrap();
        set_executable(&stub);
        for name in ["xcrun", "sips", "hdiutil", "ditto", "security", "codesign"] {
            symlink(&stub, root.join(name)).unwrap();
        }
        fixture
    }

    fn path(&self, path: &str) -> PathBuf {
        self.0.path().join(path)
    }

    fn command(&self, args: &[&str], kind: &str) -> String {
        let result = Command::new(env!("CARGO_BIN_EXE_octara"))
            .args(args)
            .arg("--manifest-path")
            .arg(self.path("Cargo.toml"))
            .arg("--out-dir")
            .arg(self.path(kind))
            .env("CARGO", self.path("cargo-fixture"))
            .env("PATH", format!("{}:/usr/bin:/bin", self.0.path().display()))
            .env("OCTARA_APPLE_FIXTURE", self.0.path())
            .output()
            .unwrap();
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
        String::from_utf8(result.stdout).unwrap()
    }

    fn commands(&self) -> Vec<Json> {
        fs::read_to_string(self.path("commands.jsonl")).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    }

    fn plist(&self, path: &str) -> Dictionary {
        Value::from_file(self.path(path)).unwrap().into_dictionary().unwrap()
    }
}

fn set_executable(path: &Path) {
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn apple_archives_include_module_metadata_assets_icons_and_metal_libraries() {
    let fixture = Fixture::create();
    fs::write(
        fixture.path("octara.toml"),
        r#"[application]
id = "dev.octara.bundle-fixture"
name = "Bundle Fixture"
icon = "icon.png"

[assets]
directories = ["resources"]

[schemes]
custom = ["apple-fixture"]
universal_links = ["example.com"]

[macos]
metallibs = ["paint.metallib"]
signing_identity = "Fixture Developer ID"
notary_profile = "fixture-profile"

[ios]
metallibs = ["paint.metallib"]
"#,
    )
    .unwrap();

    fixture.command(&["bundle", "macos"], "mac");
    fixture.command(&["bundle", "ios"], "ios");
    for (root, executable, resources, info, min_key, floor, archive) in [
        ("mac", "Contents/MacOS/fixture", "Contents/Resources", "Contents/Info.plist", "LSMinimumSystemVersion", "15.4", "fixture.dmg"),
        ("ios", "fixture", "", "Info.plist", "MinimumOSVersion", "18.4", "fixture.ipa"),
    ] {
        let app = fixture.path(root).join("fixture.app");
        let executable = app.join(executable);
        assert_eq!(fs::metadata(executable).unwrap().permissions().mode() & 0o111, 0o111);
        let info = Value::from_file(app.join(info)).unwrap().into_dictionary().unwrap();
        assert_eq!(info[min_key].as_string(), Some(floor));
        assert_eq!(info["CFBundleIdentifier"].as_string(), Some("dev.octara.bundle-fixture"));
        assert!(info["CFBundleURLTypes"].as_array().is_some());
        assert!(info["NSCameraUsageDescription"].as_string().is_some());
        assert!(fixture.path(root).join(archive).is_file());
        let resources = app.join(resources);
        for path in ["paint.metallib", "assets/picture.png", "Assets.car"] {
            assert!(resources.join(path).is_file(), "{root} {path}");
        }
        let manifest = Value::from_reader_xml(fs::File::open(resources.join("PrivacyInfo.xcprivacy")).unwrap()).unwrap();
        let entries = manifest.as_dictionary().unwrap()["NSPrivacyAccessedAPITypes"].as_array().unwrap();
        assert_eq!(entries.len(), 3);
        for (category, reason) in [
            ("NSPrivacyAccessedAPICategoryFileTimestamp", "C617.1"),
            ("NSPrivacyAccessedAPICategorySystemBootTime", "35F9.1"),
            ("NSPrivacyAccessedAPICategoryUserDefaults", "CA92.1"),
        ] {
            let entry = entries
                .iter()
                .map(|entry| entry.as_dictionary().unwrap())
                .find(|entry| entry["NSPrivacyAccessedAPIType"].as_string() == Some(category))
                .unwrap();
            assert_eq!(entry["NSPrivacyAccessedAPITypeReasons"].as_array().unwrap(), &[Value::from(reason)]);
        }
    }
    let ios = fixture.plist("ios/fixture.app/Info.plist");
    assert!(ios["UIApplicationSceneManifest"].as_dictionary().is_some());
    assert_eq!(ios["CADisableMinimumFrameDurationOnPhone"].as_boolean(), Some(true));
    assert!(fixture.path("mac/fixture.app/Contents/Resources/AppIcon.icns").is_file());
    assert!(!fixture.plist("mac/fixture.app/Contents/Info.plist").contains_key(IPAD_ORIENTATIONS_KEY));
    assert!(fixture.plist("mac/fixture.entitlements")["com.apple.developer.associated-domains"].as_array().is_some());
    let commands = fixture.commands();
    assert!(commands.iter().any(|args| args.as_array().unwrap().contains(&json!("framework=AVFoundation"))));
    assert!(commands.iter().any(|args| args.as_array().unwrap().contains(&json!("framework=UIKit"))));
    let action = |program: &str, operation: &str| commands.iter().position(|args| args[0] == program && args[1] == operation).unwrap();
    assert!(action("codesign", "--force") < action("hdiutil", "create"));
    assert!(action("hdiutil", "create") < action("xcrun", "notarytool"));
    assert!(action("xcrun", "notarytool") < action("xcrun", "stapler"));
}

#[test]
fn apple_bundles_preserve_project_privacy_manifests() {
    let fixture = Fixture::create();
    let project = br#"<?xml version="1.0"?><plist version="1.0"><dict><key>NSPrivacyTracking</key><false/></dict></plist>"#;
    let ios = br#"<?xml version="1.0"?><plist version="1.0"><dict><key>NSPrivacyAccessedAPITypes</key><array/></dict></plist>"#;
    fs::write(fixture.path("PrivacyInfo.xcprivacy"), project).unwrap();
    fs::write(fixture.path("resources/ios-privacy.xcprivacy"), ios).unwrap();
    fs::write(fixture.path("octara.toml"), "[ios]\nprivacy_manifest = 'resources/ios-privacy.xcprivacy'\n").unwrap();

    fixture.command(&["bundle", "macos"], "mac");
    fixture.command(&["bundle", "ios"], "ios");
    assert_eq!(fs::read(fixture.path("mac/fixture.app/Contents/Resources/PrivacyInfo.xcprivacy")).unwrap(), project);
    assert_eq!(fs::read(fixture.path("ios/fixture.app/PrivacyInfo.xcprivacy")).unwrap(), ios);
}

#[test]
fn ios_ipad_orientation_defaults_follow_merged_device_family_and_fullscreen_policy() {
    let fixture = Fixture::create();
    fs::write(fixture.path("octara.toml"), "[ios]\ninfo_plist = 'IosInfo.plist'\n").unwrap();
    let portrait = Value::Array(vec!["UIInterfaceOrientationPortrait".into()]);
    let custom = Value::Array(vec!["UIInterfaceOrientationLandscapeLeft".into()]);
    let all_orientations = Value::Array(vec![
        "UIInterfaceOrientationPortrait".into(),
        "UIInterfaceOrientationPortraitUpsideDown".into(),
        "UIInterfaceOrientationLandscapeLeft".into(),
        "UIInterfaceOrientationLandscapeRight".into(),
    ]);
    let cases = [
        ("default", &[] as &[i64], None, None, Some(&all_orientations)),
        ("ipad-windowed", &[2], Some(false), None, Some(&all_orientations)),
        ("iphone-only", &[1], None, None, None),
        ("ipad-fullscreen", &[1, 2], Some(true), None, None),
        ("ipad-custom", &[1, 2], None, Some(&custom), Some(&custom)),
    ];
    for (output, family, full_screen, authored, expected) in cases {
        let mut base = Dictionary::new();
        base.insert("UISupportedInterfaceOrientations".into(), portrait.clone());
        if !family.is_empty() {
            base.insert("UIDeviceFamily".into(), Value::Array(family.iter().copied().map(Value::from).collect()));
        }
        if let Some(full_screen) = full_screen {
            base.insert("UIRequiresFullScreen".into(), full_screen.into());
        }
        if let Some(authored) = authored {
            base.insert(IPAD_ORIENTATIONS_KEY.into(), authored.clone());
        }
        Value::Dictionary(base).to_file_xml(fixture.path("IosInfo.plist")).unwrap();
        fixture.command(&["bundle", "ios"], output);
        let bundled = fixture.plist(&format!("{output}/fixture.app/Info.plist"));
        assert_eq!(bundled.get(IPAD_ORIENTATIONS_KEY), expected, "{output}");
        assert_eq!(bundled.get("UISupportedInterfaceOrientations"), Some(&portrait), "{output}");
        assert_eq!(bundled.get("UIRequiresFullScreen").and_then(Value::as_boolean), full_screen, "{output}");
    }
}

#[test]
fn apple_run_boots_the_simulator_or_installs_a_provisioned_device_bundle() {
    let fixture = Fixture::create();
    fs::write(
        fixture.path("octara.toml"),
        r#"[application]
id = "dev.octara.bundle-fixture"

[ios]
signing_identity = "Fixture Apple Development"
provisioning_profile = "fixture.mobileprovision"
"#,
    )
    .unwrap();
    let profile = Value::Dictionary(
        [("Entitlements", Value::Dictionary([("application-identifier", Value::from("TEAM.dev.octara.*"))].into_iter().collect()))]
            .into_iter()
            .collect(),
    );
    profile.to_file_xml(fixture.path("fixture.mobileprovision")).unwrap();

    assert!(fixture.command(&["run", "ios", "--simulator"], "sim").contains("Fixture Simulator"));
    assert_eq!(
        fixture.plist("sim/fixture.app/Info.plist")["CFBundleSupportedPlatforms"].as_array().unwrap()[0].as_string(),
        Some("iPhoneSimulator")
    );
    assert!(!fixture.path("sim/fixture.ipa").exists());
    assert!(fixture.command(&["run", "ios", "--device", "test-phone"], "device").contains("test-phone"));
    assert!(fixture.path("device/fixture.app/embedded.mobileprovision").is_file());
    assert_eq!(fixture.plist("device/fixture.entitlements")["application-identifier"].as_string(), Some("TEAM.dev.octara.bundle-fixture"));
    let commands = fixture.commands();
    let simulator: Vec<_> = commands.iter().filter(|args| args[1] == "simctl").map(|args| args[2].as_str().unwrap()).collect();
    assert_eq!(simulator, ["list", "bootstatus", "install", "launch"]);
    let device: Vec<_> = commands.iter().filter(|args| args[1] == "devicectl").map(|args| args[3].as_str().unwrap()).collect();
    assert_eq!(device, ["install", "process"]);
}

#[test]
fn apple_entries_keep_requested_frameworks() {
    let fixture = Fixture::create();
    fs::write(fixture.path("octara.toml"), "[application]\nshell_hook = 'fixture::hook'\n").unwrap();
    fixture.command(&["bundle", "macos"], "hook-mac");
    fixture.command(&["bundle", "ios"], "hook-ios");
    let metadata_path = fixture.path("metadata.json");
    let mut metadata: Json = serde_json::from_slice(&fs::read(&metadata_path).unwrap()).unwrap();
    metadata["packages"][0]["metadata"] = Json::Null;
    metadata["packages"][0]["targets"] = json!([{"name": "custom-entry", "kind": ["bin"]}]);
    fs::write(metadata_path, metadata.to_string()).unwrap();
    fs::write(fixture.path("octara.toml"), "[application]\nbin = 'custom-entry'\n").unwrap();
    fixture.command(&["bundle", "macos"], "bin-mac");
    fixture.command(&["bundle", "ios"], "bin-ios");
    assert!(fixture.command(&["run", "ios", "--simulator"], "bin-sim").contains("Fixture Simulator"));
    let commands = fixture.commands();
    for (triple, framework) in [("aarch64-apple-darwin", "AVFoundation"), ("aarch64-apple-ios", "UIKit")] {
        assert_eq!(
            commands
                .iter()
                .filter(|command| {
                    let command = command.as_array().unwrap();
                    command.contains(&json!(triple)) && command.contains(&json!(format!("framework={framework}")))
                })
                .count(),
            2,
        );
    }
}

#[cfg(target_arch = "aarch64")]
#[test]
fn macos_bundle_executes_the_custom_binary() {
    let fixture = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let root = fixture.path();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = 'bundle-smoke'\nversion = '0.1.0'\nedition = '2024'\n\
         [[bin]]\nname = 'custom-entry'\npath = 'custom.rs'\n[workspace]\n",
    )
    .unwrap();
    fs::write(root.join("custom.rs"), "fn main() { println!(\"custom bundle entry\"); }").unwrap();
    fs::write(root.join("octara.toml"), "[application]\nbin = 'custom-entry'\n[assets]\ndirectories = ['media']\n").unwrap();
    fs::create_dir(root.join("media")).unwrap();
    fs::write(root.join("media/smoke.txt"), "packaged asset").unwrap();
    let out = root.join("out");
    let bundle = Command::new(env!("CARGO_BIN_EXE_octara"))
        .args(["bundle", "macos", "--manifest-path"])
        .arg(root.join("Cargo.toml"))
        .args(["--package", "bundle-smoke"])
        .arg("--out-dir")
        .arg(&out)
        .env("CARGO", env!("CARGO"))
        .output()
        .unwrap();
    assert!(bundle.status.success(), "{}", String::from_utf8_lossy(&bundle.stderr));
    let contents = out.join("bundle-smoke.app/Contents");
    let plist = Value::from_file(contents.join("Info.plist")).unwrap().into_dictionary().unwrap();
    let executable = plist["CFBundleExecutable"].as_string().unwrap();
    let result = Command::new(contents.join("MacOS").join(executable)).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(result.stdout, b"custom bundle entry\n");
    assert_eq!(fs::read(contents.join("Resources/assets/smoke.txt")).unwrap(), b"packaged asset");
    assert!(out.join("bundle-smoke.dmg").is_file());
}
