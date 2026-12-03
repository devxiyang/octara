use super::{Context, Macos, Platform, copy_file, invalid, path_error, tool, write_plist};
use plist::{Dictionary, Value};
use std::{io::Cursor, path::Path, process::Command};

pub(super) fn validate(cx: &Context<'_>, platform: Platform) -> Result<(), String> {
    match platform {
        Platform::Macos => {
            let config = &cx.config.macos;
            if let Some(identity) = &config.signing_identity {
                nonempty(identity, "macos.signing_identity")?;
            }
            if let Some(profile) = &config.notary_profile {
                nonempty(profile, "macos.notary_profile")?;
                if !config.signing_identity.as_deref().is_some_and(|identity| identity != "-") {
                    return Err(invalid("[macos] notary_profile requires a Developer ID signing_identity").to_string());
                }
            }
        }
        Platform::Ios => {
            let config = &cx.config.ios;
            if config.signing_identity.is_some() != config.provisioning_profile.is_some() {
                return Err(invalid("[ios] signing_identity and provisioning_profile must be set together").to_string());
            }
            if let Some(identity) = &config.signing_identity {
                nonempty(identity, "ios.signing_identity")?;
                if identity == "-" {
                    return Err(invalid("[ios] signing_identity must identify an Apple signing certificate").to_string());
                }
            }
            if let Some(path) = &config.provisioning_profile {
                cx.path(path)?;
            }
        }
        Platform::Simulator => {}
    }
    Ok(())
}

fn nonempty(value: &str, field: &str) -> Result<(), String> {
    if value.trim().is_empty() || value.chars().any(char::is_control) {
        return Err(invalid(format!("{field} must be nonempty and contain no control characters")).to_string());
    }
    Ok(())
}

pub(super) fn sign(cx: &Context<'_>, platform: Platform, app: &Path, bundle_id: &str, mut entitlements: Dictionary) -> Result<(), String> {
    let identity = match platform {
        Platform::Macos => cx.config.macos.signing_identity.as_deref(),
        Platform::Ios => {
            if let Some(relative) = &cx.config.ios.provisioning_profile {
                let profile = cx.path(relative)?;
                provision(&profile, bundle_id, &mut entitlements)?;
                copy_file(&profile, &app.join("embedded.mobileprovision")).map_err(|error| path_error(&profile, error))?;
            }
            cx.config.ios.signing_identity.as_deref()
        }
        Platform::Simulator => return Ok(()),
    };
    let path = cx.output.join(format!("{}.entitlements", cx.app.package));
    let has_entitlements = !entitlements.is_empty();
    if has_entitlements {
        entitlements.sort_keys();
        write_plist(&path, entitlements).map_err(|error| path_error(&path, error))?;
    }
    let Some(identity) = identity else { return Ok(()) };
    let mut sign = Command::new("codesign");
    sign.args(["--force", "--sign", identity]);
    if platform == Platform::Macos && identity != "-" {
        sign.args(["--options", "runtime", "--timestamp"]);
    }
    if has_entitlements {
        sign.arg("--entitlements").arg(path);
    }
    tool(sign.arg(app), "install the macOS codesign utility and configure the requested certificate")?;
    tool(Command::new("codesign").args(["--verify", "--strict"]).arg(app), "verify the app signature")
}

fn provision(path: &Path, bundle_id: &str, entitlements: &mut Dictionary) -> Result<(), String> {
    let output = Command::new("security").args(["cms", "-D", "-i"]).arg(path).output().map_err(|error| path_error(path, error))?;
    if !output.status.success() {
        return Err(path_error(path, String::from_utf8_lossy(&output.stderr).trim()));
    }
    let profile = Value::from_reader(Cursor::new(output.stdout)).map_err(|error| path_error(path, error))?;
    let granted = profile
        .as_dictionary()
        .and_then(|profile| profile.get("Entitlements"))
        .and_then(Value::as_dictionary)
        .ok_or_else(|| path_error(path, "provisioning profile has no Entitlements dictionary"))?;
    apply_profile(granted, bundle_id, entitlements).map_err(|error| path_error(path, error))
}

