//! Publishes complete, content-addressed Web bundles into a static site.

use crate::app_package::{AppPackage, StagedAssets, copy_file, insert_file, regular_files, require_directory, validate_paths};
use crate::receipt::{digest, hex};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const SCHEMA: u32 = 1;
const MANIFEST: &str = "release.json";

#[derive(clap::Subcommand)]
pub(crate) enum Action {
    /// Publish a bundle, then select it as the site's current release.
    Publish {
        #[arg(long)]
        site: PathBuf,
        #[arg(long)]
        bundle: PathBuf,
        #[arg(long)]
        entry: String,
        #[arg(long)]
        wasm: String,
        /// Directory containing an octara.toml asset declaration to add to the release.
        #[arg(long, value_name = "DIR")]
        app_root: Option<PathBuf>,
    },
    /// Select a previously published release, including when rolling back.
    Activate {
        #[arg(long)]
        site: PathBuf,
        release: String,
    },
}

impl Action {
    pub(crate) fn run(self) -> io::Result<String> {
        match self {
            Self::Publish { site, bundle, entry, wasm, app_root } => publish(&site, &bundle, entry, wasm, app_root.as_deref()),
            Self::Activate { site, release } => {
                activate(&site, &release)?;
                Ok(release)
            }
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: u32,
    entry: String,
    wasm: String,
    files: Vec<Asset>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Asset {
    path: String,
    sha256: String,
}

#[derive(Serialize)]
struct Selection<'a> {
    schema: u32,
    release: &'a str,
}

fn publish(site: &Path, bundle: &Path, entry: String, wasm: String, app_root: Option<&Path>) -> io::Result<String> {
    let bundle = bundle.canonicalize()?;
    let mut paths = regular_files(&bundle)?;
    if paths.keys().any(|path| path.split('/').next().is_some_and(|root| root.eq_ignore_ascii_case(MANIFEST))) {
        return Err(invalid("release.json is reserved for the generated manifest"));
    }
    if entry == wasm || [&entry, &wasm].into_iter().any(|path| !paths.contains_key(path)) {
        return Err(invalid("the entry and Wasm must be distinct files in the bundle"));
    }
    let assets = if let Some(root) = app_root {
        let root = root.canonicalize()?;
        let config = root.join("octara.toml");
        let package: AppPackage = toml::from_str(&fs::read_to_string(&config)?)
            .map_err(|error| crate::app_package::invalid(format!("{}: {error}", config.display())))?;
        package.assets.collect(&root)?
    } else {
        StagedAssets::default()
    };

    fs::create_dir_all(site)?;
    let site = site.canonicalize()?;
    if site.starts_with(&bundle) {
        return Err(invalid("the site must be outside the source bundle"));
    }
    assets.require_destination(&site)?;
    if !assets.files.is_empty() {
        for (key, source) in assets.files {
            insert_file(&mut paths, key, source)?;
        }
        validate_paths(&paths)?;
    }
    let releases = site.join("releases");
    fs::create_dir_all(&releases)?;
    require_directory(&releases)?;
    let stage = tempfile::tempdir_in(&releases)?;
    let directory = stage.path().join("complete");
    fs::create_dir(&directory)?;

    let mut files = Vec::with_capacity(paths.len());
    for (path, source) in paths {
        let destination = directory.join(&path);
        copy_file(&source, &destination)?;
        files.push(Asset { path, sha256: digest(&destination)? });
    }
    let manifest = serde_json::to_vec(&Manifest { schema: SCHEMA, entry, wasm, files })?;
    let release = hex(Sha256::new_with_prefix(&manifest));
    fs::write(directory.join(MANIFEST), manifest)?;

    let destination = releases.join(&release);
    if !destination.try_exists()? {
        match fs::rename(directory, &destination) {
            Ok(()) => {
                select(&site, &release)?;
                return Ok(release);
            }
            Err(error) if !destination.try_exists()? => return Err(error),
            Err(_) => {}
        }
    }
    // Also validates an identical release installed by a previous or concurrent publisher.
    activate(&site, &release)?;
    Ok(release)
}

fn activate(site: &Path, release: &str) -> io::Result<()> {
    if release.len() != 64 || !release.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)) {
        return Err(invalid("expected a lowercase SHA-256 release ID"));
    }
    let releases = site.join("releases");
    require_directory(&releases)?;
    let directory = releases.join(release);
    let mut paths = regular_files(&directory)?;
    let Some(manifest_path) = paths.remove(MANIFEST) else {
        return Err(invalid(format!("release {release} has no manifest")));
    };
    let bytes = fs::read(manifest_path)?;
    if hex(Sha256::new_with_prefix(&bytes)) != release {
        return Err(invalid(format!("release {release} has a mismatched manifest")));
    }
    let manifest: Manifest = serde_json::from_slice(&bytes)?;
    if manifest.schema != SCHEMA
        || manifest.entry == manifest.wasm
        || [&manifest.entry, &manifest.wasm].into_iter().any(|path| !paths.contains_key(path))
        || paths.keys().ne(manifest.files.iter().map(|asset| &asset.path))
    {
        return Err(invalid(format!("release {release} has an invalid file list")));
    }
    for asset in manifest.files {
        if digest(&directory.join(&asset.path))? != asset.sha256 {
            return Err(invalid(format!("release {release} has a mismatched asset {}", asset.path)));
        }
    }

