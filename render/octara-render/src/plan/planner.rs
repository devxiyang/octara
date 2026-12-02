//! Device-free traversal of retained chunks and paint controls.

use super::*;
use octara_model::paint::PlacedDrawing;

mod draw;
mod placement;
mod scratch;

use draw::push_buckets;
pub use scratch::PlannerScratch;

type AtlasValidator<'a> = dyn FnMut(&[atlas::AtlasHandle]) -> bool + 'a;

pub fn plan_frame(list: &FrameScene, target: TargetInfo) -> FramePlan {
    plan_frame_cached(list, target, None, &mut GlyphCache::default())
}

pub fn plan_frame_cached(list: &FrameScene, target: TargetInfo, sample: Option<PaintSample>, glyphs: &mut GlyphCache) -> FramePlan {
    let mut scratch = PlannerScratch::default();
    plan_frame_into(&mut scratch, list, target, sample, glyphs, (None, None), true);
    scratch.take_plan()
}

pub(crate) fn plan_frame_reference(list: &FrameScene, target: TargetInfo, glyphs: &mut GlyphCache) -> FramePlan {
    let mut scratch = PlannerScratch::default();
    plan_frame_into(&mut scratch, list, target, None, glyphs, (None, None), false);
    scratch.take_plan()
}

pub fn plan_frame_chunked(
    list: &FrameScene,
    target: TargetInfo,
    sample: Option<PaintSample>,
    glyphs: &mut GlyphCache,
    cache: &mut ChunkPlanCache,
) -> FramePlan {
    let mut scratch = PlannerScratch::default();
    scratch.plan(list, target, sample, glyphs, cache);
    scratch.take_plan()
}

