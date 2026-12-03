//! Shared asset staging and URL registration for application packages.

use octara_core::model::{diagnostics::codes::APP_PACKAGE_INVALID, image::AssetHandle};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use toml::Table;

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct AppPackage {
    pub(crate) modules: BTreeMap<String, Table>,
    pub(crate) assets: AssetDirectories,
    pub(crate) schemes: Schemes,
}

pub(crate) type Files = BTreeMap<String, PathBuf>;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct AssetDirectories {
    directories: Vec<String>,
}

#[derive(Default)]
pub(crate) struct StagedAssets {
    roots: Vec<PathBuf>,
    pub(crate) files: Files,
}

impl StagedAssets {
    pub(crate) fn require_destination(&self, destination: &Path) -> io::Result<()> {
        if let Some(source) = self.roots.iter().find(|source| destination.starts_with(source)) {
            return Err(invalid(format!("output directory {} is inside asset source {}", destination.display(), source.display())));
        }
        Ok(())
    }
}

impl AssetDirectories {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn watch_roots(&self, app_root: &Path) -> Vec<PathBuf> {
        self.directories
            .iter()
            .filter_map(|directory| AssetHandle::new(directory.as_str()))
            .map(|directory| app_root.join(directory.path()))
            .collect()
    }

    pub(crate) fn collect(&self, app_root: &Path) -> io::Result<StagedAssets> {
        let mut assets = StagedAssets::default();
        for name in &self.directories {
            let Some(directory) = AssetHandle::new(name.as_str()) else {
                return Err(invalid(format!("[assets] directory {name:?} must use portable relative path components")));
            };
            let mut root = app_root.to_path_buf();
            for part in directory.path().split('/') {
                root.push(part);
                require_directory(&root)?;
            }
            let root = root.canonicalize()?;
            for (key, source) in regular_files(&root)? {
                if AssetHandle::new(key.as_str()).is_none() {
                    return Err(invalid(format!("asset {} cannot be addressed by an AssetHandle", source.display())));
                }
                insert_file(&mut assets.files, format!("assets/{key}"), source)?;
            }
            assets.roots.push(root);
        }
        validate_paths(&assets.files)?;
        Ok(assets)
    }
}

pub(crate) fn regular_files(root: &Path) -> io::Result<Files> {
    fn collect(directory: &Path, prefix: &str, files: &mut Files) -> io::Result<()> {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let filename = entry.file_name();
            let name = filename
                .to_str()
                .filter(|name| name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte)))
                .ok_or_else(|| invalid(format!("unsupported package path {}", entry.path().display())))?;
            let key = format!("{prefix}{name}");
            let kind = entry.file_type()?;
            if kind.is_dir() {
                collect(&entry.path(), &format!("{key}/"), files)?;
            } else if kind.is_file() {
                files.insert(key, entry.path());
            } else {
                return Err(invalid(format!("package entry {} must be a regular file or directory", entry.path().display())));
            }
        }
        Ok(())
    }

    require_directory(root)?;
    let mut files = Files::new();
    collect(root, "", &mut files)?;
    Ok(files)
}

pub(crate) fn insert_file(files: &mut Files, name: String, source: PathBuf) -> io::Result<()> {
    match files.entry(name) {
        Entry::Vacant(entry) => {
            entry.insert(source);
            Ok(())
        }
        Entry::Occupied(entry) => {
            Err(invalid(format!("package path {} is supplied by both {} and {}", entry.key(), entry.get().display(), source.display())))
        }
    }
}

/// Check every component so staging also works on case-insensitive volumes.
pub(crate) fn validate_paths(files: &Files) -> io::Result<()> {
    let mut spellings = BTreeMap::new();
    for key in files.keys() {
        for (end, _) in key.match_indices('/').chain(std::iter::once((key.len(), ""))) {
            let path = &key[..end];
            if end != key.len() && files.contains_key(path) {
                return Err(invalid(format!("package path {path} must be both a file and a directory")));
            }
            if let Some(previous) = spellings.insert(path.to_ascii_lowercase(), path)
                && previous != path
            {
                return Err(invalid(format!("package paths {previous} and {path} differ only in case")));
            }
        }
    }
    Ok(())
}

