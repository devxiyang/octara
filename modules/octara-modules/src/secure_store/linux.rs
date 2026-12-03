use std::collections::HashMap;
use std::io::ErrorKind;
use std::time::Duration;

use futures_lite::future;
use octara::module::ModuleError;
use secret_service::{Collection, EncryptionType, Error, SecretService};
use zbus::connection::Builder;

use octara::SensitiveCx;

use crate::secure_store::{SecureDelete, SecureGet, SecureSet, StoreCall};

fn map_error(error: Error) -> ModuleError {
    match error {
        Error::Unavailable => ModuleError::Unavailable,
        Error::Locked => ModuleError::PermissionDenied,
        Error::Prompt => ModuleError::Cancelled,
        Error::Zbus(error) => map_bus_error(error.into()),
        Error::ZbusFdo(error) => map_bus_error(error),
        _ => ModuleError::Failed("Secret Service operation failed".into()),
    }
}

fn map_bus_error(error: zbus::fdo::Error) -> ModuleError {
    use zbus::fdo::Error::*;

    match error {
        AccessDenied(_) | AuthFailed(_) => ModuleError::PermissionDenied,
        ServiceUnknown(_)
        | NameHasNoOwner(_)
        | NoServer(_)
        | Disconnected(_)
        | ZBus(zbus::Error::Address(_) | zbus::Error::Connection(..) | zbus::Error::InterfaceNotFound) => ModuleError::Unavailable,
        ZBus(zbus::Error::InputOutput(error)) if error.kind() == ErrorKind::NotFound => ModuleError::Unavailable,
        _ => ModuleError::Failed("Secret Service operation failed".into()),
    }
}

async fn with_service<T>(operation: impl AsyncFnOnce(SecretService<'static>) -> Result<T, ModuleError>) -> Result<T, ModuleError> {
    let bus = Builder::session()
        .map_err(|error| map_bus_error(error.into()))?
        .internal_executor(false)
        .method_timeout(Duration::from_secs(5))
        .build()
        .await
        .map_err(|error| map_bus_error(error.into()))?;

    // The module call's scope drives the connection until the operation completes
    // or the runtime drops the call, including while an unlock prompt is open.
    future::or(
        async {
            let service = SecretService::connect_with_existing(EncryptionType::Dh, bus.clone()).await.map_err(map_error)?;
            operation(service).await
        },
        async {
            loop {
                bus.executor().tick().await;
            }
        },
    )
    .await
}

async fn collection<'a>(service: &'a SecretService<'a>) -> Result<Collection<'a>, ModuleError> {
    let collection = service.get_default_collection().await.map_err(|error| match error {
        Error::NoResult => ModuleError::Unavailable,
        error => map_error(error),
    })?;
    if collection.is_locked().await.map_err(map_error)? {
        collection.unlock().await.map_err(map_error)?;
    }
    Ok(collection)
}

fn attributes<'a>(service: &'a str, account: &'a str) -> HashMap<&'static str, &'a str> {
    HashMap::from([("xdg:schema", "octara.secure_store"), ("service", service), ("account", account)])
}

pub(crate) async fn set(request: SecureSet) -> Result<(), ModuleError> {
    with_service(async move |service| {
        let collection = collection(&service).await?;
        let (service_name, account) = request.identity();
        let attributes = attributes(service_name, account);
        let secret = SensitiveCx::with("send the secret to Secret Service", |cx| cx.expose(&request.secret));
        collection.create_item("Octara credential", attributes, secret, true, "application/octet-stream").await.map_err(map_error)?;
        Ok(())
    })
    .await
}

pub(crate) async fn get(request: SecureGet) -> Result<Option<Vec<u8>>, ModuleError> {
    with_service(async move |service| {
        let collection = collection(&service).await?;
        let (service_name, account) = request.identity();
        let items = collection.search_items(attributes(service_name, account)).await.map_err(map_error)?;
        let Some(item) = items.first() else {
            return Ok(None);
        };
        if item.is_locked().await.map_err(map_error)? {
            item.unlock().await.map_err(map_error)?;
        }
        item.get_secret().await.map(Some).map_err(map_error)
    })
    .await
}

pub(crate) async fn delete(request: SecureDelete) -> Result<bool, ModuleError> {
    with_service(async move |service| {
        let collection = collection(&service).await?;
        let (service_name, account) = request.identity();
        let items = collection.search_items(attributes(service_name, account)).await.map_err(map_error)?;
        for item in &items {
            if item.is_locked().await.map_err(map_error)? {
                item.unlock().await.map_err(map_error)?;
            }
            item.delete().await.map_err(map_error)?;
        }
        Ok(!items.is_empty())
    })
    .await
}