fn plan_frame_into(
    scratch: &mut PlannerScratch,
    list: &FrameScene,
    target: TargetInfo,
    sample: Option<PaintSample>,
    glyphs: &mut GlyphCache,
    (mut cache, mut validate): (Option<&mut ChunkPlanCache>, Option<&mut AtlasValidator<'_>>),
    gpu_text: bool,
) {
    scratch.reset(cache.as_deref());
    let (table, margin) = if cache.is_some() { placement::retained_table(list, target) } else { Default::default() };
    let retained = table.retains_placement();
    let residents = validate.is_some() && list.scrolls.is_empty() && list.reveals().is_empty();
    scratch.push_pass(Pass { spatial: retained, bitmap_text: !gpu_text, ..Pass::default() });
    let PlannerScratch {
        frame: FramePlan { passes, requests, clips, resources, spatial, bounds, resolve_output, backdrop_inputs },
        spare_passes,
        open,
        projections,
        text,
        native,
    } = scratch;
    let root_scale = target.scale;
    if retained {
        *spatial = table;
    } else {
        spatial.push_reveals(list.reveals());
    }
    if gpu_text && !retained {
        text.scan(list, root_scale);
    }
    open.push(0);
    let [width, height] = target.extent;
    let window = Rect::new(0.0, 0.0, width as f32, height as f32);
    let mut checked_native_transitions = false;
    let mut item_index = 0;
    let mut drawings = list.placed_drawings_at(root_scale, margin).peekable();
    while let Some(drawing) = drawings.next() {
        let current = *open.last().expect("a pass");
        let density = passes[current].density.max(1.0);
        let scale = root_scale * density;
        let placed = match drawing {
            PlacedDrawing::Primitives(drawing) => {
                item_index += drawing.buckets.items().len();
                let visible = (!retained).then(|| passes[current].visible_window(&window));
                if residents
                    && current == 0
                    && let Some(span) = RetainedSpan::begin(drawing, clips, (target, list.size), &passes[current], resources)
                    && let (Some(cache), Some(validate)) = (cache.as_deref_mut(), validate.as_deref_mut())
                {
                    item_index += draw::push_retained(
                        (&mut passes[current], resources, spatial),
                        (glyphs, cache, validate),
                        drawing,
                        &mut drawings,
                        span,
                        (scale, clips.current(), visible),
                    );
                    continue;
                }
                push_buckets(
                    &mut passes[current],
                    resources,
                    (glyphs, cache.as_deref_mut()),
                    spatial,
                    drawing,
                    scale,
                    clips.current(),
                    visible,
                );
                continue;
            }
            PlacedDrawing::Control(placed) => placed,
        };
        let index = item_index;
        item_index += 1;
        passes[current].active_chunk = placed.chunk.map(|chunk| chunk.id);
        let clip_state = clips.current();
        let clip = clip_state.bounds.map_or(NO_CLIP, |c| [c.x, c.y, c.w, c.h]);
        let clip_head = clip_state.head;
        let row = if retained { placement::row(spatial, placed) } else { 0 };
        let visible = passes[current].visible_window(&window);
        let item = match placed.item {
            _ if retained => placement::local_item(placed),
            Item::PushAxisClip { .. } if passes[current].raster_window.is_some() => placed.resolve_in(unscale(visible, scale)),
            _ => placed.resolve(),
        };
        match item.as_ref() {
            Item::Quad(_) | Item::Shadow(_) | Item::Image(_) | Item::Glyphs(_) | Item::Path(_) => unreachable!("primitive bucket"),
            Item::Custom(paint) => {
                let fallback = Paint { spatial: row, ..quad(&paint.fallback, scale, clip, clip_head) };
                if !retained && fallback.visible_bounds(&visible).is_empty() {
                    continue;
                }
                let mut instance = custom_quad(paint, &fallback, 0.0);
                if let Some(&BackdropEffect::Builtin(filter)) = paint.program.downcast_ref::<BackdropEffect>() {
                    let draw = native_backdrop(requests, paint.fallback.source, fallback, current, filter);
                    passes[current].push(instance, draw);
                    continue;
                }
                let receipt = requests.receipts.len();
                requests.receipts.push(PaintReceipt {
                    source: paint.fallback.source,
                    outcome: PaintOutcome::Fallback { reason: PaintFallback::UnsupportedProgram },
                });
                if let Some(material) = paint.program.downcast_ref::<ShaderMaterial>() {
                    let time = sample.filter(|_| material.uses_time()).map_or(0.0, |sample| sample.sampled_at.as_secs_f32());
                    let index = resources.materials.len();
                    resources.materials.push(MaterialRequest { material: material.retain(), fallback, receipt });
                    passes[current].push(custom_quad(paint, &fallback, time), Draw::RequestedMaterial(index));
                    continue;
                }
                let mode = if let Some(pass) = paint.program.downcast_ref::<CustomPass>() {
                    Some(pass.mode())
                } else if matches!(paint.program.downcast_ref::<BackdropEffect>(), Some(BackdropEffect::Shader(_))) {
                    Some(CustomPassMode::Volatile)
                } else {
                    None
                };
                if let Some(mode) = mode {
                    let max_dimension = target.max_texture_dimension;
                    let Some(entry) = CustomPassPaint::from_custom(paint, fallback, mode, scale, sample, max_dimension) else {
                        requests.receipts[receipt].outcome = PaintOutcome::Fallback { reason: PaintFallback::InvalidSize };
                        passes[current].push(fallback, Draw::Quad);
                        continue;
                    };
                    let index = if let Some(BackdropEffect::Shader(material)) = paint.program.downcast_ref::<BackdropEffect>() {
                        let index = requests.backdrops.len();
                        requests.backdrops.push(BackdropRequest {
                            content: BackdropContent::Shader {
                                paint: entry,
                                material: material.retain(),
                                mount: paint.mount.downgrade(),
                                exiting: paint.exiting,
                            },
                            fallback,
                            receipt,
                            target: current,
                        });
                        instance = custom_quad(
                            paint,
                            &fallback,
                            sample.filter(|_| material.uses_time()).map_or(0.0, |sample| sample.sampled_at.as_secs_f32()),
                        );
                        Draw::Backdrop(index)
                    } else {
                        let index = requests.custom_passes.len();
                        let retained_mount =
                            (mode == CustomPassMode::Retained && can_retain_custom_pass(entry.size)).then(|| paint.mount.downgrade());
                        requests.custom_passes.push(CustomPassRequest { pass: current, paint: entry, fallback, receipt, retained_mount });
                        instance.shape = Shape::CustomPass { opacity: paint.opacity };
                        Draw::CustomPass(index)
                    };
                    passes[current].push(instance, index);
                    continue;
                }
                passes[current].push(fallback, Draw::Quad);
            }
            Item::ExternalTexture(i) => {
                let (width, height) = i.texture.size();
                if i.opacity <= 0.0 || width == 0 || height == 0 {
                    continue;
                }
                let instance = external(i, scale, clip, clip_head);
                let Shape::Image { bounds, .. } = instance.shape else { unreachable!("external image paint") };
                let bounds = visible.intersect(&clip_envelope(batch::rect(bounds)));
                if instance.visible_bounds(&bounds).is_empty() {
                    continue;
                }
                let index = resources.external_textures.len();
                resources.external_textures.push(i.texture.clone());
                passes[current].push(instance, Draw::External(index));
            }
            // An underlay view the platform shows: its hole, drawn destination-out.
            Item::Native { source, rect, radius, cut: true, .. } => {
                let hole = Quad {
                    source: *source,
                    rect: *rect,
                    radius: *radius,
                    fill: Some(Color::BLACK),
                    gradient: None,
                    border: [0.0; 4],
                    border_color: Color::TRANSPARENT,
                };
                passes[current].push(quad(&hole, scale, clip, clip_head), Draw::Cutout);
            }
            // Otherwise its placeholder or snapshot, drawn before, shows.
            Item::Native { .. } => {}
            Item::PushClip { rect, radius, .. } => {
                let geometry = cache
                    .as_deref_mut()
                    .map_or_else(|| ClipGeometry::new(*rect, *radius, scale), |cache| cache.clip(placed, *rect, *radius, scale));
                if retained {
                    clips.push_spatial(geometry, row, ClipAxes::Both);
                } else {
                    clips.push_compiled(geometry);
                }
            }
            Item::PushAxisClip { rect, horizontal, .. } => {
                let (rect, axes) = if *horizontal {
                    (Rect::new(rect.x, 0.0, rect.w, list.size.height), ClipAxes::Horizontal)
                } else {
                    (Rect::new(0.0, rect.y, list.size.width, rect.h), ClipAxes::Vertical)
                };
                let geometry = cache.as_deref_mut().expect("retained clip cache").clip(placed, rect, [0.0; 4], scale);
                clips.push_spatial(geometry, row, axes);
            }
            Item::PopClip => clips.pop(),
            Item::PushLayer { opacity, .. } => {
                let pass = Pass {
                    opacity: *opacity,
                    clip_limit: passes[current].clip_limit,
                    raster_window: passes[current].raster_window,
                    density,
                    bitmap_text: !gpu_text,
                    ..Pass::default()
                };
                scratch::push_pass(passes, spare_passes, pass);
                open.push(passes.len() - 1);
            }
            Item::PushTransform { rect, transform, .. } => {
                let layer = passes.len();
                let mut matrix = transform.device_matrix(*rect, scale);
                let crop = clip_state.bounds.map_or(visible, |clip| visible.intersect(&clip_envelope(clip)));
                let mut border = batch::rect(xywh(*rect).map(|px| px * scale));
                let mut source = projective::source_window(&matrix, crop, border, target.max_texture_dimension);
                let mut density = density;
                if gpu_text && text.contains(index) {
                    let extra = projective::text_density(&matrix, source, 8.0 / density);
                    if extra > 1.0 {
                        density *= extra;
                        for column in &mut matrix[..2] {
                            *column = column.map(|value| value / extra);
                        }
                        border = batch::rect(xywh(border).map(|value| value * extra));
                        source = projective::source_window(&matrix, crop, border, target.max_texture_dimension);
                    }
                }
                let pass = Pass {
                    opacity: 1.0,
                    projection: Some(spatial.push_projection(matrix)),
                    raster_window: Some(source),
                    density,
                    bitmap_text: !gpu_text,
                    ..Pass::default()
                };
                scratch::push_pass(passes, spare_passes, pass);
                projections.push((layer, clip_state, clips.enter_scope()));
                open.push(layer);
            }
            Item::SkipTransition { source, mount, revision } => {
                requests.skipped_transitions.push((mount.downgrade(), *revision));
                let outcome = PaintOutcome::Fallback { reason: PaintFallback::UnsupportedRegion };
                requests.receipts.push(PaintReceipt { source: *source, outcome });
            }
            Item::PushTransition(paint) => {
                if !checked_native_transitions {
                    native.scan(list, scale);
                    checked_native_transitions = true;
                }
                let supported = !native.blocked.contains(&index);
                let receipt = (paint.progress < 1.0).then(|| {
                    let receipt = requests.receipts.len();
                    let reason = if supported { PaintFallback::HistoryUnavailable } else { PaintFallback::UnsupportedRegion };
                    requests.receipts.push(PaintReceipt { source: paint.source, outcome: PaintOutcome::Fallback { reason } });
                    receipt
                });
                let mut clip_limit = passes[current].clip_limit;
                let transition = if supported {
                    if let Some(clip) = clip_state.bounds.map(clip_envelope) {
                        clip_limit = Some(clip_limit.map_or(clip, |outer| outer.intersect(&clip)));
                    }
                    Some(TransitionRequest { paint: paint.clone(), receipt, clip: clip_state, clip_scope: clips.enter_scope() })
                } else {
                    requests.skipped_transitions.push((paint.mount.downgrade(), paint.revision));
                    if paint.opacity == 1.0 {
                        // The native cutout must stay on the same target as ordinary painting.
                        open.push(current);
                        continue;
                    }
                    None
                };
                let pass = Pass {
                    opacity: paint.opacity,
                    clip_limit,
                    transition,
                    raster_window: passes[current].raster_window,
                    density,
                    bitmap_text: !gpu_text,
                    ..Pass::default()
                };
                scratch::push_pass(passes, spare_passes, pass);
                open.push(passes.len() - 1);
            }
            Item::PopLayer => {
                if open.len() < 2 {
                    continue;
                }
                let layer = open.pop().expect("a layer");
                let parent = *open.last().expect("a pass");
                if layer == parent {
                    continue;
                }
                let opacity = passes[layer].opacity;
                // Regular layers apply their clips inside. Transition regions apply their
                // outer clips here so snapshots can be composed through them exactly once.
                let is_projected = projections.last().is_some_and(|&(index, _, _)| index == layer);
                let is_transition = passes[layer].transition.is_some();
                if !is_projected && !is_transition && layer + 1 == passes.len() && fold_leaf_opacity_pass(passes, parent, layer, resources)
                {
                    if let Some(empty) = passes.pop() {
                        spare_passes.push(empty);
                    }
                    continue;
                }
                let outer = if is_projected {
                    let (_, state, scope) = projections.pop().expect("open projection");
                    clips.leave_scope(scope);
                    state
                } else if let Some(request) = &passes[layer].transition {
                    clips.leave_scope(request.clip_scope);
                    request.clip
                } else {
                    ClipState::default()
                };
                passes[parent].push(
                    Paint {
                        clip: outer.bounds.map_or(NO_CLIP, xywh),
                        clip_head: outer.head,
                        shape: Shape::Layer { slot: spatial.push_opacity(opacity) },
                        ..Paint::default()
                    },
                    Draw::Layer(layer),
                );
            }
        }
    }
    for index in open.drain(..).skip(1) {
        passes[index].transition = None;
    }
    bound_passes_into(passes, spatial, target.extent, bounds, |_, _, bounds, _| bounds);
    *resolve_output = backdrop_inputs_into(&requests.backdrops, bounds, target, backdrop_inputs);
}

fn native_backdrop(
    requests: &mut PaintRequests,
    source: octara_model::identity::NodeId,
    fallback: Paint,
    target: usize,
    filter: BackdropFilter,
) -> Draw {
    let receipt = requests.receipts.len();
    requests.receipts.push(PaintReceipt { source, outcome: PaintOutcome::Fallback { reason: PaintFallback::UnsupportedProgram } });
    let index = requests.backdrops.len();
    requests.backdrops.push(BackdropRequest { content: BackdropContent::Filter(filter), fallback, receipt, target });
    Draw::Backdrop(index)
}

/// Folds a plain opacity pass into `parent` when it contains a single
/// non-overlapping leaf primitive or a single non-overlapping glyph run.
fn fold_leaf_opacity_pass(passes: &mut [Pass], parent: usize, layer: usize, resources: &mut ResourcePlan) -> bool {
    let opacity = passes[layer].opacity.clamp(0.0, 1.0);
    if passes[layer].paints.is_empty() || passes[layer].retained.iter().any(|span| span.is_cached()) {
        return false;
    }
    let can_fold = if passes[layer].paints.len() == 1 {
        let paint = &passes[layer].paints[0];
        let draw = &passes[layer].batches[0].draw;
        is_foldable_leaf(paint, draw, resources)
    } else {
        passes[layer].batches.iter().all(|batch| match batch.draw {
            Draw::Sample(sample) => matches!(resources.samples.get(sample), Some(DrawSample::Glyph(glyph)) if !glyph.image.color),
            _ => false,
        })
    };
    if !can_fold {
        return false;
    }
    let paints = std::mem::take(&mut passes[layer].paints);
    let batches = std::mem::take(&mut passes[layer].batches);
    for batch in batches {
        for mut paint in paints[batch.instances.clone()].iter().copied() {
            paint.primitive = 0;
            apply_opacity(&mut paint, &batch.draw, opacity, resources);
            passes[parent].push(paint, batch.draw.clone());
        }
    }
    true
}

fn is_foldable_leaf(paint: &Paint, draw: &Draw, resources: &ResourcePlan) -> bool {
    match draw {
        Draw::Quad => matches!(paint.shape, Shape::Quad { gradient: None, .. }),
        Draw::Shadow => matches!(paint.shape, Shape::Shadow { .. }),
        Draw::External(_) => matches!(paint.shape, Shape::Image { .. }),
        Draw::RequestedMaterial(_) | Draw::Material(_) => matches!(paint.shape, Shape::Material { .. }),
        Draw::CustomPass(_) => matches!(paint.shape, Shape::CustomPass { .. }),
        Draw::Sample(sample) => match resources.samples.get(*sample) {
            Some(DrawSample::Glyph(glyph)) => !glyph.image.color,
            Some(DrawSample::Image(_)) => matches!(paint.shape, Shape::Image { .. }),
            Some(DrawSample::Path(..)) => matches!(paint.shape, Shape::Path { gradient: None, .. }),
            None => false,
        },
        Draw::Image(_) | Draw::Glyph(_) | Draw::Cutout | Draw::Layer(_) | Draw::Backdrop(_) => false,
    }
}

fn apply_opacity(paint: &mut Paint, draw: &Draw, opacity: f32, resources: &mut ResourcePlan) {
    match &mut paint.shape {
        Shape::Quad { fill, border_color, .. } => {
            if let Some(fill) = fill {
                *fill = fill.with_alpha(fill.components[3] * opacity);
            }
            *border_color = border_color.with_alpha(border_color.components[3] * opacity);
        }
        Shape::Shadow { color, .. } | Shape::Path { color, .. } => {
            *color = color.with_alpha(color.components[3] * opacity);
        }
        Shape::Image { opacity: alpha, .. } | Shape::CustomPass { opacity: alpha } | Shape::Material { opacity: alpha, .. } => {
            *alpha *= opacity;
        }
        Shape::Glyph(_) => {
            if let Draw::Sample(sample) = *draw
                && let Some(DrawSample::Glyph(glyph)) = resources.samples.get_mut(sample)
            {
                let [r, g, b, a] = glyph.color.to_le_bytes();
                let a = (f32::from(a) * opacity).round().clamp(0.0, 255.0) as u8;
                glyph.color = u32::from_le_bytes([r, g, b, a]);
            }
        }
        Shape::Layer { .. } => {}
    }
}

#[cfg(test)]
mod opacity_fold_tests {
    use super::*;
    use octara_model::{
        geometry::Size,
        identity::NodeId,
        paint::{FrameScene, Part, Quad},
        theme::Color,
    };

    fn plan_items(items: Vec<Part>) -> usize {
        let mut planner = PlannerScratch::default();
        let mut glyphs = GlyphCache::default();
        let mut chunks = ChunkPlanCache::default();
        let scene = FrameScene::new(Size::new(200.0, 200.0), Color::WHITE, items);
        let target = TargetInfo { extent: [200, 200], scale: 1.0, max_texture_dimension: 4096, encode_output: false, copyable: true };
        planner.prepare(&scene, target, None, &mut glyphs, &mut chunks, |_| true).passes.len()
    }

    #[test]
    fn single_leaf_opacity_folds_without_offscreen_pass() {
        let quad = Quad {
            source: NodeId::default(),
            rect: Rect::new(10.0, 10.0, 80.0, 40.0),
            radius: [0.0; 4],
            fill: Some(Color::new([1.0, 0.0, 0.0, 1.0])),
            gradient: None,
            border: [0.0; 4],
            border_color: Color::TRANSPARENT,
        };
        let passes = plan_items(vec![
            Part::item(Item::PushLayer { source: NodeId::default(), opacity: 0.5 }),
            Part::item(Item::Quad(quad)),
            Part::item(Item::PopLayer),
        ]);
        assert_eq!(passes, 1);

        let group_passes = plan_items(vec![
            Part::item(Item::PushLayer { source: NodeId::default(), opacity: 0.5 }),
            Part::item(Item::Quad(quad)),
            Part::item(Item::Quad(Quad { rect: Rect::new(30.0, 20.0, 80.0, 40.0), ..quad })),
            Part::item(Item::PopLayer),
        ]);
        assert_eq!(group_passes, 2);
    }
}
