//! Build a headless executable from a project's `[package.metadata.octara]` entry.
//! The entry is a library function of type `fn() -> octara::AppDefinition`.
//! The generated crate uses the application's Cargo lockfile and target directory.

use sha2::{Digest, Sha256};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

mod project;

pub use project::{Project, Target, find, find_for_bundle, find_using};

fn cargo() -> Command {
    let mut c = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    // A nested build has its own package metadata and shares the caller's target configuration.
    for v in ["CARGO_MANIFEST_DIR", "CARGO_PKG_NAME"] {
        c.env_remove(v);
    }
    c
}

fn toml_str(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// A dependency from `cargo metadata` as an inline TOML table. Framework
/// companions share the facade's Git or registry source and use their own default
/// features. Their local paths are relative to the Octara workspace.
fn dependency(d: &serde_json::Value, companion: Option<&str>) -> String {
    let mut parts = Vec::new();
    if let Some(path) = d["path"].as_str() {
        let path = Path::new(path);
        let path = companion
            .map_or_else(|| path.to_path_buf(), |relative| path.ancestors().nth(2).unwrap_or_else(|| Path::new("")).join(relative));
        parts.push(format!("path = {}", toml_str(&path.to_string_lossy())));
    } else if let Some(git) = d["source"].as_str().and_then(|s| s.strip_prefix("git+")) {
        let (url, query) = git.split_once('?').unwrap_or((git, ""));
        let url = url.split('#').next().unwrap_or(url);
        parts.push(format!("git = {}", toml_str(url)));
        if let Some((selector, value)) = query.split_once('=')
            && matches!(selector, "rev" | "branch" | "tag")
        {
            parts.push(format!("{selector} = {}", toml_str(value)));
        }
    } else {
        parts.push(format!("version = {}", toml_str(d["req"].as_str().unwrap_or("*"))));
        if let Some(r) = d["registry"].as_str() {
            parts.push(format!("registry = {}", toml_str(r)));
        }
    }
    if companion.is_none() {
        if d["uses_default_features"] == false {
            parts.push("default-features = false".into());
        }
        let features: Vec<String> = d["features"].as_array().into_iter().flatten().filter_map(|f| f.as_str()).map(toml_str).collect();
        if !features.is_empty() {
            parts.push(format!("features = [{}]", features.join(", ")));
        }
    }
    format!("{{ {} }}", parts.join(", "))
}

/// Copy the workspace's `[profile.*]` tables verbatim into the generated manifest.
/// Cargo evaluates `"*"` package overrides in the harness's own workspace. The app and
/// its dependencies, including original workspace members, are external to that workspace.
/// Named overrides take precedence.
fn profiles(manifest: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for line in manifest.lines() {
        let t = line.trim_start();
        if t.starts_with('[') {
            inside = t.starts_with("[profile");
        }
        if inside {
            out += line;
            out += "\n";
        }
    }
    out
}

#[derive(Clone, Copy)]
enum Host<'a> {
    Headless(HeadlessMode),
    Native,
    Dev(DevPlatform),
    Bundle(BundleBuild<'a>),
}

#[derive(Clone, Copy)]
enum HeadlessMode {
    Logic,
    Painted,
    Software,
}

/// The application executable to build for packaging.
#[derive(Clone, Copy)]
#[doc(hidden)]
pub enum BundleEntry<'a> {
    Binary(&'a str),
    Runner { shell_hook: Option<&'a str> },
}

/// Options for the release executable's Cargo invocation.
#[derive(Clone, Copy)]
#[doc(hidden)]
pub struct BundleBuild<'a> {
    pub target: &'a str,
    pub minimum_os: Option<&'a str>,
    pub frameworks: &'a [&'a str],
    pub entry: BundleEntry<'a>,
    pub locked: bool,
}

impl BundleBuild<'_> {
    fn is_web(self) -> bool {
        self.target == "wasm32-unknown-unknown"
    }

    fn configure(self, command: &mut Command) {
        command.args(["--release", "--target", self.target]);
        if self.target.contains("-apple-")
            && let Some(version) = self.minimum_os
        {
            let variable = if self.target.ends_with("-darwin") { "MACOSX_DEPLOYMENT_TARGET" } else { "IPHONEOS_DEPLOYMENT_TARGET" };
            command.env(variable, version);
        }
        if !self.frameworks.is_empty() {
            command.arg("--");
            for name in self.frameworks {
                command.arg("-l").arg(format!("framework={name}"));
            }
        }
    }
}

