//! Placement policy for the retained traversal.

use crate::plan::*;
use octara_model::paint::{PaintChunk, PlacedDrawing, PrimitiveRun};

/// The overscan window keeps geometry reusable while a scroll advances. Effects
/// with their own raster bounds and masks larger than the target stay in device coordinates.
pub(super) fn retained_table(scene: &FrameScene, target: TargetInfo) -> (CompositorTable, Vec2) {
    if !target.scale.is_finite() || target.scale <= 0.0 || (scene.scrolls.is_empty() && scene.reveals().is_empty()) {
        return Default::default();
    }
    let margin = Vec2::new(scene.size.width * 0.5, scene.size.height * 0.5);
    let features = scene.chunks.iter().fold(0, |features, chunk| features | chunk.chunk.feature_mask);
    const CHECK: u32 = PaintChunk::HAS_LAYER
        | PaintChunk::HAS_TRANSITION
        | PaintChunk::HAS_EXTERNAL
        | PaintChunk::HAS_NATIVE_CUT
        | PaintChunk::HAS_AUTHOR_PAINT
        | PaintChunk::HAS_PATHS;
    if features & CHECK != 0 && !compatible(scene, target, margin) {
        return Default::default();
    }
    let Some(mut table) = CompositorTable::new(scene, target.scale) else { return Default::default() };
    table.begin_coverage();
    (table, margin)
}

fn compatible(scene: &FrameScene, target: TargetInfo, margin: Vec2) -> bool {
    let [width, height] = target.extent;
    scene.placed_drawings_at(target.scale, margin).all(|drawing| match drawing {
        PlacedDrawing::Primitives(drawing) => {
            let first = drawing.first();
            drawing.buckets.runs().all(|(_, run)| match run {
                PrimitiveRun::Paths(paths) => paths.iter().all(|path| {
                    let path = path.clone().placed(first.local_offset, first.fade);
                    paths::place(&path, target.scale, UNCROPPED)
                        .is_none_or(|at| u64::from(at.width) * u64::from(at.height) <= u64::from(width) * u64::from(height))
                }),
                _ => true,
            })
        }
        PlacedDrawing::Control(placed) => match placed.item {
            Item::PushLayer { .. }
            | Item::PushTransform { .. }
            | Item::PushTransition(_)
            | Item::SkipTransition { .. }
            | Item::ExternalTexture(_)
            | Item::Native { cut: true, .. } => false,
            Item::Custom(paint) => {
                matches!(paint.program.downcast_ref::<BackdropEffect>(), Some(BackdropEffect::Builtin(_)))
                    || paint.program.downcast_ref::<ShaderMaterial>().is_some_and(|material| !material.uses_time())
            }
            _ => true,
        },
    })
}

pub(super) const UNCROPPED: (f32, f32, f32, f32) = (f32::NEG_INFINITY, f32::NEG_INFINITY, f32::INFINITY, f32::INFINITY);

pub(super) fn local_item(placed: PlacedItem<'_>) -> Cow<'_, Item> {
    if placed.local_offset == Vec2::default() && placed.fade >= 1.0 {
        Cow::Borrowed(placed.item)
    } else {
        Cow::Owned(placed.item.placed(placed.local_offset, placed.fade))
    }
}

pub(super) fn row(table: &mut CompositorTable, placed: PlacedItem<'_>) -> u32 {
    let row = table.row(placed.spatial_id, placed.spatial_offset_px).expect("placed drawing has a compositor row");
    table.record_coverage(placed, row);
    row
}
