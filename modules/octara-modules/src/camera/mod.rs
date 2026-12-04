//! Camera authorization, device discovery, and live preview.
//!
//! Register [module] and read the root [CameraHandle] in a view. Request
//! permission before starting a preview and stop the stream when it is no
//! longer needed. Camera frames are kept in memory and excluded from traces.

use std::any::Any;
use std::sync::{Arc, Mutex};

use octara::module::{
    CallTicket, HostLifecycleEvent, HostSurfaceKind, ModuleCall, ModuleCallCx, ModuleDispatcher, ModuleError, ModuleEvent, ModuleId,
    ModuleInstallCx, ModuleLifecycleCx, OctaraModule, PermissionStatus,
};
use octara::{ImageSource, ReadSignal, Signal};

#[cfg_attr(all(feature = "platform", any(target_os = "macos", target_os = "ios")), path = "apple.rs")]
#[cfg_attr(all(feature = "platform", target_os = "linux"), path = "linux.rs")]
#[cfg_attr(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"), path = "web.rs")]
mod platform;

#[cfg(test)]
mod tests;

pub const ID: ModuleId = ModuleId("octara.camera");

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CameraDevice {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CameraPermission {
    Status(PermissionStatus),
    Requesting,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreviewId(u64);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PreviewState {
    #[default]
    Idle,
    Starting(PreviewId),
    Streaming {
        id: PreviewId,
        frame: ImageSource,
        /// Advances even when a producer updates the same image in place.
        sequence: u64,
    },
    Failed {
        id: PreviewId,
        error: ModuleError,
    },
}

impl PreviewState {
    fn id(&self) -> Option<PreviewId> {
        match self {
            Self::Idle => None,
            Self::Starting(id) | Self::Streaming { id, .. } | Self::Failed { id, .. } => Some(*id),
        }
    }

    pub fn frame(&self) -> Option<&ImageSource> {
        match self {
            Self::Streaming { frame, .. } => Some(frame),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CameraStatus {
    pub permission: CameraPermission,
    pub preview: PreviewState,
}

#[derive(Clone, Copy)]
pub struct CameraHandle(ReadSignal<CameraStatus>);

impl CameraHandle {
    pub fn status(self) -> ReadSignal<CameraStatus> {
        self.0
    }
}

/// The current authorization state, including an in-progress system prompt.
pub struct GetPermission;

/// Ask the active host for camera authorization.
pub struct RequestPermission;

/// Enumerate the camera devices visible to the host.
pub struct ListDevices;

/// Start a preview on the default camera or the given device ID. Observe
/// [CameraHandle] for frames and asynchronous startup errors.
#[derive(Default)]
pub struct StartPreview {
    pub device: Option<String>,
}

/// Release the specified camera session and clear the preview image.
pub struct StopPreview(pub PreviewId);

macro_rules! call {
    ($name:ident, $method:literal, $output:ty) => {
        impl ModuleCall for $name {
            const MODULE: ModuleId = ID;
            const METHOD: &'static str = $method;
            const SENSITIVE: bool = true;
            type Output = $output;
        }
    };
}

call!(GetPermission, "get_permission", CameraPermission);
call!(RequestPermission, "request_permission", PermissionStatus);
call!(ListDevices, "list_devices", Vec<CameraDevice>);
call!(StartPreview, "start_preview", PreviewId);
call!(StopPreview, "stop_preview", ());

/// One ingress notification covers the latest authorization and preview values.
#[derive(Clone)]
struct Changed;

impl ModuleEvent for Changed {
    const MODULE: ModuleId = ID;
    const EVENT: &'static str = "camera_changed";
    const SENSITIVE: bool = true;
}

#[derive(Clone)]
struct Feed(Arc<Mutex<FeedState>>);

struct FeedState {
    status: CameraStatus,
    generation: u64,
    pending: bool,
    dispatcher: Option<ModuleDispatcher>,
    closed: bool,
}

impl Feed {
    fn new(permission: PermissionStatus) -> Self {
        Self(Arc::new(Mutex::new(FeedState {
            status: CameraStatus { permission: CameraPermission::Status(permission), preview: PreviewState::Idle },
            generation: 0,
            pending: false,
            dispatcher: None,
            closed: false,
        })))
    }

    fn install(&self, cx: &mut ModuleInstallCx<'_>) -> Signal<CameraStatus> {
        let initial = {
            let mut feed = self.0.lock().expect("camera feed");
            feed.dispatcher = Some(cx.dispatcher());
            feed.status.clone()
        };
        let build = cx.build();
        let signal = build.signal(initial);
        build.provide_env::<CameraHandleKey>(CameraHandle(signal.read_only()));
        let feed = self.clone();
        build.on_module_event::<Changed>(move |write, _| {
            let status = {
                let mut feed = feed.0.lock().expect("camera feed");
                feed.pending = false;
                feed.status.clone()
            };
            write.set(signal, status);
        });
        signal
    }

    fn status(&self) -> CameraStatus {
        self.0.lock().expect("camera feed").status.clone()
    }

    fn update<T>(&self, change: impl FnOnce(&mut FeedState) -> Result<T, ModuleError>) -> Result<T, ModuleError> {
        let mut feed = self.0.lock().expect("camera feed");
        if feed.closed {
            return Err(ModuleError::Cancelled);
        }
        let result = change(&mut feed)?;
        if !feed.pending
            && let Some(dispatcher) = &feed.dispatcher
        {
            feed.pending = dispatcher.emit(Changed).is_ok();
        }
        Ok(result)
    }

    fn permission(&self) -> CameraPermission {
        self.0.lock().expect("camera feed").status.permission
    }

    fn finish_permission(&self, status: PermissionStatus) -> Result<(), ModuleError> {
        self.update(|feed| {
            feed.status.permission = CameraPermission::Status(status);
            Ok(())
        })
    }

    fn begin_preview(&self) -> Result<PreviewId, ModuleError> {
        self.update(|feed| {
            match feed.status.permission {
                CameraPermission::Status(PermissionStatus::Granted) => {}
                CameraPermission::Requesting => return Err(ModuleError::Busy),
                CameraPermission::Status(PermissionStatus::Unavailable) => return Err(ModuleError::Unavailable),
                _ => return Err(ModuleError::PermissionDenied),
            }
            if matches!(feed.status.preview, PreviewState::Starting(_) | PreviewState::Streaming { .. }) {
                return Err(ModuleError::Busy);
            }
            feed.generation = feed.generation.checked_add(1).expect("camera session identities exhausted");
            let id = PreviewId(feed.generation);
            feed.status.preview = PreviewState::Starting(id);
            Ok(id)
        })
    }

    #[cfg(all(
        feature = "platform",
        any(target_os = "macos", target_os = "ios", target_os = "linux", all(target_arch = "wasm32", target_os = "unknown"))
    ))]
    fn is_current(&self, id: PreviewId) -> bool {
        let feed = self.0.lock().expect("camera feed");
        matches!(feed.status.preview, PreviewState::Starting(active) | PreviewState::Streaming { id: active, .. } if active == id)
            && !feed.closed
    }

    fn frame(&self, id: PreviewId, frame: ImageSource) -> Result<(), ModuleError> {
        self.replace_frame(id, |_| frame)
    }

    #[cfg(any(
        all(test, not(target_arch = "wasm32")),
        all(feature = "platform", any(target_os = "linux", all(target_arch = "wasm32", target_os = "unknown")))
    ))]
    fn rgba(&self, id: PreviewId, width: u32, height: u32, pixels: impl Into<Arc<[u8]>>) -> Result<(), ModuleError> {
        self.replace_frame(id, |previous| {
            if let Some(ImageSource::Pixels(image)) = previous {
                image.set(width, height, pixels);
                ImageSource::Pixels(image.clone())
            } else {
                ImageSource::Pixels(octara::Image::rgba(width, height, pixels))
            }
        })
    }

    fn replace_frame(&self, id: PreviewId, frame: impl FnOnce(Option<&ImageSource>) -> ImageSource) -> Result<(), ModuleError> {
        self.update(|feed| {
            let (previous, sequence) = match &feed.status.preview {
                PreviewState::Starting(active) if *active == id => (None, 1),
                PreviewState::Streaming { id: active, frame, sequence } if *active == id => (Some(frame), sequence.saturating_add(1)),
                _ => return Err(ModuleError::Cancelled),
            };
            feed.status.preview = PreviewState::Streaming { id, frame: frame(previous), sequence };
            Ok(())
        })
    }

    fn fail(&self, id: PreviewId, error: ModuleError) {
        let _ = self.update(|feed| {
            if feed.status.preview.id() != Some(id) {
                return Err(ModuleError::Cancelled);
            }
            if error == ModuleError::PermissionDenied {
                feed.status.permission = CameraPermission::Status(PermissionStatus::Denied);
            }
            feed.status.preview = PreviewState::Failed { id, error };
            Ok(())
        });
    }

    fn stop(&self, id: Option<PreviewId>) -> Result<(), ModuleError> {
        self.update(|feed| {
            if let Some(id) = id
                && feed.status.preview.id() != Some(id)
            {
                return Err(ModuleError::Cancelled);
            }
            feed.status.preview = PreviewState::Idle;
            Ok(())
        })
    }

    fn close(&self) {
        let mut feed = self.0.lock().expect("camera feed");
        feed.closed = true;
        feed.dispatcher = None;
        feed.status.preview = PreviewState::Idle;
    }
}

