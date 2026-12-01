use super::*;

#[test]
fn bucket_switches_at_thirty_two_candidates_without_duplicates() {
    let span = CellFootprint { cells: Cells::Span { min: (0, 0), max: (1, 1) }, ..Default::default() };
    let large = CellFootprint { cells: Cells::Large, ..Default::default() };
    let empty = CellFootprint::default();
    let mut grid = Grid::default();
    let mut footprints = vec![span; SMALL_GRID_THRESHOLD + 1];
    for index in 0..SMALL_GRID_THRESHOLD as u32 {
        grid.patch(index, empty, span, true, &footprints);
    }
    assert!(matches!(&grid.candidates, Bucket::Linear(entries) if entries.len() == SMALL_GRID_THRESHOLD));

    let last = SMALL_GRID_THRESHOLD as u32;
    footprints[last as usize] = large;
    grid.patch(last, empty, large, true, &footprints);
    assert!(matches!(&grid.candidates, Bucket::Morton(grid) if grid.large == [last] && grid.cells.len == 4));
    footprints[1] = empty;
    grid.patch(1, span, empty, true, &footprints);
    assert!(matches!(&grid.candidates, Bucket::Linear(entries) if entries.len() == SMALL_GRID_THRESHOLD));
    let actual = grid.at(Point::new(12.0, 12.0), &[]);
    assert!(actual.into_iter().flatten().copied().eq((0..=last).filter(|&index| index != 1)));
}

#[test]
fn movement_within_a_spatial_cell_invalidates_its_occupancy_mask() {
    let mut grid = Grid::default();
    let narrow = Aabb::new(0.0, 0.0, 8.0, 8.0);
    let moved = Aabb::new(32.0, 32.0, 40.0, 40.0);
    let mut bounds = [narrow; 40];
    let footprint = CellFootprint { cells: Cells::Span { min: (0, 0), max: (0, 0) }, ..Default::default() };
    let footprints = [footprint; 40];
    for index in 0..40 {
        grid.patch(index, CellFootprint::default(), footprint, true, &footprints);
    }
    let point = Point::new(35.0, 35.0);
    assert!(grid.at(point, &bounds)[0].is_empty());
    bounds[10] = moved;
    grid.patch(10, footprint, footprint, true, &footprints);
    assert_eq!(hits_in_cell(grid.at(point, &bounds)[0], &bounds, point, None).next(), Some(10));
    bounds[10] = narrow;
    grid.patch(10, footprint, footprint, true, &footprints);
    assert!(grid.at(point, &bounds)[0].is_empty());
}

#[test]
fn patched_morton_cells_and_point_filter_match_linear_scan() {
    const CAPACITY: usize = 160;
    let mut grid = Grid::default();
    let mut footprints = [CellFootprint::default(); CAPACITY];
    let mut bounds = [Aabb::default(); CAPACITY];
    let mut reference = [Rect::default(); CAPACITY];
    let mut seed = 0x185c_70ad_46d8_23b1u64;
    let mut sample = |end| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % end) as i32
    };
    for step in 0..100_000 {
        let index = sample(CAPACITY as u64) as usize;
        let rect = if sample(4) == 0 {
            Rect::default()
        } else {
            let (x, y) = ((sample(40) - 20) * 8, (sample(40) - 20) * 8);
            let (w, h) = (1 + sample(140), 1 + sample(140));
            let scale = if sample(17) == 0 { 10.0 } else { 1.0 };
            Rect::new(x as f32 * scale, y as f32 * scale, w as f32 * scale, h as f32 * scale)
        };
        let next = CellFootprint { cells: Cells::for_bounds(rect), ..Default::default() };
        let previous = std::mem::replace(&mut footprints[index], next);
        let aabb = Aabb::new(rect.x, rect.y, rect.right(), rect.bottom());
        let changed = std::mem::replace(&mut bounds[index], aabb) != aabb;
        reference[index] = rect;
        grid.patch(index as u32, previous, next, changed, &footprints);

        let point = Point::new((sample(64) - 32) as f32 * 8.0, (sample(64) - 32) as f32 * 8.0);
        let top = (step % 3 == 0).then(|| sample(CAPACITY as u64) as u32);
        let actual = grid.at(point, &bounds).into_iter().flat_map(|entries| hits_in_cell(entries, &bounds, point, top)).max();
        let expected = reference
            .iter()
            .rposition(|rect| rect.contains(point))
            .map(|index| index as u32)
            .filter(|&index| top.is_none_or(|top| top < index));
        assert_eq!(actual, expected, "step {step}");
    }
}
