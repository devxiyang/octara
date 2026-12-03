use js_sys::{Array, Promise, Reflect};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{
    AbortController, AbortSignal, CanvasRenderingContext2d, ConstrainDomStringParameters, HtmlCanvasElement, HtmlVideoElement,
    MediaDeviceInfo, MediaDeviceKind, MediaDevices, MediaStream, MediaStreamConstraints, MediaStreamTrack, MediaTrackConstraints, Window,
};

use super::*;

pub(super) fn supports(host: HostSurfaceKind) -> bool {
    host == HostSurfaceKind::Web && media_devices().is_ok()
}

pub(super) fn permission() -> PermissionStatus {
    PermissionStatus::NotDetermined
}

pub(super) fn request_permission(complete: impl FnOnce(Result<PermissionStatus>) + Send + 'static) {
    match open(None) {
        Ok(pending) => spawn_local(async move {
            let result = match stream(pending).await {
                Ok(stream) => {
                    stop_tracks(&stream);
                    Ok(PermissionStatus::Granted)
                }
                Err(ModuleError::PermissionDenied) => Ok(PermissionStatus::Denied),
                Err(error) => Err(error),
            };
            complete(result);
        }),
        Err(error) => complete(Err(error)),
    }
}

pub(super) fn list_devices(ticket: CallTicket, cx: &mut ModuleCallCx<'_>) -> Result<()> {
    let pending = JsFuture::from(media_devices()?.enumerate_devices().map_err(browser_error)?);
    cx.run_async::<ListDevices, _>(ticket, move |_| async move {
        let devices = pending.await.map_err(browser_error)?.dyn_into::<Array>().map_err(browser_error)?;
        Ok(devices
            .iter()
            .filter_map(|value| {
                let device = value.dyn_into::<MediaDeviceInfo>().ok()?;
                (device.kind() == MediaDeviceKind::Videoinput).then(|| CameraDevice { id: device.device_id(), label: device.label() })
            })
            .collect())
    })
}

fn media_devices() -> Result<MediaDevices> {
    let window = web_sys::window().filter(Window::is_secure_context).ok_or(ModuleError::Unavailable)?;
    window.navigator().media_devices().map_err(browser_error)
}

fn open(device: Option<&str>) -> Result<Promise> {
    let constraints = MediaStreamConstraints::new();
    if let Some(device) = device {
        let exact = ConstrainDomStringParameters::new();
        exact.set_exact_str(device);
        let track = MediaTrackConstraints::new();
        track.set_device_id_constrain_dom_string_parameters(&exact);
        constraints.set_video_media_track_constraints(&track);
    } else {
        constraints.set_video_bool(true);
    }
    media_devices()?.get_user_media_with_constraints(&constraints).map_err(browser_error)
}

async fn stream(pending: Promise) -> Result<MediaStream> {
    JsFuture::from(pending).await.map_err(browser_error)?.dyn_into().map_err(browser_error)
}

fn stop_tracks(stream: &MediaStream) {
    for track in stream.get_tracks().iter().filter_map(|value| value.dyn_into::<MediaStreamTrack>().ok()) {
        track.stop();
    }
}

pub(super) struct Preview(AbortController);