/// Use the camera backend for the running host.
pub fn module() -> impl OctaraModule {
    CameraModule { platform: false, mock: None, feed: Feed::new(PermissionStatus::Unavailable), preview: None, status: None }
}

/// A pure Rust camera with an explicitly configurable permission response and
/// deterministic frame injection.
pub fn mock() -> MockCamera {
    MockCamera::new(vec![CameraDevice { id: "mock-camera".into(), label: "Mock camera".into() }], PermissionStatus::Granted)
}

pub struct MockCamera(CameraModule);

#[derive(Clone)]
pub struct MockCameraControl(Feed);

impl MockCamera {
    pub fn new(devices: Vec<CameraDevice>, request_result: PermissionStatus) -> Self {
        Self(CameraModule {
            platform: false,
            mock: Some((devices, request_result)),
            feed: Feed::new(PermissionStatus::NotDetermined),
            preview: None,
            status: None,
        })
    }

    pub fn control(&self) -> MockCameraControl {
        MockCameraControl(self.0.feed.clone())
    }
}

impl MockCameraControl {
    pub fn frame(&self, id: PreviewId, frame: ImageSource) -> Result<(), ModuleError> {
        self.0.frame(id, frame)
    }
}

struct CameraModule {
    platform: bool,
    mock: Option<(Vec<CameraDevice>, PermissionStatus)>,
    feed: Feed,
    preview: Option<platform::Preview>,
    status: Option<Signal<CameraStatus>>,
}

