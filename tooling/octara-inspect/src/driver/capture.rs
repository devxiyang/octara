//! Backends supply persistent offscreen rendering without entering Inspect's dependency graph.

use super::native::with_sampled_frame_at;
use crate::protocol::Capture;
use octara::App;
use octara_core::model::{
    capture::{CaptureSource, PaintSample, Picture},
    identity::WindowId,
};
use octara_pipeline::{EmitError, SampledFrame};
use octara_render::{
    frame::{
        FrameView, RamFrame, RamFrameWriter,
        assets::{CpuAssetResolver, FrameAssets},
    },
    pixels,
};

use std::time::Duration;

type ReadFrame = dyn FnMut(FrameView<'_>, &FrameAssets) -> Result<Picture, String>;

/// Owns a readback callback across requests. A host can move a persistent GPU
/// session into it and reuse that session even when the window or extent changes.
pub struct CaptureProvider {
    read_frame: Box<ReadFrame>,
}

impl CaptureProvider {
    pub fn new(read_frame: impl FnMut(FrameView<'_>, &FrameAssets) -> Result<Picture, String> + 'static) -> Self {
        Self { read_frame: Box::new(read_frame) }
    }

    /// Sample and capture the committed window at the current application time.
    pub fn capture_window(&mut self, app: &mut App, window: WindowId, source: CaptureSource) -> Result<Capture, String> {
        let sampled_at = app.runtime().now();
        self.capture_at(app, window, source, sampled_at)
    }

    /// Sample and capture the current committed revision at a specified clock time.
    pub fn capture_at(&mut self, app: &mut App, window: WindowId, source: CaptureSource, sampled_at: Duration) -> Result<Capture, String> {
        if source != CaptureSource::Painted {
            return Err("the offscreen provider supplies painted capture only".into());
        }
        let frame = with_sampled_frame_at(app, window, sampled_at, CaptureFrame::emit)
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?;
        frame.capture(self, source)
    }

    /// Render a sealed frame to straight-alpha sRGB pixels.
    pub fn render(&mut self, view: FrameView<'_>, assets: &FrameAssets) -> Result<Picture, String> {
        view.validate().map_err(|error| error.to_string())?;
        let [width, height] = view.header.viewport_px;
        let expected = pixels::dimensions((width, height), 1.0)?;
        let picture = (self.read_frame)(view, assets)?;
        if (picture.width(), picture.height()) != expected {
            return Err("the capture provider returned a picture of the wrong size".into());
        }
        Ok(picture)
    }
}

struct CaptureFrame {
    sample: PaintSample,
    frame: RamFrame,
    assets: FrameAssets,
    unsupported_paint: bool,
}

impl CaptureFrame {
    fn emit(sample: &SampledFrame<'_>) -> Result<Self, EmitError> {
        let mut writer = RamFrameWriter::new(sample.viewport_px(), sample.viewport.scale);
        let mut resolver = CpuAssetResolver::default();
        sample.emit(&mut writer, &mut resolver)?;
        Ok(Self {
            sample: PaintSample { revision: sample.stamp.native_revision, sampled_at: sample.stamp.sampled_at },
            frame: writer.finish()?,
            assets: resolver.finish(),
            unsupported_paint: sample.has_unsupported_paint(),
        })
    }

    fn capture(&self, provider: &mut CaptureProvider, source: CaptureSource) -> Result<Capture, String> {
        if self.unsupported_paint {
            return Err("the direct frame cannot represent every paint operation in the window".into());
        }
        let picture = provider.render(self.frame.view(), &self.assets)?;
        Ok(Capture { source, sample: self.sample, picture, effects: Vec::new() })
    }
}
