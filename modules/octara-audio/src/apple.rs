use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use block2::RcBlock;
use objc2::AnyThread;
use objc2::rc::autoreleasepool;
use objc2::runtime::Bool;
use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
use objc2_avf_audio::{
    AVAudioEngine, AVAudioFormat, AVAudioNode, AVAudioPCMBuffer, AVAudioPlayerNode, AVAudioPlayerNodeBufferOptions,
    AVAudioPlayerNodeCompletionCallbackType, AVAudioTime,
};

use super::*;

#[cfg_attr(target_os = "macos", path = "apple/macos.rs")]
#[cfg_attr(target_os = "ios", path = "apple/ios.rs")]
mod device;

pub(super) fn supports(host: HostSurfaceKind) -> bool {
    matches!(host, HostSurfaceKind::MacOs | HostSurfaceKind::Ios)
}

pub(super) fn list_devices(_: CallTicket, cx: &mut ModuleCallCx<'_>) -> Result<()> {
    cx.reply::<ListDevices>(device::list())
}

pub(super) struct Session {
    stop: std::sync::mpsc::Sender<()>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub(super) fn start(job: Job, feed: Feed, id: SessionId) -> Result<Session> {
    let (stop, stopped) = std::sync::mpsc::channel();
    let worker = thread::Builder::new()
        .name("octara-audio-session".into())
        .spawn(move || {
            let result = autoreleasepool(|_| run(job, &feed, id, &stopped));
            feed.end(id, result);
        })
        .map_err(|error| ModuleError::Failed(error.to_string()))?;
    Ok(Session { stop, worker: Some(worker) })
}

fn run(job: Job, feed: &Feed, id: SessionId, stop: &std::sync::mpsc::Receiver<()>) -> Result<()> {
    if let Job::Recording(..) = job {
        authorize_microphone(feed, id, stop)?;
    }
    if !feed.is_active(id) {
        return Ok(());
    }
    let (kind, target) = job.target();
    // SAFETY: The worker owns the engine until it has stopped and all taps are removed.
    let engine = unsafe { AVAudioEngine::new() };
    let _route = device::configure(&engine, kind, target)?;
    match job {
        Job::Playback(play) => playback(&engine, &play.pcm, feed, id, stop),
        Job::Recording(_, capture) => recording(&engine, capture, feed, id, stop),
    }
}

fn authorize_microphone(feed: &Feed, id: SessionId, stop: &std::sync::mpsc::Receiver<()>) -> Result<()> {
    // SAFETY: The audio media type is a documented input to these authorization APIs.
    let status = unsafe {
        let media_type = AVMediaTypeAudio.ok_or(ModuleError::Unavailable)?;
        let status = AVCaptureDevice::authorizationStatusForMediaType(media_type);
        match status {
            AVAuthorizationStatus::Authorized => return Ok(()),
            AVAuthorizationStatus::NotDetermined => {
                let status = Arc::new(Mutex::new(None));
                let result = status.clone();
                let handler = RcBlock::new(move |allowed: Bool| {
                    *result.lock().expect("microphone authorization") = Some(allowed.as_bool());
                });
                AVCaptureDevice::requestAccessForMediaType_completionHandler(media_type, &handler);
                status
            }
            _ => return Err(ModuleError::PermissionDenied),
        }
    };
    while feed.is_active(id) {
        if let Some(allowed) = *status.lock().expect("microphone authorization") {
            return if allowed { Ok(()) } else { Err(ModuleError::PermissionDenied) };
        }
        if stop.recv_timeout(Duration::from_millis(20)) != Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            break;
        }
    }
    Err(ModuleError::Cancelled)
}

fn playback(engine: &AVAudioEngine, pcm: &AudioPcm, feed: &Feed, id: SessionId, stop: &std::sync::mpsc::Receiver<()>) -> Result<()> {
    let channels = usize::from(pcm.channels());
    let frames = u32::try_from(pcm.samples().len() / channels)
        .map_err(|_| ModuleError::InvalidArgs("playback PCM exceeds AVAudioEngine limits".into()))?;
    let complete = Arc::new(AtomicBool::new(false));
    let flag = complete.clone();
    let completion = RcBlock::new(move |_: AVAudioPlayerNodeCompletionCallbackType| flag.store(true, Ordering::Release));
    // SAFETY: The worker exclusively configures this engine. The owned PCM buffer
    // uses AVAudioFormat's planar float layout and has frames writable per channel.
    unsafe {
        let format = AVAudioFormat::initStandardFormatWithSampleRate_channels(
            AVAudioFormat::alloc(),
            f64::from(pcm.sample_rate()),
            u32::from(pcm.channels()),
        )
        .ok_or_else(failure)?;
        let buffer = AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(AVAudioPCMBuffer::alloc(), &format, frames).ok_or_else(failure)?;
        buffer.setFrameLength(frames);
        let data = buffer.floatChannelData();
        if data.is_null() {
            return Err(failure());
        }
        for channel in 0..channels {
            let output = std::slice::from_raw_parts_mut((*data.add(channel)).as_ptr(), frames as usize);
            for (sample, frame) in output.iter_mut().zip(pcm.samples().chunks_exact(channels)) {
                *sample = frame[channel];
            }
        }
        let player = AVAudioPlayerNode::new();
        let mixer = engine.mainMixerNode();
        engine.attachNode(&player);
        engine.connect_to_format(&player, &mixer, Some(&format));
        let tap = tap(&mixer, feed, id, None)?;
        let result = engine.startAndReturnError().map_err(|_| failure()).and_then(|()| {
            feed.running(id);
            player.scheduleBuffer_atTime_options_completionCallbackType_completionHandler(
                &buffer,
                None,
                AVAudioPlayerNodeBufferOptions::empty(),
                AVAudioPlayerNodeCompletionCallbackType::DataPlayedBack,
                RcBlock::as_ptr(&completion),
            );
            player.play();
            wait(engine, feed, id, stop, || complete.load(Ordering::Acquire))
        });
        player.stop();
        mixer.removeTapOnBus(0);
        engine.stop();
        drop(tap);
        result
    }
}

