//! Frozen drawing values shared by hosts, renderers and capture.

mod buckets;
#[path = "canvas.rs"]
mod canvas;
mod chunk;
mod snapshots;
pub use snapshots::SnapshotPool;
mod frame_scene;
mod glyph;
#[path = "icon.rs"]
mod icon;
mod item;
#[path = "path.rs"]
mod path;
mod picture;
mod program;

#[cfg(test)]
mod tests;

pub use crate::image::{Image, ImageFrame, NineSlice, ObjectFit, Sample};
pub use buckets::{PrimitiveBucketPool, PrimitiveBuckets, PrimitiveRun};
pub use canvas::{Canvas, CanvasOp, CanvasText};
pub use chunk::{
    ChunkId, ChunkRef, PaintChunk, PaintControl, Part, ScrollPlacement, ScrollPlacementPool, ScrollPlacements, ScrollbarPlacement,
    SpatialId, SpatialPart,
};
pub use frame_scene::{FrameChanges, FrameScene, PlacedDrawing, PlacedItem, PlacedPrimitives};
pub use glyph::{FontData, FontFace, FontId, Glyph, GlyphRun};
pub use icon::{Icon, IconShape, NodeIcon};
pub use item::{ExternalTexturePaint, ImagePaint, Item, PathPaint, Quad, Shadow};
pub use path::{FillRule, LineCap, LineJoin, Path, PathCmd, PathStyle, Stroke, Transform};
pub use picture::Picture;
pub use program::{CustomPaint, PaintInput, PaintMount, PaintProgram, TransitionPaint};
