//! Exercise target selection, layout and publication with small tool fixtures.

use serde_json::{Value, json};
use std::{
    fs,
    os::unix::{fs::PermissionsExt, fs::symlink},
    path::{Path, PathBuf},
    process::{Command, Output},
};

const TOOLS: &str = r#"#!/usr/bin/env python3
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

program = Path(sys.argv[0]).name
args = sys.argv[1:]
root = Path(os.environ["OCTARA_BUNDLE_TEST_TOOLS"])
with (root / "commands").open("a") as log:
    log.write(json.dumps([program, *args]) + "\n")

def value(option):
    return args[args.index(option) + 1]

if program == "cargo":
    if args[0] == "metadata":
        os.execv(os.environ["OCTARA_BUNDLE_REAL_CARGO"], [os.environ["OCTARA_BUNDLE_REAL_CARGO"], *args])
    assert args[0] == "build" and "--release" in args
    manifest = Path(value("--manifest-path"))
    assert "octara-inspect" not in manifest.read_text()
    artifact = root / "app"
    if value("--target") == "wasm32-unknown-unknown":
        artifact.write_bytes(b"\x00asm\x01\x00\x00\x00")
    else:
        machine = 183 if value("--target").startswith("aarch64") else 62
        artifact.write_bytes(bytes([0x7F, 0x45, 0x4C, 0x46, 2, 1] + [0] * 12 + [machine, 0]))
    artifact.chmod(0o755)
    name = manifest.parent.name
    record = {"reason": "compiler-artifact", "executable": str(artifact)}
    if "--bin" in args:
        assert value("--package") == "fixture" and "--locked" in args
        assert manifest == Path.cwd() / "Cargo.toml"
        name = value("--bin")
        assert name == "custom-entry"
        metadata = subprocess.check_output([
            os.environ["OCTARA_BUNDLE_REAL_CARGO"], "metadata", "--no-deps", "--format-version", "1", "--manifest-path", str(manifest)
        ])
        record["package_id"] = json.loads(metadata)["packages"][0]["id"]
    if os.environ.get("OCTARA_BUNDLE_TEST_HOOK"):
        source = (manifest.parent / "main.rs").read_text().replace(" ", "")
        if value("--target") == "wasm32-unknown-unknown":
            assert "driver::mount(element,fixture::startup)" in source
            assert "run_app_with_hook" not in source
        else:
            assert "run_app_with_hook(fixture::startup(),fixture::hooks::create())" in source
    record["target"] = {"name": name, "kind": ["bin"]}
    print(json.dumps(record))
    if "--bin" in args:
        print(json.dumps({**record, "package_id": "other-package", "executable": "incorrect-artifact"}))
elif args == ["--version"]:
    print(program + " fixture")
elif program == "wasm-bindgen":
    web = Path(value("--out-dir"))
    shutil.copyfile(args[-1], web / "app_bg.wasm")
    (web / "app.js").write_text("export default function init() {}")
elif program == "wasm-opt":
    assert args[0] == "-Oz"
    if os.environ.get("OCTARA_BUNDLE_TEST_OPT_FAIL"):
        sys.exit("optimizer fixture failed")
    shutil.copyfile(args[1], value("-o"))
elif program == "pyftsubset":
    text = Path(args[1].split("=", 1)[1]).read_text()
    assert text == "A bundle"
    Path(args[2].split("=", 1)[1]).write_text("subset fixture")
elif program == "dpkg-deb":
    root = Path(args[-2])
    assert args[:2] == ["--root-owner-group", "--build"]
    assert (root / "usr/bin/org.octara.fixture").stat().st_mode & 0o111
    assert (root / "usr/lib/org.octara.fixture/app").stat().st_mode & 0o111
    assert (root / "usr/share/applications/org.octara.fixture.desktop").is_file()
    assert (root / "usr/share/icons/hicolor/scalable/apps/org.octara.fixture.svg").is_file()
    assert (root / "usr/lib/org.octara.fixture/assets/mark.svg").is_file()
    Path(args[-1]).write_text((root / "DEBIAN/control").read_text())
elif program == "appimagetool":
    root = Path(args[-2])
    assert os.environ["ARCH"] in ["aarch64", "x86_64"]
    assert (root / "AppRun").stat().st_mode & 0o111
    assert (root / "org.octara.fixture.svg").is_file()
    assert (root / "org.octara.fixture.desktop").is_file()
    assert (root / "usr/share/org.octara.fixture/xdg-portals.json").is_file()
    Path(args[-1]).write_text((root / "AppRun").read_text())
"#;

pub(super) struct Tools(tempfile::TempDir);

impl Tools {
    pub(super) fn new() -> Self {
        let tools = Self(tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap());
        let script = tools.0.path().join("tool.py");
        fs::write(&script, TOOLS).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        for name in ["cargo", "wasm-bindgen", "wasm-opt", "pyftsubset", "dpkg-deb", "appimagetool"] {
            symlink(&script, tools.0.path().join(name)).unwrap();
        }
        tools
    }

