//! Collect module manifest contributions for an app's packaging workflow.

mod manifest;
mod project;

use octara_core::model::diagnostics::Code;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::app_package::copy_file;
pub(crate) use manifest::{HeaderValue, Merged, Platform, valid_portal};

#[derive(clap::Subcommand)]
pub(crate) enum Action {
    /// Stage application assets, platform metadata, a framework list, and Web headers.
    ///
    /// Reads variables from [modules."module.id"] in octara.toml beside the app's Cargo.toml.
    /// For [ios.optional_entitlements] and [macos.optional_entitlements], modules use a
    /// whole ${variable} for the value. The key is omitted when the variable is absent.
    /// Optional base files must contain plist dictionaries. The command writes
    /// XML plists. Identical values for a key are kept once. Different values
    /// for the same key cause a conflict.
    /// Missing minimum OS versions default to iOS 18.4 and macOS 15.4.
    /// The iOS plist enables ProMotion unless the app supplies an explicit setting.
    /// The iOS plist also opts into UIKit scenes unless the app supplies a scene manifest.
    /// Optional [assets] directories and [schemes] declarations come from octara.toml.
    /// Relative base paths are resolved from the current directory.
    Merge {
        #[command(flatten)]
        project: project::Project,
        #[command(flatten)]
        base: BasePaths,
        /// A new directory for the generated files.
        #[arg(long, value_name = "DIR")]
        out_dir: PathBuf,
    },
}

#[derive(clap::Args, Default)]
pub(crate) struct BasePaths {
    /// The app's base iOS Info.plist.
    #[arg(long, value_name = "PATH")]
    pub(crate) ios_info_plist: Option<PathBuf>,
    /// The app's base iOS entitlements plist.
    #[arg(long, value_name = "PATH")]
    pub(crate) ios_entitlements: Option<PathBuf>,
    /// The app's base macOS Info.plist.
    #[arg(long, value_name = "PATH")]
    pub(crate) macos_info_plist: Option<PathBuf>,
    /// The app's base macOS entitlements plist.
    #[arg(long, value_name = "PATH")]
    pub(crate) macos_entitlements: Option<PathBuf>,
}

impl Action {
    pub(crate) fn run(self, out: &mut String) -> Result<(), String> {
        let Self::Merge { project, base, out_dir } = self;
        let (app, packages) = project.resolve()?;
        let merged = manifest::merge(&app, packages, &base, None)?;
        write_output(&out_dir, merged).map_err(|error| format!("{}: {error}", out_dir.display()))?;
        writeln!(out, "wrote module metadata to {}", out_dir.display()).expect("a String can be written");
        Ok(())
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn for_dev(
    target: &octara_cli::harness::Target,
    platform: &str,
    locked: bool,
    destination: &Path,
    output: impl FnMut(&mut std::process::Command) -> io::Result<std::process::Output>,
) -> Result<Merged, String> {
    let packages = project::target_dependencies(&target.package, &target.manifest_dir, &target.manifest_path, platform, locked, output)?;
    let merged = manifest::merge(&target.manifest_dir, packages, &BasePaths::default(), None)?;
    let destination = destination.canonicalize().map_err(|error| format!("{}: {error}", destination.display()))?;
    merged.assets.require_destination(&destination).map_err(|error| error.to_string())?;
    Ok(merged)
}

pub(crate) fn for_bundle(
    target: &octara_cli::harness::Project,
    triple: &str,
    locked: bool,
    base: &BasePaths,
    platform: Platform,
) -> Result<Merged, String> {
    let packages = project::target_dependencies(
        &target.package,
        &target.manifest_dir,
        &target.manifest_path,
        triple,
        locked,
        std::process::Command::output,
    )?;
    manifest::merge(&target.manifest_dir, packages, base, Some(platform))
}

fn diagnostic(code: &Code, path: &Path, message: impl std::fmt::Display) -> String {
    format!("[{code}] {}: {message}", path.display())
}

fn write_output(out: &Path, merged: manifest::Merged) -> io::Result<()> {
    fn require_unused(path: &Path) -> io::Result<()> {
        match fs::symlink_metadata(path) {
            Ok(_) => Err(io::Error::new(io::ErrorKind::AlreadyExists, "choose a new output directory")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    require_unused(out)?;
    let parent = out.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let name = out.file_name().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "choose a named output directory"))?;
    merged.assets.require_destination(&parent.canonicalize()?.join(name))?;
    let stage = tempfile::tempdir_in(parent)?;
    let directory = stage.path().join("metadata");
    for (name, apple) in [("ios", merged.ios), ("macos", merged.macos)] {
        let platform = directory.join(name);
        fs::create_dir_all(&platform)?;
        for (file, value) in [("Info.plist", apple.info_plist), ("Module.entitlements", apple.entitlements)] {
            write_plist(&platform.join(file), value)?;
        }
    }
    for (path, source) in merged.assets.files {
        copy_file(&source, &directory.join(path))?;
    }
    if let Some(mime_types) = merged.desktop_mime_types {
        fs::create_dir_all(directory.join("linux"))?;
        fs::write(directory.join("linux/desktop-entry.conf"), mime_types)?;
    }
    if !merged.linux_portals.is_empty() {
        fs::create_dir_all(directory.join("linux"))?;
        write_json(&directory.join("linux/xdg-portals.json"), &merged.linux_portals)?;
    }
    write_json(&directory.join("apple-frameworks.json"), &merged.frameworks)?;
    write_json(&directory.join("web-headers.json"), &merged.headers)?;
    require_unused(out)?;
    // A concurrent merge publishes a nonempty directory in one rename.
    fs::rename(directory, out)
}

pub(crate) fn write_plist(path: &Path, value: plist::Dictionary) -> io::Result<()> {
    let mut bytes = Vec::new();
    plist::Value::Dictionary(value).to_writer_xml(&mut bytes).map_err(io::Error::other)?;
    fs::write(path, bytes)
}

fn write_json(path: &Path, value: &impl serde::Serialize) -> io::Result<()> {
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    fs::write(path, bytes)
}
