use futures_lite::{StreamExt, future};
use octara::module::ModuleError;
use zbus::zvariant::{ObjectPath, OwnedObjectPath};
use zbus::{Connection, Proxy, proxy::SignalStream};

use crate::location::{Coordinates, DesiredAccuracy, PermissionStatus, Position, state::Watch};

const SERVICE: &str = "org.freedesktop.GeoClue2";
const MANAGER: &str = "org.freedesktop.GeoClue2.Manager";
const CLIENT: &str = "org.freedesktop.GeoClue2.Client";
const LOCATION: &str = "org.freedesktop.GeoClue2.Location";
const CITY_ACCURACY: u32 = 4;
const EXACT_ACCURACY: u32 = 8;

pub(crate) fn desktop_id(configured: Option<&str>) -> Option<String> {
    let id = configured.map(str::to_owned).or_else(|| {
        let path = std::env::current_exe().ok()?;
        path.file_stem()?.to_str().map(str::to_owned)
    })?;
    let id = id.strip_suffix(".desktop").unwrap_or(&id);
    (!id.is_empty() && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))).then(|| id.to_owned())
}

async fn manager(conn: &Connection) -> Result<Proxy<'_>, ModuleError> {
    Proxy::new(conn, SERVICE, "/org/freedesktop/GeoClue2/Manager", MANAGER).await.map_err(map_error)
}

async fn client(conn: &Connection, desktop_id: &str, accuracy: DesiredAccuracy) -> Result<Proxy<'static>, ModuleError> {
    let manager = manager(conn).await?;
    let path: OwnedObjectPath = manager.call("GetClient", &()).await.map_err(map_error)?;
    let client = Proxy::new(conn, SERVICE, path, CLIENT).await.map_err(map_error)?;
    let accuracy = match accuracy {
        DesiredAccuracy::Approximate => CITY_ACCURACY,
        DesiredAccuracy::Precise => EXACT_ACCURACY,
    };
    client.set_property("DesktopId", desktop_id).await.map_err(fdo_error)?;
    client.set_property("RequestedAccuracyLevel", accuracy).await.map_err(fdo_error)?;
    Ok(client)
}

pub(crate) async fn permission(desktop_id: &str, current: PermissionStatus, request: bool) -> Result<PermissionStatus, ModuleError> {
    let result = async {
        let conn = Connection::system().await.map_err(|_| ModuleError::Unavailable)?;
        if request {
            let client = client(&conn, desktop_id, DesiredAccuracy::Approximate).await?;
            // GeoClue2 authorizes the app when starting its desktop client.
            // The private connection releases the client immediately afterward.
            client.call::<_, _, ()>("Start", &()).await.map_err(map_error)?;
            Ok(PermissionStatus::Granted)
        } else {
            let manager = manager(&conn).await?;
            let _: u32 = manager.get_property("AvailableAccuracyLevel").await.map_err(map_error)?;
            Ok(if current == PermissionStatus::Unavailable { PermissionStatus::NotDetermined } else { current })
        }
    }
    .await;
    match result {
        Err(ModuleError::Unavailable) => Ok(PermissionStatus::Unavailable),
        Err(ModuleError::PermissionDenied) => Ok(PermissionStatus::Denied),
        result => result,
    }
}

pub(crate) async fn position(desktop_id: &str, accuracy: DesiredAccuracy) -> Result<Position, ModuleError> {
    let conn = Connection::system().await.map_err(|_| ModuleError::Unavailable)?;
    let client = client(&conn, desktop_id, accuracy).await?;
    let mut updates = client.receive_signal("LocationUpdated").await.map_err(map_error)?;
    client.call::<_, _, ()>("Start", &()).await.map_err(map_error)?;
    next_position(&conn, &mut updates).await
}

