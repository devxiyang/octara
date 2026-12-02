//! AppKit drawable acquisition, including the delayed test path.

#[cfg(feature = "wgpu")]
use super::wgpu_drawable::MetalFrame;
use crate::os::apple_metal::set_transactional;
use crate::os::{Drawable, DrawableAcquisition, NativeSurfaceSession};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2_metal::{MTLPixelFormat, MTLTexture};
use objc2_quartz_core::{CALayer, CAMetalDrawable, CAMetalLayer, CATransaction, kCAGravityBottomLeft, kCAGravityResize, kCAGravityTopLeft};
use octara_gpu::SurfaceSession;
use octara_render::OutputColor;
use std::cell::Cell;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TryRecvError, sync_channel};
use std::time::{Duration, Instant};

type NativeDrawable = Retained<ProtocolObject<dyn CAMetalDrawable>>;

struct LayerRequest(Retained<CAMetalLayer>);

// SAFETY: The worker's sole operation on the retained layer is nextDrawable. The host waits
// until it finishes before changing layer configuration.
unsafe impl Send for LayerRequest {}

struct Acquired(Option<NativeDrawable>);

// SAFETY: The worker transfers its retained drawable by value. The receiving thread owns
// all subsequent access.
unsafe impl Send for Acquired {}

struct Worker {
    send: SyncSender<LayerRequest>,
    receive: Receiver<Acquired>,
    pending: bool,
}

impl Worker {
    fn spawn(delay: Duration, wake: Arc<dyn Fn(Instant) + Send + Sync>) -> std::io::Result<Self> {
        let (send, work) = sync_channel::<LayerRequest>(1);
        let (replies, receive) = sync_channel(1);
        std::thread::Builder::new().name("octara-metal-acquire".into()).spawn(move || {
            // A disconnected worker must wake the host so it can retire the outstanding request.
            let replies = std::mem::DropGuard::new(replies, |replies| {
                drop(replies);
                wake(Instant::now());
            });
            while let Ok(layer) = work.recv() {
                if !delay.is_zero() {
                    match work.recv_timeout(delay) {
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => break,
                        Ok(_) => unreachable!("a drawable request is already pending"),
                    }
                }
                let drawable = autoreleasepool(|_| layer.0.nextDrawable());
                drop(layer);
                if replies.try_send(Acquired(drawable)).is_err() {
                    break;
                }
                wake(Instant::now());
            }
        })?;
        Ok(Self { send, receive, pending: false })
    }

    fn request(&mut self, layer: &Retained<CAMetalLayer>) -> bool {
        if !self.pending {
            self.pending = self.send.try_send(LayerRequest(layer.clone())).is_ok();
        }
        self.pending
    }

    fn take(&mut self) -> Option<NativeDrawable> {
        let result = match self.receive.try_recv() {
            Ok(acquired) => acquired.0,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => None,
        };
        self.pending = false;
        result
    }
}

pub(super) struct Acquisition {
    wake: Arc<dyn Fn(Instant) + Send + Sync>,
    layer: Option<Retained<CAMetalLayer>>,
    worker: Option<Worker>,
    delay: Duration,
    shown: bool,
    init_attempted: bool,
    last_resize: Cell<Option<Instant>>,
}

impl Acquisition {
    pub(super) fn new(delay: Duration, wake: impl Fn(Instant) + Send + Sync + 'static) -> Self {
        Self { wake: Arc::new(wake), layer: None, worker: None, delay, shown: false, init_attempted: false, last_resize: Cell::default() }
    }

    pub(super) fn did_show(&mut self) {
        self.shown = true;
        if self.delay.is_zero() {
            self.worker = None;
        }
    }

    pub(super) fn reset(&mut self) -> bool {
        if let Some(worker) = &mut self.worker {
            worker.take();
            if worker.pending {
                return false;
            }
        }
        self.layer = None;
        self.init_attempted = false;
        true
    }

    #[cfg(not(feature = "wgpu"))]
    pub(super) fn can_present_immediately(&self) -> bool {
        self.delay.is_zero()
    }

    pub(super) fn drawable_extent(&self, viewport: [u32; 2], previous: [u32; 2], live: bool, ending: bool) -> [u32; 2] {
        if ending {
            return viewport;
        }
        let now = Instant::now();
        let software_burst = !cfg!(feature = "wgpu")
            && self.delay.is_zero()
            && !live
            && !ending
            && self.last_resize.replace(Some(now)).is_some_and(|last| now - last < Duration::from_millis(120));
        if !live && !software_burst {
            return viewport;
        }
        // Keep enough storage for several ticks. Reallocating the layer retires
        // drawables already queued for scanout, even during a software resize.
        const HEADROOM: u32 = 256;
        const MAX_EXTENT: u32 = 16_384;
        std::array::from_fn(|axis| {
            let pixels = viewport[axis];
            if pixels <= previous[axis] { previous[axis] } else { pixels.saturating_add(HEADROOM).min(MAX_EXTENT).max(pixels) }
        })
    }