pub(crate) fn copy_file(source: &Path, destination: &Path) -> io::Result<()> {
    fs::create_dir_all(destination.parent().expect("a staged file has a package directory"))?;
    if destination.try_exists()? {
        return Err(invalid(format!("package file {} already exists", destination.display())));
    }
    fs::copy(source, destination)?;
    Ok(())
}

pub(crate) fn require_directory(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path).map_err(|error| invalid(format!("{}: {error}", path.display())))?;
    if metadata.is_dir() { Ok(()) } else { Err(invalid(format!("{} must be a regular directory", path.display()))) }
}

pub(crate) fn invalid(message: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("[{APP_PACKAGE_INVALID}] {message}"))
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Schemes {
    custom: BTreeSet<String>,
    universal_links: BTreeSet<String>,
}

impl Schemes {
    pub(crate) fn validate(&mut self) -> io::Result<()> {
        for scheme in &self.custom {
            if !scheme.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                || !scheme.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"+-.".contains(&byte))
            {
                return Err(invalid(format!("[schemes] custom scheme {scheme:?} must be a URI scheme")));
            }
        }
        for domain in &self.universal_links {
            if !valid_domain(domain) {
                return Err(invalid(format!("[schemes] universal link {domain:?} must be a domain without a scheme, port, or path")));
            }
        }
        self.custom = self.custom.iter().map(|name| name.to_ascii_lowercase()).collect();
        self.universal_links = self.universal_links.iter().map(|name| name.to_ascii_lowercase()).collect();
        Ok(())
    }

    pub(crate) fn apple(&self, info: &mut plist::Dictionary, entitlements: &mut plist::Dictionary) -> io::Result<()> {
        if !self.custom.is_empty() {
            let url_types = list(info, "CFBundleURLTypes")?;
            let mut missing: BTreeSet<_> = self.custom.iter().map(String::as_str).collect();
            for current in url_types.iter() {
                let entry = current.as_dictionary().ok_or_else(|| invalid("CFBundleURLTypes entries must be dictionaries"))?;
                if let Some(schemes) = entry.get("CFBundleURLSchemes") {
                    for scheme in schemes.as_array().ok_or_else(|| invalid("CFBundleURLSchemes must be an array"))? {
                        let scheme = scheme.as_string().ok_or_else(|| invalid("CFBundleURLSchemes entries must be strings"))?;
                        missing.remove(scheme.to_ascii_lowercase().as_str());
                    }
                }
            }
            if !missing.is_empty() {
                let schemes = plist::Value::Array(missing.into_iter().map(|scheme| plist::Value::String(scheme.into())).collect());
                url_types.push(plist::Value::Dictionary(
                    [("CFBundleTypeRole", "Editor".into()), ("CFBundleURLSchemes", schemes)].into_iter().collect(),
                ));
            }
        }

        if !self.universal_links.is_empty() {
            let domains = list(entitlements, "com.apple.developer.associated-domains")?;
            if domains.iter().any(|value| value.as_string().is_none()) {
                return Err(invalid("com.apple.developer.associated-domains entries must be strings"));
            }
            for host in &self.universal_links {
                let value = plist::Value::String(format!("applinks:{host}"));
                if !domains.contains(&value) {
                    domains.push(value);
                }
            }
        }
        Ok(())
    }

    pub(crate) fn desktop_mime_types(&self) -> Option<String> {
        (!self.custom.is_empty()).then(|| {
            use std::fmt::Write as _;
            let mut value = String::from("MimeType=");
            for scheme in &self.custom {
                write!(value, "x-scheme-handler/{scheme};").expect("can write to a String");
            }
            value.push('\n');
            value
        })
    }
}

fn list<'a>(dictionary: &'a mut plist::Dictionary, key: &str) -> io::Result<&'a mut Vec<plist::Value>> {
    if !dictionary.contains_key(key) {
        dictionary.insert(key.into(), plist::Value::Array(Vec::new()));
    }
    dictionary.get_mut(key).and_then(plist::Value::as_array_mut).ok_or_else(|| invalid(format!("{key} must be an array")))
}

fn valid_domain(name: &str) -> bool {
    let name = name.strip_prefix("*.").unwrap_or(name);
    !name.is_empty()
        && name.len() <= 253
        && name.split('.').all(|label| {
            label.len() <= 63
                && label.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
                && label.as_bytes().last().is_some_and(u8::is_ascii_alphanumeric)
                && label.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}
