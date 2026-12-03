use std::collections::HashMap;
use std::fs::{self, File};
use std::sync::{Arc, Mutex};

use futures_lite::{StreamExt, future};
use octara::module::{CallTicket, ModuleCallCx, ModuleError, RawNativeSurface, WorkerQos};
use tempfile::TempDir;
use zbus::zvariant::{Fd, OwnedObjectPath, OwnedValue, Value};
use zbus::{Connection, DBusError, Proxy, connection};

use super::{PresentShare, Result, ShareFile, ShareOutcome, SharePayload};

const DESTINATION: &str = "org.freedesktop.portal.Desktop";
const DESKTOP: &str = "/org/freedesktop/portal/desktop";
const REQUEST: &str = "org.freedesktop.portal.Request";

#[derive(Default)]
pub(super) struct Share {
    attachments: Arc<Mutex<Vec<TempDir>>>,
}

impl Share {
    pub(super) fn present(&self, ticket: CallTicket, payload: SharePayload, cx: &mut ModuleCallCx<'_>) -> Result<()> {
        let parent = match cx.surface().and_then(|surface| surface.raw_native()) {
            Some(RawNativeSurface::Xlib { window, .. }) => format!("x11:{window:x}"),
            // A Wayland surface pointer is borrowed. An unparented request avoids
            // retaining the pointer while asynchronous portal work is in flight.
            _ => String::new(),
        };
        let kept = self.attachments.clone();
        cx.run_async::<PresentShare, _>(ticket, move |task| async move {
            let SharePayload { title, text, url, files } = payload;
            let attachments = if files.is_empty() { None } else { Some(task.work(WorkerQos::Utility, move || stage(files)).await?) };
            let body = match (text, url) {
                (Some(text), Some(url)) => Some(format!("{text}\n\n{url}")),
                (text, url) => text.or(url),
            };
            let bus = connection::Builder::session()
                .map_err(|_| ModuleError::Unavailable)?
                .internal_executor(false)
                .build()
                .await
                .map_err(|_| ModuleError::Unavailable)?;

            // Drive D-Bus I/O as part of the scope's future. The dedicated
            // connection drops with an abandoned request.
            let outcome = future::or(compose(&bus, &parent, title, body, attachments.as_ref()), async {
                loop {
                    bus.executor().tick().await;
                }
            })
            .await?;
            if outcome == ShareOutcome::Completed
                && let Some(attachments) = attachments
            {
                // The composer can open the file after the portal acknowledges
                // the request, so the paths stay live until module shutdown.
                kept.lock().expect("share attachments").push(attachments.directory);
            }
            Ok(outcome)
        })
    }
}

struct Attachments {
    directory: TempDir,
    files: Vec<File>,
}

fn stage(files: Vec<ShareFile>) -> Result<Attachments> {
    fn stage_files(files: Vec<ShareFile>) -> std::io::Result<Attachments> {
        let directory = tempfile::Builder::new().prefix("octara-share-").tempdir()?;
        let files = files
            .into_iter()
            .enumerate()
            .map(|(index, file)| {
                let parent = directory.path().join(index.to_string());
                fs::create_dir(&parent)?;
                let path = parent.join(file.name);
                fs::write(&path, file.bytes)?;
                File::open(path)
            })
            .collect::<std::io::Result<Vec<_>>>()?;
        Ok(Attachments { directory, files })
    }
    stage_files(files).map_err(|_| ModuleError::Failed("could not prepare share attachments".into()))
}

async fn compose(
    bus: &Connection,
    parent: &str,
    title: Option<String>,
    body: Option<String>,
    attachments: Option<&Attachments>,
) -> Result<ShareOutcome> {
    let email = Proxy::new(bus, DESTINATION, DESKTOP, "org.freedesktop.portal.Email").await.map_err(portal_error)?;
    // The property call also starts a portal that has not acquired its bus name yet.
    let _: u32 = email.get_property("version").await.map_err(portal_error)?;
    let unique = bus.unique_name().ok_or(ModuleError::Unavailable)?;
    let sender = unique.as_str().trim_start_matches(':').replace('.', "_");
    let random = getrandom::u64().map_err(|_| ModuleError::Failed("could not create a share request token".into()))?;
    let token = format!("octara_share_{random:016x}");
    let request_path = format!("{DESKTOP}/request/{sender}/{token}");
    let request = Proxy::new(bus, DESTINATION, request_path.as_str(), REQUEST).await.map_err(portal_error)?;
    let mut responses = request.receive_signal("Response").await.map_err(portal_error)?;
    let mut options: HashMap<&str, Value<'_>> = HashMap::from([("handle_token", Value::from(token.as_str()))]);
    if let Some(title) = title.as_deref() {
        options.insert("subject", Value::from(title));
    }
    if let Some(body) = body.as_deref() {
        options.insert("body", Value::from(body));
    }
    if let Some(attachments) = attachments {
        let descriptors: Vec<_> = attachments.files.iter().map(Fd::from).collect();
        options.insert("attachment_fds", Value::from(descriptors));
    }
    let handle: OwnedObjectPath = email.call("ComposeEmail", &(parent, options)).await.map_err(portal_error)?;
    if handle.as_str() != request_path {
        let request = Proxy::new(bus, DESTINATION, handle.as_str(), REQUEST).await.map_err(portal_error)?;
        responses = request.receive_signal("Response").await.map_err(portal_error)?;
    }
    let message = responses.next().await.ok_or(ModuleError::Unavailable)?;
    let (code, _): (u32, HashMap<String, OwnedValue>) =
        message.body().deserialize().map_err(|_| ModuleError::Failed("invalid share portal response".into()))?;
    match code {
        0 => Ok(ShareOutcome::Completed),
        1 => Ok(ShareOutcome::Dismissed),
        _ => Err(ModuleError::Unavailable),
    }
}

fn portal_error(error: zbus::Error) -> ModuleError {
    let name = match &error {
        zbus::Error::MethodError(name, ..) => Some(name.as_ref().clone()),
        zbus::Error::FDO(error) => Some(error.name()),
        _ => None,
    };
    match name.as_ref().map(|name| name.as_str()) {
        Some("org.freedesktop.DBus.Error.AccessDenied" | "org.freedesktop.portal.Error.NotAllowed") => ModuleError::PermissionDenied,
        Some(
            "org.freedesktop.DBus.Error.ServiceUnknown"
            | "org.freedesktop.DBus.Error.NameHasNoOwner"
            | "org.freedesktop.DBus.Error.UnknownObject"
            | "org.freedesktop.DBus.Error.UnknownInterface"
            | "org.freedesktop.DBus.Error.UnknownMethod"
            | "org.freedesktop.DBus.Error.NotSupported"
            | "org.freedesktop.portal.Error.NotSupported",
        ) => ModuleError::Unavailable,
        _ => ModuleError::Failed("the desktop share portal failed".into()),
    }
}