    select(site, release)
}

fn select(site: &Path, release: &str) -> io::Result<()> {
    let stage = tempfile::tempdir_in(site)?;
    let pointer = stage.path().join("current.json");
    fs::write(&pointer, serde_json::to_vec(&Selection { schema: SCHEMA, release })?)?;
    fs::rename(pointer, site.join("current.json"))
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_and_rollback_require_complete_immutable_releases() {
        let root = tempfile::tempdir().unwrap();
        let bundle = root.path().join("bundle");
        let site = root.path().join("site");
        fs::create_dir_all(bundle.join("assets")).unwrap();
        fs::write(bundle.join("start.js"), "entry").unwrap();
        fs::write(bundle.join("start.wasm"), "wasm").unwrap();
        let asset = bundle.join("assets/label.txt");
        fs::write(&asset, "A").unwrap();
        let publish = || publish(&site, &bundle, "start.js".into(), "start.wasm".into(), None).unwrap();
        let a = publish();
        assert_eq!(publish(), a);
        fs::write(asset, "B").unwrap();
        let b = publish();
        assert_ne!(a, b);

        activate(&site, &a).unwrap();
        let selected = fs::read(site.join("current.json")).unwrap();
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&selected).unwrap()["release"], a);

        fs::write(site.join("releases").join(&b).join("assets/label.txt"), "wrong").unwrap();
        assert!(activate(&site, &b).is_err());
        assert_eq!(fs::read(site.join("current.json")).unwrap(), selected);
    }

    #[test]
    fn declared_asset_changes_publish_to_a_new_release() {
        let root = tempfile::tempdir().unwrap();
        let bundle = root.path().join("bundle");
        let site = root.path().join("site");
        let app = root.path().join("app");
        fs::create_dir_all(&bundle).unwrap();
        fs::create_dir_all(app.join("art")).unwrap();
        fs::write(bundle.join("start.js"), "entry").unwrap();
        fs::write(bundle.join("start.wasm"), "wasm").unwrap();
        fs::write(app.join("octara.toml"), "[assets]\ndirectories = ['art']\n").unwrap();
        fs::write(app.join("art/badge.png"), "first").unwrap();

        let publish = || publish(&site, &bundle, "start.js".into(), "start.wasm".into(), Some(&app));
        let first = publish().unwrap();
        assert_eq!(fs::read(site.join("releases").join(&first).join("assets/badge.png")).unwrap(), b"first");
        assert_eq!(publish().unwrap(), first);
        fs::write(app.join("art/badge.png"), "second").unwrap();
        let second = publish().unwrap();
        assert_ne!(first, second);
        assert_eq!(fs::read(site.join("releases").join(&second).join("assets/badge.png")).unwrap(), b"second");
        activate(&site, &first).unwrap();

        fs::create_dir(bundle.join("assets")).unwrap();
        fs::write(bundle.join("assets/badge.png"), "supplied twice").unwrap();
        assert!(publish().unwrap_err().to_string().contains("supplied by both"));
        let selected: serde_json::Value = serde_json::from_slice(&fs::read(site.join("current.json")).unwrap()).unwrap();
        assert_eq!(selected["release"], first);
    }
}
