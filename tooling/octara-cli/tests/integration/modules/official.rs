use super::{Workspace, json as read_json, plist};
use serde_json::json;
use std::{fmt::Write as _, fs, path::Path};

#[test]
fn merges_all_official_modules_and_configured_apple_entitlements() {
    let w = Workspace::new();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let facade = repo.join("ui/octara");
    let modules_path = repo.join("modules/octara-modules");
    let mut dependencies = format!(
        "[package.metadata.octara]\nentry = \"app::startup\"\n[dependencies]\noctara = {{ path = {facade:?} }}\noctara-modules = {{ path = {modules_path:?}, default-features = false, features = [\n"
    );
    for module in [
        "audio",
        "biometrics",
        "camera",
        "desktop-shell",
        "haptics",
        "location",
        "network",
        "notifications",
        "picker",
        "secure-store",
        "share",
        "storage",
        "video",
        "webview",
    ] {
        writeln!(dependencies, "    \"{module}\",").unwrap();
    }
    writeln!(dependencies, "] }}").unwrap();
    let app = w.package("app", &dependencies);
    fs::write(app.join("src/lib.rs"), "").unwrap();
    fs::copy(repo.join("Cargo.lock"), w.path().join("Cargo.lock")).unwrap();
    let config = app.join("octara.toml");
    let required = r#"
[modules."octara.audio"]
microphone_usage_description = "Record an audio clip."
[modules."octara.biometrics"]
face_id_usage_description = "Confirm your identity."
[modules."octara.camera"]
camera_usage_description = "Capture a photo."
[modules."octara.location"]
location_usage_description = "Show nearby places."
[modules."octara.picker"]
photo_library_usage_description = "Select a photo for the application."
"#;
    fs::write(&config, required).unwrap();
    let defaults = w.merge(&app, "official", &[]);
    assert_eq!(
        plist(&defaults, "ios/Info.plist")["NSPhotoLibraryUsageDescription"].as_string(),
        Some("Select a photo for the application.")
    );
    let ios_info = plist(&defaults, "ios/Info.plist");
    assert_eq!(ios_info["NSMicrophoneUsageDescription"].as_string(), Some("Record an audio clip."));
    assert_eq!(ios_info["NSFaceIDUsageDescription"].as_string(), Some("Confirm your identity."));
    assert_eq!(ios_info["NSCameraUsageDescription"].as_string(), Some("Capture a photo."));
    assert_eq!(ios_info["NSLocationWhenInUseUsageDescription"].as_string(), Some("Show nearby places."));
    assert!(plist(&defaults, "ios/Module.entitlements").is_empty());
    let default_macos = plist(&defaults, "macos/Module.entitlements");
    assert_eq!(
        default_macos,
        [
            ("com.apple.security.device.audio-input", plist::Value::Boolean(true)),
            ("com.apple.security.device.camera", plist::Value::Boolean(true)),
            ("com.apple.security.files.user-selected.read-write", plist::Value::Boolean(true)),
        ]
        .into_iter()
        .collect()
    );
    assert_eq!(
        read_json(&defaults, "apple-frameworks.json"),
        json!({
            "ios": ["AVFAudio", "AVFoundation", "CoreLocation", "CoreMedia", "CoreVideo", "Foundation", "LocalAuthentication",
                "Network", "PhotosUI", "QuartzCore", "Security", "UIKit", "UniformTypeIdentifiers", "UserNotifications", "WebKit"],
            "macos": ["AVFAudio", "AVFoundation", "AppKit", "AudioToolbox", "Carbon", "CoreAudio", "CoreLocation", "CoreMedia",
                "CoreVideo", "Foundation", "LocalAuthentication", "Network", "QuartzCore", "Security", "ServiceManagement", "UniformTypeIdentifiers",
                "UserNotifications", "WebKit"],
        })
    );

    let optional = r#"
[modules."octara.secure_store"]
keychain_access_groups = ["$(AppIdentifierPrefix)com.example.app"]
[modules."octara.notifications"]
aps_environment = "development"
"#;
    fs::write(&config, format!("{required}{optional}")).unwrap();
    let configured = w.merge(&app, "official-configured", &["--locked"]);
    for (platform, push_key) in [("ios", "aps-environment"), ("macos", "com.apple.developer.aps-environment")] {
        let entitlements = plist(&configured, &format!("{platform}/Module.entitlements"));
        assert_eq!(entitlements["keychain-access-groups"], plist::Value::Array(vec!["$(AppIdentifierPrefix)com.example.app".into()]));
        assert_eq!(entitlements[push_key].as_string(), Some("development"));
    }
    assert_eq!(read_json(&configured, "apple-frameworks.json"), read_json(&defaults, "apple-frameworks.json"));
    assert_eq!(
        read_json(&configured, "linux/xdg-portals.json"),
        json!(["org.freedesktop.portal.Email", "org.freedesktop.portal.GlobalShortcuts"])
    );
    #[cfg(unix)]
    {
        fs::write(&config, "[application]\nid = 'org.octara.fixture'\n[linux]\nformat = 'appimage'\n").unwrap();
        let output = w.path().join("official-linux-bundle");
        let result = super::super::bundle::Tools::new().command(&app, "linux", &output).arg("--locked").output().unwrap();
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
        assert_eq!(
            read_json(&output, "xdg-portals.json")["interfaces"],
            json!(["org.freedesktop.portal.Email", "org.freedesktop.portal.GlobalShortcuts", "org.freedesktop.portal.Settings"])
        );
    }
}