impl CameraModule {
    fn request_permission(&self, ticket: CallTicket, cx: &mut ModuleCallCx<'_>) -> Result<(), ModuleError> {
        if let Some((_, result)) = &self.mock {
            self.feed.finish_permission(*result)?;
            return cx.reply::<RequestPermission>(Ok(*result));
        }
        if !self.platform {
            return Err(ModuleError::Unavailable);
        }
        if self.feed.permission() == CameraPermission::Requesting {
            return Err(ModuleError::Busy);
        }
        self.feed.update(|feed| {
            feed.status.permission = CameraPermission::Requesting;
            Ok(())
        })?;
        let feed = self.feed.clone();
        let dispatcher = cx.dispatcher();
        platform::request_permission(move |result| {
            let status = match &result {
                Ok(status) => *status,
                Err(ModuleError::PermissionDenied) => PermissionStatus::Denied,
                Err(ModuleError::Unavailable) => PermissionStatus::Unavailable,
                Err(_) => PermissionStatus::NotDetermined,
            };
            let _ = feed.finish_permission(status);
            let _ = dispatcher.resolve::<RequestPermission>(ticket, result);
        });
        Ok(())
    }

    fn start(&mut self, request: StartPreview) -> Result<PreviewId, ModuleError> {
        if let Some((devices, _)) = &self.mock
            && request.device.as_ref().is_some_and(|id| !devices.iter().any(|device| &device.id == id))
        {
            return Err(ModuleError::InvalidArgs("unknown camera device".into()));
        }
        let id = self.feed.begin_preview()?;
        if self.platform {
            self.preview = None;
            match platform::start(request, self.feed.clone(), id) {
                Ok(preview) => self.preview = Some(preview),
                Err(error) => {
                    self.feed.fail(id, error.clone());
                    return Err(error);
                }
            }
        }
        Ok(id)
    }

