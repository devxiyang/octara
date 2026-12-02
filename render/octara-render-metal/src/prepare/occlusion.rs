//! Cross-packet occlusion for resident geometry in one depth segment.

use super::ChunkDraw;
use octara_kernel::{ScanRect, Scanline};
use octara_model::geometry::Rect;
use octara_render::plan::{DamageRect, Draw};

pub(crate) struct ShadowCut {
    pub(crate) instance: u32,
    pub(crate) strips: Box<[DamageRect]>,
    pub(crate) hole: Option<[f32; 4]>,
}

pub(super) fn occlude<'a>(chunks: impl DoubleEndedIterator<Item = &'a mut ChunkDraw>, extent: [u32; 2]) -> [u64; 2] {
    let mut scanner = Scanline::default();
    let mut occluders = Vec::new();
    let mut strips = Vec::new();
    let pixels = |rect| DamageRect::from_rect(rect, extent).scan_rect();
    let instance_rect = |[x, y, w, h]: [f32; 4]| pixels(Rect::new(x, y, w, h));
    let [width, height] = extent;
    let viewport = ScanRect::new(0, 0, width as i32, height as i32);
    let core_rect = |[x, y, w, h]: [f32; 4]| {
        ScanRect::new(x.ceil() as i32, y.ceil() as i32, (x + w).floor() as i32, (y + h).floor() as i32).intersection(viewport)
    };
    let area = |ScanRect { min, max }: ScanRect| u64::from(max[0].abs_diff(min[0])) * u64::from(max[1].abs_diff(min[1]));
    let mut candidates = 0;
    let mut culled = 0;
    // Only packets in the same depth segment can occlude one another.
    for chunk in chunks.rev() {
        let plan = &chunk.plan;
        let whole_chunk = plan.batches.iter().all(|batch| match batch.draw {
            Draw::Quad | Draw::Image(_) => batch.instances.clone().all(|i| !core_rect(plan.instances.draws[i as usize].core).is_empty()),
            Draw::Shadow => true,
            _ => false,
        });
        if whole_chunk && scanner.covers(pixels(plan.bounds), &occluders) {
            chunk.culled = true;
        }
        for batch in &plan.batches[plan.segment.blended.clone()] {
            if batch.draw != Draw::Shadow {
                continue;
            }
            for instance in batch.instances.clone() {
                let bounds = instance_rect(plan.instances.draws[instance as usize].bounds);
                let full_area = area(bounds);
                candidates += full_area;
                if chunk.culled {
                    culled += full_area;
                    continue;
                }
                scanner.uncovered(bounds, &occluders, &mut strips);
                if strips.as_slice() != [bounds] {
                    let saved = full_area.saturating_sub(strips.iter().copied().map(area).sum::<u64>());
                    if !strips.is_empty() && saved.saturating_mul(4) < full_area {
                        continue;
                    }
                    culled += saved;
                    let mut hits = occluders.iter().map(|&core| bounds.intersection(core)).filter(|core| !core.is_empty());
                    let hole = hits.next().filter(|_| !strips.is_empty() && hits.next().is_none()).map(|core| {
                        let [x, y, w, h] = DamageRect::from_scan_rect(core).pixels_rect();
                        [x as f32, y as f32, w as f32, h as f32]
                    });
                    chunk.shadow_cuts.push(ShadowCut {
                        instance,
                        strips: strips.iter().copied().map(DamageRect::from_scan_rect).collect(),
                        hole,
                    });
                }
            }
        }
        if !chunk.culled {
            for batch in &plan.batches[plan.segment.cores.clone()] {
                occluders.extend(
                    batch
                        .instances
                        .clone()
                        .map(|instance| core_rect(plan.instances.draws[instance as usize].core))
                        .filter(|core| !core.is_empty()),
                );
            }
        }
    }
    [candidates, culled]
}