    pub(super) fn acquire(
        &mut self,
        surface: &NativeSurfaceSession,
        color: OutputColor,
        externally_paced: bool,
        transactional: bool,
    ) -> DrawableAcquisition {
        if !self.init_attempted {
            self.init_attempted = true;
            self.layer = surface.metal_layer();
            if let Some(layer) = &self.layer {
                if !layer.allowsNextDrawableTimeout() {
                    layer.setAllowsNextDrawableTimeout(true);
                }
                // wgpu treats a hidden AppKit window as occluded. Acquire the first drawable
                // directly so we can present it before ordering the window onscreen.
                if (!self.shown || !self.delay.is_zero()) && self.worker.is_none() && direct_target(layer) {
                    self.worker = Worker::spawn(self.delay, self.wake.clone()).ok();
                }
            }
        }
        let Some(layer) = &self.layer else { return surface.acquire_with_transaction(color, transactional) };
        if externally_paced {
            set_transactional(layer, transactional);
            #[cfg(feature = "wgpu")]
            if transactional && direct_target(layer) {
                let Some(drawable) = layer.nextDrawable() else { return DrawableAcquisition::WaitingForClock };
                if !matches_extent(layer, &drawable) {
                    return DrawableAcquisition::WaitingForClock;
                }
                return DrawableAcquisition::Ready(drawable_target(surface, drawable, layer, color, transactional));
            }
            return surface.acquire_with_transaction(color, transactional);
        }
        if let Some(worker) = self.worker.as_mut().filter(|_| direct_target(layer)) {
            if let Some(drawable) = worker.take() {
                if !matches_extent(layer, &drawable) {
                    return DrawableAcquisition::Retry;
                }
                set_transactional(layer, transactional);
                return DrawableAcquisition::Ready(drawable_target(surface, drawable, layer, color, transactional));
            }
            if worker.request(layer) {
                return DrawableAcquisition::Retry;
            }
            self.worker = None;
        }
        set_transactional(layer, transactional);
        surface.acquire_with_transaction(color, transactional)
    }
}

#[cfg(not(feature = "wgpu"))]
fn drawable_target(
    surface: &NativeSurfaceSession,
    drawable: NativeDrawable,
    _layer: &CAMetalLayer,
    color: OutputColor,
    transactional: bool,
) -> Box<Drawable> {
    surface.drawable_target(drawable, color, transactional)
}

#[cfg(feature = "wgpu")]
fn drawable_target(
    _surface: &NativeSurfaceSession,
    drawable: NativeDrawable,
    layer: &CAMetalLayer,
    color: OutputColor,
    transactional: bool,
) -> Box<Drawable> {
    let size = layer.drawableSize();
    Box::new(MetalFrame::new(drawable, (size.width as u32, size.height as u32), color, transactional))
}

pub(super) fn align_contents(layer: &CALayer, live_resize: bool, scale: f64) {
    // On a flipped CALayer (OctaraView::isFlipped == true), Y grows downward:
    // kCAGravityBottomLeft anchors (0, 0) at the visual top-left, while
    // kCAGravityTopLeft anchors maxY at the visual bottom and shifts oversized
    // live-resize headroom upward into the titlebar.
    // SAFETY: Core Animation exports these gravity constants for the process lifetime.
    let gravity = unsafe {
        if live_resize {
            if layer.isGeometryFlipped() { kCAGravityBottomLeft } else { kCAGravityTopLeft }
        } else {
            kCAGravityResize
        }
    };
    if &*layer.contentsGravity() != gravity || layer.contentsScale() != scale || !layer.masksToBounds() {
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let _transaction = std::mem::DropGuard::new((), |()| CATransaction::commit());
        layer.setContentsScale(scale);
        layer.setContentsGravity(gravity);
        layer.setMasksToBounds(true);
    }
}

fn direct_target(layer: &CAMetalLayer) -> bool {
    let format = layer.pixelFormat();
    if cfg!(feature = "wgpu") {
        // The optional wgpu path imports these textures and needs general access.
        format == MTLPixelFormat::BGRA8Unorm_sRGB && !layer.framebufferOnly()
    } else {
        matches!(format, MTLPixelFormat::BGRA8Unorm_sRGB | MTLPixelFormat::RGBA16Float)
    }
}

fn matches_extent(layer: &CAMetalLayer, drawable: &ProtocolObject<dyn CAMetalDrawable>) -> bool {
    let size = layer.drawableSize();
    let texture = drawable.texture();
    texture.width() == size.width as usize && texture.height() == size.height as usize && texture.pixelFormat() == layer.pixelFormat()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_resize_adds_headroom_and_converges_on_end() {
        let acquisition = Acquisition::new(Duration::ZERO, |_| {});
        let grown = acquisition.drawable_extent([1200, 800], [1000, 700], true, false);
        assert_eq!(grown, [1456, 1056]);
        let shrunk_during_live = acquisition.drawable_extent([1100, 750], grown, true, false);
        assert_eq!(shrunk_during_live, grown);
        let ended = acquisition.drawable_extent([1100, 750], grown, false, true);
        assert_eq!(ended, [1100, 750]);
    }

    #[test]
    fn align_contents_anchors_top_left_for_flipped_and_unflipped_layers() {
        let flipped = CALayer::new();
        flipped.setGeometryFlipped(true);
        align_contents(&flipped, true, 2.0);
        // SAFETY: Core Animation exports these gravity constants for the process lifetime.
        assert_eq!(&*flipped.contentsGravity(), unsafe { kCAGravityBottomLeft });
        assert!(flipped.masksToBounds());
        assert_eq!(flipped.contentsScale(), 2.0);

        align_contents(&flipped, false, 2.0);
        // SAFETY: Core Animation exports these gravity constants for the process lifetime.
        assert_eq!(&*flipped.contentsGravity(), unsafe { kCAGravityResize });

        let unflipped = CALayer::new();
        unflipped.setGeometryFlipped(false);
        align_contents(&unflipped, true, 2.0);
        // SAFETY: Core Animation exports these gravity constants for the process lifetime.
        assert_eq!(&*unflipped.contentsGravity(), unsafe { kCAGravityTopLeft });
    }
}
