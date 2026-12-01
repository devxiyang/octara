//! Validated, device-specific pipeline cache persistence.

use crate::device::Device;
use ash::vk;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
};

const MAX_BYTES: usize = 32 * 1024 * 1024;
const HEADER_BYTES: usize = 4 * 4 + vk::UUID_SIZE;

pub(super) struct PipelineCache {
    device: Arc<Device>,
    handle: vk::PipelineCache,
    path: Option<PathBuf>,
}

impl PipelineCache {
    pub(super) fn new(device: Arc<Device>) -> Result<Self, vk::Result> {
        let path = cache_root().map(|root| device_cache_path(root, device.properties()));
        let initial = path.as_deref().and_then(|path| load(path, device.properties())).unwrap_or_default();
        let raw = device.raw();
        // SAFETY: The initial bytes have the exact device header and remain
        // live through creation. The driver may reject an obsolete payload.
        let handle = unsafe { raw.create_pipeline_cache(&vk::PipelineCacheCreateInfo::default().initial_data(&initial), None) };
        let handle = match handle {
            Ok(handle) => handle,
            Err(_) if !initial.is_empty() => {
                // SAFETY: It is valid to start a cache with no initial data.
                unsafe { raw.create_pipeline_cache(&vk::PipelineCacheCreateInfo::default(), None)? }
            }
            Err(error) => return Err(error),
        };
        Ok(Self { device, handle, path })
    }

    pub(super) fn handle(&self) -> vk::PipelineCache {
        self.handle
    }

    fn save(&self, path: &Path) {
        // SAFETY: The renderer exclusively owns the live cache.
        let Ok(bytes) = (unsafe { self.device.raw().get_pipeline_cache_data(self.handle) }) else { return };
        if valid(&bytes, self.device.properties()) {
            let _ = publish(path, &bytes);
        }
    }
}

impl Drop for PipelineCache {
    fn drop(&mut self) {
        if let Some(path) = &self.path {
            self.save(path);
        }
        // SAFETY: This owner created the cache and no pipeline creation remains.
        unsafe { self.device.raw().destroy_pipeline_cache(self.handle, None) };
    }
}

fn cache_root() -> Option<PathBuf> {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")).filter(|path| path.is_absolute()))
        .map(|base| base.join("octara/vulkan"))
}

fn device_cache_path(root: PathBuf, properties: &vk::PhysicalDeviceProperties) -> PathBuf {
    use std::fmt::Write as _;
    let mut name = format!("{:04x}-{:04x}-", properties.vendor_id, properties.device_id);
    for byte in properties.pipeline_cache_uuid {
        write!(&mut name, "{byte:02x}").expect("string writes cannot fail");
    }
    name.push_str(".cache");
    root.join(name)
}

fn load(path: &Path, properties: &vk::PhysicalDeviceProperties) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path).ok()?.take((MAX_BYTES + 1) as u64).read_to_end(&mut bytes).ok()?;
    valid(&bytes, properties).then_some(bytes)
}

fn valid(bytes: &[u8], properties: &vk::PhysicalDeviceProperties) -> bool {
    if !(HEADER_BYTES..=MAX_BYTES).contains(&bytes.len()) {
        return false;
    }
    let word = |offset| u32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("sized cache header"));
    word(0) == HEADER_BYTES as u32
        && word(4) == vk::PipelineCacheHeaderVersion::ONE.as_raw() as u32
        && word(8) == properties.vendor_id
        && word(12) == properties.device_id
        && bytes[16..HEADER_BYTES] == properties.pipeline_cache_uuid
}

fn publish(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let directory = path.parent().expect("device cache has a directory");
    fs::create_dir_all(directory)?;
    let temporary = path.with_extension(format!("{}.{}.tmp", std::process::id(), NEXT.fetch_add(1, Relaxed)));
    let mut file = OpenOptions::new().write(true).create_new(true).open(&temporary)?;
    let result = file.write_all(bytes).and_then(|()| {
        drop(file);
        fs::rename(&temporary, path)
    });
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_size_version_and_physical_device_identity() {
        let properties =
            vk::PhysicalDeviceProperties { vendor_id: 0x1002, device_id: 0x1234, pipeline_cache_uuid: [42; 16], ..Default::default() };
        let mut bytes = Vec::new();
        for word in [HEADER_BYTES as u32, 1, properties.vendor_id, properties.device_id] {
            bytes.extend(word.to_le_bytes());
        }
        bytes.extend(properties.pipeline_cache_uuid);
        assert!(valid(&bytes, &properties));
        assert!(!valid(&bytes[..HEADER_BYTES - 1], &properties));
        for offset in [0, 4, 8, 12, 16] {
            let mut corrupt = bytes.clone();
            corrupt[offset] ^= 1;
            assert!(!valid(&corrupt, &properties));
        }
    }
}