fn recording(engine: &AVAudioEngine, capture: Capture, feed: &Feed, id: SessionId, stop: &std::sync::mpsc::Receiver<()>) -> Result<()> {
    // SAFETY: This is the only installed tap on the worker-owned input bus.
    unsafe {
        let input = engine.inputNode();
        let tap = tap(&input, feed, id, Some(capture))?;
        let result = engine.startAndReturnError().map_err(|_| failure()).and_then(|()| {
            feed.running(id);
            wait(engine, feed, id, stop, || false)
        });
        input.removeTapOnBus(0);
        engine.stop();
        drop(tap);
        result
    }
}

type Tap = RcBlock<dyn Fn(NonNull<AVAudioPCMBuffer>, NonNull<AVAudioTime>)>;

fn tap(node: &AVAudioNode, feed: &Feed, id: SessionId, capture: Option<Capture>) -> Result<Tap> {
    // SAFETY: The caller owns this node and has set up a bus with an output format.
    let (sample_rate, channels) = unsafe {
        let format = node.outputFormatForBus(0);
        (format.sampleRate(), format.channelCount())
    };
    if !sample_rate.is_finite() || sample_rate <= 0.0 || !(1..=32).contains(&channels) {
        return Err(ModuleError::Unavailable);
    }
    let rate = sample_rate.round() as u32;
    let channels = channels as u16;
    if let Some(capture) = &capture {
        capture.push(rate, channels, &[])?;
    }
    let feed = feed.clone();
    let tap = RcBlock::new(move |buffer: NonNull<AVAudioPCMBuffer>, _: NonNull<AVAudioTime>| {
        if !feed.is_active(id) {
            return;
        }
        // SAFETY: The tap supplies a live PCM buffer for the callback.
        let Some(samples) = pcm_samples(unsafe { buffer.as_ref() }, usize::from(channels)) else { return };
        if let Some(capture) = &capture
            && let Err(error) = capture.push(rate, channels, &samples)
        {
            feed.end(id, Err(error));
            return;
        }
        feed.meter(id, samples);
    });
    // SAFETY: The bus is checked above. A nil format keeps its existing format rather
    // than overriding the connected node's format. The engine copies the tap block.
    unsafe { node.installTapOnBus_bufferSize_format_block(0, (rate / 10).max(1), None, RcBlock::as_ptr(&tap)) };
    Ok(tap)
}

fn pcm_samples(buffer: &AVAudioPCMBuffer, channels: usize) -> Option<Vec<f32>> {
    // SAFETY: format and channel data are owned by this live buffer. For each
    // channel the documented stride locates the frame within its readable data.
    unsafe {
        if buffer.format().channelCount() as usize != channels {
            return None;
        }
        let data = buffer.floatChannelData();
        if data.is_null() {
            return None;
        }
        let frames = buffer.frameLength() as usize;
        let stride = buffer.stride();
        let mut samples = Vec::with_capacity(frames.checked_mul(channels)?);
        let planes = std::slice::from_raw_parts(data, channels);
        for frame in 0..frames {
            for plane in planes {
                samples.push(*plane.as_ptr().add(frame * stride));
            }
        }
        Some(samples)
    }
}

fn wait(engine: &AVAudioEngine, feed: &Feed, id: SessionId, stop: &std::sync::mpsc::Receiver<()>, done: impl Fn() -> bool) -> Result<()> {
    while feed.is_active(id) && !done() {
        // SAFETY: The worker still owns the live engine during this state query.
        if !unsafe { engine.isRunning() } {
            return Err(failure());
        }
        if stop.recv_timeout(Duration::from_millis(20)) != Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            break;
        }
    }
    Ok(())
}

fn failure() -> ModuleError {
    ModuleError::Failed("AVAudioEngine could not run the requested session".into())
}
