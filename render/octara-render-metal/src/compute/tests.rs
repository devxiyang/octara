use super::*;
use crate::{
    GpuContext, SubmitBackend,
    residency::Residency,
    scene::{
        primitives::{DynamicPrimitive, PrimitiveTables},
        write,
    },
    submit::{FrameEncoder, Queue, SubmitResult, metal3::Metal3Frame},
    target,
};
use bytemuck::{Pod, Zeroable};
use octara_render::abi::*;
use octara_render::pages::PrefixList;
use std::{sync::Arc, time::Duration};

struct Fixture {
    context: Arc<GpuContext>,
    residency: Residency,
    buffers: Vec<Buffer>,
}

impl Fixture {
    fn new() -> Option<Self> {
        let context = match GpuContext::system_default_with_backend(SubmitBackend::Metal3) {
            Ok(context) => context,
            Err(error) if error.diagnostic().is_some() && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => return None,
            Err(error) => panic!("{error}"),
        };
        let residency = Residency::new(context.device(), "Octara compute test").unwrap();
        Some(Self { context, residency, buffers: Vec::new() })
    }

    fn table<T: Pod>(&mut self, values: &[T]) -> Buffer {
        let buffer = target::shared_buffer(self.context.device(), size_of_val(values)).unwrap();
        write(&buffer, 0, values);
        self.residency.add(ProtocolObject::from_ref(&*buffer));
        self.buffers.push(buffer.clone());
        buffer
    }

    fn pages(
        &mut self,
        pages: u32,
        lanes: u32,
        headers: &[PrimHeader],
        payloads: &[PrimPayload],
        root: &mut SceneRoot,
    ) -> (Buffer, Buffer, Buffer) {
        let headers = self.table(headers);
        let payloads = self.table(payloads);
        let mut segments = SegmentTable::default();
        segments.header_segments[0] = headers.gpuAddress();
        segments.payload_segments[0] = payloads.gpuAddress();
        let mut page_descs = Vec::new();
        for page in 0..pages {
            page_descs.push(PrimPageDesc {
                chunk_id: u32::MAX,
                segment_and_count: lanes,
                page_in_segment: page,
                payload_page_slot: page,
                ..PrimPageDesc::default()
            });
        }
        root.segment_table_ptr = self.table(&[segments]).gpuAddress();
        root.page_descs_ptr = self.table(&page_descs).gpuAddress();
        root.page_order_ptr = self.table(&(0..pages).collect::<Vec<_>>()).gpuAddress();
        root.page_order_count = pages;
        let output = self.table(&vec![DynamicPrimitive::zeroed(); pages as usize * PRIMS_PER_PAGE]);
        let dynamic_pages = self.table(&(0..pages).map(|index| index * PRIMS_PER_PAGE as u32).collect::<Vec<_>>());
        let glyphs = self.table(&vec![[0, NO_TEXTURE]; pages as usize * PRIMS_PER_PAGE]);
        root.primitive_tables_ptr = self
            .table(&[PrimitiveTables {
                glyphs: glyphs.gpuAddress(),
                dynamic_pages: dynamic_pages.gpuAddress(),
                dynamic: output.gpuAddress(),
                page_count: pages,
                ..PrimitiveTables::zeroed()
            }])
            .gpuAddress();
        (headers, payloads, output)
    }

    fn glyph_outline(&mut self, bounds: [f32; 4], root: &mut SceneRoot) {
        let outlines = self.table(&[GlyphOutline { bounds, ..GlyphOutline::default() }]);
        root.glyph_table_ptr = self.table(&[[outlines.gpuAddress(), 0]]).gpuAddress();
    }

    fn root(&mut self, viewport_px: [f32; 2]) -> SceneRoot {
        SceneRoot {
            world_spatial_ptr: self.table(&[WorldSpatial::default()]).gpuAddress(),
            frame_feedback_ptr: self.table(&[GpuFrameFeedback::default()]).gpuAddress(),
            viewport_px,
            inv_viewport_px: viewport_px.map(f32::recip),
            scale_factor: 1.0,
            ..SceneRoot::default()
        }
    }

