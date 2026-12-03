use std::sync::atomic::{AtomicBool, Ordering};

use js_sys::{Array, Float32Array, Function, Promise, Reflect};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{
    AbortController, AbortSignal, AudioContext, AudioScheduledSourceNode, AudioWorkletNode, AudioWorkletNodeOptions, Blob, BlobPropertyBag,
    ChannelCountMode, ConstrainDomStringParameters, MediaDeviceInfo, MediaDeviceKind, MediaDevices, MediaStream, MediaStreamConstraints,
    MediaStreamTrack, MediaTrackConstraints, MessageEvent, Url, Window,
};

use super::*;

pub(super) fn supports(host: HostSurfaceKind) -> bool {
    host == HostSurfaceKind::Web && web_sys::window().is_some()
}

pub(super) fn list_devices(ticket: CallTicket, cx: &mut ModuleCallCx<'_>) -> Result<()> {
    let devices = JsFuture::from(media_devices()?.enumerate_devices().map_err(browser_error)?);
    cx.run_async::<ListDevices, _>(ticket, move |_| async move {
        let entries = devices.await.map_err(browser_error)?.dyn_into::<Array>().map_err(browser_error)?;
        Ok(entries
            .iter()
            .filter_map(|value| {
                let device = value.dyn_into::<MediaDeviceInfo>().ok()?;
                let kind = match device.kind() {
                    MediaDeviceKind::Audioinput => DeviceKind::Input,
                    MediaDeviceKind::Audiooutput => DeviceKind::Output,
                    _ => return None,
                };
                Some(AudioDevice { id: device.device_id(), label: device.label(), kind })
            })
            .collect())
    })
}

pub(super) struct Session(AbortController);

