//! Bounds the graph before calling the font painter, whose callbacks cannot abort traversal.

use super::{MAX_DEPTH, MAX_OPS};
use skrifa::{
    GlyphId,
    color::ColorGlyphFormat,
    raw::tables::colr::{Colr, Paint},
};

pub(super) fn check(table: &Colr<'_>, glyph: GlyphId, format: ColorGlyphFormat) -> Option<()> {
    if matches!(format, ColorGlyphFormat::ColrV1) {
        let (paint, _) = table.v1_base_glyph(glyph)?;
        let mut budget = MAX_OPS;
        walk(table, paint, 0, &mut budget)
    } else {
        let layers = table.v0_base_glyph(glyph)?;
        (layers.len() <= MAX_OPS / 3).then_some(())
    }
}

fn take(budget: &mut usize, count: usize) -> Option<()> {
    *budget = budget.checked_sub(count)?;
    Some(())
}

fn walk<'a>(table: &Colr<'a>, paint: Paint<'a>, depth: usize, budget: &mut usize) -> Option<()> {
    if depth >= MAX_DEPTH {
        return None;
    }
    take(budget, 1)?;
    let child = match paint {
        Paint::Solid(_) | Paint::VarSolid(_) => return Some(()),
        Paint::LinearGradient(p) => return take(budget, p.color_line().ok()?.color_stops().len()),
        Paint::VarLinearGradient(p) => return take(budget, p.color_line().ok()?.color_stops().len()),
        Paint::RadialGradient(p) => return take(budget, p.color_line().ok()?.color_stops().len()),
        Paint::VarRadialGradient(p) => return take(budget, p.color_line().ok()?.color_stops().len()),
        Paint::SweepGradient(p) => return take(budget, p.color_line().ok()?.color_stops().len()),
        Paint::VarSweepGradient(p) => return take(budget, p.color_line().ok()?.color_stops().len()),
        Paint::ColrLayers(p) => {
            let first = p.first_layer_index() as usize;
            for i in first..first.checked_add(p.num_layers() as usize)? {
                walk(table, table.v1_layer(i)?.0, depth + 1, budget)?;
            }
            return Some(());
        }
        Paint::Composite(p) => {
            walk(table, p.backdrop_paint().ok()?, depth + 1, budget)?;
            p.source_paint().ok()?
        }
        Paint::ColrGlyph(p) => table.v1_base_glyph(p.glyph_id().into())?.0,
        Paint::Glyph(p) => p.paint().ok()?,
        Paint::Glyph2(p) => p.paint().ok()?,
        Paint::Transform(p) => p.paint().ok()?,
        Paint::VarTransform(p) => p.paint().ok()?,
        Paint::Translate(p) => p.paint().ok()?,
        Paint::VarTranslate(p) => p.paint().ok()?,
        Paint::Scale(p) => p.paint().ok()?,
        Paint::VarScale(p) => p.paint().ok()?,
        Paint::ScaleAroundCenter(p) => p.paint().ok()?,
        Paint::VarScaleAroundCenter(p) => p.paint().ok()?,
        Paint::ScaleUniform(p) => p.paint().ok()?,
        Paint::VarScaleUniform(p) => p.paint().ok()?,
        Paint::ScaleUniformAroundCenter(p) => p.paint().ok()?,
        Paint::VarScaleUniformAroundCenter(p) => p.paint().ok()?,
        Paint::Rotate(p) => p.paint().ok()?,
        Paint::VarRotate(p) => p.paint().ok()?,
        Paint::RotateAroundCenter(p) => p.paint().ok()?,
        Paint::VarRotateAroundCenter(p) => p.paint().ok()?,
        Paint::Skew(p) => p.paint().ok()?,
        Paint::VarSkew(p) => p.paint().ok()?,
        Paint::SkewAroundCenter(p) => p.paint().ok()?,
        Paint::VarSkewAroundCenter(p) => p.paint().ok()?,
    };
    walk(table, child, depth + 1, budget)
}