    fn run(&mut self, scene: SceneRoot, counts: ComputeCounts) -> Duration {
        let root = self.table(&[scene]);
        self.residency.commit();
        let Queue::Metal3(queue) = &self.context.queue else { unreachable!("explicit Metal 3 context") };
        let frame = Metal3Frame::new(queue).unwrap();
        frame.use_residency(self.residency.set());
        let fence = self.context.device().newFence().unwrap();
        self.context.legacy().spatial_compute.encode(&frame, &root, &fence, counts, None).unwrap();
        let prepared = frame.finish().unwrap();
        prepared.submit(None, false, None::<fn(SubmitResult)>).unwrap();
        let timing = prepared.wait().unwrap();
        Duration::from_secs_f64(timing.gpu_end_s - timing.gpu_start_s)
    }
}

fn read<T: Pod>(buffer: &Buffer, index: usize) -> T {
    assert!(size_of::<T>() * (index + 1) <= buffer.length());
    // All test buffers are shared and the command has already completed.
    unsafe { buffer.contents().cast::<T>().as_ptr().add(index).read() }
}

fn spatial(parent: u32, depth: u16, flags: u16, origin: [f32; 2], clip: [f32; 4]) -> SpatialNode {
    SpatialNode { parent, depth, flags, local_origin: origin, local_clip: clip, ..SpatialNode::default() }
}

#[test]
fn motion_uses_the_separate_full_precision_velocity_column() {
    objc2::rc::autoreleasepool(|_| {
        let Some(mut gpu) = Fixture::new() else { return };
        let mut root = gpu.root([16.0; 2]);
        let tracks = [
            MotionTrack { kind: MOTION_SPRING, stiffness: 1.0, velocity: [2.0, 0.0, 0.0, 0.0], ..MotionTrack::default() },
            MotionTrack {
                kind: MOTION_CUBIC_BEZIER,
                duration_s: 1.0,
                to: [1.0; 4],
                velocity: [0.0, 0.0, 0.0, 1.0],
                ..MotionTrack::default()
            },
        ];
        let samples = gpu.table(&[[0.0_f32; 4]; 2]);
        root.tracks_ptr = gpu.table(&tracks.map(MotionTrack::gpu_descriptor)).gpuAddress();
        root.track_velocities_ptr = gpu.table(&tracks.map(|track| track.velocity)).gpuAddress();
        root.track_values_ptr = samples.gpuAddress();
        root.active_track_count = 2;
        root.frame_time_s = 0.5;
        gpu.run(root, ComputeCounts { tracks: 2, ..ComputeCounts::default() });

        assert!((read::<[f32; 4]>(&samples, 0)[0] - 2.0 * 0.5_f32.sin()).abs() < 1.0e-5);
        let t = 0.5_f32.cbrt();
        assert!((read::<[f32; 4]>(&samples, 1)[0] - (3.0 * t * t - 2.0 * t * t * t)).abs() < 1.0e-4);
    });
}