impl Drop for Session {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(super) fn start(job: Job, feed: Feed, id: SessionId) -> Result<Session> {
    let abort = AbortController::new().map_err(browser_error)?;
    let signal = abort.signal();
    let context = Context(AudioContext::new().map_err(browser_error)?);
    // Resume and request browser permissions from the originating interaction.
    let resumed = JsFuture::from(context.0.resume().map_err(browser_error)?);
    let pending = match &job {
        Job::Playback(play) => output_route(&context.0, play.device.as_deref())?,
        Job::Recording(record, _) => Some(open(record.device.as_deref())?),
    }
    .map(JsFuture::from);
    spawn_local(async move {
        let result = playback_or_record(job, context, resumed, pending, signal, &feed, id).await;
        feed.end(id, result);
    });
    Ok(Session(abort))
}

struct Context(AudioContext);

impl Drop for Context {
    fn drop(&mut self) {
        close_context(&self.0);
    }
}

struct Stream(MediaStream);

impl Drop for Stream {
    fn drop(&mut self) {
        stop_tracks(&self.0);
    }
}

async fn playback_or_record(
    job: Job,
    context: Context,
    resumed: JsFuture,
    pending: Option<JsFuture>,
    signal: AbortSignal,
    feed: &Feed,
    id: SessionId,
) -> Result<()> {
    if signal.aborted() {
        close_context(&context.0);
        if !matches!(job, Job::Recording(..)) {
            return Err(ModuleError::Cancelled);
        }
    }
    let window = web_sys::window().ok_or(ModuleError::Unavailable)?;
    let audio = context.0.clone();
    let close = Closure::<dyn FnMut()>::new(move || close_context(&audio));
    signal.add_event_listener_with_callback("abort", close.as_ref().unchecked_ref()).map_err(browser_error)?;
    let result = match job {
        Job::Playback(play) => playback(&window, &context.0, resumed, pending, play.pcm, feed, id).await,
        Job::Recording(_, capture) => {
            recording(&window, &context.0, resumed, pending.expect("microphone promise"), &signal, capture, feed, id).await
        }
    };
    let _ = signal.remove_event_listener_with_callback("abort", close.as_ref().unchecked_ref());
    result
}

async fn playback(
    window: &Window,
    context: &AudioContext,
    resumed: JsFuture,
    sink: Option<JsFuture>,
    pcm: AudioPcm,
    feed: &Feed,
    id: SessionId,
) -> Result<()> {
    resumed.await.map_err(browser_error)?;
    if let Some(sink) = sink {
        sink.await.map_err(browser_error)?;
    }
    if !feed.is_active(id) {
        return Err(ModuleError::Cancelled);
    }
    let channels = usize::from(pcm.channels());
    let frames = u32::try_from(pcm.samples().len() / channels)
        .map_err(|_| ModuleError::InvalidArgs("playback PCM exceeds browser limits".into()))?;
    let buffer = context.create_buffer(u32::from(pcm.channels()), frames, pcm.sample_rate() as f32).map_err(browser_error)?;
    let mut plane = vec![0.0; frames as usize];
    for channel in 0..channels {
        for (sample, frame) in plane.iter_mut().zip(pcm.samples().chunks_exact(channels)) {
            *sample = frame[channel];
        }
        buffer.copy_to_channel(&plane, channel as i32).map_err(browser_error)?;
    }
    let source = context.create_buffer_source().map_err(browser_error)?;
    let analyser = context.create_analyser().map_err(browser_error)?;
    source.set_buffer(Some(&buffer));
    source.connect_with_audio_node(&analyser).map_err(browser_error)?;
    analyser.connect_with_audio_node(&context.destination()).map_err(browser_error)?;
    let finished = Arc::new(AtomicBool::new(false));
    let flag = finished.clone();
    let ended = Closure::<dyn FnMut()>::new(move || flag.store(true, Ordering::Release));
    let scheduled: &AudioScheduledSourceNode = &source;
    scheduled.set_onended(Some(ended.as_ref().unchecked_ref()));
    let mut samples = vec![0.0; analyser.fft_size() as usize];
    let result = async {
        scheduled.start().map_err(browser_error)?;
        feed.running(id);
        while feed.is_active(id) && !finished.load(Ordering::Acquire) {
            analyser.get_float_time_domain_data(&mut samples);
            feed.meter(id, samples.iter().copied());
            tick(window).await?;
        }
        Ok(())
    }
    .await;
    scheduled.set_onended(None);
    result
}

#[allow(clippy::too_many_arguments)]
async fn recording(
    window: &Window,
    context: &AudioContext,
    resumed: JsFuture,
    permission: JsFuture,
    signal: &AbortSignal,
    capture: Capture,
    feed: &Feed,
    id: SessionId,
) -> Result<()> {
    let stream = Stream(permission.await.map_err(browser_error)?.dyn_into().map_err(browser_error)?);
    if signal.aborted() {
        return Err(ModuleError::Cancelled);
    }
    let tracks = stream.0.clone();
    let stop = Closure::<dyn FnMut()>::new(move || stop_tracks(&tracks));
    signal.add_event_listener_with_callback("abort", stop.as_ref().unchecked_ref()).map_err(browser_error)?;
    let result = capture_samples(window, context, resumed, &stream.0, capture, feed, id).await;
    let _ = signal.remove_event_listener_with_callback("abort", stop.as_ref().unchecked_ref());
    result
}

async fn capture_samples(
    window: &Window,
    context: &AudioContext,
    resumed: JsFuture,
    stream: &MediaStream,
    capture: Capture,
    feed: &Feed,
    id: SessionId,
) -> Result<()> {
    resumed.await.map_err(browser_error)?;
    load_capture_processor(context).await?;
    if !feed.is_active(id) {
        return Err(ModuleError::Cancelled);
    }
    let input = context.create_media_stream_source(stream).map_err(browser_error)?;
    let options = AudioWorkletNodeOptions::new();
    options.set_channel_count(1);
    options.set_channel_count_mode(ChannelCountMode::Explicit);
    let processor = AudioWorkletNode::new_with_options(context, "octara-pcm-capture", &options).map_err(browser_error)?;
    let port = processor.port().map_err(browser_error)?;
    input.connect_with_audio_node(&processor).map_err(browser_error)?;
    processor.connect_with_audio_node(&context.destination()).map_err(browser_error)?;
    let rate = context.sample_rate().round() as u32;
    capture.push(rate, 1, &[])?;
    let levels = feed.clone();
    let process = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
        if !levels.is_active(id) {
            return;
        }
        if let Ok(samples) = event.data().dyn_into::<Float32Array>() {
            let samples = samples.to_vec();
            match capture.push(rate, 1, &samples) {
                Ok(()) => levels.meter(id, samples),
                Err(error) => levels.end(id, Err(error)),
            }
        }
    });
    let status = feed.clone();
    let failed = Closure::<dyn FnMut()>::new(move || {
        status.end(id, Err(ModuleError::Failed("the microphone processor failed".into())));
    });
    port.set_onmessage(Some(process.as_ref().unchecked_ref()));
    processor.set_onprocessorerror(Some(failed.as_ref().unchecked_ref()));
    feed.running(id);
    let result = async {
        while feed.is_active(id) {
            if !stream.active() {
                return Err(ModuleError::Failed("the microphone stream ended".into()));
            }
            tick(window).await?;
        }
        Ok(())
    }
    .await;
    port.set_onmessage(None);
    port.close();
    processor.set_onprocessorerror(None);
    result
}