    pub(super) fn command(&self, app: &Path, target: &str, destination: &Path) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_octara"));
        command
            .args(["bundle", target, "--manifest-path"])
            .arg(app.join("Cargo.toml"))
            .arg("--out-dir")
            .arg(destination)
            .env("CARGO", self.0.path().join("cargo"))
            .env("PATH", format!("{}:/usr/bin:/bin", self.0.path().display()))
            .env("RUSTC", Path::new(env!("CARGO")).with_file_name("rustc"))
            .env("OCTARA_BUNDLE_REAL_CARGO", env!("CARGO"))
            .env("OCTARA_BUNDLE_TEST_TOOLS", self.0.path());
        command
    }

    fn remove(&self, program: &str) {
        fs::remove_file(self.0.path().join(program)).unwrap();
    }
}

fn successful(output: Output) {
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

fn failure(output: Output, destination: &Path, diagnostic: &str) {
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(!destination.exists());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(diagnostic), "{stderr}");
}

fn json_file(directory: &Path, path: &str) -> Value {
    serde_json::from_slice(&fs::read(directory.join(path)).unwrap()).unwrap()
}

struct Fixture(tempfile::TempDir);

impl Fixture {
    fn new() -> Self {
        let fixture = Self(tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap());
        for dir in ["src", "media/fonts", "dependency/src"] {
            fs::create_dir_all(fixture.path(dir)).unwrap();
        }
        let facade = octara_cli::api::workspace_root().join("ui/octara");
        fs::write(
            fixture.path("Cargo.toml"),
            format!(
                r#"[package]
name = "fixture"
version = "0.1.0"
edition = "2024"
[package.metadata.octara]
entry = "fixture::startup"
[dependencies]
octara = {{ path = {facade:?} }}
dependency = {{ path = "dependency" }}
[workspace]
"#
            ),
        )
        .unwrap();
        fs::copy(octara_cli::api::workspace_root().join("Cargo.lock"), fixture.path("Cargo.lock")).unwrap();
        fs::write(fixture.path("src/lib.rs"), "").unwrap();
        fs::write(fixture.path("dependency/src/lib.rs"), "").unwrap();
        fs::write(fixture.path("dependency/Cargo.toml"), "[package]\nname = \"dependency\"\nversion = \"0.1.0\"\nedition = \"2024\"\n")
            .unwrap();
        fs::write(
            fixture.path("dependency/octara-module.toml"),
            r#"[module]
id = "fixture.dependency"
schema = 1
[ios.info_plist]
NSCameraUsageDescription = "${unconfigured}"
[web.headers]
X-App = "fixture"
Permissions-Policy = ["camera=()", "geolocation=()"]
[linux]
portals = ["org.freedesktop.portal.FileChooser"]
"#,
        )
        .unwrap();
        fs::write(fixture.path("media/mark.svg"), "<svg/>").unwrap();
        fs::write(fixture.path("media/fonts/body.woff2"), b"full font fixture").unwrap();
        fixture
    }

    fn path(&self, path: &str) -> PathBuf {
        self.0.path().join(path)
    }

    fn custom_binary(&self) {
        let path = self.path("Cargo.toml");
        let manifest = fs::read_to_string(&path).unwrap().replace(
            "[package.metadata.octara]\nentry = \"fixture::startup\"",
            "[[bin]]\nname = \"custom-entry\"\npath = \"src/custom.rs\"",
        );
        fs::write(path, manifest).unwrap();
        fs::remove_file(self.path("src/lib.rs")).unwrap();
        fs::write(self.path("src/custom.rs"), "fn main() {}").unwrap();
    }

    fn config(&self, extras: &str) {
        self.config_with_entry("", extras);
    }

    fn config_with_entry(&self, entry: &str, extras: &str) {
        fs::write(
            self.path("octara.toml"),
            format!(
                r#"[application]
id = "org.octara.fixture"
name = "Bundle & Fixture"
{entry}
[assets]
directories = ["media"]
[schemes]
custom = ["fixture"]
{extras}
"#
            ),
        )
        .unwrap();
    }
}

#[test]
fn custom_binary_bundles_keep_platform_metadata() {
    let fixture = Fixture::new();
    fixture.custom_binary();
    fixture.config_with_entry("bin = 'custom-entry'", "");
    successful(Command::new(env!("CARGO")).current_dir(fixture.0.path()).args(["metadata", "--format-version", "1"]).output().unwrap());
    let tools = Tools::new();
    for target in ["linux", "web"] {
        let destination = fixture.path(target);
        successful(tools.command(fixture.0.path(), target, &destination).arg("--locked").output().unwrap());
        if target == "linux" {
            assert!(destination.join("org.octara.fixture.desktop").is_file());
        } else {
            assert_eq!(json_file(&destination, "web-headers.json")["x-app"], "fixture");
        }
    }
}