#[test]
fn scroll_keeps_the_port_still_and_anchors_propagate_to_descendants() {
    objc2::rc::autoreleasepool(|_| {
        let Some(mut gpu) = Fixture::new() else { return };
        let mut root = gpu.root([64.0; 2]);
        root.frame_time_s = 1_000_000.5;
        let track = MotionTrack {
            kind: MOTION_MOMENTUM,
            start_time_s: 1_000_000.0,
            duration_s: 1.0,
            stiffness: 2.0,
            to: [0.0, 20.0, 0.0, 0.0],
            ..MotionTrack::default()
        };
        let mut port = spatial(NO_SPATIAL_NODE, 0, SPATIAL_SCROLL | SPATIAL_HAS_CLIP, [4.0, 4.0], [0.0, 0.0, 40.0, 40.0]);
        port.track_offset_id = 0;
        port.local_scroll = [0.0, 10.0];
        let nodes = [
            port,
            spatial(0, 1, 0, [5.0, 25.0], [0.0; 4]),
            spatial(NO_SPATIAL_NODE, 0, 0, [48.0, 2.0], [0.0, 0.0, 8.0, 4.0]),
            spatial(NO_SPATIAL_NODE, 0, SPATIAL_ANCHORED, [0.0, 0.0], [0.0; 4]),
            spatial(3, 1, 0, [1.0, 1.0], [0.0; 4]),
        ];
        let constraint = AnchorConstraint {
            target_spatial_id: 3,
            anchor_spatial_id: 2,
            preferred_side: ANCHOR_TOP,
            flags: ANCHOR_AUTO_FLIP | ANCHOR_CLAMP_VIEWPORT,
            floating_size: [12.0, 8.0],
            margin_px: 2.0,
            arrow_page_prim_ref: u32::MAX,
        };
        let bar = ScrollbarDesc {
            scroll_spatial_id: 0,
            target_page_prim_ref: 0,
            axis: SCROLLBAR_VERTICAL,
            viewport_extent: 40.0,
            content_extent: 80.0,
            min_thumb_px: 4.0,
            last_active_time_s: 1_000_000.35,
            ..ScrollbarDesc::default()
        };
        let world = gpu.table(&[WorldSpatial::default(); 5]);
        let feedback = gpu.table(&[GpuFrameFeedback::default()]);
        root.world_spatial_ptr = world.gpuAddress();
        root.frame_feedback_ptr = feedback.gpuAddress();
        root.spatial_nodes_ptr = gpu.table(&nodes).gpuAddress();
        root.tracks_ptr = gpu.table(&[track.gpu_descriptor()]).gpuAddress();
        root.track_velocities_ptr = gpu.table(&[track.velocity]).gpuAddress();
        root.track_values_ptr = gpu.table(&[[0.0_f32; 4]]).gpuAddress();
        root.anchors_ptr = gpu.table(&[constraint]).gpuAddress();
        root.scrollbars_ptr = gpu.table(&[bar]).gpuAddress();
        root.spatial_node_count = 5;
        root.active_track_count = 1;
        root.max_spatial_depth = 1;
        root.anchor_count = 1;
        root.scrollbar_count = 1;
        let headers = [PrimHeader::new(PrimKind::RoundedQuad, 0, 0, 0)];
        let input = QuadPayload { rect: [0.0, 0.0, 3.0, 20.0], color: 0xaacc_8888, ..QuadPayload::default() };
        let (_, payloads, output) = gpu.pages(1, 1, &headers, &[input.into()], &mut root);
        let counts =
            ComputeCounts { tracks: 1, spatial_nodes: 5, max_spatial_depth: 1, anchors: 1, scrollbars: 1, ..ComputeCounts::default() };

        gpu.run(root, counts);
        assert_eq!(read::<WorldSpatial>(&world, 0).world_origin, [4.0, 4.0]);
        let child: WorldSpatial = read(&world, 1);
        let scroll = 10.0 + 20.0 * (1.0 - (-1.0_f32).exp());
        assert!((child.world_origin[1] - (29.0 - scroll)).abs() < 0.0001);
        assert_eq!(child.world_clip, [4.0, 4.0, 44.0, 44.0]);
        let floating: WorldSpatial = read(&world, 3);
        assert_eq!(floating.world_origin, [46.0, 8.0]);
        assert_ne!(floating.flags & WORLD_ANCHOR_FLIPPED, 0);
        assert_eq!(read::<WorldSpatial>(&world, 4).world_origin, [47.0, 9.0]);
        let thumb: DynamicPrimitive = read(&output, 0);
        assert_eq!(thumb.rect[0], 37.0);
        assert!((thumb.rect[1] - scroll / 2.0).abs() < 0.0001);
        assert_eq!(thumb.color >> 24, 0xaa);
        assert_eq!(read::<GpuFrameFeedback>(&feedback, 0).any_track_active, 1);

        root.frame_time_s = 1_000_002.0;
        gpu.run(root, counts);
        assert_eq!(read::<WorldSpatial>(&world, 1).world_origin, [9.0, -1.0]);
        assert_eq!(read::<DynamicPrimitive>(&output, 0).color >> 24, 0);
        assert_eq!(read::<QuadPayload>(&payloads, 0).rect, input.rect);
        assert_eq!(read::<QuadPayload>(&payloads, 0).color, input.color);
        assert_eq!(read::<GpuFrameFeedback>(&feedback, 0).any_track_active, 0);
    });
}

