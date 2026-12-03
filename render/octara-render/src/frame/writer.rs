//! Append-only frame construction independent of destination storage.

use std::{fmt, ops::Range};

use super::{
    abi::{
        CLIP_ROOT, ClipNode, ClipShape, CurveBand, CurveDraw, CurveSpaceId, DrawItem, DrawPayload, FrameHeader, FrameStream,
        GRADIENT_RADIAL, GRADIENT_SPACE_OKLCH, GradientParam, GradientStop, NO_PARAM, PackedColor, ParamRecord, QUAD_GRADIENT, QUAD_SHADOW,
        QuadraticBezier, ShadowParam, Transform2D, VideoColorParam, unpack_half4,
    },
    ops::PassOp,
    view::{FrameStreams, FrameView},
};

/// Maximum nesting depth of isolated render targets in a frame.
pub const MAX_GROUP_DEPTH: u32 = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameError {
    Invalid(&'static str),
    SizeOverflow,
    Sealed,
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Invalid(reason) => reason,
            Self::SizeOverflow => "frame streams exceed the addressable wire size",
            Self::Sealed => "the frame writer has already been sealed",
        })
    }
}

impl std::error::Error for FrameError {}

/// Writes typed frame records and returns their indices without exposing destination memory.
///
/// Append referenced records before their consumers. Parameters return an index in
/// their own typed stream. Sealing is idempotent and prevents further writes.
pub trait FrameWriter {
    /// Sets text coverage compensation for this frame. The default strength is one.
    fn set_text_contrast(&mut self, value: f32) -> Result<(), FrameError>;
    fn push_transform(&mut self, value: Transform2D) -> Result<u32, FrameError>;
    fn push_clip_node(&mut self, value: ClipNode) -> Result<u32, FrameError>;
    fn push_clip_shape(&mut self, value: ClipShape) -> Result<u32, FrameError>;
    fn push_draw(&mut self, value: DrawItem) -> Result<u32, FrameError>;
    fn push_param(&mut self, value: ParamRecord) -> Result<u32, FrameError>;

    /// Appends zero-based curve data and returns the rebased range of band indices.
    fn push_transient_curves(&mut self, curves: &[QuadraticBezier], bands: &[CurveBand], indices: &[u32])
    -> Result<Range<u32>, FrameError>;

    fn push_pass_op(&mut self, value: PassOp) -> Result<u32, FrameError>;
    fn seal(&mut self) -> Result<FrameHeader, FrameError>;
}

/// Validates the emitted records and assigns indices without allocating frame streams.
pub struct NullFrameWriter {
    header: FrameHeader,
    group_depth: u32,
    pass_ops: u32,
    sealed: bool,
}

impl NullFrameWriter {
    pub fn new(viewport_px: [f32; 2], scale: f32) -> Self {
        Self { header: FrameHeader { viewport_px, scale, ..FrameHeader::default() }, group_depth: 0, pass_ops: 0, sealed: false }
    }

    fn ensure_open(&self) -> Result<(), FrameError> {
        require(!self.sealed, FrameError::Sealed)
    }

    fn count(&self, stream: FrameStream) -> u32 {
        self.header.counts[stream as usize]
    }

    fn insert(&mut self, stream: FrameStream) -> Result<u32, FrameError> {
        let index = self.count(stream);
        self.header.counts[stream as usize] = index.checked_add(1).ok_or(FrameError::SizeOverflow)?;
        Ok(index)
    }

    fn clip_ref(&self, index: u32) -> Result<(), FrameError> {
        require(
            index == CLIP_ROOT || index < self.count(FrameStream::ClipNode),
            FrameError::Invalid("clip chain reference is out of bounds"),
        )
    }

    fn curve_ref(&self, curve: &CurveDraw) -> Result<(), FrameError> {
        finite(curve.curve_bounds)?;
        if curve.curve_space_id == CurveSpaceId::TRANSIENT {
            // The input carries the bands per axis. Both axis tables are contiguous.
            let bands = curve.band_count.checked_mul(2).ok_or(FrameError::SizeOverflow)?;
            check_range(curve.first_band, bands, self.count(FrameStream::CurveBand))?;
        }
        Ok(())
    }

