use super::*;
use octara_render::abi::{
    CodeGridDesc, GlyphPayload, NO_SPATIAL_NODE, PAGE_DYNAMIC_GEOMETRY, PrimHeader, PrimKind, PrimPayload, QuadPayload,
    SELECTION_CODE_GRID, SELECTION_SEARCH_HIT, SelectionRange,
};

#[test]
fn code_cells_and_selection_expand_from_device_addresses() {
    let context = match GpuContext::headless() {
        Ok(context) => context,
        Err(VulkanError::Unsupported(_)) if std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => return,
        Err(error) => panic!("{error}"),
    };
    let usage = vk::BufferUsageFlags::STORAGE_BUFFER;
    let mut cells = Buffer::new(&context.device, 16, usage, true).unwrap();
    cells.write(&[0x01ff_ffff_u32, 0x02ff_ffff, 0x02ff_ffff, 0x01ff_ffff]);
    let mut palette = Buffer::new(&context.device, 48, usage, true).unwrap();
    palette.write(&[[0.0_f32; 4], [1.0, 0.0, 0.0, 1.0], [0.0, 1.0, 0.0, 1.0]]);

    let mut scene = GpuScene::new();
    let placeholder = (PrimHeader::new(PrimKind::RoundedQuad, 0, NO_SPATIAL_NODE, 0), PrimPayload::from(QuadPayload::default()));
    let invisible = (PrimHeader::new(PrimKind::GlyphPrim, 0, NO_SPATIAL_NODE, 0), PrimPayload::from(GlyphPayload::default()));
    let bounds = [0.0, 0.0, 16.0, 16.0];
    let cells_page = [placeholder, invisible, placeholder, invisible, placeholder, invisible, placeholder, invisible];
    scene.alloc_page(NO_SPATIAL_NODE, 0, bounds, &cells_page).unwrap();
    scene.alloc_page(NO_SPATIAL_NODE, 0, bounds, &[placeholder; 2]).unwrap();
    scene.code_grids.push(CodeGridDesc {
        spatial_id: NO_SPATIAL_NODE,
        output_page_order: 0,
        cells_ptr: cells.address,
        palette_ptr: palette.address,
        rows: 2,
        cols: 2,
        cell_size_px: [8.0; 2],
        ..Default::default()
    });
    scene.selections.push(SelectionRange {
        paragraph_or_grid_id: 0,
        start_index: 1,
        end_index: 3,
        color: u32::from_le_bytes([0, 0, 255, 255]),
        flags: SELECTION_CODE_GRID | SELECTION_SEARCH_HIT,
        output_page_order: 1,
        output_capacity: 2,
        ..Default::default()
    });
    assert_eq!(scene.page_descs()[0].flags & PAGE_DYNAMIC_GEOMETRY, 0);
    let capture = capture(context, &scene, 16, 16, 1.0).unwrap();
    let at = |x: usize, y: usize| &capture.rgba[(y * 16 + x) * 4..(y * 16 + x) * 4 + 4];
    assert_eq!(at(4, 4), [255, 0, 0, 255]);
    assert_eq!(at(12, 4), [0, 0, 255, 255]);
    assert_eq!(at(4, 12), [0, 0, 255, 255]);
    assert_eq!(at(12, 12), [255, 0, 0, 255]);
}

#[path = "tests/extensions.rs"]
mod extensions;
