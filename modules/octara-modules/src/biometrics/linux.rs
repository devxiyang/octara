use std::collections::HashMap;
use std::time::Duration;

use futures_lite::{StreamExt, future};
use octara::TaskCx;
use octara::module::ModuleError;
use zbus::zvariant::{OwnedObjectPath, Value};
use zbus::{Connection, Proxy};

use crate::biometrics::{Authentication, BiometricCapability, BiometricKind};

const FPRINT: &str = "net.reactivated.Fprint";
const POLICY: &str = "org.freedesktop.PolicyKit1";
const POLICY_PATH: &str = "/org/freedesktop/PolicyKit1/Authority";
const POLICY_INTERFACE: &str = "org.freedesktop.PolicyKit1.Authority";
const VERIFY_ACTION: &str = "net.reactivated.fprint.device.verify";

pub(crate) async fn capability() -> Result<BiometricCapability, ModuleError> {
    let result = async {
        let conn = Connection::system().await?;
        let device = device(&conn).await?;
        if !authorized(&conn).await? {
            return Ok(BiometricCapability::Restricted);
        }
        let enrolled: Vec<String> = device.call("ListEnrolledFingers", &("",)).await?;
        Ok(if enrolled.is_empty() {
            BiometricCapability::NotEnrolled(BiometricKind::Fingerprint)
        } else {
            BiometricCapability::Available(BiometricKind::Fingerprint)
        })
    }
    .await;
    match result {
        Ok(capability) => Ok(capability),
        Err(error) if named(&error, "net.reactivated.Fprint.Error.NoEnrolledPrints") => {
            Ok(BiometricCapability::NotEnrolled(BiometricKind::Fingerprint))
        }
        Err(error) => match map_error(error) {
            ModuleError::Unavailable => Ok(BiometricCapability::Unavailable),
            ModuleError::PermissionDenied => Ok(BiometricCapability::Restricted),
            error => Err(error),
        },
    }
}

async fn authorized(conn: &Connection) -> zbus::Result<bool> {
    let authority = Proxy::new(conn, POLICY, POLICY_PATH, POLICY_INTERFACE).await?;
    let name = conn.unique_name().ok_or(zbus::Error::Handshake("missing system bus name".into()))?;
    let subject = ("system-bus-name", HashMap::from([("name", Value::from(name.as_str()))]));
    let details = HashMap::<&str, &str>::new();
    let (authorized, _, _): (bool, bool, HashMap<String, String>) =
        authority.call("CheckAuthorization", &(subject, VERIFY_ACTION, details, 0u32, "")).await?;
    Ok(authorized)
}

async fn device(conn: &Connection) -> zbus::Result<Proxy<'_>> {
    let manager = Proxy::new(conn, FPRINT, "/net/reactivated/Fprint/Manager", "net.reactivated.Fprint.Manager").await?;
    let path: OwnedObjectPath = manager.call("GetDefaultDevice", &()).await?;
    Proxy::new(conn, FPRINT, path, "net.reactivated.Fprint.Device").await
}

pub(crate) async fn authenticate(task: TaskCx) -> Result<Authentication, ModuleError> {
    future::or(verify(), async {
        task.sleep(Duration::from_secs(45)).await;
        Err(ModuleError::Cancelled)
    })
    .await
}

async fn verify() -> Result<Authentication, ModuleError> {
    // fprintd releases the device when its owning bus peer disconnects. Use an
    // operation-owned connection so cancellation also releases the device.
    let conn = Connection::system().await.map_err(|_| ModuleError::Unavailable)?;
    let device = device(&conn).await.map_err(map_error)?;
    let mut status = device.receive_signal("VerifyStatus").await.map_err(map_error)?;
    device.call::<_, _, ()>("Claim", &("",)).await.map_err(map_error)?;

    let result = async {
        device.call::<_, _, ()>("VerifyStart", &("any",)).await.map_err(map_error)?;
        while let Some(message) = status.next().await {
            let body = message.body();
            let (result, done) = body
                .deserialize::<(&str, bool)>()
                .map_err(|_| ModuleError::Failed("fprintd returned an invalid verification status".into()))?;
            if done {
                return match result {
                    "verify-match" => Ok(Authentication::NativeVerified),
                    "verify-no-match" => Err(ModuleError::PermissionDenied),
                    "verify-disconnected" => Err(ModuleError::Unavailable),
                    _ => Err(ModuleError::Failed("fprintd could not complete fingerprint verification".into())),
                };
            }
        }
        Err(ModuleError::Unavailable)
    }
    .await;

    if !matches!(result, Err(ModuleError::Unavailable)) {
        let _ = device.call::<_, _, ()>("VerifyStop", &()).await;
        let _ = device.call::<_, _, ()>("Release", &()).await;
    }
    result
}

fn named(error: &zbus::Error, expected: &str) -> bool {
    matches!(error, zbus::Error::MethodError(name, ..) if name.as_str() == expected)
}

fn map_error(error: zbus::Error) -> ModuleError {
    if named(&error, "net.reactivated.Fprint.Error.AlreadyInUse") {
        ModuleError::Busy
    } else if [
        "net.reactivated.Fprint.Error.PermissionDenied",
        "org.freedesktop.DBus.Error.AccessDenied",
        "org.freedesktop.PolicyKit1.Error.NotAuthorized",
    ]
    .iter()
    .any(|name| named(&error, name))
    {
        ModuleError::PermissionDenied
    } else if [
        "net.reactivated.Fprint.Error.NoSuchDevice",
        "net.reactivated.Fprint.Error.NoEnrolledPrints",
        "org.freedesktop.DBus.Error.ServiceUnknown",
        "org.freedesktop.DBus.Error.NameHasNoOwner",
    ]
    .iter()
    .any(|name| named(&error, name))
        || matches!(error, zbus::Error::InputOutput(_) | zbus::Error::Address(_) | zbus::Error::Handshake(_))
    {
        ModuleError::Unavailable
    } else {
        ModuleError::Failed("Linux fingerprint operation failed".into())
    }
}