#[derive(Clone, Copy)]
#[doc(hidden)]
pub enum DevPlatform {
    Desktop,
    Web,
    Simulator(&'static str),
}

impl DevPlatform {
    fn target(self) -> Option<&'static str> {
        match self {
            Self::Desktop => None,
            Self::Web => Some("wasm32-unknown-unknown"),
            Self::Simulator(target) => Some(target),
        }
    }
}

impl Host<'_> {
    fn is_web(self) -> bool {
        matches!(self, Self::Dev(DevPlatform::Web)) || matches!(self, Self::Bundle(build) if build.is_web())
    }

    fn source(self) -> &'static str {
        if matches!(self, Self::Bundle(build) if build.is_web()) {
            return include_str!("harness/release_web.rs");
        }
        if self.is_web() {
            return include_str!("harness/web.rs");
        }
        match self {
            Self::Headless(HeadlessMode::Painted) => concat!(include_str!("harness/driver.rs"), "\n", include_str!("harness/capture.rs")),
            Self::Headless(HeadlessMode::Software) => {
                concat!(include_str!("harness/driver.rs"), "\n", include_str!("harness/software_capture.rs"))
            }
            Self::Headless(HeadlessMode::Logic) => include_str!("harness/driver.rs"),
            Self::Bundle(_) => include_str!("harness/release.rs"),
            Self::Native | Self::Dev(_) => concat!(include_str!("harness/native.rs"), "\n", include_str!("harness/capture.rs")),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Headless(HeadlessMode::Logic) => "logic",
            Self::Headless(HeadlessMode::Painted) => "headless",
            Self::Headless(HeadlessMode::Software) => "software",
            Self::Native => "native",
            Self::Dev(DevPlatform::Desktop) => "dev",
            Self::Dev(DevPlatform::Web) => "dev-web",
            Self::Dev(DevPlatform::Simulator(_)) => "dev-ios",
            Self::Bundle(build) if build.is_web() => "bundle-web",
            Self::Bundle(_) => "bundle-native",
        }
    }
}

