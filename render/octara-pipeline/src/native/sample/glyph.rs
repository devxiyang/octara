//! Physical pixel placement for the glyph atlas.

use octara_core::model::{
    geometry::{Point, Rect},
    window::TextHintingPreference,
};
use octara_render::frame::assets::{GlyphHintMode, GlyphPixels, HintSpec};

#[derive(Clone, Copy)]
pub(super) struct PixelGrid {
    origin: [f32; 2],
    scale: f32,
    ppem: u16,
    phases: u8,
    mode: GlyphHintMode,
}

impl PixelGrid {
    pub(super) fn for_glyph_run(
        matrix: [f32; 6],
        device_scale: f32,
        size: f32,
        animated: bool,
        hinting: TextHintingPreference,
    ) -> Option<Self> {
        let [xx, yx, xy, yy, tx, ty] = matrix;
        let scale = xx * device_scale;
        let physical_size = size * scale;
        if animated
            || xx <= 0.0
            || yy <= 0.0
            || yx.abs() >= 1e-4
            || xy.abs() >= 1e-4
            || (xx - yy).abs() >= 1e-4
            || !(6.0..=48.0).contains(&physical_size)
        {
            return None;
        }
        let ppem = physical_size.round() as u16;
        let phases = match ppem {
            ..=20 => 4,
            21..=36 => 2,
            _ => 1,
        };
        let mode = if physical_size > 28.0 {
            GlyphHintMode::None
        } else {
            match hinting {
                TextHintingPreference::Auto if scale < 1.75 => GlyphHintMode::SmoothLight,
                TextHintingPreference::Slight => GlyphHintMode::SmoothLight,
                TextHintingPreference::Full => GlyphHintMode::SmoothNormal,
                TextHintingPreference::None | TextHintingPreference::Auto => GlyphHintMode::None,
            }
        };
        Some(Self { origin: [tx * device_scale, ty * device_scale], scale, ppem, phases, mode })
    }

    pub(super) fn physical_x(self, point: Point) -> f32 {
        point.x * self.scale + self.origin[0]
    }

    pub(super) fn spec(self, point: Point) -> HintSpec {
        let phases = f32::from(self.phases);
        let x = self.physical_x(point);
        let phase = (x * phases).round().rem_euclid(phases) as u8;
        HintSpec { ppem_px: self.ppem, subpixel_x: phase * (4 / self.phases), mode: self.mode }
    }

    pub(super) fn rect(self, point: Point, pixel: GlyphPixels) -> Rect {
        let [ox, oy] = self.origin;
        let baseline = point.x * self.scale + ox;
        // Keep the resident phase as close as possible to the authored position,
        // including when the phase belongs to the preceding or following cell.
        let x = (baseline - f32::from(pixel.subpixel_x) * 0.25).round();
        let y = (point.y * self.scale + oy).round();
        Rect::new(
            (x + pixel.origin[0] as f32 - ox) / self.scale,
            (y + pixel.origin[1] as f32 - oy) / self.scale,
            pixel.size[0] as f32 / self.scale,
            pixel.size[1] as f32 / self.scale,
        )
    }
}
