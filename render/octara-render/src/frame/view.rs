//! Read-only typed views of sealed frame records.

use super::{
    abi::{
        ClipNode, ClipShape, CurveBand, DrawItem, FrameHeader, FrameStream, GradientParam, GradientStop, ParamRecord, QuadraticBezier,
        ShadowParam, Transform2D, VideoColorParam,
    },
    ops::{GlyphRasterJob, PassOp},
    writer::{FrameError, FrameWriter, NullFrameWriter, stream_offsets},
};

/// Read-only frame data independent of its backing storage.
#[derive(Clone, Copy)]
pub struct FrameView<'a> {
    pub header: &'a FrameHeader,
    pub streams: FrameStreams<'a>,
}

#[derive(Clone, Copy, Default)]
pub struct FrameStreams<'a> {
    pub transforms: &'a [Transform2D],
    pub clip_nodes: &'a [ClipNode],
    pub clip_shapes: &'a [ClipShape],
    pub draws: &'a [DrawItem],
    pub gradients: &'a [GradientParam],
    pub gradient_stops: &'a [GradientStop],
    pub shadows: &'a [ShadowParam],
    pub video_colors: &'a [VideoColorParam],
    pub curves: &'a [QuadraticBezier],
    pub bands: &'a [CurveBand],
    pub curve_indices: &'a [u32],
    pub pass_ops: &'a [PassOp],
    pub raster_jobs: &'a [GlyphRasterJob],
}

impl<'a> FrameView<'a> {
    /// Checks canonical stream ranges and validates records before consuming an external view.
    pub fn validate(&self) -> Result<(), FrameError> {
        if self.header._pad != [0; 3] {
            return Err(FrameError::Invalid("frame header has nonzero reserved padding"));
        }
        if self.header.offsets != stream_offsets(self.header.counts)? {
            return Err(FrameError::Invalid("frame header stream offsets are inconsistent"));
        }
        let streams = self.streams;
        let mut validator = NullFrameWriter::new(self.header.viewport_px, self.header.scale);
        for &transform in streams.transforms {
            validator.push_transform(transform)?;
        }
        for &shape in streams.clip_shapes {
            validator.push_clip_shape(shape)?;
        }
        for &node in streams.clip_nodes {
            validator.push_clip_node(node)?;
        }
        for &stop in streams.gradient_stops {
            validator.push_param(ParamRecord::GradientStop(stop))?;
        }
        for &gradient in streams.gradients {
            validator.push_param(ParamRecord::Gradient(gradient))?;
        }
        for &shadow in streams.shadows {
            validator.push_param(ParamRecord::Shadow(shadow))?;
        }
        for &color in streams.video_colors {
            validator.push_param(ParamRecord::VideoColor(color))?;
        }
        validator.push_transient_curves(streams.curves, streams.bands, streams.curve_indices)?;
        for &draw in streams.draws {
            validator.push_draw(draw)?;
        }
        for op in streams.pass_ops {
            validator.push_op(op)?;
        }
        for &job in streams.raster_jobs {
            validator.push_raster_job(job)?;
        }
        let validated = validator.seal()?;
        if self.header.counts != validated.counts {
            return Err(FrameError::Invalid("frame header stream counts do not match its records"));
        }
        Ok(())
    }

    /// Returns the used bytes of a GPU stream without padding between streams.
    pub fn stream_bytes(&self, stream: FrameStream) -> &'a [u8] {
        let streams = self.streams;
        match stream {
            FrameStream::Transform => bytemuck::cast_slice(streams.transforms),
            FrameStream::ClipNode => bytemuck::cast_slice(streams.clip_nodes),
            FrameStream::ClipShape => bytemuck::cast_slice(streams.clip_shapes),
            FrameStream::Draw => bytemuck::cast_slice(streams.draws),
            FrameStream::Gradient => bytemuck::cast_slice(streams.gradients),
            FrameStream::GradientStop => bytemuck::cast_slice(streams.gradient_stops),
            FrameStream::Shadow => bytemuck::cast_slice(streams.shadows),
            FrameStream::VideoColor => bytemuck::cast_slice(streams.video_colors),
            FrameStream::QuadraticBezier => bytemuck::cast_slice(streams.curves),
            FrameStream::CurveBand => bytemuck::cast_slice(streams.bands),
            FrameStream::CurveIndex => bytemuck::cast_slice(streams.curve_indices),
        }
    }
}
