//! Discover an application package from Cargo metadata before choosing its entry point.

use super::{cargo, dependency};
use serde_json::Value;
use std::{
    io,
    path::{Path, PathBuf},
    process::{Command, Output},
};

/// A Cargo application package and the workspace that builds it.
#[derive(Debug)]
#[doc(hidden)]
pub struct Project {
    pub package: String,
    pub version: String,
    pub description: Option<String>,
    pub manifest_path: PathBuf,
    pub manifest_dir: PathBuf,
    pub workspace_root: PathBuf,
    pub target_dir: PathBuf,
    pub(super) id: String,
    metadata: Value,
}

/// An app with a library startup function for a generated harness.
#[derive(Debug)]
pub struct Target {
    pub package: String,
    pub version: String,
    pub description: Option<String>,
    /// The library crate name (`my_app`).
    pub lib: String,
    pub manifest_path: PathBuf,
    pub manifest_dir: PathBuf,
    pub workspace_root: PathBuf,
    pub target_dir: PathBuf,
    /// The startup function's path (`my_app::startup`).
    pub entry: String,
    /// The `[package.metadata.octara]` table minus `entry`: options for `check`.
    pub options: Value,
    /// The app's `octara` dependency, as an inline TOML table.
    pub octara: String,
    /// `octara-inspect` from the same source as the app's facade.
    pub inspect: String,
    pub(super) metal: String,
    pub(super) vulkan: String,
    pub(super) native: String,
    pub(super) web: String,
}

/// Finds the app by `package`, then by the package containing `manifest_path` or the current
/// directory if it names an entry, then by the workspace's only package naming an entry.
pub fn find(manifest_path: Option<&Path>, package: Option<&str>) -> Result<Target, String> {
    find_using(manifest_path, package, Command::output)
}

#[doc(hidden)]
pub fn find_using(
    manifest_path: Option<&Path>,
    package: Option<&str>,
    output: impl FnMut(&mut Command) -> io::Result<Output>,
) -> Result<Target, String> {
    discover(manifest_path, package, None, output)?.runner()
}

#[doc(hidden)]
pub fn find_for_bundle(
    manifest_path: Option<&Path>,
    package: Option<&str>,
    has_binary_config: fn(&Path) -> bool,
) -> Result<Project, String> {
    discover(manifest_path, package, Some(has_binary_config), Command::output)
}