    fn stop(&mut self, id: Option<PreviewId>) -> Result<(), ModuleError> {
        let result = self.feed.stop(id);
        if result != Err(ModuleError::Cancelled) {
            self.preview = None;
        }
        result
    }
}

impl OctaraModule for CameraModule {
    fn id(&self) -> ModuleId {
        ID
    }

    fn install(&mut self, cx: &mut ModuleInstallCx<'_>) -> Result<(), ModuleError> {
        self.platform = self.mock.is_none() && platform::supports(cx.host_kind());
        if self.platform {
            self.feed.finish_permission(platform::permission())?;
        }
        self.status = Some(self.feed.install(cx));
        Ok(())
    }

    fn call(&mut self, ticket: CallTicket, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
        match cx.method() {
            GetPermission::METHOD => {
                let result = cx.downcast::<GetPermission>(request).map(|_| self.feed.permission());
                let _ = cx.reply::<GetPermission>(result);
            }
            RequestPermission::METHOD => {
                if let Err(error) = cx.downcast::<RequestPermission>(request).and_then(|_| self.request_permission(ticket, cx)) {
                    let _ = cx.reply::<RequestPermission>(Err(error));
                }
            }
            ListDevices::METHOD => {
                let result = cx.downcast::<ListDevices>(request).and_then(|_| {
                    if let Some((devices, _)) = &self.mock {
                        cx.reply::<ListDevices>(Ok(devices.clone()))
                    } else if self.platform {
                        platform::list_devices(ticket, cx)
                    } else {
                        Err(ModuleError::Unavailable)
                    }
                });
                if let Err(error) = result {
                    let _ = cx.reply::<ListDevices>(Err(error));
                }
            }
            StartPreview::METHOD => {
                let result = cx.downcast::<StartPreview>(request).and_then(|request| self.start(request));
                let _ = cx.reply::<StartPreview>(result);
            }
            StopPreview::METHOD => {
                let result = cx.downcast::<StopPreview>(request).and_then(|request| self.stop(Some(request.0)));
                let _ = cx.reply::<StopPreview>(result);
            }
            _ => {
                let _ = cx.reply_erased(Err(ModuleError::InvalidArgs("unknown camera call".into())));
            }
        }
    }

    fn on_lifecycle(&mut self, event: &HostLifecycleEvent, cx: &mut ModuleLifecycleCx<'_>) {
        match event {
            HostLifecycleEvent::AppBackground | HostLifecycleEvent::WillTerminate => {
                let _ = self.stop(None);
                if let Some(status) = self.status {
                    cx.write().set(status, self.feed.status());
                }
            }
            HostLifecycleEvent::AppForeground if self.platform && self.feed.permission() != CameraPermission::Requesting => {
                let permission = platform::permission();
                if permission != PermissionStatus::NotDetermined {
                    let _ = self.feed.finish_permission(permission);
                }
            }
            _ => {}
        }
    }

    fn shutdown(&mut self) {
        self.feed.close();
        self.preview = None;
    }
}

impl Drop for CameraModule {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl OctaraModule for MockCamera {
    fn id(&self) -> ModuleId {
        ID
    }

    fn install(&mut self, cx: &mut ModuleInstallCx<'_>) -> Result<(), ModuleError> {
        self.0.install(cx)
    }

    fn call(&mut self, ticket: CallTicket, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
        self.0.call(ticket, request, cx);
    }

    fn on_lifecycle(&mut self, event: &HostLifecycleEvent, cx: &mut ModuleLifecycleCx<'_>) {
        self.0.on_lifecycle(event, cx);
    }

    fn shutdown(&mut self) {
        self.0.shutdown();
    }
}

type Result<T, E = ModuleError> = std::result::Result<T, E>;

pub struct CameraHandleKey;
impl octara::EnvKey for CameraHandleKey {
    type Value = CameraHandle;
}
