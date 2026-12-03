//! Convert the submitted CPU hit world into Wayland surface-local input holes.

use octara_core::model::geometry::{Point, Rect, Size};
use octara_pipeline::NativeHitRegions;
use smithay_client_toolkit::compositor::{CompositorState, Region};
use wayland_client::protocol::wl_surface::WlSurface;

#[derive(Default)]
pub(super) struct InputRegion {
    extent: [i32; 2],
    current: Vec<InputOp>,
    staged: Vec<InputOp>,
    raster: Vec<[i32; 4]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct InputOp {
    rect: [i32; 4],
    subtract: bool,
}

impl InputRegion {
    pub(super) fn update(&mut self, compositor: &CompositorState, surface: &WlSurface, size: Size, hits: &NativeHitRegions) {
        let extent = [size.width.ceil() as i32, size.height.ceil() as i32];
        let viewport = Rect::new(0.0, 0.0, size.width, size.height);
        self.staged.clear();
        if let Some(layers) = hits.rectangular_layers() {
            self.staged.extend(layers.into_iter().filter_map(|(rect, subtract)| {
                let rect = rect.intersect(&viewport);
                let [left, top, right, bottom] = [rect.x, rect.y, rect.right(), rect.bottom()].map(cell);
                (right > left && bottom > top).then_some(InputOp { rect: [left, top, right - left, bottom - top], subtract })
            }));
        } else {
            self.raster.clear();
            let cutouts = hits.cutout_bounds().map(|rect| rect.intersect(&viewport)).filter(|rect| !rect.is_empty());
            input_holes(&mut self.raster, cutouts, |point| hits.native_at(point).is_some());
            self.staged.extend(self.raster.iter().copied().map(|rect| InputOp { rect, subtract: true }));
        }
        if self.current == self.staged && (self.current.is_empty() || self.extent == extent) {
            return;
        }
        if !self.staged.iter().any(|op| op.subtract) {
            surface.set_input_region(None);
        } else {
            let Ok(region) = Region::new(compositor) else { return };
            region.add(0, 0, extent[0], extent[1]);
            for &InputOp { rect: [x, y, width, height], subtract } in &self.staged {
                if subtract {
                    region.subtract(x, y, width, height);
                } else {
                    region.add(x, y, width, height);
                }
            }
            surface.set_input_region(Some(region.wl_region()));
        }
        // The next Wayland surface commit applies this region with its drawable.
        std::mem::swap(&mut self.current, &mut self.staged);
        self.extent = extent;
    }

    pub(super) fn clear(&mut self, surface: &WlSurface) {
        if !self.current.is_empty() {
            self.current.clear();
            surface.set_input_region(None);
        }
    }
}

fn cell(edge: f32) -> i32 {
    (edge - 0.5).ceil() as i32
}

fn input_holes(out: &mut Vec<[i32; 4]>, cutouts: impl Iterator<Item = Rect>, native_at: impl Fn(Point) -> bool) {
    for rect in cutouts {
        let x0 = cell(rect.x);
        let x1 = cell(rect.right());
        for y in cell(rect.y)..cell(rect.bottom()) {
            let mut start = None;
            for x in x0..x1 {
                if native_at(Point::new(x as f32 + 0.5, y as f32 + 0.5)) {
                    start.get_or_insert(x);
                } else if let Some(start) = start.take() {
                    add_span(out, start, y, x - start);
                }
            }
            if let Some(start) = start {
                add_span(out, start, y, x1 - start);
            }
        }
    }
}

fn add_span(out: &mut Vec<[i32; 4]>, x: i32, y: i32, width: i32) {
    if let Some(last) = out.last_mut()
        && last[0] == x
        && last[2] == width
        && last[1] + last[3] == y
    {
        last[3] += 1;
    } else {
        out.push([x, y, width, 1]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rectangles_follow_exact_rounded_coverage_and_leave_occluders_interactive() {
        let cutout = Rect::new(1.0, 1.0, 12.0, 12.0);
        let obstacle = Rect::new(3.0, 4.0, 4.0, 8.0);
        let covers = |point| cutout.contains_rounded(point, [6.0; 4]) && !obstacle.contains(point);
        let mut holes = Vec::new();
        input_holes(&mut holes, std::iter::once(cutout), covers);
        for y in 0..16 {
            for x in 0..16 {
                let removed = holes.iter().any(|&[left, top, width, height]| x >= left && x < left + width && y >= top && y < top + height);
                let point = Point::new(x as f32 + 0.5, y as f32 + 0.5);
                assert_eq!(removed, covers(point), "input cell at ({x}, {y})");
            }
        }
    }
}
