//! CPU metadata needed to encode a sealed RAM or mapped frame.

use octara_render::frame::{
    CurveDraw, CurveSpaceId, DrawItem, DrawKind, FrameHeader, FrameStreams, FrameView, GlyphRasterJob, PassOp, Transform2D,
};
use std::ops::Range;

#[derive(Clone, Copy)]
pub(super) struct FrameData<'a> {
    pub(super) header: &'a FrameHeader,
    pub(super) pass_ops: &'a [PassOp],
    pub(super) raster_jobs: &'a [GlyphRasterJob],
    metadata: Source<'a>,
}

#[derive(Clone, Copy)]
enum Source<'a> {
    Ram(FrameStreams<'a>),
    Mapped(&'a MappedMetadata),
}

#[derive(Default)]
pub(super) struct MappedMetadata {
    parents: Vec<u32>,
    clip_ids: Vec<u32>,
    cutouts: Vec<u32>,
    transform_axes: Vec<[f32; 4]>,
    asset_ids: Vec<AssetReference>,
    pub(super) pass_ops: Vec<PassOp>,
    pub(super) raster_jobs: Vec<GlyphRasterJob>,
}

#[derive(Clone, Copy)]
pub(super) enum AssetReference {
    GlyphPage(u32),
    Image(u32),
    Curve(CurveReference),
}

#[derive(Clone, Copy)]
pub(super) struct CurveReference {
    pub(super) space: CurveSpaceId,
    pub(super) first_band: u32,
    pub(super) band_count: u32,
}

impl From<CurveDraw> for CurveReference {
    fn from(curve: CurveDraw) -> Self {
        Self { space: curve.curve_space_id, first_band: curve.first_band, band_count: curve.band_count }
    }
}

impl AssetReference {
    fn from_draw(draw: &DrawItem) -> Option<Self> {
        // These fields are the leading, full-width words of their validated payloads.
        match draw.kind()? {
            DrawKind::Glyph => Some(Self::GlyphPage(draw.payload[0])),
            DrawKind::Image => Some(Self::Image(draw.payload[0])),
            DrawKind::Curve if draw.payload[0] != CurveSpaceId::TRANSIENT.0 => Some(Self::Curve(CurveReference {
                space: CurveSpaceId(draw.payload[0]),
                first_band: draw.payload[1],
                band_count: draw.payload[2],
            })),
            _ => None,
        }
    }
}

impl MappedMetadata {
    pub(super) fn reset(&mut self) {
        self.parents.clear();
        self.clip_ids.clear();
        self.cutouts.clear();
        self.transform_axes.clear();
        self.asset_ids.clear();
        self.pass_ops.clear();
        self.raster_jobs.clear();
    }

    pub(super) fn push_parent(&mut self, parent: u32) {
        self.parents.push(parent);
    }

    pub(super) fn push_transform(&mut self, transform: Transform2D) {
        let [xx, yx, xy, yy, _, _] = transform.m;
        self.transform_axes.push([xx, yx, xy, yy]);
    }

    pub(super) fn push_draw(&mut self, id: u32, item: &DrawItem) {
        self.clip_ids.push(item.clip_chain_id);
        if is_cutout(item) {
            self.cutouts.push(id);
        }
        self.asset_ids.extend(AssetReference::from_draw(item));
    }
}

impl<'a> FrameData<'a> {
    pub(super) fn ram(view: FrameView<'a>) -> Self {
        Self {
            header: view.header,
            pass_ops: view.streams.pass_ops,
            raster_jobs: view.streams.raster_jobs,
            metadata: Source::Ram(view.streams),
        }
    }

    pub(super) fn mapped(header: &'a FrameHeader, metadata: &'a MappedMetadata) -> Self {
        Self { header, pass_ops: &metadata.pass_ops, raster_jobs: &metadata.raster_jobs, metadata: Source::Mapped(metadata) }
    }

    pub(super) fn clip_count(&self) -> usize {
        match self.metadata {
            Source::Ram(streams) => streams.clip_nodes.len(),
            Source::Mapped(metadata) => metadata.parents.len(),
        }
    }

    pub(super) fn clip_parent(&self, clip: u32) -> u32 {
        match self.metadata {
            Source::Ram(streams) => streams.clip_nodes[clip as usize].parent_id,
            Source::Mapped(metadata) => metadata.parents[clip as usize],
        }
    }

    pub(super) fn draw_clip(&self, draw: u32) -> u32 {
        match self.metadata {
            Source::Ram(streams) => streams.draws[draw as usize].clip_chain_id,
            Source::Mapped(metadata) => metadata.clip_ids[draw as usize],
        }
    }

    pub(super) fn transform_axes(&self, id: u32) -> Option<[f32; 4]> {
        match self.metadata {
            Source::Ram(streams) => {
                let [xx, yx, xy, yy, _, _] = streams.transforms.get(id as usize)?.m;
                Some([xx, yx, xy, yy])
            }
            Source::Mapped(metadata) => metadata.transform_axes.get(id as usize).copied(),
        }
    }

    pub(super) fn visit_assets<E>(&self, mut visit: impl FnMut(AssetReference) -> Result<(), E>) -> Result<(), E> {
        match self.metadata {
            Source::Ram(streams) => streams.draws.iter().filter_map(AssetReference::from_draw).try_for_each(visit),
            Source::Mapped(metadata) => metadata.asset_ids.iter().copied().try_for_each(&mut visit),
        }
    }

    pub(super) fn cutout_runs(&self, span: Range<u32>) -> DrawRuns<'a> {
        DrawRuns { span, metadata: self.metadata }
    }

    pub(super) fn has_cutout(&self, span: &Range<u32>) -> bool {
        match self.metadata {
            Source::Ram(streams) => streams.draws[span.start as usize..span.end as usize].iter().any(is_cutout),
            Source::Mapped(metadata) => {
                let first = metadata.cutouts.partition_point(|&entry| entry < span.start);
                metadata.cutouts.get(first).is_some_and(|&entry| entry < span.end)
            }
        }
    }
}

pub(super) struct DrawRuns<'a> {
    span: Range<u32>,
    metadata: Source<'a>,
}

impl Iterator for DrawRuns<'_> {
    type Item = (bool, Range<u32>);

    fn next(&mut self) -> Option<Self::Item> {
        let range = &mut self.span;
        if range.start >= range.end {
            return None;
        }
        let start = range.start;
        let (cutout, end) = match self.metadata {
            Source::Ram(streams) => {
                let draws = &streams.draws[start as usize..range.end as usize];
                let cutout = is_cutout(&draws[0]);
                let count = draws.iter().take_while(|draw| is_cutout(draw) == cutout).count();
                (cutout, start + count as u32)
            }
            Source::Mapped(metadata) => {
                let first = metadata.cutouts.partition_point(|&entry| entry < start);
                let markers = &metadata.cutouts[first..];
                if markers.first() == Some(&start) {
                    let count = markers.iter().enumerate().take_while(|(index, marker)| **marker == start + *index as u32).count();
                    (true, (start + count as u32).min(range.end))
                } else {
                    (false, markers.first().copied().unwrap_or(range.end).min(range.end))
                }
            }
        };
        range.start = end;
        Some((cutout, start..end))
    }
}

fn is_cutout(draw: &DrawItem) -> bool {
    draw.kind() == Some(DrawKind::Cutout)
}
