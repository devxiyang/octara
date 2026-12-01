//! Assemble an optimized application and publish the completed directory in one rename.

pub(crate) mod apple;
mod config;
mod linux;
mod web;

use crate::{AppArgs, app_package::copy_file, modules};
use octara_cli::harness::{self, BundleBuild};
use octara_model::diagnostics::codes::{BUNDLE_TOOL_FAILED, BUNDLE_TOOL_MISSING};
use std::{
    fmt::Write as _,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    process::Command,
};

pub(super) use config::{Config, configured_file};

#[derive(Clone, Copy, clap::ValueEnum)]
pub(crate) enum Target {
    Macos,
    Ios,
    Linux,
    Web,
    #[value(skip)]
    IosSimulator,
}

impl Target {
    fn name(self) -> &'static str {
        match self {
            Self::Macos => "macos",
            Self::Ios => "ios",
            Self::IosSimulator => "ios-simulator",
            Self::Linux => "linux",
            Self::Web => "web",
        }
    }

    fn platform(self) -> modules::Platform {
        match self {
            Self::Macos => modules::Platform::Macos,
            Self::Ios | Self::IosSimulator => modules::Platform::Ios,
            Self::Linux => modules::Platform::Linux,
            Self::Web => modules::Platform::Web,
        }
    }

    fn triple(self, config: &Config) -> Result<&str, String> {
        match self {
            Self::Macos | Self::Ios | Self::IosSimulator => apple::target(self),
            Self::Linux => config.linux.target(),
            Self::Web => Ok("wasm32-unknown-unknown"),
        }
    }
}

pub(crate) fn run(target: Target, app: &AppArgs, locked: bool, out_dir: Option<&Path>, out: &mut String) -> Result<(), String> {
    let (app, config) = find(app)?;
    let destination = with_bundle(target, &app, &config, locked, out_dir, |cx| match target {
        Target::Macos | Target::Ios | Target::IosSimulator => apple::package(cx, target),
        Target::Linux => linux::package(cx),
        Target::Web => web::package(cx),
    })?;
    writeln!(out, "wrote {} bundle to {}", target.name(), destination.display()).expect("can write to a String");
    Ok(())
}

fn find(args: &AppArgs) -> Result<(harness::Project, Config), String> {
    let app = harness::find_for_bundle(args.manifest_path.as_deref(), args.package.as_deref(), Config::has_binary)?;
    let config = Config::load(&app)?;
    Ok((app, config))
}