fn generate(t: &Target, host: Host<'_>, dir: &Path, name: &str) -> Result<(), String> {
    let root_manifest = std::fs::read_to_string(t.workspace_root.join("Cargo.toml")).unwrap_or_default();
    let dependencies = match host {
        host if host.is_web() => format!(
            "octara-host-web = {}\nwasm-bindgen = \"0.2\"\nweb-sys = {{ version = \"0.3\", features = [\"HtmlElement\"] }}\n",
            t.web
        ),
        Host::Bundle(_) => format!("octara-host-native = {}\n", t.native),
        _ => {
            let mut dependencies = format!("octara-inspect = {}\nserde = {{ version = \"1\", features = [\"derive\"] }}\n", t.inspect);
            if matches!(host, Host::Native | Host::Dev(_)) {
                dependencies += &format!("octara-host-native = {}\n\n[features]\ndev-restart = []\n", t.native);
            } else {
                let default = match host {
                    Host::Headless(HeadlessMode::Logic) => "",
                    Host::Headless(HeadlessMode::Painted) => "\"gpu-capture\", \"octara-inspect/system-fonts\"",
                    Host::Headless(HeadlessMode::Software) => "\"software-capture\"",
                    _ => unreachable!(),
                };
                let software = if matches!(host, Host::Headless(HeadlessMode::Software)) {
                    dependencies += "png = { version = \"0.18.1\", optional = true }\n";
                    "\"dep:png\", \"octara-inspect/software\""
                } else {
                    ""
                };
                dependencies += &format!("\n[features]\ndefault = [{default}]\ngpu-capture = []\nsoftware-capture = [{software}]\n");
            }
            dependencies
        }
    };
    let renderers = if host.is_web() || matches!(host, Host::Bundle(_) | Host::Headless(HeadlessMode::Logic | HeadlessMode::Software)) {
        String::new()
    } else {
        format!(
            "[target.'cfg(any(target_os = \"macos\", target_os = \"ios\"))'.dependencies]\noctara-render-metal = {}\n\n\
             [target.'cfg(any(target_os = \"linux\", target_os = \"windows\", target_os = \"android\"))'.dependencies]\noctara-render-vulkan = {}\n",
            t.metal, t.vulkan
        )
    };
    let state = if matches!(host, Host::Bundle(_)) { "" } else { "serde_json = \"1\"\n" };
    let manifest = format!(
        "# Generated by `octara`.\n[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n\
         [[bin]]\nname = \"{name}\"\npath = \"main.rs\"\n\n[dependencies]\n{} = {{ package = {}, path = {} }}\noctara = {}\n{state}{dependencies}\n{renderers}\n[workspace]\n\n{}",
        t.lib,
        toml_str(&t.package),
        toml_str(&t.manifest_dir.to_string_lossy()),
        t.octara,
        profiles(&root_manifest)
    );
    let entry = &t.entry;
    let main = if matches!(host, Host::Bundle(build) if build.is_web()) {
        format!(
            "// Generated by `octara`.\nmod driver;\n\nfn main() {{}}\n\n#[wasm_bindgen::prelude::wasm_bindgen]\npub fn mount(element: web_sys::HtmlElement) -> Result<driver::Running, wasm_bindgen::JsValue> {{\n    driver::mount(element, {entry})\n}}\n"
        )
    } else if host.is_web() {
        format!(
            "// Generated by `octara`.\nmod driver;\n\nfn main() {{}}\n\n#[wasm_bindgen::prelude::wasm_bindgen]\npub fn mount(element: web_sys::HtmlElement, state: Option<String>) -> Result<driver::Running, wasm_bindgen::JsValue> {{\n    driver::mount(element, {entry}, state)\n}}\n"
        )
    } else if let Host::Bundle(build) = host {
        let launch = match build.entry {
            BundleEntry::Runner { shell_hook: Some(hook) } => format!("octara_host_native::run_app_with_hook({entry}(), {hook}())"),
            _ => format!("octara_host_native::run_app({entry}())"),
        };
        format!("// Generated by `octara`.\nmod driver;\n\nfn main() -> std::process::ExitCode {{\n    driver::run({launch})\n}}\n")
    } else {
        format!(
            "// Generated by `octara`.\nmod driver;\n\nfn main() -> std::process::ExitCode {{\n    driver::run({entry}, stringify!({entry}))\n}}\n"
        )
    };
    let write = |name: &str, text: &str| -> Result<(), String> {
        let p = dir.join(name);
        if std::fs::read_to_string(&p).ok().as_deref() != Some(text) {
            std::fs::write(&p, text).map_err(|e| format!("{}: {e}", p.display()))?;
        }
        Ok(())
    };
    write("Cargo.toml", &manifest)?;
    write("main.rs", &main)?;
    write("driver.rs", host.source())?;
    // Cargo adds the generated package to its lockfile. Keep that resolved lockfile
    // until the workspace's source lockfile changes.
    let workspace_lock = t.workspace_root.join("Cargo.lock");
    if workspace_lock.exists() {
        let bytes = std::fs::read(&workspace_lock).map_err(|error| format!("{}: {error}", workspace_lock.display()))?;
        let fingerprint = Sha256::digest(&bytes);
        let marker = dir.join("workspace-lock.sha256");
        let generated_lock = dir.join("Cargo.lock");
        if std::fs::read(&marker).ok().as_deref() != Some(fingerprint.as_slice()) || !generated_lock.is_file() {
            std::fs::write(&generated_lock, &bytes).map_err(|error| format!("{}: {error}", generated_lock.display()))?;
            std::fs::write(&marker, fingerprint).map_err(|error| format!("{}: {error}", marker.display()))?;
        }
    }
    Ok(())
}

/// Builds the headless harness with offscreen painted capture.
pub fn build(t: &Target) -> Result<PathBuf, String> {
    build_harness(t, Host::Headless(HeadlessMode::Painted), None, File::lock, Command::output, Ok)
}

/// Builds the logic-only harness without a native graphics backend.
pub fn build_logic(t: &Target) -> Result<PathBuf, String> {
    build_harness(t, Host::Headless(HeadlessMode::Logic), None, File::lock, Command::output, Ok)
}

/// Builds the scoped software capture harness without a native graphics backend.
pub fn build_software(t: &Target) -> Result<PathBuf, String> {
    build_harness(t, Host::Headless(HeadlessMode::Software), None, File::lock, Command::output, Ok)
}

/// Builds the target's native inspection host.
pub fn build_native(t: &Target, locked: bool) -> Result<PathBuf, String> {
    check_lock(t, locked, Command::output)?;
    build_harness(t, Host::Native, None, File::lock, Command::output, Ok)
}

#[doc(hidden)]
pub fn build_dev(
    t: &Target,
    locked: bool,
    lock: impl FnOnce(&File) -> io::Result<()>,
    output: impl FnMut(&mut Command) -> io::Result<Output>,
    stage: impl FnOnce(PathBuf) -> Result<PathBuf, String>,
) -> Result<PathBuf, String> {
    build_dev_for(t, locked, DevPlatform::Desktop, None, lock, output, stage)
}

