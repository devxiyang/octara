use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use super::{KvClear, KvDelete, KvGet, KvKeys, KvSet, ModuleError, ResolveDir, Result, StorageDir};

type Data = BTreeMap<String, BTreeMap<String, Vec<u8>>>;

/// Deterministic in-memory storage with synthetic paths and no filesystem I/O.
#[derive(Clone)]
pub struct MockStorage {
    root: PathBuf,
    data: Arc<Mutex<Data>>,
}

impl Default for MockStorage {
    fn default() -> Self {
        Self::with_root("/octara-storage")
    }
}

impl MockStorage {
    /// Creates an empty mock rooted at the given logical path.
    pub fn with_root(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into(), data: Arc::default() }
    }

    fn data(&self) -> Result<MutexGuard<'_, Data>> {
        self.data.lock().map_err(|_| ModuleError::Failed("mock storage state is unavailable".into()))
    }

    pub(super) fn resolve_dir(&self, request: ResolveDir) -> Result<Option<PathBuf>> {
        let directory = match request.0 {
            StorageDir::AppData => "data",
            StorageDir::Cache => "cache",
            StorageDir::Temp => "temp",
            StorageDir::Documents => "documents",
        };
        Ok(Some(self.root.join(directory)))
    }

    pub(super) fn get(&self, request: KvGet) -> Result<Option<Vec<u8>>> {
        Ok(self.data()?.get(&request.namespace).and_then(|namespace| namespace.get(&request.key)).cloned())
    }

    pub(super) fn set(&self, request: KvSet) -> Result<()> {
        self.data()?.entry(request.namespace).or_default().insert(request.key, request.value);
        Ok(())
    }

    pub(super) fn delete(&self, request: KvDelete) -> Result<bool> {
        let removed = self.data()?.get_mut(&request.namespace).and_then(|namespace| namespace.remove(&request.key));
        Ok(removed.is_some())
    }

    pub(super) fn keys(&self, request: KvKeys) -> Result<Vec<String>> {
        let data = self.data()?;
        let prefix = request.prefix.as_deref().unwrap_or_default();
        Ok(data.get(&request.namespace).into_iter().flat_map(BTreeMap::keys).filter(|key| key.starts_with(prefix)).cloned().collect())
    }

    pub(super) fn clear(&self, request: KvClear) -> Result<()> {
        self.data()?.remove(&request.namespace);
        Ok(())
    }
}
