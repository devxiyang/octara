use octara_render::abi::{PRIMS_PER_PAGE, PrimHeader, PrimKind, PrimPayload};
use octara_render::pages::{EpochReclaimer, GpuScene, PageError, SegmentLayout};

const SINGLE: [(PrimHeader, PrimPayload); 1] = [(PrimHeader::new(PrimKind::RoundedQuad, 0, 2, 0), PrimPayload { words: [0; 8] })];

#[test]
fn writes_preserve_order_and_validate_without_allocating_slots() {
    let mut scene = GpuScene::new();
    assert_eq!(scene.alloc_page(2, 0, [0.0; 4], &[]), Err(PageError::InvalidPrimitiveCount));
    let full = [SINGLE[0]; PRIMS_PER_PAGE];
    let page = scene.alloc_page(2, 1, [0.0; 4], &full).unwrap();
    let next = scene.alloc_page(2, 1, [0.0; 4], &SINGLE).unwrap();
    assert_eq!(scene.page_descs()[page.index() as usize].primitive_count(), PRIMS_PER_PAGE);
    assert_eq!(scene.segment(0).unwrap().headers()[PRIMS_PER_PAGE - 1].payload_slot, (PRIMS_PER_PAGE - 1) as u32);
    assert_eq!(scene.segment(0).unwrap().headers()[PRIMS_PER_PAGE].payload_slot, 0);
    scene.write_page(page, [1.0, 2.0, 3.0, 4.0], &SINGLE).unwrap();
    assert_eq!(scene.page_order(), &[page, next]);
    assert_eq!(scene.page_descs()[page.index() as usize].primitive_count(), 1);
    assert_eq!(scene.page_descs()[next.index() as usize].local_bounds, [0.0; 4]);
}

#[test]
fn only_written_pages_advance_their_revisions_and_reordering_is_atomic() {
    let mut scene = GpuScene::new();
    let first = scene.alloc_page(0, 0, [0.0; 4], &SINGLE).unwrap();
    let second = scene.alloc_page(0, 0, [0.0; 4], &SINGLE).unwrap();
    let original_order = scene.order_revision();
    let unchanged_page = scene.page_revision(second);
    scene.write_page(first, [0.0, 0.0, 10.0, 10.0], &SINGLE).unwrap();
    assert!(scene.page_revision(first) > original_order);
    assert_eq!(scene.page_revision(second), unchanged_page);
    assert_eq!(scene.order_revision(), original_order);

    assert_eq!(scene.replace_page_order(&[first, first]), Err(PageError::DuplicatePage));
    assert_eq!(scene.page_order(), &[first, second]);
    scene.replace_page_order(&[second, first]).unwrap();
    assert!(scene.order_revision() > original_order);
    assert_eq!(scene.page_revision(second), unchanged_page);
    let scene_revision = scene.scene_revision();
    let page_data_revision = scene.page_data_revision();
    scene.replace_page_order(&[second, first]).unwrap();
    assert_eq!(scene.scene_revision(), scene_revision);
    scene.mark_descriptors_changed();
    assert!(scene.scene_revision() > scene_revision);
    assert_eq!(scene.page_data_revision(), page_data_revision);
    assert_eq!(scene.page_revision(second), unchanged_page);
}

#[test]
fn fenced_pages_keep_the_same_slot_across_one_hundred_thousand_reuses() {
    let mut scene = GpuScene::new();
    let reclaimer = EpochReclaimer::default();
    let page = scene.alloc_page(0, 0, [0.0; 4], &SINGLE).unwrap();
    for epoch in 1..=100_000 {
        scene.free_page(page, epoch).unwrap();
        assert_eq!(scene.free_page(page, epoch), Err(PageError::InactivePage));
        assert_eq!(scene.retired_page_count(), 1);
        assert_eq!(scene.reclaim_pages(&reclaimer), 0);
        reclaimer.complete(epoch);
        assert_eq!(scene.reclaim_pages(&reclaimer), 1);
        assert_eq!(scene.alloc_page(0, 0, [0.0; 4], &SINGLE).unwrap(), page);
    }
    assert_eq!(scene.segment_count(), 1);
    assert_eq!(scene.page_descs().len(), 1);
}

#[test]
fn growing_and_trimming_segments_preserves_existing_storage_and_gpu_epochs() {
    let mut scene = GpuScene::new();
    let reclaimer = EpochReclaimer::default();
    scene.alloc_page(0, 0, [0.0; 4], &SINGLE).unwrap();
    let headers = scene.segment(0).unwrap().headers().as_ptr();
    let payloads = scene.segment(0).unwrap().payloads().as_ptr();
    for _ in 1..SegmentLayout::for_index(0).unwrap().pages {
        scene.alloc_page(0, 0, [0.0; 4], &SINGLE).unwrap();
    }
    let extra = scene.alloc_page(5, 2, [0.0; 4], &SINGLE).unwrap();
    assert_eq!(scene.segment_count(), 2);
    assert_eq!(scene.page_descs()[extra.index() as usize].segment_index(), 1);
    assert_eq!(scene.segment(0).unwrap().headers().as_ptr(), headers);
    assert_eq!(scene.segment(0).unwrap().payloads().as_ptr(), payloads);

    scene.free_page(extra, 20).unwrap();
    reclaimer.complete(19);
    assert_eq!(scene.reclaim_pages(&reclaimer), 0);
    assert_eq!(scene.trim_empty_segments(), 0);
    reclaimer.complete(20);
    assert_eq!(scene.reclaim_pages(&reclaimer), 1);
    assert_eq!(scene.trim_empty_segments(), 1);
    assert_eq!(scene.segment(0).unwrap().headers().as_ptr(), headers);
    assert_eq!(scene.alloc_page(5, 2, [0.0; 4], &SINGLE).unwrap(), extra);
}
