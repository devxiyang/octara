use std::env;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::process::Command;

use super::{ModuleError, Result, StorageDir, executable_name};

pub(super) fn resolve(directory: StorageDir) -> Result<PathBuf> {
    match directory {
        StorageDir::AppData => Ok(xdg_base("XDG_DATA_HOME", ".local/share")?.join(executable_name()?)),
        StorageDir::Cache => Ok(xdg_base("XDG_CACHE_HOME", ".cache")?.join(executable_name()?)),
        StorageDir::Temp => Ok(absolute(env::temp_dir()).unwrap_or_else(|| "/tmp".into())),
        StorageDir::Documents => documents().or_else(|_| Ok(home()?.join("Documents"))),
    }
}

fn xdg_base(key: &str, default: &str) -> Result<PathBuf> {
    if let Some(path) = env::var_os(key).map(PathBuf::from).and_then(absolute) {
        return Ok(path);
    }
    Ok(home()?.join(default))
}

fn home() -> Result<PathBuf> {
    env::home_dir().and_then(absolute).ok_or(ModuleError::Unavailable)
}

fn absolute(path: PathBuf) -> Option<PathBuf> {
    path.is_absolute().then_some(path)
}

fn documents() -> Result<PathBuf> {
    let output = Command::new("xdg-user-dir").arg("DOCUMENTS").output().map_err(|_| ModuleError::Unavailable)?;
    if !output.status.success() {
        return Err(ModuleError::Unavailable);
    }
    let bytes = output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout);
    absolute(PathBuf::from(OsStr::from_bytes(bytes))).ok_or(ModuleError::Unavailable)
}
