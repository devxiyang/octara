use std::mem::{align_of, offset_of, size_of};

use octara_render::abi::{
    AnchorConstraint, BackdropParameters, ChunkBounds, GlyphOutline, GpuMotionTrack, MAX_SEGMENTS, PRIMS_PER_PAGE, ParagraphDesc,
    PrefixListDesc, PrimHeader, PrimKind, PrimPageDesc, PrimPayload, QuadPayload, ScrollbarDesc, SelectionRange, SpatialExtra, SpatialNode,
    WordSpan, WorldSpatial, pack_half2, unpack_half2,
};
use octara_render::pages::{GpuScene, PageError, SEGMENT_ALIGNMENT, SegmentLayout};

#[test]
fn frequently_indexed_gpu_columns_have_fixed_strides_and_known_padding() {
    macro_rules! stride {
        ($($ty:ty => $bytes:expr),+ $(,)?) => {$(
            assert_eq!(size_of::<$ty>(), $bytes, stringify!($ty));
            assert_eq!(align_of::<$ty>(), 16, stringify!($ty));
        )+};
    }
    stride!(
        PrimHeader => 16, PrimPayload => 32, PrimPageDesc => 64, ChunkBounds => 32,
        SpatialNode => 64, SpatialExtra => 32, WorldSpatial => 64, GpuMotionTrack => 64,
        GlyphOutline => 32, BackdropParameters => 32, AnchorConstraint => 32,
        ScrollbarDesc => 64, ParagraphDesc => 64, WordSpan => 32, SelectionRange => 32,
        PrefixListDesc => 64,
    );
    assert_eq!(offset_of!(SpatialNode, local_origin), 16);
    assert_eq!(offset_of!(SpatialNode, local_clip), 32);
    assert_eq!(offset_of!(SpatialNode, opacity_elevation), 48);
    assert_eq!(offset_of!(SpatialNode, extra_id), 52);
    assert_eq!(offset_of!(SpatialExtra, clip_radii), 24);
    assert_eq!(offset_of!(QuadPayload, color), 16);
}

#[test]
fn scene_segments_use_one_aligned_allocation_at_each_tier() {
    let expected_kib = [48, 192, 768, 3072];
    for index in 0..MAX_SEGMENTS {
        let layout = SegmentLayout::for_index(index).unwrap();
        assert_eq!(layout.total_bytes(), expected_kib[index.min(3)] * 1024);
        assert_eq!(layout.payload_bytes, 2 * layout.header_bytes);
        assert_eq!(layout.header_bytes % SEGMENT_ALIGNMENT, 0);
        assert_eq!(layout.pages * PRIMS_PER_PAGE * 16, layout.header_bytes);
    }
    assert!(SegmentLayout::for_index(MAX_SEGMENTS).is_none());
    let mut scene = GpuScene::new();
    let primitive = (PrimHeader::new(PrimKind::RoundedQuad, 0, 0, 0), QuadPayload::default().into());
    scene.alloc_page(0, 0, [0.0; 4], &[primitive]).unwrap();
    let segment = scene.segment(0).unwrap();
    let headers = segment.headers().as_ptr().addr();
    let payloads = segment.payloads().as_ptr().addr();
    assert_eq!(headers % SEGMENT_ALIGNMENT, 0);
    assert_eq!(payloads - headers, 16 * 1024);
    assert_eq!(segment.storage().byte_len(), 48 * 1024);
}

#[test]
fn a_color_patch_changes_four_bytes_only_after_gpu_readers_retire() {
    let mut scene = GpuScene::new();
    let quad = QuadPayload {
        rect: [262_144.0 + 0.125, 2048.25, 262_224.5, 2080.0],
        radius_and_border: pack_half2([6.5, 1.25]),
        ..QuadPayload::default()
    };
    assert_eq!(unpack_half2(quad.radius_and_border), [6.5, 1.25]);
    let id = scene.alloc_page(0, 0, quad.rect, &[(PrimHeader::new(PrimKind::RoundedQuad, 0, 0, 0), quad.into())]).unwrap();
    let segment = scene.segment(0).unwrap();
    let map = segment.payloads().as_ptr();
    let before = segment.payloads()[0];
    let read = scene.gpu_read_fence().lease().unwrap();
    assert_eq!(scene.patch_color(id, 0, 0xff00_1234), Err(PageError::ReadersActive));
    drop(read);
    let order_revision = scene.order_revision();
    let geometry_revision = scene.page_geometry_revision();
    scene.patch_color(id, 0, 0xff00_1234).unwrap();

    let segment = scene.segment(0).unwrap();
    assert_eq!(segment.payloads().as_ptr(), map);
    let mut expected = before;
    expected.words[4] = 0xff00_1234;
    assert_eq!(segment.payloads()[0], expected);
    assert_eq!(scene.order_revision(), order_revision);
    assert_eq!(scene.page_geometry_revision(), geometry_revision);
}