fn apply_profile(granted: &Dictionary, bundle_id: &str, entitlements: &mut Dictionary) -> Result<(), String> {
    let key = "application-identifier";
    let profile_id = granted.get(key).and_then(Value::as_string).ok_or("provisioning profile has no application-identifier")?;
    let (prefix, _) = profile_id.split_once('.').ok_or("invalid provisioning profile application-identifier")?;
    let app_id = format!("{prefix}.{bundle_id}");
    let matches = profile_id.strip_suffix('*').map_or(profile_id == app_id, |prefix| app_id.starts_with(prefix));
    if !matches {
        return Err(invalid(format!("bundle identifier {bundle_id:?} does not match provisioning profile")).to_string());
    }
    let team = granted.get("com.apple.developer.team-identifier").and_then(Value::as_string).unwrap_or(prefix);
    let app_prefix = format!("{prefix}.");
    let team_prefix = format!("{team}.");
    let settings = [
        ("$(AppIdentifierPrefix)", app_prefix.as_str()),
        ("$(TeamIdentifierPrefix)", team_prefix.as_str()),
        ("$(PRODUCT_BUNDLE_IDENTIFIER)", bundle_id),
    ];
    for (_, value) in entitlements.iter_mut() {
        expand_build_settings(value, &settings);
    }
    merge_profile_value(entitlements, key, app_id.into())?;
    for key in ["com.apple.developer.team-identifier", "get-task-allow"] {
        if let Some(value) = granted.get(key) {
            merge_profile_value(entitlements, key, value.clone())?;
        }
    }
    Ok(())
}

fn expand_build_settings(value: &mut Value, settings: &[(&str, &str)]) {
    match value {
        Value::String(text) => {
            for (name, value) in settings {
                if text.contains(name) {
                    *text = text.replace(name, value);
                }
            }
        }
        Value::Array(values) => {
            for value in values {
                expand_build_settings(value, settings);
            }
        }
        Value::Dictionary(values) => {
            for (_, value) in values.iter_mut() {
                expand_build_settings(value, settings);
            }
        }
        _ => {}
    }
}

fn merge_profile_value(entitlements: &mut Dictionary, key: &str, value: Value) -> Result<(), String> {
    if let Some(current) = entitlements.get(key)
        && *current != value
    {
        return Err(invalid(format!("entitlement {key:?} disagrees with the provisioning profile")).to_string());
    }
    entitlements.insert(key.into(), value);
    Ok(())
}

pub(super) fn notarize(config: &Macos, image: &Path) -> Result<(), String> {
    let Some(profile) = &config.notary_profile else { return Ok(()) };
    let identity = config.signing_identity.as_deref().expect("notarization settings were validated");
    tool(
        Command::new("codesign").args(["--force", "--sign", identity, "--timestamp"]).arg(image),
        "configure the requested Developer ID certificate",
    )?;
    tool(
        Command::new("xcrun").args(["notarytool", "submit"]).arg(image).args(["--keychain-profile", profile, "--wait"]),
        "configure a notarytool keychain profile",
    )?;
    tool(Command::new("xcrun").args(["stapler", "staple"]).arg(image), "install Xcode notarization utilities")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provisioning_expands_wildcards_and_preserves_app_entitlements() {
        let granted = [
            ("application-identifier", Value::from("TEAM.dev.fixture.*")),
            ("com.apple.developer.team-identifier", Value::from("TEAM")),
            ("get-task-allow", Value::from(true)),
        ]
        .into_iter()
        .collect();
        let mut entitlements: Dictionary = [("com.example.feature", Value::from(false))].into_iter().collect();
        entitlements
            .insert("keychain-access-groups".into(), Value::Array(vec!["$(AppIdentifierPrefix)$(PRODUCT_BUNDLE_IDENTIFIER)".into()]));
        apply_profile(&granted, "dev.fixture.test", &mut entitlements).unwrap();
        assert_eq!(entitlements["application-identifier"].as_string(), Some("TEAM.dev.fixture.test"));
        assert_eq!(entitlements["get-task-allow"].as_boolean(), Some(true));
        assert_eq!(entitlements["com.example.feature"].as_boolean(), Some(false));
        assert_eq!(entitlements["keychain-access-groups"].as_array().unwrap()[0].as_string(), Some("TEAM.dev.fixture.test"));
        assert!(apply_profile(&granted, "another.fixture.test", &mut Dictionary::new()).is_err());
        entitlements.insert("get-task-allow".into(), false.into());
        assert!(apply_profile(&granted, "dev.fixture.test", &mut entitlements).is_err());
    }
}
