use super::*;
use octara::MediaCacheBackend;
use std::sync::atomic::{AtomicBool, AtomicUsize};

const PNG: &[u8] = include_bytes!("../os/apple_media/fixtures/sample.png");

struct TestDirectory(std::path::PathBuf);

impl TestDirectory {
    fn new() -> Self {
        static NEXT_DIRECTORY: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "octara-media-test-{}-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(),
            NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn private_and_no_store_cannot_retain_a_previous_validator() {
    let previous = HttpMediaEntry {
        bytes: [42].into(),
        mime: None,
        etag: Some(r#""original""#.into()),
        fresh_until: 100,
        stale_until: 200,
        max_age: Some(50),
        stale_while_revalidate: 100,
    };
    let renewed = http_policy(&[], 101, Some(&previous));
    assert!(renewed.persist && renewed.ram);
    assert_eq!((renewed.fresh, renewed.stale), (151, 251));
    let policy = |line: &'static str| http_policy(&[("Cache-Control".into(), line.into())], 101, Some(&previous));
    let private = policy("private, max-age=60");
    assert!(!private.persist && private.ram);
    let no_store = policy("no-store, max-age=60");
    assert!(!no_store.persist && !no_store.ram);
    let no_cache = policy("no-cache, max-age=60, stale-while-revalidate=100");
    assert!(no_cache.persist && !no_cache.ram);
    assert_eq!((no_cache.fresh, no_cache.stale), (101, 101));
}

#[test]
fn injected_transport_revalidates_cached_pixels_and_preserves_disk_freshness() {
    #[derive(Default)]
    struct Conditional(AtomicUsize);

    impl MediaTransport for Conditional {
        fn fetch(&self, request: MediaFetchRequest, cancel: &AtomicBool) -> Result<MediaFetchResponse, Failure> {
            assert!(!cancel.load(Ordering::Acquire));
            assert_eq!(request.max_bytes, MAX_TRANSFER);
            assert!(request.follow_redirects);
            assert!(std::thread::current().name().unwrap().starts_with("octara-utility-"));
            let validator = header(&request.headers, "If-None-Match").map(AsRef::as_ref);
            match self.0.fetch_add(1, Ordering::Relaxed) {
                0 => {
                    assert_eq!(validator, None);
                    Ok(MediaFetchResponse {
                        status: 200,
                        headers: vec![("ETag".into(), "\"sample\"".into()), ("cache-control".into(), "max-age=0".into())],
                        bytes: PNG.into(),
                    })
                }
                1 => {
                    assert_eq!(validator, Some("\"sample\""));
                    Ok(MediaFetchResponse {
                        status: 304,
                        headers: vec![("Cache-Control".into(), "max-age=60".into())],
                        bytes: Arc::from([]),
                    })
                }
                _ => panic!("fresh disk entry should be used without another transfer"),
            }
        }
    }

    let folder = TestDirectory::new();
    let cache = Arc::new(DiskMediaCache::new(&folder.0));
    let transport = Arc::new(Conditional::default());
    let loader = NativeMediaLoader::new(WorkerPool::native(), Some(transport.clone()));
    let uri: Arc<str> = "https://example.test/pixels.png".into();
    let load = || {
        let request =
            MediaRequest { source: ImageSource::Uri(uri.clone()), cancel: CancellationToken::default(), disk_cache: Some(cache.clone()) };
        pollster::block_on(loader.load(request, MediaProgress::default())).unwrap()
    };
    let first = load();
    assert_eq!(first.cache_for, Some(Duration::ZERO));
    let superseded = cache.get(&uri).unwrap();
    let renewed = load();
    assert!(renewed.cache_for.unwrap() >= Duration::from_secs(55));
    assert_eq!(first.natural_size, renewed.natural_size);
    let fresh = load();
    assert_eq!(fresh.natural_size, renewed.natural_size);
    assert_eq!(transport.0.load(Ordering::Relaxed), 2);
    assert_eq!(&*cache.get(&uri).unwrap().bytes, PNG);
    for persist in [true, false] {
        let policy = HttpPolicy { persist, ..Default::default() };
        update_cache(cache.as_ref(), &uri, Some(&superseded), &superseded, &policy);
        assert_eq!(cache.get(&uri).unwrap().max_age, Some(60));
    }
}

#[test]
fn bundled_images_load_from_the_application_resource_directory() {
    let folder = TestDirectory::new();
    let assets = folder.0.join("assets/icons");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(assets.join("sample.png"), PNG).unwrap();
    let cancel = MediaCancellation::default();
    let key = AssetHandle::new("icons/sample.png").unwrap();
    let data = read_bundled_asset(&folder.0, &key, &cancel).unwrap();
    assert_eq!(decode(&data).unwrap().size(), probe_image_size(PNG).unwrap());

    #[cfg(unix)]
    {
        let outside = folder.0.join("external.png");
        std::fs::write(&outside, PNG).unwrap();
        std::os::unix::fs::symlink(outside, assets.join("escape.png")).unwrap();
        let key = AssetHandle::new("icons/escape.png").unwrap();
        assert!(read_bundled_asset(&folder.0, &key, &cancel).is_err());
    }
}

#[test]
fn only_application_file_sources_can_read_local_images() {
    let folder = TestDirectory::new();
    let path = folder.0.join("image.png");
    std::fs::write(&path, PNG).unwrap();
    let loader = NativeMediaLoader::new(WorkerPool::native(), None);
    let load = |source| {
        let request = MediaRequest { source, cancel: CancellationToken::default(), disk_cache: None };
        pollster::block_on(loader.load(request, MediaProgress::default()))
    };
    let image = load(ImageSource::File(path.clone().into())).unwrap();
    assert_eq!(image.natural_size, probe_image_size(PNG).unwrap());
    for resource in [path.display().to_string(), format!("file://{}", path.display())] {
        assert!(load(ImageSource::Uri(resource.into())).is_err());
    }
}

#[test]
fn dropping_a_pending_load_interrupts_the_transport() {
    use std::future::Future;
    use std::sync::mpsc;
    use std::task::{Context, Poll, Waker};

    struct StalledTransport {
        started: mpsc::Sender<()>,
        interrupted: Arc<AtomicBool>,
    }

    impl MediaTransport for StalledTransport {
        fn fetch(&self, request: MediaFetchRequest, cancel: &AtomicBool) -> Result<MediaFetchResponse, Failure> {
            let (signal, receive) = mpsc::channel();
            let interrupted = self.interrupted.clone();
            let _registration = request.on_cancel(move || {
                interrupted.store(true, Ordering::Release);
                let _ = signal.send(());
            });
            self.started.send(()).unwrap();
            receive.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(cancel.load(Ordering::Acquire));
            Err(Arc::from("Image request was cancelled"))
        }
    }

    let (started, receive) = mpsc::channel();
    let interrupted = Arc::new(AtomicBool::new(false));
    let loader =
        NativeMediaLoader::new(WorkerPool::native(), Some(Arc::new(StalledTransport { started, interrupted: interrupted.clone() })));
    let request = MediaRequest {
        source: ImageSource::Uri("https://example.test/stalled.png".into()),
        cancel: CancellationToken::default(),
        disk_cache: None,
    };
    let mut load = loader.load(request, MediaProgress::default());
    assert!(matches!(Future::poll(load.as_mut(), &mut Context::from_waker(Waker::noop())), Poll::Pending));
    receive.recv_timeout(Duration::from_secs(5)).unwrap();
    drop(load);
    assert!(interrupted.load(Ordering::Acquire));
}