    fn param_ref(&self, index: u32, stream: FrameStream) -> Result<(), FrameError> {
        require(index == NO_PARAM || index < self.count(stream), FrameError::Invalid("draw parameter is out of bounds"))
    }

    pub(super) fn push_parameter(&mut self, value: &ParamRecord) -> Result<u32, FrameError> {
        self.ensure_open()?;
        let stream = match value {
            ParamRecord::Gradient(value) => {
                finite(value.geometry)?;
                require(value.kind <= GRADIENT_RADIAL, FrameError::Invalid("gradient kind is invalid"))?;
                require(value.interpolation <= GRADIENT_SPACE_OKLCH, FrameError::Invalid("gradient interpolation is invalid"))?;
                check_range(value.first_stop, value.stop_count, self.count(FrameStream::GradientStop))?;
                FrameStream::Gradient
            }
            ParamRecord::GradientStop(value) => {
                finite([value.position])?;
                check_color(value.color)?;
                check_padding(value._pad == 0)?;
                FrameStream::GradientStop
            }
            ParamRecord::Shadow(value) => {
                finite(value.offset)?;
                finite([value.sigma, value.spread])?;
                check_color(value.color)?;
                check_padding(value._pad == 0)?;
                FrameStream::Shadow
            }
            ParamRecord::VideoColor(value) => {
                finite(value.matrix)?;
                finite([value.headroom])?;
                check_padding(value._pad == 0)?;
                FrameStream::VideoColor
            }
        };
        self.insert(stream)
    }

    pub(super) fn push_op(&mut self, value: &PassOp) -> Result<u32, FrameError> {
        self.ensure_open()?;
        let mut group_depth = self.group_depth;
        match value {
            PassOp::DrawSpan(range) => {
                require(
                    range.start <= range.end && range.end <= self.count(FrameStream::Draw),
                    FrameError::Invalid("draw span is out of bounds"),
                )?;
            }
            PassOp::BackdropBlur { rect, sigma_px, clip_chain_id, tint, style, .. } => {
                finite(*rect)?;
                finite(style.values())?;
                check_color(*tint)?;
                require(sigma_px.is_finite() && *sigma_px >= 0.0, FrameError::Invalid("backdrop blur sigma is invalid"))?;
                self.clip_ref(*clip_chain_id)?;
            }
            PassOp::BeginGroup { rect, opacity, clip_chain_id, .. } => {
                finite(*rect)?;
                check_opacity(*opacity)?;
                self.clip_ref(*clip_chain_id)?;
                require(group_depth < MAX_GROUP_DEPTH, FrameError::Invalid("isolated group depth exceeds the frame limit"))?;
                group_depth += 1;
            }
            PassOp::EndGroup => {
                group_depth = group_depth.checked_sub(1).ok_or(FrameError::Invalid("isolated group ends without a matching begin"))?;
            }
            PassOp::CustomPass { .. } => {}
        }
        let index = self.pass_ops;
        self.pass_ops = index.checked_add(1).ok_or(FrameError::SizeOverflow)?;
        self.group_depth = group_depth;
        Ok(index)
    }
}

impl FrameWriter for NullFrameWriter {
    fn set_text_contrast(&mut self, value: f32) -> Result<(), FrameError> {
        self.ensure_open()?;
        require((0.0..=2.0).contains(&value), FrameError::Invalid("frame text contrast must be between zero and two"))?;
        self.header.text_contrast = value;
        Ok(())
    }

    fn push_transform(&mut self, value: Transform2D) -> Result<u32, FrameError> {
        self.ensure_open()?;
        require(value.is_invertible(), FrameError::Invalid("transform is singular or nonfinite"))?;
        check_opacity(value.opacity)?;
        check_padding(value._pad == 0)?;
        self.insert(FrameStream::Transform)
    }