fn with_bundle(
    target: Target,
    app: &harness::Project,
    config: &Config,
    locked: bool,
    out_dir: Option<&Path>,
    package: impl FnOnce(&Context<'_>) -> Result<(), String>,
) -> Result<PathBuf, String> {
    let triple = target.triple(config)?;
    let default = app.target_dir.join("octara/bundle").join(&app.package).join(target.name());
    let destination = out_dir.unwrap_or(&default);
    let name = destination.file_name().ok_or("choose a named output directory")?;
    let parent = destination.parent().filter(|path| !path.as_os_str().is_empty()).unwrap_or(Path::new("."));
    require_unused(destination)?;
    let bases = apple::bases(config, &app.manifest_dir, target)?;
    let merged = modules::for_bundle(app, triple, locked, &bases, target.platform())?;
    let parent =
        fs::create_dir_all(parent).and_then(|()| parent.canonicalize()).map_err(|error| format!("{}: {error}", parent.display()))?;
    let destination = parent.join(name);
    merged.assets.require_destination(&destination).map_err(|error| error.to_string())?;
    let stage = tempfile::tempdir_in(&parent).map_err(|error| format!("staging bundle in {}: {error}", parent.display()))?;
    let output = stage.path().join("bundle");
    let work = stage.path().join("work");
    for directory in [&output, &work] {
        fs::create_dir(directory).map_err(|error| format!("{}: {error}", directory.display()))?;
    }
    let cx = Context { app, config, merged: &merged, output: &output, work: &work, triple, locked };
    package(&cx)?;
    publish(&output, &destination).map_err(|error| format!("publishing {}: {error}", destination.display()))?;
    Ok(destination)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn publish(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt as _};
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    // Both C strings remain live until the rename completes.
    #[cfg(target_os = "macos")]
    let result = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    #[cfg(target_os = "linux")]
    let result =
        unsafe { libc::syscall(libc::SYS_renameat2, libc::AT_FDCWD, from.as_ptr(), libc::AT_FDCWD, to.as_ptr(), libc::RENAME_NOREPLACE) };
    if result == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn publish(from: &Path, to: &Path) -> std::io::Result<()> {
    if fs::symlink_metadata(to).is_ok() {
        return Err(std::io::Error::new(ErrorKind::AlreadyExists, "choose a new output directory"));
    }
    fs::rename(from, to)
}

fn require_unused(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err(format!("{} already exists. Choose a new output directory", path.display())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

pub(super) struct Context<'a> {
    pub(super) app: &'a harness::Project,
    pub(super) config: &'a Config,
    pub(super) merged: &'a modules::Merged,
    pub(super) output: &'a Path,
    pub(super) work: &'a Path,
    pub(super) triple: &'a str,
    locked: bool,
}

impl Context<'_> {
    pub(super) fn path(&self, relative: &Path) -> Result<PathBuf, String> {
        configured_file(&self.app.manifest_dir, relative)
    }

    pub(super) fn build<'a>(
        &self,
        target: &str,
        minimum_os: Option<&str>,
        frameworks: impl IntoIterator<Item = &'a str>,
        destination: &Path,
    ) -> Result<PathBuf, String> {
        let frameworks: Vec<_> = frameworks.into_iter().collect();
        let build = BundleBuild { target, minimum_os, frameworks: &frameworks, entry: self.config.entry.build(), locked: self.locked };
        harness::build_bundle(self.app, build, |binary, metal| {
            stage_file(&binary, destination)?;
            if let Some(metal) = metal {
                stage_file(&metal, &self.work.join("OctaraCore.metallib"))?;
            }
            Ok(destination.to_path_buf())
        })
    }

    pub(super) fn assets(&self, root: &Path) -> Result<(), String> {
        for (path, source) in &self.merged.assets.files {
            stage_file(source, &root.join(path))?;
        }
        Ok(())
    }
}

pub(super) fn stage_file(source: &Path, destination: &Path) -> Result<(), String> {
    copy_file(source, destination).map_err(|error| format!("staging {}: {error}", destination.display()))
}

pub(super) struct Icon {
    source: Option<PathBuf>,
    extension: &'static str,
}

impl Icon {
    fn stage(&self, destination: &Path) -> Result<(), String> {
        if let Some(source) = &self.source {
            return stage_file(source, destination);
        }
        let parent = destination.parent().expect("a staged icon has a directory");
        fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
        write(destination, include_str!("bundle/icon.svg"))
    }
}

fn icon(cx: &Context<'_>) -> Result<Icon, String> {
    use crate::app_package::invalid;
    let Some(icon) = &cx.config.application.icon else {
        return Ok(Icon { source: None, extension: "svg" });
    };
    let source = cx.path(icon)?;
    let extension = match source.extension().and_then(|value| value.to_str()) {
        Some("png") => "png",
        Some("svg") => "svg",
        _ => return Err(invalid("the configured Linux or Web icon must be a PNG or SVG").to_string()),
    };
    Ok(Icon { source: Some(source), extension })
}

pub(super) fn write(path: &Path, contents: impl AsRef<[u8]>) -> Result<(), String> {
    fs::write(path, contents).map_err(|error| format!("{}: {error}", path.display()))
}

pub(super) fn write_json(path: &Path, value: &impl serde::Serialize) -> Result<(), String> {
    let mut contents = serde_json::to_vec_pretty(value).map_err(|error| format!("{}: {error}", path.display()))?;
    contents.push(b'\n');
    write(path, contents)
}

pub(super) fn require_artifact(path: &Path) -> Result<(), String> {
    let metadata = fs::symlink_metadata(path);
    if metadata.is_ok_and(|metadata| metadata.is_file() && metadata.len() != 0) {
        Ok(())
    } else {
        Err(format!("[{BUNDLE_TOOL_FAILED}] packaging did not create {}", path.display()))
    }
}

pub(super) fn tool(command: &mut Command, hint: &str) -> Result<(), String> {
    run_tool(command, hint, false).map(|_| ())
}

pub(super) fn optional_tool(command: &mut Command, hint: &str) -> Result<bool, String> {
    run_tool(command, hint, true)
}

fn run_tool(command: &mut Command, hint: &str, optional: bool) -> Result<bool, String> {
    let program = command.get_program().to_string_lossy().into_owned();
    let result = match command.output() {
        Ok(result) => result,
        Err(error) if error.kind() == ErrorKind::NotFound && optional => return Ok(false),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Err(format!("[{BUNDLE_TOOL_MISSING}] {program} was not found. {hint}"));
        }
        Err(error) => return Err(format!("[{BUNDLE_TOOL_FAILED}] could not run {program}: {error}")),
    };
    if result.status.success() {
        Ok(true)
    } else {
        let stderr = String::from_utf8_lossy(&result.stderr);
        let stdout = String::from_utf8_lossy(&result.stdout);
        Err(format!("[{BUNDLE_TOOL_FAILED}] {program} exited with {}. {hint}\n{}{}", result.status, stdout, stderr))
    }
}
