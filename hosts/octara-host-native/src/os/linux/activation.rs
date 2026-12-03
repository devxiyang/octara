//! Desktop URI ingress over argv and the session bus.

use crate::os::{PlatformEvent, PlatformSender};
use octara_core::model::system::{UrlPayload, UrlSource};
use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use zbus::fdo::{self, DBusProxy, RequestNameFlags};
use zbus::message::Header;
use zbus::names::{UniqueName, WellKnownName};
use zbus::zvariant::{OwnedValue, Str};
use zbus::{Connection, Proxy, connection::Builder};

const APPLICATION: &str = "org.freedesktop.Application";
const MAX_REQUESTS: usize = 8;
const MAX_URIS: usize = 32;
const MAX_URI_BYTES: usize = 64 * 1024;
const MAX_TOKEN_BYTES: usize = 4096;
const TIMEOUT: Duration = Duration::from_secs(5);

type PlatformData = HashMap<String, OwnedValue>;

#[derive(Default)]
pub(crate) struct Launch {
    pub(crate) opened: Opened,
    pub(crate) instance: Option<Instance>,
}

#[derive(Default)]
pub(crate) struct Opened {
    pub(crate) urls: Vec<UrlPayload>,
    pub(crate) files: Vec<PathBuf>,
}

enum Uri {
    Link(UrlPayload),
    File(PathBuf),
}

impl Uri {
    fn parse(value: String, source: UrlSource) -> Option<Self> {
        let payload = UrlPayload::new(value, source)?;
        if payload.scheme().eq_ignore_ascii_case("file") {
            let path = url::Url::parse(payload.as_str()).ok()?.to_file_path().ok()?;
            (!path.as_os_str().as_encoded_bytes().contains(&0)).then_some(Self::File(path))
        } else {
            Some(Self::Link(payload))
        }
    }
}

impl Opened {
    fn parse(uris: Vec<String>, source: UrlSource) -> Option<Self> {
        if uris.len() > MAX_URIS {
            return None;
        }
        let mut remaining = MAX_URI_BYTES;
        let mut opened = Self::default();
        for uri in uris {
            remaining = remaining.checked_sub(uri.len())?;
            match Uri::parse(uri, source)? {
                Uri::Link(payload) => opened.urls.push(payload),
                Uri::File(path) => opened.files.push(path),
            }
        }
        Some(opened)
    }
}

fn argv_uris(arguments: impl IntoIterator<Item = OsString>) -> Vec<String> {
    let mut remaining = MAX_URI_BYTES;
    arguments
        .into_iter()
        .filter_map(|argument| argument.into_string().ok())
        .filter(|uri| {
            if uri.len() > remaining || Uri::parse(uri.clone(), UrlSource::ApplicationLaunch).is_none() {
                return false;
            }
            remaining -= uri.len();
            true
        })
        .take(MAX_URIS)
        .collect()
}

pub(crate) fn prepare(application_id: Option<&str>) -> Result<Option<Launch>, String> {
    let uris = argv_uris(std::env::args_os().skip(1));
    let instance = if let Some(application_id) = application_id {
        let Some(instance) = futures_lite::future::block_on(async {
            claim(Builder::session()?, application_id, &uris, std::env::var("XDG_ACTIVATION_TOKEN").ok().as_deref()).await
        })
        .map_err(|error| format!("Linux single-instance session: {error}"))?
        else {
            return Ok(None);
        };
        Some(instance)
    } else {
        None
    };
    let opened = Opened::parse(uris, UrlSource::ApplicationLaunch).expect("filtered launch URIs");
    Ok(Some(Launch { opened, instance }))
}

#[derive(Default)]
struct Inbox {
    pending: VecDeque<Request>,
    sender: Option<PlatformSender>,
}

pub(crate) struct Request {
    pub(crate) opened: Opened,
    pub(crate) token: Option<String>,
}

pub(crate) struct Instance {
    _connection: Connection,
    inbox: Arc<Mutex<Inbox>>,
}

impl Instance {
    pub(crate) fn attach(&self, sender: PlatformSender) {
        let send = {
            let mut inbox = self.inbox.lock().expect("Linux activation inbox");
            let send = (!inbox.pending.is_empty()).then(|| sender.clone());
            inbox.sender = Some(sender);
            send
        };
        wake(send);
    }

    pub(crate) fn take(&self) -> VecDeque<Request> {
        std::mem::take(&mut self.inbox.lock().expect("Linux activation inbox").pending)
    }
}

struct Service {
    uid: u32,
    inbox: Arc<Mutex<Inbox>>,
}

