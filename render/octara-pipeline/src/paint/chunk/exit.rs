//! Frozen, fading paint snapshots for retiring entities.

use super::*;

#[derive(Debug)]
pub(in crate::paint) struct ExitGhost {
    pub ticket: ExitTicket,
    pub scope: Scope,
    frozen: ChunkRef,
    pub opacity: Track,
}

pub(in crate::paint) struct ExitScope<'a> {
    pub live: Scope,
    pub retiring: &'a [(NodeId, Option<Item>, Vec2)],
}

impl ExitGhost {
    pub(in crate::paint) fn capture(
        ticket: ExitTicket,
        snapshot: &PaintNode,
        now: f64,
        opacity: Track,
        independent: &DirtyBitmap,
        scope: ExitScope<'_>,
        scrolls: &ScrollPlacements,
    ) -> Option<Self> {
        let element = snapshot.element.as_ref()?;
        let visual = element.motion.as_ref().map_or(element.visual, |track| track.visual(now));
        if visual.opacity <= 0.0 {
            return None;
        }
        let mut parts = Vec::new();
        let mut paint = ScopedPaint { ancestors: SmallVec::new(), ancestor_start: 0, last_run: 0, independent: Some(independent) };
        let mut sample = SceneSample::<false> { time: now, work: SampleWork::default() };
        paint.node(snapshot, &mut sample, &mut parts);
        let mut reveal_tracks = Vec::new();
        snapshot.collect_reveals(&mut reveal_tracks);
        let reveals = reveal_tracks.into_iter().map(|(id, track, tint)| (id, track.sample(now, tint))).collect();
        for part in &mut parts {
            mark_exiting(part, &reveals);
        }
        if parts.is_empty() {
            return None;
        }
        for (source, clip, offset) in scope.retiring {
            if *offset != Vec2::default() {
                let chunk = ChunkRef::new(parts.into()).translated(ScrollPlacements::spatial_id(*source), *offset);
                parts = vec![Part::Chunk(chunk)];
            }
            if let Some(clip) = clip {
                parts.insert(0, Part::item(clip.clone()));
                parts.push(Part::item(Item::PopClip));
            }
        }
        let frozen = ChunkRef::new(parts.into()).with_placements(scrolls.clone());
        Some(Self { ticket, scope: scope.live, frozen, opacity })
    }

    pub(super) fn emit(&self, time: f64, output: &mut Vec<Part>) {
        let opacity = self.opacity.value(time).clamp(0.0, 1.0) as f32;
        if opacity > 0.0 {
            output.push(Part::item(Item::PushLayer { source: self.ticket.node, opacity }));
            output.push(Part::Chunk(self.frozen.clone()));
            output.push(Part::item(Item::PopLayer));
        }
    }
}

fn mark_exiting(part: &mut Part, reveals: &EntityMap<TextRevealSample>) {
    let mark_item = |item: &mut Item| match item {
        Item::Custom(paint) => paint.exiting = true,
        Item::Native { cut, .. } => *cut = false,
        Item::Glyphs(run) => {
            if let Some(reveal) = reveals.get(run.source) {
                run.colors = Some(
                    run.glyphs
                        .iter()
                        .enumerate()
                        .map(|(index, glyph)| {
                            let base = run.colors.as_ref().and_then(|colors| colors.get(index)).copied().unwrap_or(run.color);
                            reveal.color(glyph.source_end, base)
                        })
                        .collect(),
                );
            }
        }
        _ => {}
    };
    match part {
        Part::Control { offset, fade, control } => {
            let mut item = control.item().clone();
            mark_item(&mut item);
            *part = Part::placed_item(item, *offset, *fade);
        }
        Part::Primitives { offset, fade, buckets } if buckets.has_glyphs() => {
            let items = buckets.items().iter().cloned().map(|mut item| {
                mark_item(&mut item);
                item
            });
            *part = Part::drawing(items.collect(), *offset, *fade);
        }
        Part::Primitives { .. } => {}
        Part::Group(parts) | Part::CulledGroup { parts, .. } => {
            Arc::make_mut(parts).iter_mut().for_each(|part| mark_exiting(part, reveals))
        }
        Part::Chunk(reference) => {
            let parts = reference
                .chunk
                .parts
                .iter()
                .cloned()
                .map(|mut part| {
                    mark_exiting(&mut part, reveals);
                    part
                })
                .collect();
            // Frozen exit paint is different content and can coexist with its live source.
            reference.chunk = ChunkRef::new(parts).chunk;
        }
    }
}
