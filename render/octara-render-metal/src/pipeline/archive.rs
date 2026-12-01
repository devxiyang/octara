//! The persistent, device-specific cache for the built-in render pipelines.

use super::{Device, State};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::{NSArray, NSFileManager, NSSearchPathDirectory, NSSearchPathDomainMask, NSURL};
use objc2_metal::{MTLBinaryArchive, MTLBinaryArchiveDescriptor, MTLDevice, MTLPipelineOption, MTLRenderPipelineDescriptor};
use sha2::{Digest, Sha256};
use std::{
    ffi::CStr,
    fmt::Write as _,
    fs::{self, File},
    path::{Path, PathBuf},
};

type Archive = ProtocolObject<dyn MTLBinaryArchive>;

pub(super) struct BinaryArchive(Retained<NSArray<Archive>>);

impl BinaryArchive {
    pub(super) fn load(device: &Device, path: &Path) -> Option<Self> {
        if !path.is_file() {
            return None;
        }
        let url = NSURL::from_file_path(path)?;
        let descriptor = MTLBinaryArchiveDescriptor::new();
        descriptor.setUrl(Some(&url));
        let archive = device.newBinaryArchiveWithDescriptor_error(&descriptor).ok()?;
        Some(Self(NSArray::from_retained_slice(&[archive])))
    }

    pub(super) fn lookup(&self, device: &Device, descriptor: &MTLRenderPipelineDescriptor) -> Option<State> {
        descriptor.setBinaryArchives(Some(&self.0));
        let result = device.newRenderPipelineStateWithDescriptor_options_reflection_error(
            descriptor,
            MTLPipelineOption::FailOnBinaryArchiveMiss,
            None,
        );
        descriptor.setBinaryArchives(None);
        result.ok()
    }
}

pub(super) fn save(device: &Device, path: &Path, descriptors: &[Retained<MTLRenderPipelineDescriptor>]) -> Option<()> {
    let parent = path.parent()?;
    fs::create_dir_all(parent).ok()?;
    let staging = tempfile::Builder::new().prefix(".archive-").tempdir_in(parent).ok()?;
    let staged = staging.path().join("pipelines.metalarc");
    let url = NSURL::from_file_path(&staged)?;
    // Start fresh when rebuilding. Metal may leave an archive opened from disk unchanged.
    let archive = device.newBinaryArchiveWithDescriptor_error(&MTLBinaryArchiveDescriptor::new()).ok()?;
    for descriptor in descriptors {
        archive.addRenderPipelineFunctionsWithDescriptor_error(descriptor).ok()?;
    }
    archive.serializeToURL_error(&url).ok()?;
    File::open(&staged).ok()?.sync_all().ok()?;
    fs::rename(staged, path).ok()
}

pub(super) fn cache_path(device: &Device, source: &str) -> Option<PathBuf> {
    // MTLSimDevice can build pipeline states, but has no architecture slice to serialize.
    if cfg!(target_abi = "sim") {
        return None;
    }
    let cache = NSFileManager::defaultManager()
        .URLsForDirectory_inDomains(NSSearchPathDirectory::CachesDirectory, NSSearchPathDomainMask::UserDomainMask)
        .firstObject()?
        .to_file_path()?;
    let build = os_build()?;
    let name = device.name().to_string();
    let shader = Sha256::digest(source.as_bytes());
    let mut key = Sha256::new();
    for part in [env!("CARGO_PKG_VERSION").as_bytes(), shader.as_slice(), name.as_bytes(), build.as_bytes()] {
        key.update((part.len() as u64).to_le_bytes());
        key.update(part);
    }
    let mut filename = String::from("pipelines-v1-");
    for byte in key.finalize() {
        write!(filename, "{byte:02x}").expect("writing to a String");
    }
    filename.push_str(".metalarc");
    Some(cache.join("Octara/Metal").join(filename))
}

fn os_build() -> Option<String> {
    let mut bytes = [0u8; 64];
    let mut len = bytes.len();
    // The kernel has a writable buffer of len bytes and no input value to read.
    let result = unsafe { libc::sysctlbyname(c"kern.osversion".as_ptr(), bytes.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) };
    if result != 0 {
        return None;
    }
    Some(CStr::from_bytes_with_nul(bytes.get(..len)?).ok()?.to_str().ok()?.to_owned())
}
