use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_av_foundation::{
    AVAuthorizationStatus, AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceInput, AVCaptureOutput, AVCaptureSession,
    AVCaptureSessionPreset640x480, AVCaptureVideoDataOutput, AVCaptureVideoDataOutputSampleBufferDelegate, AVMediaTypeVideo,
};
use objc2_core_foundation::CFRetained;
use objc2_core_media::CMSampleBuffer;
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetHeight, CVPixelBufferGetWidth, kCVPixelBufferIOSurfacePropertiesKey,
    kCVPixelBufferMetalCompatibilityKey, kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString};
use std::ptr::NonNull;

use super::*;

pub(super) fn supports(host: HostSurfaceKind) -> bool {
    matches!(host, HostSurfaceKind::MacOs | HostSurfaceKind::Ios)
}

pub(super) fn permission() -> PermissionStatus {
    // SAFETY: AVMediaTypeVideo is a framework constant accepted by the authorization method.
    unsafe {
        let Some(media_type) = AVMediaTypeVideo else { return PermissionStatus::Unavailable };
        match AVCaptureDevice::authorizationStatusForMediaType(media_type) {
            AVAuthorizationStatus::Authorized => PermissionStatus::Granted,
            AVAuthorizationStatus::Denied => PermissionStatus::Denied,
            AVAuthorizationStatus::Restricted => PermissionStatus::Restricted,
            AVAuthorizationStatus::NotDetermined => PermissionStatus::NotDetermined,
            _ => PermissionStatus::Unavailable,
        }
    }
}

pub(super) fn request_permission(complete: impl FnOnce(Result<PermissionStatus>) + Send + 'static) {
    let status = permission();
    if status != PermissionStatus::NotDetermined {
        complete(Ok(status));
        return;
    }
    let complete = Mutex::new(Some(complete));
    let handler = RcBlock::new(move |allowed: Bool| {
        if let Some(complete) = complete.lock().expect("camera permission callback").take() {
            complete(Ok(if allowed.as_bool() { PermissionStatus::Granted } else { permission() }));
        }
    });
    // SAFETY: The checked authorization path has a video media type. AVFoundation
    // copies the completion block and calls it on its own queue.
    unsafe {
        AVCaptureDevice::requestAccessForMediaType_completionHandler(AVMediaTypeVideo.expect("video media type"), &handler);
    }
}

pub(super) fn list_devices(_: CallTicket, cx: &mut ModuleCallCx<'_>) -> Result<()> {
    // SAFETY: AVMediaTypeVideo is an accepted media type. This call lists all cameras,
    // including external device types unknown to older SDKs.
    #[allow(deprecated)]
    let devices = unsafe {
        let media_type = AVMediaTypeVideo.ok_or(ModuleError::Unavailable)?;
        AVCaptureDevice::devicesWithMediaType(media_type)
            .iter()
            .map(|device| CameraDevice { id: device.uniqueID().to_string(), label: device.localizedName().to_string() })
            .collect()
    };
    cx.reply::<ListDevices>(Ok(devices))
}