impl Drop for Preview {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(super) fn start(request: StartPreview, feed: Feed, id: PreviewId) -> Result<Preview> {
    let abort = AbortController::new().map_err(browser_error)?;
    let signal = abort.signal();
    // Start the browser operation while still handling the originating call.
    let pending = open(request.device.as_deref())?;
    spawn_local(async move {
        if let Err(error) = capture(pending, signal, &feed, id).await {
            feed.fail(id, error);
        }
    });
    Ok(Preview(abort))
}

struct LiveStream {
    stream: MediaStream,
    signal: AbortSignal,
    stop: Closure<dyn FnMut()>,
}

impl LiveStream {
    fn new(stream: MediaStream, signal: AbortSignal) -> Result<Self> {
        let tracks = stream.clone();
        let stop = Closure::new(move || stop_tracks(&tracks));
        let live = Self { stream, signal, stop };
        if live.signal.aborted() {
            return Err(ModuleError::Cancelled);
        }
        live.signal.add_event_listener_with_callback("abort", live.stop.as_ref().unchecked_ref()).map_err(browser_error)?;
        Ok(live)
    }
}

impl Drop for LiveStream {
    fn drop(&mut self) {
        let _ = self.signal.remove_event_listener_with_callback("abort", self.stop.as_ref().unchecked_ref());
        stop_tracks(&self.stream);
    }
}

async fn capture(pending: Promise, signal: AbortSignal, feed: &Feed, id: PreviewId) -> Result<()> {
    let live = LiveStream::new(stream(pending).await?, signal)?;
    let window = web_sys::window().ok_or(ModuleError::Unavailable)?;
    let document = window.document().ok_or(ModuleError::Unavailable)?;
    let video: HtmlVideoElement =
        document.create_element("video").map_err(browser_error)?.dyn_into().map_err(|_| ModuleError::Unavailable)?;
    let canvas: HtmlCanvasElement =
        document.create_element("canvas").map_err(browser_error)?.dyn_into().map_err(|_| ModuleError::Unavailable)?;
    let context: CanvasRenderingContext2d = canvas
        .get_context("2d")
        .map_err(browser_error)?
        .ok_or(ModuleError::Unavailable)?
        .dyn_into()
        .map_err(|_| ModuleError::Unavailable)?;
    video.set_muted(true);
    video.set_attribute("playsinline", "").map_err(browser_error)?;
    video.set_src_object(Some(&live.stream));
    JsFuture::from(video.play().map_err(browser_error)?).await.map_err(browser_error)?;
    let mut previous = None;
    while feed.is_current(id) && !live.signal.aborted() {
        if !live.stream.active() {
            return Err(ModuleError::Failed("the camera stream ended".into()));
        }
        let time = video.current_time();
        let (source_width, source_height) = (video.video_width(), video.video_height());
        if source_width != 0 && source_height != 0 && previous != Some(time) {
            previous = Some(time);
            let scale = (640.0 / f64::from(source_width)).min(480.0 / f64::from(source_height)).min(1.0);
            let width = (f64::from(source_width) * scale).round() as u32;
            let width = width.max(1);
            let height = (f64::from(source_height) * scale).round() as u32;
            let height = height.max(1);
            if (canvas.width(), canvas.height()) != (width, height) {
                canvas.set_width(width);
                canvas.set_height(height);
            }
            let (w, h) = (f64::from(width), f64::from(height));
            context.draw_image_with_html_video_element_and_dw_and_dh(&video, 0.0, 0.0, w, h).map_err(browser_error)?;
            let pixels = context
                .get_image_data(
                    0_i16.into(),
                    0_i16.into(),
                    width.try_into().map_err(|_| ModuleError::Unavailable)?,
                    height.try_into().map_err(|_| ModuleError::Unavailable)?,
                )
                .map_err(browser_error)?
                .data()
                .0;
            feed.rgba(id, width, height, pixels)?;
        }
        wait_for_frame(&window).await?;
    }
    video.set_src_object(None);
    Ok(())
}

async fn wait_for_frame(window: &Window) -> Result<()> {
    let pending = Promise::new(&mut |resolve, reject| {
        if let Err(error) = window.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, 33) {
            let _ = reject.call1(&JsValue::UNDEFINED, &error);
        }
    });
    JsFuture::from(pending).await.map(|_| ()).map_err(browser_error)
}

fn browser_error(value: JsValue) -> ModuleError {
    match Reflect::get(&value, &"name".into()).ok().and_then(|name| name.as_string()).as_deref() {
        Some("NotAllowedError" | "SecurityError") => ModuleError::PermissionDenied,
        Some("NotFoundError" | "NotSupportedError") => ModuleError::Unavailable,
        Some("OverconstrainedError") => ModuleError::InvalidArgs("camera constraints could not be met".into()),
        Some("AbortError") => ModuleError::Cancelled,
        _ => ModuleError::Failed("the browser could not access the camera".into()),
    }
}
