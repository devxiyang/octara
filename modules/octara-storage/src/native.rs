use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use octara::module::HostSurfaceKind;
use sha2::{Digest, Sha256};

use super::{KvClear, KvDelete, KvGet, KvKeys, KvSet, ModuleError, ResolveDir, Result, StorageDir};

#[cfg(any(target_os = "macos", target_os = "ios"))]
#[path = "native/apple.rs"]
mod paths;
#[cfg(target_os = "linux")]
#[path = "native/linux.rs"]
mod paths;

#[cfg(target_os = "macos")]
pub(super) const HOST: HostSurfaceKind = HostSurfaceKind::MacOs;
#[cfg(target_os = "ios")]
pub(super) const HOST: HostSurfaceKind = HostSurfaceKind::Ios;
#[cfg(target_os = "linux")]
pub(super) const HOST: HostSurfaceKind = HostSurfaceKind::Linux;

pub(super) fn resolve_dir(request: ResolveDir) -> Result<Option<PathBuf>> {
    Ok(Some(paths::resolve(request.0)?))
}

pub(super) fn get(request: KvGet) -> Result<Option<Vec<u8>>> {
    with_namespace(&request.namespace, |namespace| namespace.get(&request.key))
}

pub(super) fn set(request: KvSet) -> Result<()> {
    with_namespace(&request.namespace, |namespace| namespace.set(&request.key, &request.value))
}

pub(super) fn delete(request: KvDelete) -> Result<bool> {
    with_namespace(&request.namespace, |namespace| namespace.delete(&request.key))
}

pub(super) fn keys(request: KvKeys) -> Result<Vec<String>> {
    with_namespace(&request.namespace, |namespace| namespace.keys(request.prefix.as_deref().unwrap_or_default()))
}

pub(super) fn clear(request: KvClear) -> Result<()> {
    with_namespace(&request.namespace, |namespace| namespace.clear())
}

fn executable_name() -> Result<OsString> {
    std::env::current_exe().ok().and_then(|path| path.file_name().map(ToOwned::to_owned)).ok_or(ModuleError::Unavailable)
}

fn with_namespace<T>(name: &str, run: impl FnOnce(Namespace<'_>) -> io::Result<T>) -> Result<T> {
    let root = paths::resolve(StorageDir::AppData)?.join("kv");
    with_root(&root, name, run).map_err(|error| ModuleError::Failed(format!("storage filesystem operation failed: {}", error.kind())))
}

fn with_root<T>(root: &Path, name: &str, run: impl FnOnce(Namespace<'_>) -> io::Result<T>) -> io::Result<T> {
    create_private_tree(root)?;
    let path = root.join(digest(name));

    // Keep the lock outside the directory so clearing a namespace cannot
    // create a second lock for the same namespace.
    let lock = OpenOptions::new().read(true).write(true).create(true).truncate(false).mode(0o600).open(path.with_extension("lock"))?;
    lock.lock()?;
    run(Namespace { root, path })
}

struct Namespace<'a> {
    root: &'a Path,
    path: PathBuf,
}

impl Namespace<'_> {
    fn entry_path(&self, key: &str) -> PathBuf {
        self.path.join(digest(key)).with_extension("kv")
    }

    fn get(&self, key: &str) -> io::Result<Option<Vec<u8>>> {
        let Some(mut file) = self.open_entry(key)? else { return Ok(None) };
        let mut value = Vec::new();
        file.read_to_end(&mut value)?;
        Ok(Some(value))
    }

    fn set(&self, key: &str, value: &[u8]) -> io::Result<()> {
        DirBuilder::new().recursive(true).mode(0o700).create(&self.path)?;
        let mut temporary = tempfile::NamedTempFile::new_in(&self.path)?;
        temporary.write_all(&(key.len() as u64).to_le_bytes())?;
        temporary.write_all(key.as_bytes())?;
        temporary.write_all(value)?;
        temporary.as_file().sync_all()?;
        temporary.persist(self.entry_path(key)).map_err(|error| error.error)?;
        sync_dir(&self.path)?;
        sync_dir(self.root)
    }

    fn delete(&self, key: &str) -> io::Result<bool> {
        match fs::remove_file(self.entry_path(key)) {
            Ok(()) => {
                sync_dir(&self.path)?;
                Ok(true)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn keys(&self, prefix: &str) -> io::Result<Vec<String>> {
        let entries = match fs::read_dir(&self.path) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut keys = Vec::new();
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            if path.extension().is_some_and(|extension| extension == "kv") && entry.file_type()?.is_file() {
                let key = read_key(&mut BufReader::new(File::open(path)?))?;
                if key.starts_with(prefix) {
                    keys.push(key);
                }
            }
        }
        keys.sort_unstable();
        Ok(keys)
    }

    fn clear(&self) -> io::Result<()> {
        let retired = tempfile::tempdir_in(self.root)?;
        match fs::rename(&self.path, retired.path().join("entries")) {
            Ok(()) => {
                sync_dir(retired.path())?;
                sync_dir(self.root)?;
                Ok(())
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn open_entry(&self, key: &str) -> io::Result<Option<BufReader<File>>> {
        let file = match File::open(self.entry_path(key)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let mut file = BufReader::new(file);
        if read_key(&mut file)? != key {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Some(file))
    }
}

fn read_key(file: &mut BufReader<File>) -> io::Result<String> {
    let mut length = [0; 8];
    file.read_exact(&mut length)?;
    let length = u64::from_le_bytes(length);
    let mut bytes = Vec::new();
    file.take(length).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != length {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    String::from_utf8(bytes).map_err(|_| io::ErrorKind::InvalidData.into())
}

fn sync_dir(directory: &Path) -> io::Result<()> {
    File::open(directory)?.sync_all()
}

fn create_private_tree(root: &Path) -> io::Result<()> {
    let missing = root.ancestors().take_while(|path| !path.is_dir()).collect::<Vec<_>>();
    DirBuilder::new().recursive(true).mode(0o700).create(root)?;
    for directory in missing {
        if let Some(parent) = directory.parent() {
            sync_dir(parent)?;
        }
    }
    Ok(())
}

fn digest(value: &str) -> String {
    let mut name = String::with_capacity(64);
    for byte in Sha256::digest(value.as_bytes()) {
        let _ = write!(name, "{byte:02x}");
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filesystem_replacements_and_clear_keep_other_namespaces_intact() {
        let root = tempfile::tempdir().unwrap();
        let key = "../nested/\u{4dc0}\0".repeat(20);
        with_root(root.path(), "../namespace", |store| {
            store.set(&key, &[0, 255])?;
            store.set(&key, &[19, 30, 42])?;
            store.set("a", &[])?;
            assert_eq!(store.get(&key)?, Some(vec![19, 30, 42]));
            assert_eq!(store.keys("../")?, std::slice::from_ref(&key));
            assert_eq!(store.get("a")?, Some(vec![]));
            assert!(store.delete("a")?);
            assert!(!store.delete("a")?);
            Ok(())
        })
        .unwrap();
        with_root(root.path(), "other", |store| store.set(&key, &[70])).unwrap();
        with_root(root.path(), "../namespace", |store| {
            store.clear()?;
            assert_eq!(store.get(&key)?, None);
            assert!(store.keys("")?.is_empty());
            Ok(())
        })
        .unwrap();
        assert_eq!(with_root(root.path(), "other", |store| store.get(&key)).unwrap(), Some(vec![70]));
    }
}