#[doc(hidden)]
pub fn build_dev_for(
    t: &Target,
    locked: bool,
    platform: DevPlatform,
    linker_arg: Option<&str>,
    lock: impl FnOnce(&File) -> io::Result<()>,
    mut output: impl FnMut(&mut Command) -> io::Result<Output>,
    stage: impl FnOnce(PathBuf) -> Result<PathBuf, String>,
) -> Result<PathBuf, String> {
    check_lock(t, locked, &mut output)?;
    build_harness(t, Host::Dev(platform), linker_arg, lock, output, stage)
}

/// Builds an optimized runner or the application's own binary for packaging.
/// The stage callback runs under the build lock and can copy the executable.
#[doc(hidden)]
pub fn build_bundle(
    project: &Project,
    build: BundleBuild<'_>,
    stage: impl FnOnce(PathBuf) -> Result<PathBuf, String>,
) -> Result<PathBuf, String> {
    let BundleEntry::Binary(name) = build.entry else {
        return build_harness(&project.runner()?, Host::Bundle(build), None, File::lock, Command::output, stage);
    };
    let directory = project.target_dir.join("octara");
    std::fs::create_dir_all(&directory).map_err(|error| format!("{}: {error}", directory.display()))?;
    let lock = File::create(directory.join("bundle-build.lock")).map_err(|error| format!("bundle build lock: {error}"))?;
    lock.lock().map_err(|error| format!("bundle build lock: {error}"))?;
    let mut command = cargo();
    command
        .current_dir(&project.manifest_dir)
        .args([
            if build.frameworks.is_empty() { "build" } else { "rustc" },
            "--quiet",
            "--message-format=json-render-diagnostics",
            "--manifest-path",
        ])
        .arg(&project.manifest_path)
        .arg("--target-dir")
        .arg(&project.target_dir)
        .args(["--package", &project.package, "--bin", name]);
    if build.locked {
        command.arg("--locked");
    }
    build.configure(&mut command);
    let output = Command::output(&mut command).map_err(|error| format!("could not run cargo: {error}"))?;
    if !output.status.success() {
        return Err(format!("building binary `{name}` failed:\n{}", String::from_utf8_lossy(&output.stderr)));
    }
    stage_artifacts(&output.stdout, name, Some(&project.id), stage)
}

fn check_lock(t: &Target, locked: bool, mut output: impl FnMut(&mut Command) -> io::Result<Output>) -> Result<(), String> {
    if locked {
        let output = output(
            cargo()
                .current_dir(&t.manifest_dir)
                .args(["metadata", "--format-version", "1", "--locked", "--manifest-path"])
                .arg(&t.manifest_path),
        )
        .map_err(|error| format!("could not check Cargo.lock: {error}"))?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).into_owned());
        }
    }
    Ok(())
}

fn build_harness(
    t: &Target,
    host: Host<'_>,
    linker_arg: Option<&str>,
    acquire: impl FnOnce(&File) -> io::Result<()>,
    mut output: impl FnMut(&mut Command) -> io::Result<Output>,
    stage: impl FnOnce(PathBuf) -> Result<PathBuf, String>,
) -> Result<PathBuf, String> {
    let hash = Sha256::digest(t.manifest_dir.as_os_str().as_encoded_bytes());
    let suffix = u64::from_le_bytes(hash[..8].try_into().expect("SHA-256 has 32 bytes"));
    let name = format!("octara-{}-{}-{suffix:016x}", host.name(), t.package);
    let dir = t.target_dir.join("octara/harness").join(&name);
    std::fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let lock = File::create(dir.join("build.lock")).map_err(|error| format!("harness build lock: {error}"))?;
    acquire(&lock).map_err(|error| format!("harness build lock: {error}"))?;
    generate(t, host, &dir, &name)?;
    let mut command = cargo();
    command
        .current_dir(&t.manifest_dir)
        .args([
            if linker_arg.is_some() || matches!(host, Host::Bundle(build) if !build.frameworks.is_empty()) { "rustc" } else { "build" },
            "--quiet",
            "--message-format=json-render-diagnostics",
            "--manifest-path",
        ])
        .arg(dir.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&t.target_dir);
    if let Host::Dev(platform) = host {
        if let Some(target) = platform.target() {
            command.args(["--target", target]);
        }
        if !matches!(platform, DevPlatform::Web) {
            command.args(["--features", "dev-restart"]);
        }
        if matches!(platform, DevPlatform::Simulator(_)) && std::env::var_os("IPHONEOS_DEPLOYMENT_TARGET").is_none() {
            command.env("IPHONEOS_DEPLOYMENT_TARGET", "18.4");
        }
    }
    if let Host::Bundle(build) = host {
        build.configure(&mut command);
    }
    if let Some(arg) = linker_arg {
        command.args(["--", "-C"]).arg(format!("link-arg={arg}"));
    }
    let output = output(&mut command).map_err(|error| format!("could not run cargo: {error}"))?;
    if !output.status.success() {
        return Err(format!("building the harness for `{}` failed:\n{}", t.package, String::from_utf8_lossy(&output.stderr)));
    }
    stage_artifacts(&output.stdout, &name, None, stage)
}

