//! Packs one uninterrupted painter-order segment.

use super::*;

pub(super) struct Segment<'a> {
    pub(super) draws: SegmentDraws<'a>,
    pub(super) target: Rect,
    pub(super) clips: &'a ClipStack,
    pub(super) primitives: &'a [std::sync::Arc<crate::plan::chunk_cache::PackedPrimitive>],
    pub(super) textures: Option<&'a TextureIndices>,
    pub(super) mesh: bool,
}

#[derive(Default)]
pub(super) struct SegmentScratch {
    entries: Vec<Entry>,
    cores: Vec<Entry>,
    blended: Vec<Entry>,
    cores_by_paint: Vec<Rect>,
    opaque: Vec<(usize, ScanRect)>,
    scanner: Scanline,
    occluders: Vec<ScanRect>,
    uncovered: Vec<ScanRect>,
    pub(super) order: DrawOrder,
    pub(super) spare_batches: Vec<PlannedBatch>,
}

impl Segment<'_> {
    fn payload(&self, instances: &mut Instances, paint: Paint, head: u32) -> u32 {
        if paint.primitive == 0 {
            instances.push_paint(paint, head)
        } else {
            instances.push_primitive(self.primitives[paint.primitive as usize - 1].payload, head)
        }
    }

    pub(super) fn schedule_spatial(
        self,
        mut compactor: Option<&mut DrawCompactor>,
        instances: &mut Instances,
        batches: &mut Vec<PlannedBatch>,
        scratch: &mut SegmentScratch,
    ) -> DrawSegment {
        // Relative overlap within one space stays constant. Different spaces can overlap
        // after scrolling, so only group compatible draws inside consecutive runs.
        let SegmentScratch { entries, order, spare_batches, .. } = scratch;
        entries.clear();
        let mut run = ChunkRun::default();
        for (index, (paint, draw)) in self.draws.iter().enumerate() {
            let paint = *paint;
            let (bounds, _) = shape_bounds(paint);
            if bounds.is_empty() || (matches!(paint.shape, Shape::Image { .. }) && rect(paint.rect).is_empty()) {
                continue;
            }
            let clip = paint.clip_head;
            let ancestor = if clip == 0 { 0 } else { self.clips.nodes()[(clip - 1) as usize].parent };
            let header = run.header(paint, index, ancestor, 0, instances);
            let head = if clip == ancestor { 0 } else { clip };
            let flags = (header << SPATIAL_SHIFT) | (u32::from(clip != 0) * SPATIAL_CLIP);
            let payload = if matches!(draw, Draw::Glyph(_)) { index as u32 } else { self.payload(instances, paint, head) };
            let hole = if self.mesh && matches!(draw, Draw::Quad | Draw::Image(_)) { transparent_hole(paint) } else { Rect::default() };
            let inst = DrawInst { bounds: xywh(bounds), clip: NO_CLIP, core: xywh(hole), depth: 0.0, payload, clip_head: head, flags };
            entries.push(Entry { key: DrawKey::default(), draw_index: index, inst, mesh: !hole.is_empty() });
        }
        // The backdrop reads every earlier draw in this segment, including inputs
        // outside its own rectangle. Ordinary overlap sorting cannot move it.
        let backdrop = entries.pop_if(|entry| matches!(self.draws.get(entry.draw_index).1, Draw::Backdrop(_)));
        let mut output = BatchOutput::new(self.draws, instances, batches, spare_batches, self.textures);
        let mut entries = entries.as_mut_slice();
        while let Some(first) = entries.first() {
            let spatial = |entry: &Entry| output.instances.chunk_headers[(entry.inst.flags >> SPATIAL_SHIFT) as usize].spatial_slot;
            let slot = spatial(first);
            let len = entries.iter().take_while(|entry| spatial(entry) == slot).count();
            let (run, remaining) = entries.split_at_mut(len);
            entries = remaining;
            let Some(compactor) = compactor.as_deref_mut().filter(|_| {
                run.len() >= 2
                    && !run.iter().all(|e| {
                        draw_state(self.draws.get(e.draw_index).1, self.textures)
                            == draw_state(self.draws.get(run[0].draw_index).1, self.textures)
                    })
            }) else {
                run.iter().for_each(|&entry| output.push(entry));
                continue;
            };
            // Size the tiles for the largest draw, including long backgrounds outside the
            // current viewport. This bounds the tile work for any one draw.
            let target = run.iter().fold(self.target, |mut target, e| {
                target.w = target.w.max(e.inst.bounds[2]);
                target.h = target.h.max(e.inst.bounds[3]);
                target
            });
            order.reset(target);
            for entry in run.iter_mut() {
                let bounds = rect(entry.inst.bounds);
                let x = bounds.x.floor();
                let y = bounds.y.floor();
                let pixels = Rect::new(x, y, (bounds.right().ceil() - x).max(1.0), (bounds.bottom().ceil() - y).max(1.0));
                entry.key = order.key(draw_state(self.draws.get(entry.draw_index).1, self.textures), pixels);
            }
            compactor.emit(run, |entry| entry.key, |&entry| output.push(entry));
        }
        if let Some(backdrop) = backdrop {
            output.push(backdrop);
        }
        let blended = output.finish();
        DrawSegment { cores: blended.start..blended.start, blended }
    }

    pub(super) fn schedule(
        self,
        compactor: Option<&mut DrawCompactor>,
        instances: &mut Instances,
        batches: &mut Vec<PlannedBatch>,
        split_cores: bool,
        scratch: &mut SegmentScratch,
    ) -> DrawSegment {
        let SegmentScratch { cores, blended, cores_by_paint, opaque, scanner, occluders, uncovered, order, spare_batches, .. } = scratch;
        cores.clear();
        blended.clear();
        cores_by_paint.clear();
        opaque.clear();
        uncovered.clear();
        let mut backdrop = None;
        let compact = compactor.is_some()
            && self.draws.iter().next().is_some_and(|(_, first)| {
                let first = draw_state(first, self.textures);
                self.draws.iter().any(|(_, draw)| draw_state(draw, self.textures) != first)
            });
        if compact {
            order.reset(self.target);
        }
        let mut draw_key = |draw, bounds| {
            if compact { order.key(draw_state(draw, self.textures), bounds) } else { DrawKey::default() }
        };
        let mut run = ChunkRun::default();
        cores_by_paint.extend(
            self.draws.iter().map(
                |(paint, draw)| {
                    if split_cores { opaque_core(*paint, draw, self.clips, self.target) } else { Rect::default() }
                },
            ),
        );
        opaque.extend(
            cores_by_paint.iter().copied().enumerate().map(|(i, core)| (i, covered_pixels(core))).filter(|(_, core)| !core.is_empty()),
        );
        for (index, (paint, draw)) in self.draws.iter().enumerate() {
            let paint = *paint;
            let Geometry { bounds, vertex_bounds, clip, head, flags } = geometry(paint, self.clips, self.target);
            // A backdrop must preserve its receipt even if it has no visible pixels.
            if bounds.is_empty() && !matches!(draw, Draw::Backdrop(_)) {
                continue;
            }
            let core = cores_by_paint[index];
            let subject = candidate_pixels(bounds);
            if !core.is_empty() || matches!(draw, Draw::Layer(_) | Draw::Shadow) {
                let start = opaque.partition_point(|&(rank, _)| rank <= index);
                occluders.clear();
                occluders.extend(opaque[start..].iter().map(|&(_, rect)| rect).filter(|&rect| !subject.intersection(rect).is_empty()));
                if *draw == Draw::Shadow {
                    scanner.uncovered(subject, occluders, uncovered);
                    if uncovered.is_empty() {
                        continue;
                    }
                } else if scanner.covers(subject, occluders) {
                    continue;
                }
            }
            let rank_count = self.draws.inputs.len() as u32 + 1;
            let (depth, flags) = if paint.chunk.is_some() {
                let header = run.header(paint, index, 0, rank_count, instances);
                ((index + 1 - run.base) as f32, flags | (header << SPATIAL_SHIFT))
            } else {
                ((index + 1) as f32 / rank_count as f32, flags)
            };
            let inst = DrawInst {
                bounds: xywh(vertex_bounds),
                clip: xywh(clip),
                core: xywh(core),
                depth,
                payload: if matches!(draw, Draw::Glyph(_)) { index as u32 } else { self.payload(instances, paint, head) },
                clip_head: head,
                flags,
            };
            let entry = Entry { key: DrawKey::default(), draw_index: index, inst, mesh: false };
            if matches!(draw, Draw::Backdrop(_)) {
                backdrop = Some(entry);
                continue;
            }
            if !core.is_empty() {
                cores.push(entry);
            }
            let mesh_hole = match (self.mesh, draw) {
                (true, Draw::Quad | Draw::Image(_)) if core.is_empty() => transparent_hole(paint),
                // Exact clipping uses the opaque core that wins the depth test on the instanced path.
                (true, Draw::Shadow) if occluders.len() == 1 => strip_rect(occluders[0]).intersect(&bounds),
                _ => Rect::default(),
            };
            if !mesh_hole.is_empty() {
                let key = draw_key(draw, bounds);
                blended.push(Entry { key, inst: DrawInst { core: xywh(mesh_hole), ..inst }, mesh: true, ..entry });
                continue;
            }
            let hole = match draw {
                Draw::Quad if !core.is_empty() => quad_hole(paint, core),
                _ => core,
            };
            let mut push = |strip| {
                let key = draw_key(draw, strip);
                // A full draw carries its unclipped geometry. Ordered strip rectangles
                // expose that same draw's coverage to the painter-order scheduler.
                let geometry = if strip == bounds { vertex_bounds } else { strip };
                blended.push(Entry { key, inst: DrawInst { bounds: xywh(geometry), ..inst }, ..entry });
            };
            if *draw == Draw::Shadow {
                uncovered.iter().copied().map(|strip| strip_rect(strip).intersect(&bounds)).filter(|r| !r.is_empty()).for_each(push);
            } else {
                hollow_frame(bounds, hole).into_iter().filter(|r| !r.is_empty()).for_each(&mut push);
            }
        }
        let mut output = BatchOutput::new(self.draws, instances, batches, spare_batches, self.textures);
        cores.iter().rev().for_each(|&entry| output.push(entry));
        let cores = output.finish();
        let mut output = BatchOutput::new(self.draws, instances, batches, spare_batches, self.textures);
        if let Some(compactor) = compactor {
            compactor.emit(blended, |entry| entry.key, |&entry| output.push(entry));
        } else {
            blended.iter().for_each(|&entry| output.push(entry));
        }
        if let Some(backdrop) = backdrop {
            output.push(backdrop);
        }
        let blended = output.finish();
        DrawSegment { cores, blended }
    }
}
