use super::{Area, Raster};
use crate::cell::{self, Cell};
use octara_core::model::geometry::{Rect, Size};
use octara_core::model::image::{Image, ImageSource, MediaAsset, ObjectFit};
use octara_core::model::theme::Color;
use octara_core::tree::{NodeId, Tree};

pub(crate) fn image_pixels(tree: &Tree, node: NodeId) -> Option<(&Image, ObjectFit)> {
    if let Some(slot) = tree.image(node) {
        return Some((&slot.image, slot.fit));
    }
    let slot = tree.media_source(node)?;
    if let Some(MediaAsset::Pixels(image)) = &slot.asset {
        Some((image, slot.fit))
    } else if let ImageSource::Pixels(image) = &slot.source {
        Some((image, slot.fit))
    } else {
        None
    }
}

impl Raster<'_> {
    pub(super) fn draw_image(&mut self, (image, fit): (&Image, ObjectFit), bounds: Area, visible: Area, opacity: f32) {
        let image = image.frame();
        if image.width == 0 || image.height == 0 || image.rgba.is_empty() || !bounds.nonempty() {
            return;
        }
        // A terminal cell has two vertical samples. Fit in that pixel space.
        let pixels =
            Rect::new(bounds.x as f32, (2 * bounds.y) as f32, (bounds.right - bounds.x) as f32, (2 * (bounds.bottom - bounds.y)) as f32);
        let fit = if fit == ObjectFit::Fill { ObjectFit::Contain } else { fit };
        let placed = fit.place(Size::new(image.width as f32, image.height as f32), pixels);
        let sample = |x: i32, y: i32| {
            let u = (x as f32 + 0.5 - placed.x) / placed.w;
            let v = (y as f32 + 0.5 - placed.y) / placed.h;
            if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
                return Color::TRANSPARENT;
            }
            let x = ((u * image.width as f32) as usize).min(image.width as usize - 1);
            let y = ((v * image.height as f32) as usize).min(image.height as usize - 1);
            let index = 4 * (y * image.width as usize + x);
            let rgba = std::array::from_fn(|channel| f32::from(image.rgba[index + channel]) / 255.0);
            Color::new(rgba).with_alpha(rgba[3] * opacity)
        };
        let area = bounds.intersect(visible);
        for y in area.y..area.bottom {
            if !self.grid.touched(y as usize) {
                continue;
            }
            for x in area.x..area.right {
                let top = sample(x, y * 2);
                let bottom = sample(x, y * 2 + 1);
                if top.components[3] == 0.0 && bottom.components[3] == 0.0 {
                    continue;
                }
                let (col, row) = (x as usize, y as usize);
                let under = self.grid.cell(col, row).bg;
                let fg = cell::composite(top, under, self.canvas);
                let bg = cell::composite(bottom, under, self.canvas);
                self.grid.draw(col, row, "▀", 1, Cell { fg, bg, ..Default::default() });
            }
        }
    }
}