#[test]
fn two_hundred_paragraphs_rewrap_without_accumulating_glyph_offsets() {
    objc2::rc::autoreleasepool(|_| {
        let Some(mut gpu) = Fixture::new() else { return };
        const PARAGRAPHS: usize = 200;
        const WORDS: usize = 6;
        let mut root = gpu.root([32.0, 64.0]);
        let mut headers = vec![PrimHeader::default(); PARAGRAPHS * PRIMS_PER_PAGE];
        let mut payloads = vec![PrimPayload::default(); headers.len()];
        let mut descriptors = Vec::new();
        let mut spans = Vec::new();
        for i in 0..PARAGRAPHS {
            descriptors.push(ParagraphDesc {
                word_offset: spans.len() as u32,
                word_count: WORDS as u32,
                first_page_id: i as u32,
                line_height_px: 12.0,
                flags: PARAGRAPH_REFLOW,
                origin: [2.0, 8.0],
                ..ParagraphDesc::default()
            });
            for word in 0..WORDS {
                let reference = i * PRIMS_PER_PAGE + word;
                let x = 2.0 + word as f32 * 5.0;
                spans.push(WordSpan {
                    glyph_start: reference as u32,
                    glyph_count: 1,
                    advance_px: 4.0,
                    trailing_ws_px: 1.0,
                    origin: [x, 8.0],
                    ..WordSpan::default()
                });
                headers[reference] = PrimHeader { payload_slot: word as u32, ..PrimHeader::new(PrimKind::GlyphPrim, 0, 0, 0) };
                payloads[reference] = GlyphPayload { rect: [x, 8.0, x + 1.0, 9.0], font_size: 1.0, ..GlyphPayload::default() }.into();
            }
        }
        let paragraphs = gpu.table(&descriptors);
        gpu.glyph_outline([1.0, -6.0, 4.0, 1.0], &mut root);
        let (_, authored, output) = gpu.pages(PARAGRAPHS as u32, WORDS as u32, &headers, &payloads, &mut root);
        root.paragraphs_ptr = paragraphs.gpuAddress();
        root.word_spans_ptr = gpu.table(&spans).gpuAddress();
        root.dirty_paragraph_count = PARAGRAPHS as u32;
        let counts = ComputeCounts { paragraphs: PARAGRAPHS as u32, ..ComputeCounts::default() };
        let sizes = [(32.0, 12.0, [18.0, 2.0, 21.0, 9.0]), (17.0, 24.0, [3.0, 14.0, 6.0, 21.0]), (32.0, 12.0, [18.0, 2.0, 21.0, 9.0])];
        let mut elapsed = Vec::new();
        for (width, height, third) in sizes.into_iter().cycle().take(24) {
            root.viewport_px[0] = width;
            elapsed.push(gpu.run(root, counts));
            for index in 0..PARAGRAPHS {
                assert_eq!(read::<ParagraphDesc>(&paragraphs, index).out_height_px, height);
                let reference = index * PRIMS_PER_PAGE + 3;
                assert_eq!(read::<DynamicPrimitive>(&output, reference).rect, third);
                assert_eq!(read::<GlyphPayload>(&authored, reference).rect, [17.0, 8.0, 18.0, 9.0]);
            }
        }
        elapsed.sort_unstable();
        eprintln!("Metal, 200 paragraphs, motion and wrap GPU P50: {:?}", elapsed[elapsed.len() / 2]);
    });
}

