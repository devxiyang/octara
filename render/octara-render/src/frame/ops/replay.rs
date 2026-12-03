use std::fmt;

use super::{BackdropStyle, PassOp};
use crate::frame::abi::{CurveDraw, CurveSpaceId};
use octara_core::model::backdrop::BackdropBlendMode;

const MAGIC: [u8; 4] = *b"OFRM";
const VERSION: u32 = 1;
const JOB_BYTES: usize = 13 * 4;
const DRAW_SPAN: u32 = 0;
const BACKDROP_BLUR: u32 = 1;
const BEGIN_GROUP: u32 = 2;
const END_GROUP: u32 = 3;
const CUSTOM_PASS: u32 = 4;

/// Content identifier used by the enclosing capture to resolve an asset payload.
pub type ReplayAssetId = [u8; 32];

/// Capture-local asset tables. Array positions are portable ordinals.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReplayAssets {
    pub atlas_pages: Vec<ReplayAssetId>,
    pub curve_chunks: Vec<ReplayAssetId>,
    pub custom_passes: Vec<ReplayAssetId>,
}

/// A raster job whose page and nonzero curve space resolve through the capture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReplayGlyphRasterJob {
    pub atlas_page: u32,
    pub rect_px: [u32; 4],
    pub outline: CurveDraw,
}

/// Versioned painter-order and raster controls for a frame capture.
/// The enclosing capture owns the draw streams and resolves the asset IDs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReplayOps {
    pub assets: ReplayAssets,
    pub ops: Vec<PassOp>,
    pub raster_jobs: Vec<ReplayGlyphRasterJob>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayError {
    InvalidHeader,
    UnsupportedVersion(u32),
    CountOverflow,
    Truncated,
    UnknownOp(u32),
    UnknownBackdropBlend(u32),
    UnknownAsset,
    TrailingBytes,
}

impl fmt::Display for ReplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::InvalidHeader => f.write_str("invalid frame replay header"),
            Self::UnsupportedVersion(version) => write!(f, "unsupported frame replay version {version}"),
            Self::CountOverflow => f.write_str("frame replay record count overflows"),
            Self::Truncated => f.write_str("truncated frame replay"),
            Self::UnknownOp(tag) => write!(f, "unknown frame replay operation {tag}"),
            Self::UnknownBackdropBlend(mode) => write!(f, "unknown frame replay backdrop blend mode {mode}"),
            Self::UnknownAsset => f.write_str("frame replay references an unknown asset"),
            Self::TrailingBytes => f.write_str("unexpected trailing frame replay bytes"),
        }
    }
}

impl std::error::Error for ReplayError {}

