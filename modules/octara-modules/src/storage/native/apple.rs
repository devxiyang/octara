use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use objc2::rc::autoreleasepool;
use objc2_foundation::{
    NSBundle, NSSearchPathDirectory, NSSearchPathDomainMask, NSSearchPathForDirectoriesInDomains, NSTemporaryDirectory,
};

use super::{ModuleError, Result, StorageDir, executable_name};

pub(super) fn resolve(directory: StorageDir) -> Result<PathBuf> {
    autoreleasepool(|_| {
        let search = match directory {
            StorageDir::AppData => NSSearchPathDirectory::ApplicationSupportDirectory,
            StorageDir::Cache => NSSearchPathDirectory::CachesDirectory,
            StorageDir::Documents => NSSearchPathDirectory::DocumentDirectory,
            StorageDir::Temp => return Ok(PathBuf::from(NSTemporaryDirectory().to_string())),
        };
        let paths = NSSearchPathForDirectoriesInDomains(search, NSSearchPathDomainMask::UserDomainMask, true);
        let mut path = paths.firstObject().map(|path| PathBuf::from(path.to_string())).ok_or(ModuleError::Unavailable)?;
        if matches!(directory, StorageDir::AppData | StorageDir::Cache) {
            path.push(bundle_name()?);
        }
        Ok(path)
    })
}

fn bundle_name() -> Result<OsString> {
    if let Some(id) = NSBundle::mainBundle().bundleIdentifier() {
        let id = id.to_string();
        if Path::new(&id).file_name() == Some(OsStr::new(&id)) {
            return Ok(id.into());
        }
    }
    executable_name()
}