pub(super) struct Preview {
    stop: mpsc::Sender<()>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Drop for Preview {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub(super) fn start(request: StartPreview, feed: Feed, id: PreviewId) -> Result<Preview> {
    if permission() != PermissionStatus::Granted {
        return Err(ModuleError::PermissionDenied);
    }
    let (stop, stopped) = mpsc::channel();
    let worker = thread::Builder::new()
        .name("octara-camera-preview".into())
        .spawn(move || {
            if let Err(error) = autoreleasepool(|_| capture(request, &feed, id, stopped)) {
                feed.fail(id, error);
            }
        })
        .map_err(|error| ModuleError::Failed(error.to_string()))?;
    Ok(Preview { stop, worker: Some(worker) })
}

fn capture(request: StartPreview, feed: &Feed, id: PreviewId, stopped: mpsc::Receiver<()>) -> Result<()> {
    let queue = DispatchQueue::new("octara.camera.frames", None);
    let delegate = Delegate::new(FrameSink { feed: feed.clone(), id });
    // SAFETY: This worker owns the capture session, only attaches compatible inputs
    // and outputs, and retains the delegate and serial callback queue through shutdown.
    unsafe {
        let video_type = AVMediaTypeVideo.ok_or(ModuleError::Unavailable)?;
        let device = match request.device {
            Some(id) => AVCaptureDevice::deviceWithUniqueID(&NSString::from_str(&id))
                .filter(|device| device.hasMediaType(video_type))
                .ok_or_else(|| ModuleError::InvalidArgs("unknown camera device".into()))?,
            None => AVCaptureDevice::defaultDeviceWithMediaType(video_type).ok_or(ModuleError::Unavailable)?,
        };
        let input = AVCaptureDeviceInput::deviceInputWithDevice_error(&device).map_err(|_| failure())?;
        let session = AVCaptureSession::new();
        let output = AVCaptureVideoDataOutput::new();
        if !session.canAddInput(&input) || !session.canAddOutput(&output) {
            return Err(failure());
        }
        session.addInput(&input);
        session.addOutput(&output);
        if session.canSetSessionPreset(AVCaptureSessionPreset640x480) {
            session.setSessionPreset(AVCaptureSessionPreset640x480);
        }
        // Core Video's documented CFString key is toll-free bridged to NSString.
        let format_key: &NSString = &*(std::ptr::from_ref(kCVPixelBufferPixelFormatTypeKey).cast());
        let surface_key: &NSString = &*(std::ptr::from_ref(kCVPixelBufferIOSurfacePropertiesKey).cast());
        let metal_key: &NSString = &*(std::ptr::from_ref(kCVPixelBufferMetalCompatibilityKey).cast());
        let format = NSNumber::numberWithUnsignedInt(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange);
        let metal = NSNumber::numberWithBool(true);
        let surface = NSDictionary::<NSString, AnyObject>::new();
        let settings = NSDictionary::<NSString, AnyObject>::from_slices(
            &[format_key, surface_key, metal_key],
            &[format.as_ref(), surface.as_ref(), metal.as_ref()],
        );
        output.setVideoSettings(Some(&settings));
        output.setAlwaysDiscardsLateVideoFrames(true);
        output.setSampleBufferDelegate_queue(Some(ProtocolObject::from_ref(&*delegate)), Some(&queue));
        if feed.is_current(id) {
            session.startRunning();
        }
        while session.isRunning() && feed.is_current(id) {
            if stopped.recv_timeout(Duration::from_millis(250)) != Err(mpsc::RecvTimeoutError::Timeout) {
                break;
            }
        }
        let failed = !session.isRunning() && feed.is_current(id);
        session.stopRunning();
        output.setSampleBufferDelegate_queue(None, None);
        queue.exec_sync(|| {});
        if failed { Err(failure()) } else { Ok(()) }
    }
}

fn failure() -> ModuleError {
    ModuleError::Failed("AVFoundation could not run the camera session".into())
}

struct FrameSink {
    feed: Feed,
    id: PreviewId,
}

define_class!(
    // SAFETY: NSObject permits subclassing and the stored frame sink is thread-safe.
    #[unsafe(super(NSObject))]
    #[name = "OctaraCameraPreviewDelegate"]
    #[ivars = FrameSink]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl AVCaptureVideoDataOutputSampleBufferDelegate for Delegate {
        #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
        fn frame(&self, _output: &AVCaptureOutput, sample: &CMSampleBuffer, _connection: &AVCaptureConnection) {
            let FrameSink { feed, id } = self.ivars();
            if !feed.is_current(*id) {
                return;
            }
            // SAFETY: The capture callback owns a live sample with a video image buffer.
            if let Some(buffer) = unsafe { sample.image_buffer() } {
                let _ = feed.frame(*id, ImageSource::External(native_frame(buffer)));
            }
        }
    }
);

impl Delegate {
    fn new(sink: FrameSink) -> Retained<Self> {
        let delegate = Self::alloc().set_ivars(sink);
        // SAFETY: The allocated, initialized ivars belong to an NSObject subclass.
        unsafe { msg_send![super(delegate), init] }
    }
}

fn native_frame(buffer: CFRetained<CVPixelBuffer>) -> octara::ExternalTextureHandle {
    let dimensions = (CVPixelBufferGetWidth(&buffer) as u32, CVPixelBufferGetHeight(&buffer) as u32);
    let raw = CFRetained::into_raw(buffer);
    unsafe fn release(raw: NonNull<std::ffi::c_void>) {
        // SAFETY: This callback owns exactly the reference transferred by native_frame.
        drop(unsafe { CFRetained::<CVPixelBuffer>::from_raw(raw.cast()) });
    }
    // SAFETY: The AVFoundation callback transfers the retained immutable capture frame.
    let owner = unsafe { octara::CoreVideoFrame::from_retained(raw.cast(), release) };
    octara::ExternalTextureHandle::new(octara::ExternalTextureKind::CoreVideo, dimensions, owner)
}