    fn push_clip_node(&mut self, value: ClipNode) -> Result<u32, FrameError> {
        self.ensure_open()?;
        require(
            value.parent_id == CLIP_ROOT || value.parent_id < self.count(FrameStream::ClipNode),
            FrameError::Invalid("clip parent must precede its child"),
        )?;
        require(value.shape_id < self.count(FrameStream::ClipShape), FrameError::Invalid("clip shape reference is out of bounds"))?;
        require(value.transform_id < self.count(FrameStream::Transform), FrameError::Invalid("clip transform reference is out of bounds"))?;
        self.insert(FrameStream::ClipNode)
    }

    fn push_clip_shape(&mut self, value: ClipShape) -> Result<u32, FrameError> {
        self.ensure_open()?;
        finite(value.rect)?;
        finite(value.radii)?;
        self.insert(FrameStream::ClipShape)
    }

    fn push_draw(&mut self, value: DrawItem) -> Result<u32, FrameError> {
        self.ensure_open()?;
        finite(value.bounds)?;
        check_color(value.color)?;
        check_padding(value._pad == [0; 3])?;
        self.clip_ref(value.clip_chain_id)?;
        require(value.transform_id < self.count(FrameStream::Transform), FrameError::Invalid("draw transform reference is out of bounds"))?;
        let kind = value.kind().ok_or(FrameError::Invalid("draw kind is invalid"))?;
        check_padding(value.payload[kind.payload_words()..].iter().all(|&word| word == 0))?;
        match value.decoded_payload().ok_or(FrameError::Invalid("draw payload is invalid"))? {
            DrawPayload::Quad(quad) => {
                finite(quad.radii)?;
                finite([quad.border_width, quad.blur_sigma])?;
                check_color(quad.border_color)?;
                match quad.flags & (QUAD_GRADIENT | QUAD_SHADOW) {
                    QUAD_GRADIENT if quad.param_offset < self.count(FrameStream::Gradient) => {}
                    QUAD_SHADOW if quad.param_offset < self.count(FrameStream::Shadow) => {}
                    0 if quad.param_offset == NO_PARAM => {}
                    _ => return Err(FrameError::Invalid("quad parameter flags are invalid")),
                }
            }
            DrawPayload::Glyph(glyph) => {
                finite(glyph.uv_min)?;
                finite(glyph.uv_max)?;
            }
            DrawPayload::Image(image) => {
                finite(image.uv_min)?;
                finite(image.uv_max)?;
                self.param_ref(image.param_offset, FrameStream::VideoColor)?;
            }
            DrawPayload::Curve(curve) => self.curve_ref(&curve)?,
            DrawPayload::Cutout(cutout) => {
                finite(cutout.radii)?;
                finite([cutout.depth])?;
            }
        }
        self.insert(FrameStream::Draw)
    }

    fn push_param(&mut self, value: ParamRecord) -> Result<u32, FrameError> {
        self.push_parameter(&value)
    }

    fn push_transient_curves(
        &mut self,
        curves: &[QuadraticBezier],
        bands: &[CurveBand],
        indices: &[u32],
    ) -> Result<Range<u32>, FrameError> {
        self.ensure_open()?;
        let num_curves = wire_count(curves.len())?;
        let num_bands = wire_count(bands.len())?;
        let num_indices = wire_count(indices.len())?;
        let curve_end = self.count(FrameStream::QuadraticBezier).checked_add(num_curves).ok_or(FrameError::SizeOverflow)?;
        let band_start = self.count(FrameStream::CurveBand);
        let band_end = band_start.checked_add(num_bands).ok_or(FrameError::SizeOverflow)?;
        let index_end = self.count(FrameStream::CurveIndex).checked_add(num_indices).ok_or(FrameError::SizeOverflow)?;
        for curve in curves {
            finite(curve.start)?;
            finite(curve.control)?;
            finite(curve.end)?;
            check_padding(curve._pad == [0; 2])?;
        }
        for band in bands {
            finite(band.interval)?;
            require(band.axis <= 1 && band.interval[0] <= band.interval[1], FrameError::Invalid("curve band axis or interval is invalid"))?;
            check_padding(band._pad == 0 && band._tail == [0; 2])?;
            check_range(band.first_index, band.index_count, num_indices)?;
        }
        require(indices.iter().all(|&index| index < num_curves), FrameError::Invalid("curve index is out of bounds"))?;
        self.header.counts[FrameStream::QuadraticBezier as usize] = curve_end;
        self.header.counts[FrameStream::CurveBand as usize] = band_end;
        self.header.counts[FrameStream::CurveIndex as usize] = index_end;
        Ok(band_start..band_end)
    }