async fn load_capture_processor(context: &AudioContext) -> Result<()> {
    let worklet = context.audio_worklet().map_err(browser_error)?;
    let parts = Array::of1(&JsValue::from_str(include_str!("capture.worklet.js")));
    let options = BlobPropertyBag::new();
    options.set_type("text/javascript");
    let module = Blob::new_with_str_sequence_and_options(&parts, &options).map_err(browser_error)?;
    let url = Url::create_object_url_with_blob(&module).map_err(browser_error)?;
    let result = match worklet.add_module(&url) {
        Ok(loaded) => JsFuture::from(loaded).await.map(|_| ()),
        Err(error) => Err(error),
    };
    let _ = Url::revoke_object_url(&url);
    result.map_err(browser_error)
}

fn media_devices() -> Result<MediaDevices> {
    let window = web_sys::window().filter(Window::is_secure_context).ok_or(ModuleError::Unavailable)?;
    window.navigator().media_devices().map_err(browser_error)
}

fn open(device: Option<&str>) -> Result<Promise> {
    let constraints = MediaStreamConstraints::new();
    if let Some(device) = device.filter(|id| !id.is_empty()) {
        let exact = ConstrainDomStringParameters::new();
        exact.set_exact_str(device);
        let track = MediaTrackConstraints::new();
        track.set_device_id_constrain_dom_string_parameters(&exact);
        constraints.set_audio_media_track_constraints(&track);
    } else {
        constraints.set_audio_bool(true);
    }
    media_devices()?.get_user_media_with_constraints(&constraints).map_err(browser_error)
}

fn output_route(context: &AudioContext, device: Option<&str>) -> Result<Option<Promise>> {
    let Some(device) = device.filter(|id| !matches!(*id, "" | "default")) else { return Ok(None) };
    let method =
        Reflect::get(context, &"setSinkId".into()).map_err(browser_error)?.dyn_into::<Function>().map_err(|_| ModuleError::Unavailable)?;
    let promise = method.call1(context, &device.into()).map_err(browser_error)?.dyn_into().map_err(browser_error)?;
    Ok(Some(promise))
}

fn close_context(context: &AudioContext) {
    if context.state() != web_sys::AudioContextState::Closed
        && let Ok(closed) = context.close()
    {
        spawn_local(async move {
            let _ = JsFuture::from(closed).await;
        });
    }
}

fn stop_tracks(stream: &MediaStream) {
    for track in stream.get_tracks().iter().filter_map(|track| track.dyn_into::<MediaStreamTrack>().ok()) {
        track.stop();
    }
}

async fn tick(window: &Window) -> Result<()> {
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
        Some("OverconstrainedError") => ModuleError::InvalidArgs("audio constraints could not be met".into()),
        Some("AbortError") => ModuleError::Cancelled,
        _ => ModuleError::Failed("the browser could not open the audio session".into()),
    }
}
