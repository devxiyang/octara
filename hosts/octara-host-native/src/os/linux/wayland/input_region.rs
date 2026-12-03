//! Subsurface input holes expressed in Wayland surface-local integer coordinates.

use octara_core::model::geometry::Rect;
use octara_pipeline::GpuProjection;
use octara_render::abi::*;
use smithay_client_toolkit::compositor::{CompositorState, Region};
use wayland_client::protocol::wl_surface::WlSurface;

#[derive(Default)]
pub(super) struct InputRegion {
    extent: [i32; 2],
    current: Vec<Operation>,
    staged: Vec<Operation>,
    cutouts: Vec<Rect>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Operation {
    rect: [i32; 4],
    cut: bool,
}

impl InputRegion {
    pub(super) fn update(&mut self, compositor: &CompositorState, surface: &WlSurface, scene: &GpuProjection, world: &[WorldSpatial]) {
        let size = scene.viewport.size;
        let extent = [size.width.ceil() as i32, size.height.ceil() as i32];
        let viewport = Rect::new(0.0, 0.0, size.width, size.height);
        self.staged.clear();
        self.cutouts.clear();
        if scene.scene.flags & SCENE_HAS_NATIVE_CUTOUT != 0 {
            self.cutouts.extend(
                scene
                    .native_cutout_geometry_at(Some(world))
                    .filter(|shape| shape.opacity > 0.0)
                    .map(|shape| shape.rect.intersect(&shape.clip).intersect(&viewport))
                    .filter(|rect| !rect.is_empty()),
            );
        }
        if !self.cutouts.is_empty() {
            for (_, header, payload) in scene.primitives() {
                let Some(spatial) = world.get(header.spatial_id as usize) else { continue };
                if spatial.flags & WORLD_VISIBLE == 0 || spatial.flags & WORLD_CLIPPED_OUT != 0 || spatial.world_opacity <= 0.0 {
                    continue;
                }
                let Some((local, radii, cut)) = layer(*header, *payload) else { continue };
                let [sx, sy] = spatial.world_scale;
                if sx == 0.0 || sy == 0.0 {
                    continue;
                }
                let [x, y] = spatial.world_origin;
                let shape = Rect::new(
                    (x + local[0] * sx).min(x + local[2] * sx),
                    (y + local[1] * sy).min(y + local[3] * sy),
                    ((local[2] - local[0]) * sx).abs(),
                    ((local[3] - local[1]) * sy).abs(),
                );
                if !self.cutouts.iter().any(|hole| !shape.intersect(hole).is_empty()) {
                    continue;
                }
                let rounded = Rounded { rect: shape, radii: radii.map(|radius| radius * sx.abs().min(sy.abs())) };
                let clip = Rounded { rect: edges(spatial.world_clip), radii: spatial.clip_radii };
                add_shape(&mut self.staged, rounded, clip, viewport, cut);
            }
        }
        if self.current == self.staged && (self.current.is_empty() || self.extent == extent) {
            return;
        }
        if self.staged.iter().any(|op| op.cut) {
            let Ok(region) = Region::new(compositor) else { return };
            region.add(0, 0, extent[0], extent[1]);
            for Operation { rect: [x, y, width, height], cut } in &self.staged {
                if *cut {
                    region.subtract(*x, *y, *width, *height);
                } else {
                    region.add(*x, *y, *width, *height);
                }
            }
            surface.set_input_region(Some(region.wl_region()));
        } else {
            surface.set_input_region(None);
        }
        // The region is pending surface state. VkPresent applies it with the
        // attachment, and Wayland has copied it before the protocol object is destroyed.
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

fn layer(header: PrimHeader, payload: PrimPayload) -> Option<([f32; 4], [f32; 4], bool)> {
    match header.kind()? {
        PrimKind::NativeCutout => {
            let payload = CutoutPayload::from(payload);
            Some((payload.rect, unpack_half4(payload.radii), true))
        }
        PrimKind::SolidOpaque => Some((SolidPayload::from(payload).rect, [0.0; 4], false)),
        PrimKind::RoundedQuad => {
            let quad = QuadPayload::from(payload);
            (quad.color >> 24 != 0).then_some((quad.rect, [unpack_half2(quad.radius_and_border)[0]; 4], false))
        }
        PrimKind::AnalyticCurve => Some((CurvePayload::from(payload).rect, [0.0; 4], false)),
        _ => None,
    }
}

#[derive(Clone, Copy)]
struct Rounded {
    rect: Rect,
    radii: [f32; 4],
}

impl Rounded {
    fn span(self, y: f32) -> (f32, f32) {
        let r = |radius: f32| radius.clamp(0.0, self.rect.w.min(self.rect.h).max(0.0) * 0.5);
        let [tl, tr, br, bl] = self.radii.map(r);
        let inset = |top: f32, bottom: f32| {
            let dy_top = (self.rect.y + top - y).max(0.0);
            let dy_bottom = (y - self.rect.bottom() + bottom).max(0.0);
            if dy_top > 0.0 {
                top - (top * top - dy_top * dy_top).max(0.0).sqrt()
            } else if dy_bottom > 0.0 {
                bottom - (bottom * bottom - dy_bottom * dy_bottom).max(0.0).sqrt()
            } else {
                0.0
            }
        };
        (self.rect.x + inset(tl, bl), self.rect.right() - inset(tr, br))
    }
}

fn add_shape(out: &mut Vec<Operation>, shape: Rounded, clip: Rounded, viewport: Rect, cut: bool) {
    let bounds = shape.rect.intersect(&clip.rect).intersect(&viewport);
    let cell = |edge: f32| (edge - 0.5).ceil() as i32;
    let y0 = cell(bounds.y);
    let y1 = cell(bounds.bottom());
    if bounds.is_empty() || y0 == y1 {
        return;
    }
    if shape.radii == [0.0; 4] && clip.radii == [0.0; 4] {
        let x = cell(bounds.x);
        let width = cell(bounds.right()) - x;
        if width > 0 {
            out.push(Operation { rect: [x, y0, width, y1 - y0], cut });
        }
        return;
    }
    for y in y0..y1 {
        let (shape_lo, shape_hi) = shape.span(y as f32 + 0.5);
        let (clip_lo, clip_hi) = clip.span(y as f32 + 0.5);
        let x = cell(bounds.x.max(shape_lo).max(clip_lo));
        let width = cell(bounds.right().min(shape_hi).min(clip_hi)) - x;
        if width <= 0 {
            continue;
        }
        if let Some(last) = out.last_mut()
            && last.cut == cut
            && last.rect[0] == x
            && last.rect[2] == width
            && last.rect[1] + last.rect[3] == y
        {
            last.rect[3] += 1;
        } else {
            out.push(Operation { rect: [x, y, width, 1], cut });
        }
    }
}

fn edges([x, y, right, bottom]: [f32; 4]) -> Rect {
    Rect::new(x, y, right - x, bottom - y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raster_spans_close_rounded_corners_and_retain_painter_order() {
        let full = Rect::new(0.0, 0.0, 16.0, 16.0);
        let clip = Rounded { rect: full, radii: [0.0; 4] };
        let cutout = Rounded { rect: Rect::new(1.0, 1.0, 12.0, 12.0), radii: [6.0; 4] };
        let obstacle = Rounded { rect: Rect::new(3.0, 4.0, 4.0, 8.0), radii: [0.0; 4] };
        let mut ops = Vec::new();
        add_shape(&mut ops, cutout, clip, full, true);
        add_shape(&mut ops, obstacle, clip, full, false);
        assert!(ops[0].cut && ops[0].rect[0] > 1 && ops[0].rect[2] < 12);
        assert_eq!(ops.last(), Some(&Operation { rect: [3, 4, 4, 8], cut: false }));
    }
}