    fn push_pass_op(&mut self, value: PassOp) -> Result<u32, FrameError> {
        self.push_op(&value)
    }

    fn seal(&mut self) -> Result<FrameHeader, FrameError> {
        validate_dimensions(self.header.viewport_px, self.header.scale)?;
        require(self.group_depth == 0, FrameError::Invalid("isolated group begins without a matching end"))?;
        self.header.offsets = stream_offsets(self.header.counts)?;
        self.sealed = true;
        Ok(self.header)
    }
}

/// Stores each GPU record in a naturally aligned typed vector.
pub struct RamFrameWriter {
    state: NullFrameWriter,
    streams: RamStreams,
}

impl RamFrameWriter {
    pub fn new(viewport_px: [f32; 2], scale: f32) -> Self {
        Self { state: NullFrameWriter::new(viewport_px, scale), streams: RamStreams::default() }
    }

    pub fn finish(mut self) -> Result<RamFrame, FrameError> {
        let header = self.seal()?;
        Ok(RamFrame { header, streams: self.streams })
    }
}

/// Owned, sealed RAM frame storage. Borrow it immutably through a frame view.
pub struct RamFrame {
    header: FrameHeader,
    streams: RamStreams,
}

#[derive(Default)]
struct RamStreams {
    transforms: Vec<Transform2D>,
    clip_nodes: Vec<ClipNode>,
    clip_shapes: Vec<ClipShape>,
    draws: Vec<DrawItem>,
    gradients: Vec<GradientParam>,
    gradient_stops: Vec<GradientStop>,
    shadows: Vec<ShadowParam>,
    video_colors: Vec<VideoColorParam>,
    curves: Vec<QuadraticBezier>,
    bands: Vec<CurveBand>,
    curve_indices: Vec<u32>,
    pass_ops: Vec<PassOp>,
}

impl RamFrame {
    pub fn view(&self) -> FrameView<'_> {
        FrameView {
            header: &self.header,
            streams: FrameStreams {
                transforms: &self.streams.transforms,
                clip_nodes: &self.streams.clip_nodes,
                clip_shapes: &self.streams.clip_shapes,
                draws: &self.streams.draws,
                gradients: &self.streams.gradients,
                gradient_stops: &self.streams.gradient_stops,
                shadows: &self.streams.shadows,
                video_colors: &self.streams.video_colors,
                curves: &self.streams.curves,
                bands: &self.streams.bands,
                curve_indices: &self.streams.curve_indices,
                pass_ops: &self.streams.pass_ops,
            },
        }
    }
}

impl FrameWriter for RamFrameWriter {
    fn set_text_contrast(&mut self, value: f32) -> Result<(), FrameError> {
        self.state.set_text_contrast(value)
    }

    fn push_transform(&mut self, value: Transform2D) -> Result<u32, FrameError> {
        let index = self.state.push_transform(value)?;
        self.streams.transforms.push(value);
        Ok(index)
    }

    fn push_clip_node(&mut self, value: ClipNode) -> Result<u32, FrameError> {
        let index = self.state.push_clip_node(value)?;
        self.streams.clip_nodes.push(value);
        Ok(index)
    }

    fn push_clip_shape(&mut self, value: ClipShape) -> Result<u32, FrameError> {
        let index = self.state.push_clip_shape(value)?;
        self.streams.clip_shapes.push(value);
        Ok(index)
    }