#[test]
fn gpu_word_wrap_honors_local_max_width_near_right_edge() {
    objc2::rc::autoreleasepool(|_| {
        let Some(mut gpu) = Fixture::new() else { return };
        let mut root = gpu.root([64.0, 32.0]);
        let mut headers = vec![PrimHeader::default(); PRIMS_PER_PAGE];
        let mut payloads = vec![PrimPayload::default(); PRIMS_PER_PAGE];
        headers[0] = PrimHeader { payload_slot: 0, ..PrimHeader::new(PrimKind::GlyphPrim, 0, 0, 0) };
        headers[1] = PrimHeader { payload_slot: 1, ..PrimHeader::new(PrimKind::GlyphPrim, 0, 0, 0) };
        payloads[0] = GlyphPayload { rect: [56.0, 8.0, 57.0, 9.0], font_size: 1.0, ..GlyphPayload::default() }.into();
        payloads[1] = GlyphPayload { rect: [68.0, 8.0, 69.0, 9.0], font_size: 1.0, ..GlyphPayload::default() }.into();
        let paragraphs = gpu.table(&[ParagraphDesc {
            word_offset: 0,
            word_count: 2,
            first_page_id: 0,
            max_width_px: 30.0,
            line_height_px: 12.0,
            flags: PARAGRAPH_REFLOW,
            origin: [56.0, 8.0],
            ..ParagraphDesc::default()
        }]);
        let spans = gpu.table(&[
            WordSpan { glyph_start: 0, glyph_count: 1, advance_px: 10.0, trailing_ws_px: 2.0, origin: [56.0, 8.0], ..WordSpan::default() },
            WordSpan { glyph_start: 1, glyph_count: 1, advance_px: 10.0, trailing_ws_px: 0.0, origin: [68.0, 8.0], ..WordSpan::default() },
        ]);
        gpu.glyph_outline([1.0, -6.0, 4.0, 1.0], &mut root);
        let (_, _, output) = gpu.pages(1, 2, &headers, &payloads, &mut root);
        root.paragraphs_ptr = paragraphs.gpuAddress();
        root.word_spans_ptr = spans.gpuAddress();
        root.dirty_paragraph_count = 1;
        gpu.run(root, ComputeCounts { paragraphs: 1, ..ComputeCounts::default() });
        // 10 + 2 + 10 = 22 <= max_width_px (30.0): must stay on 1 line even though viewport.x - origin.x = 8.0.
        assert_eq!(read::<ParagraphDesc>(&paragraphs, 0).out_height_px, 12.0);
        assert_eq!(read::<DynamicPrimitive>(&output, 1).rect, [69.0, 2.0, 72.0, 9.0]);
    });
}

