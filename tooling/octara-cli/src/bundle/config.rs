use super::{apple, linux, web};
use crate::app_package::{invalid, require_directory};
use octara_cli::harness;
use octara_core::model::image::AssetHandle;
use quote::ToTokens;
use serde::Deserialize;
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

#[derive(Default, Deserialize)]
#[serde(default)]
struct Document {
    application: ApplicationOptions,
    macos: apple::Macos,
    ios: apple::Ios,
    linux: linux::Config,
    web: web::Config,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ApplicationOptions {
    id: Option<String>,
    name: Option<String>,
    version: Option<String>,
    description: Option<String>,
    icon: Option<PathBuf>,
    bin: Option<String>,
    shell_hook: Option<String>,
}

pub(crate) struct Application {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) description: String,
    pub(crate) icon: Option<PathBuf>,
}

pub(crate) struct Config {
    pub(crate) application: Application,
    pub(super) entry: Entry,
    pub(super) macos: apple::Macos,
    pub(super) ios: apple::Ios,
    pub(crate) linux: linux::Config,
    pub(crate) web: web::Config,
}

pub(super) enum Entry {
    Binary(String),
    Runner { shell_hook: Option<String> },
}

impl Entry {
    pub(super) fn build(&self) -> harness::BundleEntry<'_> {
        match self {
            Self::Binary(name) => harness::BundleEntry::Binary(name),
            Self::Runner { shell_hook } => harness::BundleEntry::Runner { shell_hook: shell_hook.as_deref() },
        }
    }
}

impl Config {
    pub(super) fn has_binary(directory: &Path) -> bool {
        let Ok(source) = fs::read_to_string(directory.join("octara.toml")) else {
            return false;
        };
        toml::from_str::<toml::Table>(&source)
            .is_ok_and(|table| table.get("application").and_then(toml::Value::as_table).is_some_and(|app| app.contains_key("bin")))
    }

    pub(crate) fn load(app: &harness::Project) -> Result<Self, String> {
        let path = app.manifest_dir.join("octara.toml");
        let malformed = |message: &str| format!("{}: {}", path.display(), invalid(message));
        let document: Document = match fs::read_to_string(&path) {
            Ok(contents) => toml::from_str(&contents).map_err(|error| malformed(&error.to_string()))?,
            Err(error) if error.kind() == ErrorKind::NotFound => Document::default(),
            Err(error) => return Err(malformed(&error.to_string())),
        };
        let options = document.application;
        let entry = match (options.bin, options.shell_hook) {
            (Some(_), Some(_)) => return Err(malformed("[application] bin and shell_hook are mutually exclusive")),
            (Some(bin), None) if !app.has_bin(&bin) => {
                return Err(malformed(&format!("[application] bin {bin:?} is not a binary target in package {}", app.package)));
            }
            (Some(bin), None) => Entry::Binary(bin),
            (None, hook) => Entry::Runner { shell_hook: hook.map(|hook| shell_hook(&hook).map_err(malformed)).transpose()? },
        };
        let id = options.id.unwrap_or_else(|| {
            let package = app.package.replace('_', "-");
            let label = package.trim_matches('-');
            if label.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
                format!("org.octara.{label}")
            } else if label.is_empty() {
                "org.octara.app".into()
            } else {
                format!("org.octara.app-{label}")
            }
        });
        if id.len() > 255
            || !id.contains('.')
            || !id.split('.').all(|part| {
                part.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                    && part.as_bytes().last().is_some_and(u8::is_ascii_alphanumeric)
                    && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            })
        {
            return Err(malformed("[application] id must be a reverse-DNS identifier"));
        }
        let name = options.name.unwrap_or_else(|| app.package.clone());
        if !single_line(&name) {
            return Err(malformed("[application] name must be a nonempty single line"));
        }
        let version = options.version.unwrap_or_else(|| app.version.clone());
        if !version.as_bytes().first().is_some_and(u8::is_ascii_digit)
            || !version.bytes().all(|byte| byte.is_ascii_alphanumeric() || b".-+~".contains(&byte))
        {
            return Err(malformed("[application] version must start with a digit and use only letters, digits, periods, hyphens, + or ~"));
        }
        let description = options
            .description
            .or_else(|| {
                app.description
                    .as_deref()
                    .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
                    .filter(|text| single_line(text))
            })
            .unwrap_or_else(|| name.clone());
        if !single_line(&description) {
            return Err(malformed("[application] description must be a nonempty single line"));
        }
        Ok(Self {
            application: Application { id, name, version, description, icon: options.icon },
            entry,
            macos: document.macos,
            ios: document.ios,
            linux: document.linux,
            web: document.web,
        })
    }
}

fn shell_hook(value: &str) -> Result<String, &'static str> {
    syn::parse_str::<syn::Path>(value)
        .ok()
        .filter(|path| path.segments.iter().all(|segment| segment.arguments.is_empty()))
        .map(|path| path.into_token_stream().to_string())
        .ok_or("[application] shell_hook must be a Rust function path like my_app::hook")
}

pub(super) fn single_line(value: &str) -> bool {
    !value.trim().is_empty() && !value.chars().any(char::is_control)
}

pub(crate) fn configured_file(root: &Path, path: &Path) -> Result<PathBuf, String> {
    let relative = path
        .to_str()
        .and_then(AssetHandle::new)
        .ok_or_else(|| invalid(format!("configured file {} must use portable relative path components", path.display())).to_string())?;
    let mut source = root.to_path_buf();
    let mut parts = relative.path().split('/').peekable();
    while let Some(part) = parts.next() {
        source.push(part);
        if parts.peek().is_some() {
            require_directory(&source).map_err(|error| error.to_string())?;
        }
    }
    let metadata = fs::symlink_metadata(&source).map_err(|error| format!("{}: {error}", source.display()))?;
    if !metadata.is_file() {
        return Err(invalid(format!("{} must be a regular file", source.display())).to_string());
    }
    Ok(source)
}