fn stage_artifacts(
    messages: &[u8],
    name: &str,
    package_id: Option<&str>,
    stage: impl FnOnce(PathBuf) -> Result<PathBuf, String>,
) -> Result<PathBuf, String> {
    let mut artifact = None;
    for message in String::from_utf8_lossy(messages).lines().filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok()) {
        if message["reason"] == "compiler-artifact"
            && message["target"]["name"] == name
            && package_id.is_none_or(|id| {
                message["package_id"] == id
                    && matches!(message["target"]["kind"].as_array().map(Vec::as_slice), Some([kind]) if kind == "bin")
            })
            && let Some(executable) = message["executable"].as_str()
        {
            artifact = Some(PathBuf::from(executable));
        }
    }
    stage(artifact.ok_or_else(|| format!("cargo did not report the {name} executable"))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_dependency_is_copied_exactly() {
        let path =
            serde_json::json!({"name":"octara","path":"/w/ui/octara","req":"*","uses_default_features":true,"features":["system-fonts"]});
        assert_eq!(dependency(&path, None), r#"{ path = "/w/ui/octara", features = ["system-fonts"] }"#);
        let git = serde_json::json!({"name":"octara","source":"git+https://github.com/octoii-works/octara?branch=main","req":"*","uses_default_features":false,"features":[]});
        assert_eq!(
            dependency(&git, None),
            r#"{ git = "https://github.com/octoii-works/octara", branch = "main", default-features = false }"#
        );
        let registry = serde_json::json!({"name":"octara","source":"registry+https://github.com/rust-lang/crates.io-index","req":"^0.3","uses_default_features":true,"features":[]});
        assert_eq!(dependency(&registry, None), r#"{ version = "^0.3" }"#);
        for relative in ["tooling/octara-inspect", "render/octara-render-metal", "render/octara-render-vulkan", "hosts/octara-host-native"]
        {
            let expected = Path::new("/w").join(relative);
            assert_eq!(dependency(&path, Some(relative)), format!("{{ path = {} }}", toml_str(&expected.to_string_lossy())));
        }
        assert_eq!(
            dependency(&git, Some("tooling/octara-inspect")),
            r#"{ git = "https://github.com/octoii-works/octara", branch = "main" }"#
        );
        assert_eq!(dependency(&registry, Some("tooling/octara-inspect")), r#"{ version = "^0.3" }"#);
        #[cfg(windows)]
        {
            let windows =
                serde_json::json!({"name":"octara","path":r"D:\w\ui\octara","req":"*","uses_default_features":true,"features":[]});
            assert_eq!(dependency(&windows, Some(r"tooling\octara-inspect")), r#"{ path = "D:\\w\\tooling\\octara-inspect" }"#);
        }
    }

    #[test]
    fn windows_verbatim_paths_are_made_plain() {
        use crate::api::plain;
        assert_eq!(plain(Path::new(r"\\?\D:\a\octara")), PathBuf::from(r"D:\a\octara"));
        assert_eq!(plain(Path::new(r"\\?\UNC\server\share\x")), PathBuf::from(r"\\server\share\x"));
        assert_eq!(plain(Path::new("/w/octara")), PathBuf::from("/w/octara"));
    }

    #[test]
    fn profiles_are_taken_verbatim() {
        let dev = "[profile.dev.package.\"*\"]\nopt-level = 2\n\n";
        let app_override = "[profile.dev.package.\"my-app:0.1.0\"]\nopt-level = 3\n\n";
        let test = "[profile.test.package.\"*\"]\nopt-level = 2\n";
        let manifest = format!("[workspace]\nmembers = []\n\n{dev}{app_override}[workspace.dependencies]\nserde = \"1\"\n\n{test}");
        assert_eq!(profiles(&manifest), format!("{dev}{app_override}{test}"));
    }
}
