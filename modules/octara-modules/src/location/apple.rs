use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, define_class, msg_send};
use objc2_core_location::{
    CLAuthorizationStatus, CLError, CLLocation, CLLocationManager, CLLocationManagerDelegate, kCLLocationAccuracyBest,
    kCLLocationAccuracyKilometer,
};
use objc2_foundation::{NSArray, NSError, NSObject, NSObjectProtocol};
use octara::module::ModuleError;
use octara::{Receiver, Sender, channel};

use crate::location::{Coordinates, DesiredAccuracy, PermissionStatus, Position, state::Watch};

enum Event {
    Permission(PermissionStatus),
    Fix(Position),
    TemporaryFailure,
    Error(ModuleError),
}

struct Session {
    manager: Retained<CLLocationManager>,
    _delegate: Retained<Delegate>,
    events: Receiver<Event>,
}

impl Session {
    fn new() -> Result<Self, ModuleError> {
        MainThreadMarker::new().ok_or(ModuleError::Unavailable)?;
        let (sender, events) = channel();
        let delegate = Delegate::alloc().set_ivars(sender);
        // SAFETY: Both objects are created on the main run loop. The delegate
        // inherits NSObject's initializer and is retained for the session.
        let (manager, delegate): (_, Retained<Delegate>) = unsafe {
            let manager = CLLocationManager::new();
            let delegate: Retained<Delegate> = msg_send![super(delegate), init];
            manager.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            (manager, delegate)
        };
        Ok(Self { manager, _delegate: delegate, events })
    }

    fn configure(&self, accuracy: DesiredAccuracy) -> Result<(), ModuleError> {
        require_authorization(authorization(&self.manager))?;
        // SAFETY: The manager belongs to this main-thread session and both
        // accuracies are valid Core Location values.
        unsafe {
            self.manager.setDesiredAccuracy(match accuracy {
                DesiredAccuracy::Approximate => kCLLocationAccuracyKilometer,
                DesiredAccuracy::Precise => kCLLocationAccuracyBest,
            });
        }
        Ok(())
    }

    async fn next_fix(&mut self, watch: Option<&Watch>) -> Result<Position, ModuleError> {
        while let Some(event) = self.events.recv().await {
            match event {
                Event::Fix(position) if position.is_valid() => return Ok(position),
                Event::Permission(status) => {
                    if let Some(watch) = watch {
                        watch.observe_permission(status)?;
                    } else {
                        require_authorization(status)?;
                    }
                }
                Event::Error(error) => return Err(error),
                Event::TemporaryFailure if watch.is_none() => {
                    return Err(ModuleError::Failed("Core Location could not determine a position".into()));
                }
                Event::Fix(_) | Event::TemporaryFailure => {}
            }
        }
        Err(ModuleError::Cancelled)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: The manager and delegate are both live on the main thread.
        unsafe {
            self.manager.setDelegate(None);
            self.manager.stopUpdatingLocation();
        }
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements. The ivar is initialized
    // before the delegate is registered or receives callbacks.
    #[unsafe(super(NSObject))]
    #[name = "OctaraLocationDelegate"]
    #[ivars = Sender<Event>]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl CLLocationManagerDelegate for Delegate {
        #[unsafe(method(locationManagerDidChangeAuthorization:))]
        fn authorization_changed(&self, manager: &CLLocationManager) {
            let _ = self.ivars().send(Event::Permission(authorization(manager)));
        }

        #[unsafe(method(locationManager:didUpdateLocations:))]
        fn updated(&self, _manager: &CLLocationManager, locations: &NSArray<CLLocation>) {
            if let Some(location) = locations.lastObject() {
                // SAFETY: The system passed a live CLLocation object.
                let position = unsafe {
                    let coordinate = location.coordinate();
                    Position::new(Coordinates {
                        latitude: coordinate.latitude,
                        longitude: coordinate.longitude,
                        horizontal_accuracy_meters: location.horizontalAccuracy(),
                        unix_time_seconds: location.timestamp().timeIntervalSince1970(),
                    })
                };
                let _ = self.ivars().send(Event::Fix(position));
            }
        }

        #[unsafe(method(locationManager:didFailWithError:))]
        fn failed(&self, _manager: &CLLocationManager, error: &NSError) {
            let event = match CLError(error.code()) {
                CLError::Denied => Event::Error(ModuleError::PermissionDenied),
                CLError::LocationUnknown => Event::TemporaryFailure,
                _ => Event::Error(ModuleError::Failed("Core Location failed to provide a position".into())),
            };
            let _ = self.ivars().send(event);
        }
    }
);

pub(crate) fn status() -> PermissionStatus {
    if MainThreadMarker::new().is_none() {
        return PermissionStatus::Unavailable;
    }
    // SAFETY: Core Location managers are initialized on the main run loop.
    let manager = unsafe { CLLocationManager::new() };
    authorization(&manager)
}

fn authorization(manager: &CLLocationManager) -> PermissionStatus {
    // SAFETY: The manager is live on its creation thread.
    match unsafe { manager.authorizationStatus() } {
        CLAuthorizationStatus::AuthorizedAlways | CLAuthorizationStatus::AuthorizedWhenInUse => PermissionStatus::Granted,
        CLAuthorizationStatus::Denied => PermissionStatus::Denied,
        CLAuthorizationStatus::Restricted => PermissionStatus::Restricted,
        CLAuthorizationStatus::NotDetermined => PermissionStatus::NotDetermined,
        _ => PermissionStatus::Unavailable,
    }
}

fn require_authorization(status: PermissionStatus) -> Result<(), ModuleError> {
    match status {
        PermissionStatus::Granted => Ok(()),
        PermissionStatus::Unavailable => Err(ModuleError::Unavailable),
        _ => Err(ModuleError::PermissionDenied),
    }
}

pub(crate) async fn permission(request: bool) -> Result<PermissionStatus, ModuleError> {
    if !request {
        return Ok(status());
    }
    let mut session = Session::new()?;
    let status = authorization(&session.manager);
    if status != PermissionStatus::NotDetermined {
        return Ok(status);
    }
    // SAFETY: The manager has a live delegate on the main run loop.
    unsafe { session.manager.requestWhenInUseAuthorization() };
    while let Some(event) = session.events.recv().await {
        match event {
            Event::Permission(status) if status != PermissionStatus::NotDetermined => return Ok(status),
            Event::Error(ModuleError::PermissionDenied) => return Ok(PermissionStatus::Denied),
            Event::Error(error) => return Err(error),
            _ => {}
        }
    }
    Err(ModuleError::Cancelled)
}

pub(crate) async fn position(accuracy: DesiredAccuracy) -> Result<Position, ModuleError> {
    let mut session = Session::new()?;
    session.configure(accuracy)?;
    // SAFETY: The manager has a live delegate and authorization was checked.
    unsafe { session.manager.requestLocation() };
    session.next_fix(None).await
}

pub(crate) async fn watch(accuracy: DesiredAccuracy, watch: &Watch) -> Result<(), ModuleError> {
    let mut session = Session::new()?;
    session.configure(accuracy)?;
    // SAFETY: The manager has a live delegate and authorization was checked.
    unsafe { session.manager.startUpdatingLocation() };
    loop {
        watch.publish(session.next_fix(Some(watch)).await?)?;
    }
}
