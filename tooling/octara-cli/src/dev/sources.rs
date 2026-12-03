use crate::app_package::AppPackage;
use notify::{
    Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
    event::{CreateKind, ModifyKind, RemoveKind},
};
use octara_cli::harness::Target;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};

pub(super) const DEBOUNCE: Duration = Duration::from_millis(25);

#[derive(Clone, Copy)]
pub(super) struct Change {
    at: Instant,
    pub(super) refresh_target: bool,
}

pub(super) struct Sources {
    _watcher: RecommendedWatcher,
    changes: Receiver<Change>,
    last: Option<Change>,
}

impl Sources {
    pub(super) fn new(target: &Target) -> Result<Self, String> {
        let workspace = canonical(&target.workspace_root);
        let target_dir = canonical(&target.target_dir);
        let root = workspace.clone();
        let app_root = canonical(&target.manifest_dir);
        let config = app_root.join("octara.toml");
        let mut assets = asset_roots(&config, &app_root);
        let (send, changes) = mpsc::channel();
        let mut watcher = RecommendedWatcher::new(
            move |event: notify::Result<Event>| match event {
                Ok(event) => {
                    if event.paths.contains(&config) || event.need_rescan() {
                        assets = asset_roots(&config, &app_root);
                    }
                    if source_change(&event, &root, &target_dir, &assets) {
                        let _ = send.send(Change { at: Instant::now(), refresh_target: changes_cargo_target(&event) });
                    }
                }
                Err(error) => eprintln!("Source watcher: {error}"),
            },
            Config::default().with_follow_symlinks(false).with_fsevent_latency(Duration::ZERO),
        )
        .map_err(|error| format!("starting source watcher: {error}"))?;
        watcher.watch(&workspace, RecursiveMode::Recursive).map_err(|error| format!("watching {}: {error}", workspace.display()))?;
        Ok(Self { _watcher: watcher, changes, last: None })
    }

    pub(super) fn changed(&mut self) -> Result<Option<Change>, String> {
        let remaining = self.last.map_or(DEBOUNCE, |event| DEBOUNCE.saturating_sub(event.at.elapsed()));
        let first = match self.changes.recv_timeout(remaining) {
            Ok(event) => event,
            Err(RecvTimeoutError::Timeout) => return Ok(self.last.take()),
            Err(RecvTimeoutError::Disconnected) => return Err("source watcher disconnected".into()),
        };
        for event in std::iter::once(first).chain(self.changes.try_iter()) {
            let refresh_target = event.refresh_target || self.last.is_some_and(|last| last.refresh_target);
            self.last = Some(Change { refresh_target, ..event });
        }
        Ok(None)
    }
}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

fn asset_roots(config: &Path, app_root: &Path) -> Vec<PathBuf> {
    fs::read_to_string(config)
        .ok()
        .and_then(|text| toml::from_str::<AppPackage>(&text).ok())
        .map_or_else(Vec::new, |package| package.assets.watch_roots(app_root))
}

fn source_change(event: &Event, workspace: &Path, target_dir: &Path, assets: &[PathBuf]) -> bool {
    event.need_rescan()
        || !event.kind.is_access()
            && event.paths.iter().any(|path| {
                let Ok(relative) = path.strip_prefix(workspace) else { return false };
                if path.starts_with(target_dir)
                    || relative.components().any(|part| {
                        let name = part.as_os_str().to_string_lossy();
                        matches!(name.as_ref(), "target" | "node_modules") || name.starts_with('.') && name != ".cargo"
                    })
                {
                    return false;
                }
                let extension = path.extension().and_then(|ext| ext.to_str());
                matches!(extension, Some("rs" | "toml" | "wgsl" | "metal" | "msl" | "plist" | "html" | "css" | "js"))
                    || matches!(path.file_name().and_then(|name| name.to_str()), Some("Cargo.lock"))
                    || path.ends_with(".cargo/config")
                    || assets.iter().any(|root| path.starts_with(root))
                    || matches!(event.kind, EventKind::Create(CreateKind::Folder) | EventKind::Remove(RemoveKind::Folder))
                    || event.kind.is_modify() && path.is_dir() && !relative.as_os_str().is_empty()
            })
}

fn changes_cargo_target(event: &Event) -> bool {
    event.need_rescan()
        || matches!(event.kind, EventKind::Create(CreateKind::Folder) | EventKind::Remove(RemoveKind::Folder))
        || event.paths.iter().any(|path| {
            ["Cargo.toml", "Cargo.lock", ".cargo/config", ".cargo/config.toml"].iter().any(|name| path.ends_with(name))
                || matches!(event.kind, EventKind::Modify(ModifyKind::Name(_))) && path.is_dir()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_atomic_saves_and_excludes_build_output() {
        let root = Path::new("/workspace");
        let output = root.join("artifacts");
        let rename = Event::new(EventKind::Any).add_path(root.join("src/.new")).add_path(root.join("src/lib.rs"));
        assert!(source_change(&rename, root, &output, &[]));
        assert!(!changes_cargo_target(&rename));
        let rename = Event::new(EventKind::Any).add_path(root.join(".Cargo.toml")).add_path(root.join("Cargo.toml"));
        assert!(changes_cargo_target(&rename));
        let image = Event::new(EventKind::Any).add_path(root.join("art/image.png"));
        assert!(source_change(&image, root, &output, &[root.join("art")]));
        for path in ["target/generated.rs", "artifacts/generated.rs", ".git/config", "node_modules/output.js", "dev-log"] {
            let event = Event::new(EventKind::Any).add_path(root.join(path));
            assert!(!source_change(&event, root, &output, &[]), "{path}");
        }
    }
}