#[test]
fn code_grid_cells_expand_and_selection_merges_per_row() {
    objc2::rc::autoreleasepool(|_| {
        let Some(mut gpu) = Fixture::new() else { return };
        let mut root = gpu.root([32.0; 2]);
        let grid = CodeGridDesc {
            cells_ptr: gpu.table(&[0x0100_0041_u32; 4]).gpuAddress(),
            palette_ptr: gpu.table(&[[1.0_f32, 0.0, 0.0, 1.0], [0.0, 1.0, 0.0, 1.0]]).gpuAddress(),
            rows: 2,
            cols: 2,
            cell_size_px: [8.0, 10.0],
            origin_px: [3.0, 4.0],
            ..CodeGridDesc::default()
        };
        let selection = SelectionRange {
            start_index: 0,
            end_index: 3,
            flags: SELECTION_CODE_GRID | SELECTION_HIGHLIGHT,
            color: u32::from_le_bytes([80, 90, 100, 130]),
            output_lane: 8,
            output_capacity: 2,
            ..SelectionRange::default()
        };
        let mut headers = [PrimHeader::default(); 10];
        let mut payloads = [PrimPayload::default(); 10];
        for i in 0..10 {
            let glyph = i < 8 && i % 2 == 1;
            let kind = if glyph { PrimKind::GlyphPrim } else { PrimKind::RoundedQuad };
            headers[i] = PrimHeader { payload_slot: i as u32, ..PrimHeader::new(kind, 0, 0, 0) };
            payloads[i] = if glyph {
                GlyphPayload { rect: [0.0, 0.0, 1.0, 1.0], font_size: 1.0, ..GlyphPayload::default() }.into()
            } else {
                QuadPayload::default().into()
            };
        }
        gpu.glyph_outline([1.0, 2.0, 4.0, 7.0], &mut root);
        let (_, authored, output) = gpu.pages(1, 10, &headers, &payloads, &mut root);
        root.code_grids_ptr = gpu.table(&[grid]).gpuAddress();
        root.selections_ptr = gpu.table(&[selection]).gpuAddress();
        root.code_grid_count = 1;
        root.selection_count = 1;
        let counts = ComputeCounts { code_grids: 1, largest_code_grid: 4, selections: 1, ..ComputeCounts::default() };
        gpu.run(root, counts);

        let background: DynamicPrimitive = read(&output, 4);
        assert_eq!(background.rect, [3.0, 14.0, 11.0, 24.0]);
        assert_eq!(background.color, u32::from_le_bytes([0, 255, 0, 255]));
        let glyph: DynamicPrimitive = read(&output, 7);
        assert_eq!(glyph.rect, [12.0, 16.0, 15.0, 21.0]);
        assert_eq!(glyph.color, u32::from_le_bytes([255, 0, 0, 255]));
        assert_eq!(read::<GlyphPayload>(&authored, 7).rect, [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(read::<DynamicPrimitive>(&output, 8).rect, [3.0, 4.0, 19.0, 14.0]);
        assert_eq!(read::<DynamicPrimitive>(&output, 9).rect, [3.0, 14.0, 11.0, 24.0]);
    });
}

#[test]
fn text_reveal_fades_the_visible_utf8_frontier_without_rewriting_ink() {
    objc2::rc::autoreleasepool(|_| {
        let Some(mut gpu) = Fixture::new() else { return };
        let mut root = gpu.root([32.0; 2]);
        let paragraph = ParagraphDesc { word_count: 3, reveal_track_id: 0, ..ParagraphDesc::default() };
        let spans = [
            WordSpan { glyph_start: 0, glyph_count: 1, source_end: 2, ..WordSpan::default() },
            WordSpan { glyph_start: 1, glyph_count: 1, source_end: 4, ..WordSpan::default() },
            WordSpan { glyph_start: 2, glyph_count: 1, source_end: 6, ..WordSpan::default() },
        ];
        let track = MotionTrack {
            kind: MOTION_TEXT_REVEAL,
            flags: MOTION_REVEAL_FADE,
            from: [0.0, 4.0, 2.0, 0.0],
            to: [1.0, 4.0, 2.0, 0.0],
            duration_s: 1.0,
            ..MotionTrack::default()
        };
        let headers = std::array::from_fn::<_, 3, _>(|slot| PrimHeader {
            payload_slot: slot as u32,
            ..PrimHeader::new(PrimKind::GlyphPrim, 0, 0, 0)
        });
        let glyph = GlyphPayload { color: 0xccba_9588, font_size: 1.0, ..GlyphPayload::default() };
        gpu.glyph_outline([0.0, 0.0, 1.0, 1.0], &mut root);
        let (headers, payloads, output) = gpu.pages(1, 3, &headers, &[glyph.into(); 3], &mut root);
        root.paragraphs_ptr = gpu.table(&[paragraph]).gpuAddress();
        root.word_spans_ptr = gpu.table(&spans).gpuAddress();
        root.tracks_ptr = gpu.table(&[track.gpu_descriptor()]).gpuAddress();
        root.track_velocities_ptr = gpu.table(&[track.velocity]).gpuAddress();
        root.track_values_ptr = gpu.table(&[[0.0_f32; 4]]).gpuAddress();
        root.active_track_count = 1;
        let counts = ComputeCounts { tracks: 1, reveal_paragraphs: 1, ..ComputeCounts::default() };
        for (timestamp, expected) in [(0.5, [255, 128, 0]), (1.0, [255, 255, 0])] {
            root.frame_time_s = timestamp;
            gpu.run(root, counts);
            for (slot, alpha) in expected.into_iter().enumerate() {
                let flags = read::<DynamicPrimitive>(&output, slot).kind_and_flags;
                assert_ne!(flags & PRIM_TEXT_REVEAL, 0);
                assert_eq!(flags >> PRIM_TEXT_REVEAL_SHIFT & 255, alpha);
                assert_eq!(read::<PrimHeader>(&headers, slot).kind_and_flags, PrimKind::GlyphPrim as u32);
                assert_eq!(read::<GlyphPayload>(&payloads, slot).color, glyph.color);
            }
        }
    });
}

#[test]
fn one_hundred_thousand_row_list_matches_exclusive_cpu_offsets() {
    objc2::rc::autoreleasepool(|_| {
        let Some(mut gpu) = Fixture::new() else { return };
        let mut root = gpu.root([32.0; 2]);
        let list = PrefixList { extents: (0..100_000).map(|i| 0.75 + (i % 13) as f32 * 0.25).collect(), origin: -12.25 };
        let empty = PrefixList { origin: 4.0, ..PrefixList::default() };
        let fixed = PrefixList { extents: vec![0.0, 8.0, 3.0], origin: 12.0 };
        let inputs = [list, empty, fixed];
        let mut descriptors = Vec::new();
        let mut outputs = Vec::new();
        let mut largest = 0;
        for input in &inputs {
            let (row_count, block_count) = input.dimensions().unwrap();
            largest = largest.max(block_count);
            let extents = gpu.table(&input.extents);
            let offsets = gpu.table(&vec![f32::NAN; row_count as usize + 1]);
            let blocks = gpu.table(&vec![f32::NAN; block_count as usize]);
            descriptors.push(PrefixListDesc {
                extents_ptr: extents.gpuAddress(),
                offsets_ptr: offsets.gpuAddress(),
                block_totals_ptr: blocks.gpuAddress(),
                row_count,
                block_count,
                origin: input.origin,
                ..PrefixListDesc::default()
            });
            outputs.push(offsets);
        }
        root.prefix_lists_ptr = gpu.table(&descriptors).gpuAddress();
        root.prefix_list_count = descriptors.len() as u32;
        let work = ComputeCounts { prefix_lists: root.prefix_list_count, largest_prefix_list_blocks: largest, ..ComputeCounts::default() };
        let mut timing = (0..24).map(|_| gpu.run(root, work)).collect::<Vec<_>>();
        timing.sort_unstable();
        eprintln!("Metal, 100,000 list rows, motion and prefix GPU P50: {:?}", timing[timing.len() / 2]);

        for (input, output) in inputs.into_iter().zip(outputs) {
            let mut before = input.origin;
            let rows = input.extents.len();
            for (row, extent) in input.extents.into_iter().enumerate() {
                assert_eq!(read::<f32>(&output, row), before, "Unexpected position at row {row}");
                before += extent;
            }
            assert_eq!(read::<f32>(&output, rows), before, "Unexpected list end");
        }
    });
}
