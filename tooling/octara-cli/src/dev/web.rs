use super::{find, process, refresh_target, sources::Sources, stage_dir};
use crate::{
    AppArgs,
    app_package::copy_file,
    modules::{self, HeaderValue},
};
use octara_cli::harness::{self, DevPlatform, Target};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::{Component, Path},
    process::{Command, ExitCode},
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

const INDEX: &str = include_str!("web.html");
const REVISION: &str = "/__octara/revision";

pub(super) fn run(app: &AppArgs, locked: bool) -> Result<ExitCode, String> {
    let mut target = find(app)?;
    let mut sources = Sources::new(&target)?;
    eprintln!("Building {} for Web", target.package);
    let server = Server::start(build(&target, locked)?)?;
    while process::received_signal().is_none() {
        if let Some(change) = sources.changed()?
            && process::received_signal().is_none()
        {
            eprintln!("Rebuilding {} for Web", target.package);
            let next = (|| {
                if change.refresh_target {
                    refresh_target(app, &mut target, &mut sources)?;
                }
                build(&target, locked)
            })();
            match next {
                Ok(site) => {
                    server.publish(site);
                    eprintln!("Rebuilt {} for Web", target.package);
                }
                Err(error) if process::received_signal().is_none() => eprintln!("Web rebuild skipped\n{error}"),
                Err(_) => break,
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

struct Site {
    directory: tempfile::TempDir,
    index: String,
    revision: String,
    headers: BTreeMap<String, String>,
}

type Published = RwLock<(Arc<Site>, Option<Arc<Site>>)>;

fn build(target: &Target, locked: bool) -> Result<Site, String> {
    let dir = stage_dir(target)?;
    let merged = modules::for_dev(target, "wasm32-unknown-unknown", locked, dir.path(), process::output)?;
    harness::build_dev_for(target, locked, DevPlatform::Web, None, process::lock, process::output, |artifact| {
        let output = process::output(
            Command::new("wasm-bindgen")
                .args(["--target", "web", "--no-typescript", "--out-name", "app", "--out-dir"])
                .arg(dir.path())
                .arg(&artifact),
        )
        .map_err(|error| format!("running wasm-bindgen: {error}"))?;
        if !output.status.success() {
            return Err(format!("wasm-bindgen failed\n{}", String::from_utf8_lossy(&output.stderr)));
        }
        Ok(artifact)
    })?;
    for (path, source) in merged.assets.files {
        copy_file(&source, &dir.path().join(path)).map_err(|error| format!("staging {}: {error}", source.display()))?;
    }
    let mut headers = BTreeMap::from([
        ("cross-origin-opener-policy".into(), "same-origin".into()),
        ("cross-origin-embedder-policy".into(), "require-corp".into()),
    ]);
    headers.extend(merged.headers.into_iter().map(|(name, value)| {
        (
            name,
            match value {
                HeaderValue::Single(value) => value,
                HeaderValue::List(values) => values.join(", "),
            },
        )
    }));
    let revision = dir.path().file_name().expect("staging directory has a filename").to_string_lossy().into_owned();
    let index = INDEX.replace("$REVISION", &revision);
    Ok(Site { directory: dir, index, revision, headers })
}

struct Server {
    sites: Arc<Published>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Server {
    fn start(first: Site) -> Result<Self, String> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|error| format!("starting Web server: {error}"))?;
        let address = listener.local_addr().map_err(|error| format!("reading Web server address: {error}"))?;
        listener.set_nonblocking(true).map_err(|error| format!("configuring Web server: {error}"))?;
        let sites = Arc::new(RwLock::new((Arc::new(first), None)));
        let stop = Arc::new(AtomicBool::new(false));
        let current = sites.clone();
        let shutdown = stop.clone();
        let worker = thread::spawn(move || {
            while !shutdown.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = serve(&mut stream, &current);
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(5)),
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(error) => {
                        eprintln!("Web server: {error}");
                        break;
                    }
                }
            }
        });
        eprintln!("Web dev server http://{address}");
        Ok(Self { sites, stop, worker: Some(worker) })
    }

    fn publish(&self, site: Site) {
        let mut sites = self.sites.write().expect("site lock was poisoned");
        let previous = std::mem::replace(&mut sites.0, Arc::new(site));
        sites.1 = Some(previous);
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn serve(stream: &mut TcpStream, sites: &Published) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_millis(150)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut request = BufReader::new(&mut *stream).take(8192);
    let mut line = String::new();
    request.read_line(&mut line)?;
    let mut words = line.split_ascii_whitespace();
    let method = words.next().unwrap_or_default();
    let target = words.next().unwrap_or_default().split('?').next().unwrap_or_default();
    let mut header = String::new();
    let mut wants_document = false;
    while request.read_line(&mut header)? != 0 && header != "\r\n" && header != "\n" {
        wants_document |=
            header.split_once(':').is_some_and(|(name, value)| name.eq_ignore_ascii_case("accept") && value.contains("text/html"));
        header.clear();
    }
    let (current, previous) = sites.read().expect("site lock was poisoned").clone();
    let index = || ("200 OK", "text/html; charset=utf-8", current.index.as_bytes().to_vec());
    let (status, mime, body) = match (method, target) {
        ("GET" | "HEAD", "/" | "/index.html") => index(),
        ("GET" | "HEAD", REVISION) => ("200 OK", "text/plain; charset=utf-8", current.revision.as_bytes().to_vec()),
        ("GET" | "HEAD", path) => match static_file(path, &current, previous.as_deref()) {
            Some((mime, body)) => ("200 OK", mime, body),
            None if wants_document && !path.starts_with("/__octara/") => index(),
            None => ("404 Not Found", "text/plain; charset=utf-8", b"Not found\n".to_vec()),
        },
        _ => ("405 Method Not Allowed", "text/plain; charset=utf-8", b"Use GET or HEAD\n".to_vec()),
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nConnection: close\r\nCache-Control: no-store\r\nContent-Type: {mime}\r\nContent-Length: {}\r\n",
        body.len()
    )?;
    for (name, value) in &current.headers {
        if !matches!(name.as_str(), "connection" | "content-length" | "content-type" | "cache-control" | "transfer-encoding") {
            write!(stream, "{name}: {value}\r\n")?;
        }
    }
    write!(stream, "\r\n")?;
    if method != "HEAD" {
        stream.write_all(&body)?;
    }
    Ok(())
}

fn static_file(path: &str, current: &Site, previous: Option<&Site>) -> Option<(&'static str, Vec<u8>)> {
    let (site, path) = if let Some((revision, path)) = path.strip_prefix("/__octara/").and_then(|rest| rest.split_once('/')) {
        (std::iter::once(current).chain(previous).find(|site| site.revision == revision)?, path)
    } else {
        (current, path.strip_prefix('/')?)
    };
    let path = Path::new(path);
    if !path.components().all(|component| matches!(component, Component::Normal(_))) {
        return None;
    }
    let mime = match path.extension().and_then(|extension| extension.to_str()) {
        Some("js") => "text/javascript; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpeg" | "jpg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("json") => "application/json",
        _ => "application/octet-stream",
    };
    fs::read(site.directory.path().join(path)).ok().map(|body| (mime, body))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(revision: &str) -> Site {
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join("app_bg.wasm"), revision).unwrap();
        let headers = BTreeMap::from([
            ("cross-origin-opener-policy".into(), "same-origin".into()),
            ("cross-origin-embedder-policy".into(), "credentialless".into()),
        ]);
        Site { directory, index: format!("index {revision}"), revision: revision.into(), headers }
    }

    #[test]
    fn serves_current_headers_and_previous_generation_assets() {
        let sites = Arc::new(RwLock::new((Arc::new(site("current")), Some(Arc::new(site("previous"))))));
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut client = TcpStream::connect(address).unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            serve(&mut stream, &sites).unwrap();
        });
        client.write_all(b"GET /__octara/previous/app_bg.wasm HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
        let mut response = String::new();
        client.read_to_string(&mut response).unwrap();
        server.join().unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        assert!(response.contains("Content-Type: application/wasm\r\n"));
        assert!(response.contains("cross-origin-opener-policy: same-origin\r\n"));
        assert!(response.contains("cross-origin-embedder-policy: credentialless\r\n"));
        assert!(response.ends_with("\r\n\r\nprevious"));
        assert!(static_file("/../Cargo.toml", &site("current"), None).is_none());
    }
}