    fn push_draw(&mut self, value: DrawItem) -> Result<u32, FrameError> {
        let index = self.state.push_draw(value)?;
        self.streams.draws.push(value);
        Ok(index)
    }

    fn push_param(&mut self, value: ParamRecord) -> Result<u32, FrameError> {
        let index = self.state.push_parameter(&value)?;
        match value {
            ParamRecord::Gradient(value) => self.streams.gradients.push(value),
            ParamRecord::GradientStop(value) => self.streams.gradient_stops.push(value),
            ParamRecord::Shadow(value) => self.streams.shadows.push(value),
            ParamRecord::VideoColor(value) => self.streams.video_colors.push(value),
        }
        Ok(index)
    }

    fn push_transient_curves(
        &mut self,
        curves: &[QuadraticBezier],
        bands: &[CurveBand],
        indices: &[u32],
    ) -> Result<Range<u32>, FrameError> {
        let curve_base = self.state.count(FrameStream::QuadraticBezier);
        let index_base = self.state.count(FrameStream::CurveIndex);
        let result = self.state.push_transient_curves(curves, bands, indices)?;
        self.streams.curves.extend_from_slice(curves);
        self.streams.bands.extend(bands.iter().map(|&band| CurveBand { first_index: band.first_index + index_base, ..band }));
        self.streams.curve_indices.extend(indices.iter().map(|&index| index + curve_base));
        Ok(result)
    }

    fn push_pass_op(&mut self, value: PassOp) -> Result<u32, FrameError> {
        let index = self.state.push_op(&value)?;
        self.streams.pass_ops.push(value);
        Ok(index)
    }

    fn seal(&mut self) -> Result<FrameHeader, FrameError> {
        self.state.seal()
    }
}

fn wire_count(count: usize) -> Result<u32, FrameError> {
    u32::try_from(count).map_err(|_| FrameError::SizeOverflow)
}

/// All offsets are relative to a canonical packed GPU upload, regardless of backing storage.
pub(super) fn stream_offsets(counts: [u32; FrameStream::COUNT]) -> Result<[u32; FrameStream::COUNT], FrameError> {
    let mut offsets = [0; FrameStream::COUNT];
    let mut end = 0_u32;
    for stream in FrameStream::ALL {
        let index = stream as usize;
        let offset = end.checked_next_multiple_of(16).ok_or(FrameError::SizeOverflow)?;
        offsets[index] = offset;
        let size = counts[index].checked_mul(stream.stride()).ok_or(FrameError::SizeOverflow)?;
        end = offset.checked_add(size).ok_or(FrameError::SizeOverflow)?;
    }
    Ok(offsets)
}

fn validate_dimensions(viewport_px: [f32; 2], scale: f32) -> Result<(), FrameError> {
    require(
        viewport_px.into_iter().all(|value| value.is_finite() && value >= 0.0) && scale.is_finite() && scale > 0.0,
        FrameError::Invalid("frame viewport or scale is invalid"),
    )
}

fn finite<const N: usize>(values: [f32; N]) -> Result<(), FrameError> {
    require(values.into_iter().all(f32::is_finite), FrameError::Invalid("frame record contains a nonfinite value"))
}

fn check_padding(zero: bool) -> Result<(), FrameError> {
    require(zero, FrameError::Invalid("frame record has nonzero reserved padding"))
}

fn check_color(color: PackedColor) -> Result<(), FrameError> {
    let rgba = unpack_half4(color);
    finite(rgba)?;
    check_opacity(rgba[3])
}

fn check_opacity(value: f32) -> Result<(), FrameError> {
    require((0.0..=1.0).contains(&value), FrameError::Invalid("frame opacity is outside the unit interval"))
}

fn check_range(first: u32, count: u32, limit: u32) -> Result<(), FrameError> {
    require(first.checked_add(count).is_some_and(|end| end <= limit), FrameError::Invalid("frame stream range is out of bounds"))
}

fn require(condition: bool, error: FrameError) -> Result<(), FrameError> {
    if condition { Ok(()) } else { Err(error) }
}
