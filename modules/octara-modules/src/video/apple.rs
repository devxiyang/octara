//! AVFoundation frame production for the GPU video node.

mod overlay;

use crate::video::{VideoCommand, VideoSource};
use objc2::{AnyThread, MainThreadMarker, rc::Retained, runtime::AnyObject};
use objc2_av_foundation::{AVPlayer, AVPlayerItem, AVPlayerItemStatus, AVPlayerItemVideoOutput};
use objc2_core_foundation::{CFRetained, CFString};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetHeight, CVPixelBufferGetWidth, kCVPixelBufferIOSurfacePropertiesKey,
    kCVPixelBufferMetalCompatibilityKey, kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString, NSURL};
use octara::{
    CoreVideoFrame, ExternalTextureHandle, ExternalTextureKind,
    module::{CallTicket, HostSurface, ModuleDispatcher, ModuleError, NativePlacement, NativeViewEmitter, NativeViewInstance},
};
use overlay::Overlay;
use std::{
    any::Any,
    ffi::c_void,
    ptr::{self, NonNull},
};

#[link(name = "QuartzCore", kind = "framework")]
unsafe extern "C" {
    fn CACurrentMediaTime() -> f64;
}

pub(super) struct Video {
    emitter: NativeViewEmitter,
    playback: Playback,
    overlay: Option<Overlay>,
    uri: String,
    visible: bool,
    waiting_for_frame: bool,
}

impl Video {
    pub(super) fn new(surface: HostSurface<'_>, source: VideoSource, emitter: NativeViewEmitter) -> Result<Self, ModuleError> {
        let playback = Playback::new(&source.uri)?;
        Ok(Self { emitter, playback, overlay: Overlay::new(surface), uri: source.uri, visible: false, waiting_for_frame: true })
    }
}

impl NativeViewInstance for Video {
    fn update(&mut self, props: Box<dyn Any>) {
        if let Ok(source) = props.downcast::<VideoSource>()
            && self.uri != source.uri
            && let Ok(player) = Playback::new(&source.uri)
        {
            self.set_display_overlay(false);
            let _ = self.emitter.publish_media_frame(None);
            self.playback = player;
            self.uri = source.uri;
            self.waiting_for_frame = true;
        }
    }

    fn place(&mut self, placement: &NativePlacement) {
        self.visible = placement.visible;
        if !self.visible {
            self.set_display_overlay(false);
            self.playback.command(VideoCommand::Pause);
        }
    }

    fn call(&mut self, _: CallTicket, command: Box<dyn Any>, _: ModuleDispatcher) {
        if let Ok(command) = command.downcast::<VideoCommand>()
            && (self.visible || *command == VideoCommand::Pause)
        {
            self.playback.command(*command);
        }
    }

    fn wants_display_tick(&self) -> bool {
        self.visible && !self.overlay.as_ref().is_some_and(Overlay::active) && self.playback.needs_sample(self.waiting_for_frame)
    }

    fn set_display_overlay(&mut self, enabled: bool) {
        let Some(overlay) = &mut self.overlay else { return };
        if overlay.active() == enabled {
            return;
        }
        // SAFETY: The AVPlayer and its output stay on the main thread. The
        // decoder feeds exactly one presenter in each mode.
        unsafe { self.playback.output.setSuppressesPlayerRendering(!enabled) };
        overlay.set(enabled.then_some(&*self.playback.player));
        if !enabled {
            self.waiting_for_frame = true;
        }
    }

    fn display_tick(&mut self) {
        if let Some(frame) = self.playback.sample()
            && self.emitter.publish_media_frame(Some(frame)).is_ok()
        {
            self.waiting_for_frame = false;
        }
    }
}

struct Playback {
    player: Retained<AVPlayer>,
    item: Retained<AVPlayerItem>,
    output: Retained<AVPlayerItemVideoOutput>,
    playing: bool,
}