#[test]
fn hook_runner_uses_the_native_factory_and_keeps_the_web_mount() {
    let fixture = Fixture::new();
    fixture.config_with_entry("shell_hook = 'fixture::hooks::create'", "");
    let tools = Tools::new();
    for target in ["linux", "web"] {
        successful(tools.command(fixture.0.path(), target, &fixture.path(target)).env("OCTARA_BUNDLE_TEST_HOOK", "1").output().unwrap());
    }
}

#[test]
fn invalid_bundle_entries_are_rejected_before_building() {
    let fixture = Fixture::new();
    let tools = Tools::new();
    let destination = fixture.path("invalid");
    for (settings, expected) in [
        ("bin = 'missing'", "is not a binary target"),
        ("bin = 'missing'\nshell_hook = 'fixture::hook'", "are mutually exclusive"),
        ("shell_hook = 'fixture::hook()'", "must be a Rust function path"),
    ] {
        fixture.config_with_entry(settings, "");
        let output = tools.command(fixture.0.path(), "web", &destination).output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        failure(output, &destination, "[APP_PACKAGE_INVALID]");
        assert!(stderr.contains(expected), "{stderr}");
    }
}

#[test]
fn optimized_web_bundle_has_isolation_headers_and_separate_assets() {
    let fixture = Fixture::new();
    fixture.config(
        r#"
[web]
pwa = true
preload_assets = ["fonts/body.woff2"]
[[web.fonts]]
asset = "fonts/body.woff2"
text = "A bundle"
"#,
    );
    let files = fixture.path("out/web");
    let tools = Tools::new();
    successful(tools.command(fixture.0.path(), "web", &files).output().unwrap());
    let index = fs::read_to_string(files.join("index.html")).unwrap();
    assert!(index.contains("<title>Bundle &amp; Fixture</title>"));
    assert!(index.contains("manifest.webmanifest"));
    assert!(index.contains("./assets/fonts/body.woff2"));
    assert!(!index.contains("mark.svg"), "an asset is fetched only when its view asks for it");
    assert_eq!(fs::read(files.join("assets/mark.svg")).unwrap(), b"<svg/>");
    assert_eq!(fs::read(files.join("assets/fonts/body.woff2")).unwrap(), b"subset fixture");
    assert_eq!(fs::read(files.join("app_bg.wasm")).unwrap(), b"\0asm\x01\0\0\0");
    assert!(files.join("app-icon.svg").is_file());
    assert_eq!(json_file(&files, "manifest.webmanifest")["start_url"], "./");
    assert_eq!(
        json_file(&files, "web-headers.json"),
        json!({
            "cross-origin-opener-policy": "same-origin",
            "cross-origin-embedder-policy": "require-corp",
            "permissions-policy": ["camera=()", "geolocation=()"],
            "x-app": "fixture",
        })
    );
    assert!(String::from_utf8_lossy(&tools.command(fixture.0.path(), "web", &files).output().unwrap().stderr).contains("already exists"));
    let error_target = fixture.path("out/failed");
    failure(
        tools.command(fixture.0.path(), "web", &error_target).env("OCTARA_BUNDLE_TEST_OPT_FAIL", "1").output().unwrap(),
        &error_target,
        "[BUNDLE_TOOL_FAILED]",
    );
    tools.remove("wasm-opt");
    let fallback = tools.command(fixture.0.path(), "web", &error_target).output().unwrap();
    assert!(String::from_utf8_lossy(&fallback.stderr).contains("[BUNDLE_WEB_UNOPTIMIZED]"));
    successful(fallback);
    assert!(error_target.join("app_bg.wasm").is_file());
}

#[test]
fn linux_packages_merge_portals_and_install_the_desktop_entry() {
    let fixture = Fixture::new();
    fixture.config("[linux]\ntarget = 'aarch64-unknown-linux-gnu'\nportals = ['org.freedesktop.portal.Email']");
    let files = fixture.path("out/linux");
    successful(Tools::new().command(fixture.0.path(), "linux", &files).output().unwrap());
    let desktop = fs::read_to_string(files.join("org.octara.fixture.desktop")).unwrap();
    assert!(desktop.contains("Exec=org.octara.fixture %U"));
    assert!(desktop.contains("MimeType=x-scheme-handler/fixture;"));
    assert_eq!(
        json_file(&files, "xdg-portals.json"),
        json!({
            "application_id": "org.octara.fixture",
            "interfaces": [
                "org.freedesktop.portal.Email",
                "org.freedesktop.portal.FileChooser",
                "org.freedesktop.portal.Settings"
            ]
        }),
    );
    let deb = fs::read_to_string(files.join("org.octara.fixture_0.1.0_arm64.deb")).unwrap();
    assert!(deb.contains("Architecture: arm64"));
    let appimage = fs::read_to_string(files.join("org.octara.fixture-0.1.0-aarch64.AppImage")).unwrap();
    assert!(appimage.contains("export OCTARA_LINUX_APPLICATION_ID=org.octara.fixture"));
}
