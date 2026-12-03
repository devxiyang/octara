use super::*;
use std::io::{BufRead, BufReader, ErrorKind};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn argv_accepts_absolute_uris_and_keeps_document_paths() {
    let values = ["--flag", "relative.txt", "example://item/42?q=a%20b", "file:///tmp/a%20b.txt", "example:bad text", "file://remote/foo"];
    let uris = argv_uris(values.map(OsString::from));
    let opened = Opened::parse(uris, UrlSource::ApplicationLaunch).unwrap();
    assert_eq!(opened.urls.len(), 1);
    assert_eq!(opened.urls[0].as_str(), "example://item/42?q=a%20b");
    assert_eq!(opened.urls[0].source(), UrlSource::ApplicationLaunch);
    assert_eq!(opened.files, [PathBuf::from("/tmp/a b.txt")]);
}

#[test]
fn invalid_and_oversized_requests_are_rejected_as_a_batch() {
    let source = UrlSource::SingleInstance;
    assert!(Opened::parse(vec!["example:item".into(), "relative".into()], source).is_none());
    assert!(Opened::parse(vec!["example:item".into(); MAX_URIS + 1], source).is_none());
    assert!(Opened::parse(vec![format!("example:{}", "a".repeat(MAX_URI_BYTES))], source).is_none());
}

#[test]
fn the_activation_inbox_wakes_only_once_until_drained() {
    let wakes = Arc::new(AtomicUsize::new(0));
    let count = wakes.clone();
    let service = Service {
        uid: 0,
        inbox: Arc::new(Mutex::new(Inbox {
            sender: Some(PlatformSender::new(move |event| {
                assert!(matches!(event, PlatformEvent::InstanceActivation));
                count.fetch_add(1, Ordering::Relaxed);
            })),
            ..Inbox::default()
        })),
    };
    let data = PlatformData::new();
    for _ in 0..MAX_REQUESTS {
        service.enqueue(Opened::default(), &data).unwrap();
    }
    assert!(matches!(service.enqueue(Opened::default(), &data), Err(fdo::Error::LimitsExceeded(_))));
    assert_eq!(wakes.load(Ordering::Relaxed), 1);
    service.inbox.lock().unwrap().pending.clear();
    service.enqueue(Opened::default(), &data).unwrap();
    assert_eq!(wakes.load(Ordering::Relaxed), 2);
}

struct PrivateBus(Child);

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn a_second_instance_hands_off_to_the_owner_over_dbus() {
    let child = match Command::new("dbus-daemon").args(["--session", "--nofork", "--print-address=1"]).stdout(Stdio::piped()).spawn() {
        Ok(child) => child,
        Err(error) if error.kind() == ErrorKind::NotFound => return,
        Err(error) => panic!("could not start test session bus: {error}"),
    };
    let mut bus = PrivateBus(child);
    let mut address = String::new();
    BufReader::new(bus.0.stdout.take().unwrap()).read_line(&mut address).unwrap();
    futures_lite::future::block_on(async {
        let address = address.trim();
        let name = "org.octara.Activation-Test";
        let primary = claim(Builder::address(address).unwrap(), name, &[], None).await.unwrap().unwrap();
        let uris = vec!["example://item/42".into(), "file:///tmp/a%20b".into()];
        assert!(claim(Builder::address(address).unwrap(), name, &uris, Some("token-123")).await.unwrap().is_none());
        assert!(claim(Builder::address(address).unwrap(), name, &[], None).await.unwrap().is_none());
        let mut pending = primary.take();
        let request = pending.pop_front().unwrap();
        assert_eq!(request.opened.urls[0].as_str(), "example://item/42");
        assert_eq!(request.opened.urls[0].source(), UrlSource::SingleInstance);
        assert_eq!(request.opened.files, [PathBuf::from("/tmp/a b")]);
        assert_eq!(request.token.as_deref(), Some("token-123"));
        let activate = pending.pop_front().unwrap();
        assert!(activate.opened.urls.is_empty() && activate.opened.files.is_empty() && activate.token.is_none());
        assert!(pending.is_empty());
    });
}