pub(crate) async fn watch(desktop_id: &str, accuracy: DesiredAccuracy, watch: &Watch) -> Result<(), ModuleError> {
    // GeoClue2 removes the client when this operation's private connection closes.
    let conn = Connection::system().await.map_err(|_| ModuleError::Unavailable)?;
    let client = client(&conn, desktop_id, accuracy).await?;
    let mut updates = client.receive_signal("LocationUpdated").await.map_err(map_error)?;
    let mut owner = client.receive_owner_changed().await.map_err(map_error)?;
    client.call::<_, _, ()>("Start", &()).await.map_err(map_error)?;
    let mut activity = client.receive_property_changed::<bool>("Active").await;
    future::or(
        async {
            owner.next().await;
            Err(ModuleError::Unavailable)
        },
        follow_updates(&conn, &mut updates, &mut activity, watch),
    )
    .await
}

async fn follow_updates(
    conn: &Connection,
    updates: &mut SignalStream<'_>,
    activity: &mut zbus::proxy::PropertyStream<'_, bool>,
    watch: &Watch,
) -> Result<(), ModuleError> {
    future::or(
        async {
            while let Some(change) = activity.next().await {
                if !change.get().await.map_err(map_error)? {
                    return Err(ModuleError::PermissionDenied);
                }
            }
            Err(ModuleError::Unavailable)
        },
        async {
            loop {
                watch.publish(next_position(conn, updates).await?)?;
            }
        },
    )
    .await
}

async fn next_position(conn: &Connection, updates: &mut SignalStream<'_>) -> Result<Position, ModuleError> {
    while let Some(update) = updates.next().await {
        let (_, path): (ObjectPath<'_>, OwnedObjectPath) = update.body().deserialize().map_err(map_error)?;
        if path.as_str() == "/" {
            continue;
        }
        match read_position(conn, path).await {
            Ok(position) if position.is_valid() => return Ok(position),
            Ok(_) => {}
            // A burst of updates can retire a location before its properties are read.
            Err(zbus::Error::MethodError(name, ..)) if name.as_str() == "org.freedesktop.DBus.Error.UnknownObject" => {}
            Err(error) => return Err(map_error(error)),
        }
    }
    Err(ModuleError::Unavailable)
}

async fn read_position(conn: &Connection, path: OwnedObjectPath) -> zbus::Result<Position> {
    let location = Proxy::new(conn, SERVICE, path, LOCATION).await?;
    let (seconds, micros): (u64, u64) = location.get_property("Timestamp").await?;
    Ok(Position::new(Coordinates {
        latitude: location.get_property("Latitude").await?,
        longitude: location.get_property("Longitude").await?,
        horizontal_accuracy_meters: location.get_property("Accuracy").await?,
        unix_time_seconds: seconds as f64 + micros as f64 / 1_000_000.0,
    }))
}

fn fdo_error(error: zbus::fdo::Error) -> ModuleError {
    match error {
        zbus::fdo::Error::AccessDenied(_) | zbus::fdo::Error::AuthFailed(_) => ModuleError::PermissionDenied,
        zbus::fdo::Error::ServiceUnknown(_) | zbus::fdo::Error::NameHasNoOwner(_) => ModuleError::Unavailable,
        zbus::fdo::Error::ZBus(error) => map_error(error),
        _ => ModuleError::Failed("GeoClue2 rejected the location request".into()),
    }
}

fn map_error(error: zbus::Error) -> ModuleError {
    match error {
        zbus::Error::FDO(error) => fdo_error(*error),
        zbus::Error::MethodError(name, ..) => match name.as_str() {
            "org.freedesktop.DBus.Error.AccessDenied" | "org.freedesktop.DBus.Error.AuthFailed" => ModuleError::PermissionDenied,
            "org.freedesktop.DBus.Error.ServiceUnknown" | "org.freedesktop.DBus.Error.NameHasNoOwner" => ModuleError::Unavailable,
            _ => ModuleError::Failed("GeoClue2 rejected the location request".into()),
        },
        zbus::Error::InputOutput(_) | zbus::Error::Address(_) | zbus::Error::Handshake(_) => ModuleError::Unavailable,
        _ => ModuleError::Failed("GeoClue2 location operation failed".into()),
    }
}