impl Playback {
    fn new(uri: &str) -> Result<Self, ModuleError> {
        let mtm = MainThreadMarker::new().ok_or(ModuleError::Unavailable)?;
        let url = NSURL::URLWithString(&NSString::from_str(uri))
            .filter(|url| {
                url.scheme().is_some_and(|scheme| matches!(scheme.to_string().to_ascii_lowercase().as_str(), "http" | "https" | "file"))
            })
            .ok_or_else(|| ModuleError::InvalidArgs("invalid video URL".into()))?;
        // SAFETY: The item and output are owned on the main thread. The attributes request
        // a shareable bi-planar 10-bit Core Video frame without changing playback timing.
        unsafe {
            let player = AVPlayer::playerWithURL(&url, mtm);
            let item = player.currentItem().ok_or(ModuleError::Unavailable)?;
            let format = NSNumber::numberWithUnsignedInt(kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange);
            let metal = NSNumber::numberWithBool(true);
            let surface = NSDictionary::<NSString, AnyObject>::new();
            let attributes = NSDictionary::<NSString, AnyObject>::from_slices(
                &[
                    ns_key(kCVPixelBufferPixelFormatTypeKey),
                    ns_key(kCVPixelBufferIOSurfacePropertiesKey),
                    ns_key(kCVPixelBufferMetalCompatibilityKey),
                ],
                &[format.as_ref(), surface.as_ref(), metal.as_ref()],
            );
            let output = AVPlayerItemVideoOutput::initWithPixelBufferAttributes(AVPlayerItemVideoOutput::alloc(), Some(&attributes));
            output.setSuppressesPlayerRendering(true);
            item.addOutput(&output);
            Ok(Self { player, item, output, playing: false })
        }
    }

    fn command(&mut self, command: VideoCommand) {
        self.playing = command == VideoCommand::Play;
        // SAFETY: The player is kept on its owning main thread.
        unsafe {
            match command {
                VideoCommand::Play => self.player.play(),
                VideoCommand::Pause => self.player.pause(),
            }
        }
    }

    fn needs_sample(&self, waiting_for_frame: bool) -> bool {
        // SAFETY: The item remains retained on the owning main thread.
        (self.playing || waiting_for_frame) && unsafe { self.item.status() != AVPlayerItemStatus::Failed }
    }

    fn sample(&self) -> Option<ExternalTextureHandle> {
        // SAFETY: The display clock samples only on the owning main thread. No output
        // time is requested, and the decoded frame is immutable after publication.
        let frame = unsafe {
            let time = self.output.itemTimeForHostTime(CACurrentMediaTime());
            if !self.output.hasNewPixelBufferForItemTime(time) {
                return None;
            }
            self.output.copyPixelBufferForItemTime_itemTimeForDisplay(time, ptr::null_mut())?
        };
        // SAFETY: Convert the returned Core Video object into a CF-owned reference.
        let retained = unsafe { CFRetained::retain(NonNull::from(&*frame)) };
        let size = (CVPixelBufferGetWidth(&retained) as u32, CVPixelBufferGetHeight(&retained) as u32);
        let raw = CFRetained::into_raw(retained);
        // SAFETY: Transfer the new reference and the native release callback.
        let owner = unsafe { CoreVideoFrame::from_retained(raw.cast(), release_frame) };
        Some(ExternalTextureHandle::new(ExternalTextureKind::CoreVideo, size, owner))
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.command(VideoCommand::Pause);
        // SAFETY: The corresponding item and output are retained on the main thread.
        unsafe { self.item.removeOutput(&self.output) };
    }
}

fn ns_key(key: &CFString) -> &NSString {
    // SAFETY: Core Foundation strings are toll-free bridged to NSString.
    unsafe { &*ptr::from_ref(key).cast::<NSString>() }
}

unsafe fn release_frame(raw: NonNull<c_void>) {
    // SAFETY: This callback owns exactly the retained reference transferred by sample.
    drop(unsafe { CFRetained::<CVPixelBuffer>::from_raw(raw.cast()) });
}