fn discover(
    manifest_path: Option<&Path>,
    package: Option<&str>,
    additional_candidate: Option<fn(&Path) -> bool>,
    mut output: impl FnMut(&mut Command) -> io::Result<Output>,
) -> Result<Project, String> {
    let mut cmd = cargo();
    cmd.args(["metadata", "--format-version", "1", "--no-deps"]);
    let manifest_path = manifest_path
        .map(|path| {
            path.canonicalize().map(|canonical| crate::api::plain(&canonical)).map_err(|error| format!("{}: {error}", path.display()))
        })
        .transpose()?;
    if let Some(manifest) = &manifest_path {
        let directory = manifest.parent().ok_or("the app manifest must be inside a directory")?;
        cmd.current_dir(directory).arg("--manifest-path").arg(manifest);
    }
    let out = output(&mut cmd).map_err(|e| format!("could not run cargo: {e}"))?;
    if !out.status.success() {
        return Err(format!("cargo metadata failed:\n{}", String::from_utf8_lossy(&out.stderr)));
    }
    let meta: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|e| format!("cargo metadata: {e}"))?;
    let packages = meta["packages"].as_array().ok_or("cargo metadata did not report workspace packages")?;
    let is_candidate = |package: &&Value| {
        package["metadata"]["octara"]["entry"].is_string()
            || additional_candidate
                .is_some_and(|test| package["manifest_path"].as_str().and_then(|manifest| Path::new(manifest).parent()).is_some_and(test))
    };
    let candidates: Vec<_> = packages.iter().filter(is_candidate).collect();
    // As cargo does: the package `manifest_path` names, else the one the current directory is in.
    let here = manifest_path.or_else(|| std::env::current_dir().ok().map(|d| crate::api::plain(&d.canonicalize().unwrap_or(d))));
    let own = here.and_then(|here| {
        candidates
            .iter()
            .filter(|p| {
                let manifest = crate::api::plain(Path::new(p["manifest_path"].as_str().unwrap_or_default()));
                manifest == here || manifest.parent().is_some_and(|dir| here.starts_with(dir))
            })
            .max_by_key(|p| p["manifest_path"].as_str().map_or(0, str::len))
            .copied()
    });
    let pkg = match package {
        Some(name) => packages.iter().find(|p| p["name"] == name).ok_or_else(|| format!("no package `{name}` in this workspace"))?,
        None if own.is_some() => own.expect("checked"),
        None => match candidates.as_slice() {
            [one] => one,
            [] => {
                let binary =
                    if additional_candidate.is_some() { "\n\nFor a custom binary, set [application] bin in octara.toml." } else { "" };
                return Err(format!(
                    "no package names an Octara startup entry. Add this to the app's Cargo.toml:\n\n[package.metadata.octara]\nentry = \"my_app::startup\"{binary}"
                ));
            }
            many => {
                let names: Vec<&str> = many.iter().filter_map(|p| p["name"].as_str()).collect();
                return Err(format!("several packages declare Octara app entries ({}). Pick one with --package", names.join(", ")));
            }
        },
    };
    let field = |name: &str| pkg[name].as_str().unwrap_or_default();
    let manifest_path = crate::api::plain(Path::new(field("manifest_path")));
    let manifest_dir = manifest_path.parent().map(Path::to_path_buf).unwrap_or_default();
    Ok(Project {
        package: field("name").into(),
        version: field("version").into(),
        description: pkg["description"].as_str().map(str::to_owned),
        manifest_path,
        manifest_dir,
        workspace_root: crate::api::plain(Path::new(meta["workspace_root"].as_str().unwrap_or_default())),
        target_dir: PathBuf::from(meta["target_directory"].as_str().unwrap_or_default()),
        id: field("id").into(),
        metadata: pkg.clone(),
    })
}

impl Project {
    pub fn has_bin(&self, name: &str) -> bool {
        self.targets("bin").any(|target| target["name"] == name)
    }

    fn targets<'a>(&'a self, kind: &'a str) -> impl Iterator<Item = &'a Value> {
        self.metadata["targets"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(move |target| target["kind"].as_array().is_some_and(|kinds| kinds.iter().any(|value| value == kind)))
    }

    pub(super) fn runner(&self) -> Result<Target, String> {
        let name = &self.package;
        let pkg = &self.metadata;
        let entry = pkg["metadata"]["octara"]["entry"]
            .as_str()
            .ok_or_else(|| format!("`{name}` needs [package.metadata.octara] entry = \"my_app::startup\""))?
            .to_string();
        if !entry.split("::").all(|s| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_')) {
            return Err(format!("entry = \"{entry}\" must be a Rust path like `my_app::startup`"));
        }
        let lib = self
            .targets("lib")
            .next()
            .and_then(|t| t["name"].as_str())
            .ok_or_else(|| {
                format!("`{name}` needs a library target. Export the startup function from `src/lib.rs` so the harness can use it")
            })?
            .replace('-', "_");
        let dep = pkg["dependencies"]
            .as_array()
            .and_then(|ds| ds.iter().find(|d| d["name"] == "octara" && d["kind"].is_null()))
            .ok_or_else(|| format!("`{name}` does not depend on `octara`"))?;
        let mut options = pkg["metadata"]["octara"].clone();
        if let Some(options) = options.as_object_mut() {
            options.remove("entry");
        }
        Ok(Target {
            package: self.package.clone(),
            version: self.version.clone(),
            description: self.description.clone(),
            manifest_path: self.manifest_path.clone(),
            manifest_dir: self.manifest_dir.clone(),
            workspace_root: self.workspace_root.clone(),
            target_dir: self.target_dir.clone(),
            lib,
            entry,
            options,
            octara: dependency(dep, None),
            inspect: dependency(dep, Some("tooling/octara-inspect")),
            metal: dependency(dep, Some("render/octara-render-metal")),
            vulkan: dependency(dep, Some("render/octara-render-vulkan")),
            native: dependency(dep, Some("hosts/octara-host-native")),
            web: dependency(dep, Some("hosts/octara-host-web")),
        })
    }
}
