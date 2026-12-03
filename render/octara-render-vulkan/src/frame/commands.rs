use octara_render::frame::{
    abi::{ClipNode, CurveDraw, CurveSpaceId, DrawItem, DrawKind, DrawPayload, FrameHeader, Transform2D},
    ops::{GlyphRasterJob, PassOp},
    view::FrameView,
};

/// The CPU data needed to dispatch the sealed GPU records in painter order.
#[derive(Clone, Copy)]
pub(super) struct FrameCommands<'a> {
    pub(super) header: &'a FrameHeader,
    pub(super) transforms: &'a [Transform2D],
    pub(super) clip_nodes: &'a [ClipNode],
    pub(super) draws: DrawCommands<'a>,
    pub(super) pass_ops: &'a [PassOp],
    pub(super) raster_jobs: &'a [GlyphRasterJob],
}

impl<'a> From<FrameView<'a>> for FrameCommands<'a> {
    fn from(frame: FrameView<'a>) -> Self {
        Self {
            header: frame.header,
            transforms: frame.streams.transforms,
            clip_nodes: frame.streams.clip_nodes,
            draws: DrawCommands::Staged(frame.streams.draws),
            pass_ops: frame.streams.pass_ops,
            raster_jobs: frame.streams.raster_jobs,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum DrawCommands<'a> {
    Staged(&'a [DrawItem]),
    Mapped(&'a [DrawCommand]),
}

impl DrawCommands<'_> {
    pub(super) fn at(self, index: u32) -> DrawCommand {
        match self {
            Self::Staged(items) => DrawCommand::from(items[index as usize]),
            Self::Mapped(items) => items[index as usize],
        }
    }

    pub(super) fn iter(self) -> impl Iterator<Item = DrawCommand> {
        let len = match self {
            Self::Staged(items) => items.len(),
            Self::Mapped(items) => items.len(),
        } as u32;
        (0..len).map(move |index| self.at(index))
    }
}

#[derive(Clone, Copy)]
pub(super) struct DrawCommand {
    pub(super) kind: DrawKind,
    pub(super) clip: u32,
    pub(super) asset: AssetRef,
}

impl From<DrawItem> for DrawCommand {
    fn from(draw: DrawItem) -> Self {
        let asset = match draw.decoded_payload().expect("validated draw payload") {
            DrawPayload::Curve(curve) => AssetRef::Curve(CurveRef::from(curve)),
            DrawPayload::Image(image) => AssetRef::Image(image.texture_slot),
            DrawPayload::Glyph(glyph) => AssetRef::Atlas(glyph.atlas_page),
            DrawPayload::Quad(_) | DrawPayload::Cutout(_) => AssetRef::None,
        };
        Self { kind: draw.kind().expect("validated draw kind"), clip: draw.clip_chain_id, asset }
    }
}

#[derive(Clone, Copy)]
pub(super) enum AssetRef {
    None,
    Curve(CurveRef),
    Image(u32),
    Atlas(u32),
}

#[derive(Clone, Copy)]
pub(super) struct CurveRef {
    pub(super) space: CurveSpaceId,
    pub(super) first_band: u32,
    pub(super) band_count: u32,
}

impl From<CurveDraw> for CurveRef {
    fn from(curve: CurveDraw) -> Self {
        Self { space: curve.curve_space_id, first_band: curve.first_band, band_count: curve.band_count }
    }
}