impl ReplayOps {
    /// Encodes fixed-width little-endian values and explicit operation tags.
    pub fn encode(&self) -> Result<Vec<u8>, ReplayError> {
        self.validate_assets()?;
        let counts = [
            self.assets.atlas_pages.len(),
            self.assets.curve_chunks.len(),
            self.assets.custom_passes.len(),
            self.ops.len(),
            self.raster_jobs.len(),
        ];
        let mut output = MAGIC.to_vec();
        words(&mut output, [VERSION]);
        for count in counts {
            words(&mut output, [u32::try_from(count).map_err(|_| ReplayError::CountOverflow)?]);
        }
        for table in [&self.assets.atlas_pages, &self.assets.curve_chunks, &self.assets.custom_passes] {
            for asset in table {
                output.extend_from_slice(asset);
            }
        }
        for op in &self.ops {
            match op {
                PassOp::DrawSpan(span) => words(&mut output, [DRAW_SPAN, span.start, span.end]),
                PassOp::BackdropBlur { rect, sigma_px, clip_chain_id, tint, style, flags } => {
                    words(&mut output, [BACKDROP_BLUR]);
                    words(&mut output, rect.map(f32::to_bits));
                    words(&mut output, [sigma_px.to_bits(), *clip_chain_id, *tint, *flags, style.blend_mode as u32]);
                    words(&mut output, style.values().map(f32::to_bits));
                }
                PassOp::BeginGroup { rect, opacity, clip_chain_id, target_format, flags } => {
                    words(&mut output, [BEGIN_GROUP]);
                    words(&mut output, rect.map(f32::to_bits));
                    words(&mut output, [opacity.to_bits(), *clip_chain_id, *target_format, *flags]);
                }
                PassOp::EndGroup => words(&mut output, [END_GROUP]),
                PassOp::CustomPass { pass_id } => words(&mut output, [CUSTOM_PASS, *pass_id]),
            }
        }
        for job in &self.raster_jobs {
            let outline = job.outline;
            words(&mut output, [job.atlas_page]);
            words(&mut output, job.rect_px);
            words(&mut output, [outline.curve_space_id.0, outline.first_band, outline.band_count, outline.fill_flags]);
            words(&mut output, outline.curve_bounds.map(f32::to_bits));
        }
        Ok(output)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ReplayError> {
        let mut input = Reader(bytes);
        if input.read::<4>()? != MAGIC {
            return Err(ReplayError::InvalidHeader);
        }
        let [version] = input.words()?;
        if version != VERSION {
            return Err(ReplayError::UnsupportedVersion(version));
        }
        let counts = input.words::<5>()?.map(|count| count as usize);
        let [atlas_pages, curve_chunks, custom_passes, ops, raster_jobs] = counts;
        let minimum = counts
            .into_iter()
            .zip([32, 32, 32, 4, JOB_BYTES])
            .try_fold(0_usize, |bytes, (count, stride)| bytes.checked_add(count.checked_mul(stride)?))
            .ok_or(ReplayError::CountOverflow)?;
        if input.0.len() < minimum {
            return Err(ReplayError::Truncated);
        }
        let replay = Self {
            assets: ReplayAssets {
                atlas_pages: (0..atlas_pages).map(|_| input.read()).collect::<Result<_, _>>()?,
                curve_chunks: (0..curve_chunks).map(|_| input.read()).collect::<Result<_, _>>()?,
                custom_passes: (0..custom_passes).map(|_| input.read()).collect::<Result<_, _>>()?,
            },
            ops: (0..ops).map(|_| input.op()).collect::<Result<_, _>>()?,
            raster_jobs: (0..raster_jobs).map(|_| input.job()).collect::<Result<_, _>>()?,
        };
        if !input.0.is_empty() {
            return Err(ReplayError::TrailingBytes);
        }
        replay.validate_assets()?;
        Ok(replay)
    }

    fn validate_assets(&self) -> Result<(), ReplayError> {
        let valid_passes = self.ops.iter().all(|op| match op {
            PassOp::CustomPass { pass_id } => (*pass_id as usize) < self.assets.custom_passes.len(),
            _ => true,
        });
        let valid_jobs = self.raster_jobs.iter().all(|job| {
            (job.atlas_page as usize) < self.assets.atlas_pages.len()
                && (job.outline.curve_space_id.0 as usize) <= self.assets.curve_chunks.len()
        });
        if !valid_passes || !valid_jobs {
            return Err(ReplayError::UnknownAsset);
        }
        Ok(())
    }
}

fn words<const N: usize>(output: &mut Vec<u8>, fields: [u32; N]) {
    for field in fields {
        output.extend_from_slice(&field.to_le_bytes());
    }
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn read<const N: usize>(&mut self) -> Result<[u8; N], ReplayError> {
        let (value, tail) = self.0.split_first_chunk::<N>().ok_or(ReplayError::Truncated)?;
        self.0 = tail;
        Ok(*value)
    }

    fn words<const N: usize>(&mut self) -> Result<[u32; N], ReplayError> {
        let mut words = [0; N];
        for word in &mut words {
            *word = u32::from_le_bytes(self.read()?);
        }
        Ok(words)
    }

    fn floats<const N: usize>(&mut self) -> Result<[f32; N], ReplayError> {
        Ok(self.words()?.map(f32::from_bits))
    }

    fn op(&mut self) -> Result<PassOp, ReplayError> {
        let [tag] = self.words()?;
        Ok(match tag {
            DRAW_SPAN => {
                let [start, end] = self.words()?;
                PassOp::DrawSpan(start..end)
            }
            BACKDROP_BLUR => {
                let rect = self.floats()?;
                let [sigma_px, clip_chain_id, tint, flags, blend] = self.words()?;
                let blend_mode = match blend {
                    0 => BackdropBlendMode::Normal,
                    1 => BackdropBlendMode::Multiply,
                    2 => BackdropBlendMode::Overlay,
                    3 => BackdropBlendMode::ColorDodge,
                    _ => return Err(ReplayError::UnknownBackdropBlend(blend)),
                };
                let [saturation, contrast, vibrancy, grain, highlight, chromatic] = self.floats()?;
                let style = BackdropStyle { saturation, contrast, vibrancy, grain, highlight, chromatic, blend_mode };
                PassOp::BackdropBlur { rect, sigma_px: f32::from_bits(sigma_px), clip_chain_id, tint, style, flags }
            }
            BEGIN_GROUP => {
                let rect = self.floats()?;
                let [opacity, clip_chain_id, target_format, flags] = self.words()?;
                PassOp::BeginGroup { rect, opacity: f32::from_bits(opacity), clip_chain_id, target_format, flags }
            }
            END_GROUP => PassOp::EndGroup,
            CUSTOM_PASS => {
                let [pass_id] = self.words()?;
                PassOp::CustomPass { pass_id }
            }
            tag => return Err(ReplayError::UnknownOp(tag)),
        })
    }

    fn job(&mut self) -> Result<ReplayGlyphRasterJob, ReplayError> {
        let [atlas_page] = self.words()?;
        let rect_px = self.words()?;
        let [space, first_band, band_count, fill_flags] = self.words()?;
        let outline = CurveDraw { curve_space_id: CurveSpaceId(space), first_band, band_count, fill_flags, curve_bounds: self.floats()? };
        Ok(ReplayGlyphRasterJob { atlas_page, rect_px, outline })
    }
}
