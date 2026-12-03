//! Format metadata for native video surfaces.

/// Coefficients used to reconstruct RGB from the luma and chroma planes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u32)]
pub enum YcbcrMatrix {
    Bt601,
    #[default]
    Bt709,
    Bt2020,
}

/// Transfer characteristic of the video signal before GPU linearization.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u32)]
pub enum VideoTransfer {
    #[default]
    Bt709,
    Srgb,
    Linear,
    Pq,
    Hlg,
}

/// RGB basis after applying the video's transfer characteristic.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u32)]
pub enum VideoPrimaries {
    #[default]
    Srgb,
    DisplayP3,
    Bt2020,
}

/// Color metadata for a bi-planar 4:2:0 frame. The full-range flag controls the
/// digital component offsets and scale independently of the matrix.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VideoColor {
    pub matrix: YcbcrMatrix,
    pub transfer: VideoTransfer,
    pub primaries: VideoPrimaries,
    pub full_range: bool,
}

/// A retained Apple Core Video pixel buffer published by a native media producer.
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub struct CoreVideoFrame {
    buffer: std::ptr::NonNull<std::ffi::c_void>,
    release: unsafe fn(std::ptr::NonNull<std::ffi::c_void>),
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
// SAFETY: The constructor requires a shareable immutable pixel buffer with a
// thread-safe release callback. The renderer only borrows the retained buffer.
unsafe impl Send for CoreVideoFrame {}
#[cfg(any(target_os = "macos", target_os = "ios"))]
// SAFETY: Shared access never changes the producer's pixel buffer.
unsafe impl Sync for CoreVideoFrame {}

#[cfg(any(target_os = "macos", target_os = "ios"))]
impl CoreVideoFrame {
    /// Takes one retained reference to a native pixel buffer.
    ///
    /// # Safety
    ///
    /// The pointer must identify a live CVPixelBuffer. Its planes and color attachments
    /// must remain immutable for this owner's lifetime. The callback must release the
    /// transferred reference exactly once and be callable from any thread.
    pub unsafe fn from_retained(
        buffer: std::ptr::NonNull<std::ffi::c_void>,
        release: unsafe fn(std::ptr::NonNull<std::ffi::c_void>),
    ) -> Self {
        Self { buffer, release }
    }

    /// Borrow the native pointer for as long as this owner is alive.
    pub fn as_ptr(&self) -> std::ptr::NonNull<std::ffi::c_void> {
        self.buffer
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
impl Drop for CoreVideoFrame {
    fn drop(&mut self) {
        // SAFETY: from_retained owns one native reference and its release callback.
        unsafe { (self.release)(self.buffer) };
    }
}