#[zbus::interface(name = "org.freedesktop.Application", spawn = false)]
impl Service {
    async fn activate(
        &self,
        platform_data: PlatformData,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<()> {
        self.authorize(connection, header).await?;
        self.enqueue(Opened::default(), &platform_data)
    }

    async fn open(
        &self,
        uris: Vec<String>,
        platform_data: PlatformData,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<()> {
        let opened = Opened::parse(uris, UrlSource::SingleInstance)
            .ok_or_else(|| fdo::Error::InvalidArgs("Expected a bounded list of absolute URIs".into()))?;
        self.authorize(connection, header).await?;
        self.enqueue(opened, &platform_data)
    }

    fn activate_action(&self, _action_name: &str, _parameter: Vec<OwnedValue>, _platform_data: PlatformData) -> fdo::Result<()> {
        Err(fdo::Error::NotSupported("Desktop actions are unavailable".into()))
    }
}

impl Service {
    async fn authorize(&self, connection: &Connection, header: Header<'_>) -> fdo::Result<()> {
        let sender = header.sender().ok_or_else(|| fdo::Error::AccessDenied("Activation sender is missing".into()))?;
        let bus = DBusProxy::new(connection).await?;
        if uid(&bus, sender).await? != self.uid {
            return Err(fdo::Error::AccessDenied("Activation requires the same system user".into()));
        }
        Ok(())
    }

    fn enqueue(&self, opened: Opened, data: &PlatformData) -> fdo::Result<()> {
        let token = data
            .get("activation-token")
            .and_then(|value| <&str>::try_from(value).ok())
            .filter(|token| valid_token(token))
            .map(str::to_owned);
        let send = {
            let mut inbox = self.inbox.lock().expect("Linux activation inbox");
            if inbox.pending.len() == MAX_REQUESTS {
                return Err(fdo::Error::LimitsExceeded("The application activation queue is full".into()));
            }
            let send = if inbox.pending.is_empty() { inbox.sender.clone() } else { None };
            inbox.pending.push_back(Request { opened, token });
            send
        };
        wake(send);
        Ok(())
    }
}

fn wake(sender: Option<PlatformSender>) {
    if let Some(sender) = sender {
        sender.send_event(PlatformEvent::InstanceActivation);
    }
}

fn valid_token(token: &str) -> bool {
    !token.is_empty() && token.len() <= MAX_TOKEN_BYTES && !token.chars().any(char::is_control)
}

async fn uid(bus: &DBusProxy<'_>, name: &UniqueName<'_>) -> fdo::Result<u32> {
    bus.get_connection_unix_user(name.clone().into()).await
}

async fn claim(builder: Builder<'_>, application_id: &str, uris: &[String], token: Option<&str>) -> zbus::Result<Option<Instance>> {
    let name = WellKnownName::try_from(application_id)?;
    let path = format!("/{}", application_id.replace('.', "/").replace('-', "_"));
    let connection = builder.method_timeout(TIMEOUT).build().await?;
    let bus = DBusProxy::new(&connection).await?;
    let connection_name = connection.unique_name().ok_or_else(|| zbus::Error::Failure("Expected a session bus connection".into()))?;
    let user = uid(&bus, connection_name).await?;
    let inbox = Arc::new(Mutex::new(Inbox::default()));
    connection.object_server().at(path.as_str(), Service { uid: user, inbox: inbox.clone() }).await?;
    for _ in 0..2 {
        match connection.request_name_with_flags(name.clone(), RequestNameFlags::DoNotQueue.into()).await {
            Ok(_) => {
                drop(bus);
                return Ok(Some(Instance { _connection: connection, inbox }));
            }
            Err(zbus::Error::NameTaken) => {}
            Err(error) => return Err(error),
        }
        let owner = match bus.get_name_owner(name.clone().into()).await {
            Ok(owner) => owner,
            Err(fdo::Error::NameHasNoOwner(_)) => continue,
            Err(error) => return Err(error.into()),
        };
        if uid(&bus, &owner).await? != user {
            return Err(fdo::Error::AccessDenied("The primary application belongs to another system user".into()).into());
        }
        let mut data = PlatformData::new();
        if let Some(token) = token.filter(|token| valid_token(token)) {
            data.insert("activation-token".into(), OwnedValue::from(Str::from(token)));
        }
        let proxy = Proxy::new(&connection, owner, path.as_str(), APPLICATION).await?;
        if uris.is_empty() {
            proxy.call::<_, _, ()>("Activate", &(data,)).await?;
        } else {
            proxy.call::<_, _, ()>("Open", &(uris, data)).await?;
        }
        return Ok(None);
    }
    Err(zbus::Error::NameTaken)
}

#[cfg(test)]
mod tests;
