use octara_kernel::{Aabb, Aabb4, TileMask64, morton_key};
use std::hint::black_box;
use std::time::Instant;

const STEPS: usize = 100_000;

fn random(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}

fn overlaps(a: Aabb, b: Aabb) -> bool {
    a.left.max(b.left) < a.right.min(b.right) && a.top.max(b.top) < a.bottom.min(b.bottom)
}

fn boxes(seed: &mut u64, stride: f32) -> Aabb {
    let left = ((random(seed) % 16) as i32 - 4) as f32 * stride;
    let top = ((random(seed) % 16) as i32 - 4) as f32 * stride;
    let width = (random(seed) % 7) as f32 * stride;
    let height = (random(seed) % 7) as f32 * stride;
    Aabb::new(left, top, left + width, top + height)
}

#[test]
fn masks_match_explicit_tiles() {
    let mut seed = 0x48f2_0763_1c0e_d5b1;
    for step in 0..STEPS {
        let origin = (step % 31) as f32 - 15.0;
        let viewport = Aabb::new(origin, -origin, origin + 64.0, -origin + 128.0);
        let bounds = boxes(&mut seed, 9.0);
        let point = [bounds.left, bounds.top];
        let mut touched = 0;
        let mut containing = 0;
        for y in 0..8 {
            for x in 0..8 {
                let left = viewport.left + (x * 8) as f32;
                let top = viewport.top + (y * 16) as f32;
                let tile = Aabb::new(left, top, left + 8.0, top + 16.0);
                touched |= u64::from(overlaps(tile, bounds)) << (y * 8 + x);
                containing |=
                    u64::from(point[0] >= left && point[0] < left + 8.0 && point[1] >= top && point[1] < top + 16.0) << (y * 8 + x);
            }
        }
        let mask = TileMask64::for_bounds(viewport, bounds);
        let point_mask = TileMask64::for_point(viewport, point);
        assert_eq!(mask.bits(), touched, "step {step}");
        assert_eq!(point_mask.bits(), containing, "step {step}");
        assert_eq!(mask.union(point_mask).bits(), touched | containing, "step {step}");
        assert_eq!(mask.overlaps(point_mask), touched & containing != 0, "step {step}");
    }
}

#[test]
fn simd_masks_match_scalar_half_open_boxes() {
    let mut seed = 0x387a_f5d0_b19a_072d;
    for step in 0..STEPS {
        let mut lanes = core::array::from_fn(|_| boxes(&mut seed, 11.0));
        let query = boxes(&mut seed, 13.0);
        let point = if step % 2 == 0 { [lanes[0].left, lanes[0].bottom] } else { [query.left, query.top] };
        if step % 3 == 0 {
            lanes[1].left = f32::NAN;
        }
        if step % 7 == 0 {
            lanes[2].bottom = f32::INFINITY;
        }
        let mut points = 0;
        let mut intersections = 0;
        for (lane, bounds) in lanes.iter().enumerate() {
            let [x, y] = point;
            let contains = x >= bounds.left && x < bounds.right && y >= bounds.top && y < bounds.bottom;
            let intersection = !bounds.left.is_nan() && overlaps(query, *bounds);
            points |= u8::from(contains) << lane;
            intersections |= u8::from(intersection) << lane;
        }
        let simd = Aabb4::from_lanes(lanes);
        assert_eq!(simd.contains_point(point), points, "step {step}");
        assert_eq!(simd.intersection_mask(query), intersections, "step {step}");
    }
}

#[test]
fn morton_key_matches_bit_interleaving() {
    let mut seed = 0xdc1e_b8a4_0e65_2a17;
    for step in 0..STEPS {
        let (x, y) = match step {
            0 => (i32::MIN, i32::MIN),
            1 => (i32::MAX, i32::MAX),
            _ => (random(&mut seed) as i32, random(&mut seed) as i32),
        };
        let x_bits = i64::from(x) - i64::from(i32::MIN);
        let y_bits = i64::from(y) - i64::from(i32::MIN);
        let mut expected = 0;
        for bit in 0..32 {
            expected |= ((x_bits as u64 >> bit) & 1) << (2 * bit);
            expected |= ((y_bits as u64 >> bit) & 1) << (2 * bit + 1);
        }
        assert_eq!(morton_key(x, y), expected, "step {step}");
    }
}

fn nanos_per_query(queries: &[Aabb], mut count: impl FnMut(Aabb) -> u32) -> (f64, u32) {
    let start = Instant::now();
    let mut hits = 0;
    for &query in black_box(queries) {
        hits += black_box(count(query));
    }
    (start.elapsed().as_nanos() as f64 / queries.len() as f64, hits)
}

#[test]
#[ignore = "microbenchmark, run in release mode with --ignored --nocapture"]
fn tile_and_simd_culling_throughput() {
    const OBJECTS: usize = 4096;
    const QUERIES: usize = 4096;
    let mut seed = 0x0f1c_85d9_e63b_b701;
    let viewport = Aabb::new(0.0, 0.0, 128.0, 128.0);
    let clipped = |rect: Aabb| Aabb::new(rect.left.max(0.0), rect.top.max(0.0), rect.right.min(128.0), rect.bottom.min(128.0));
    let rects: Vec<_> = (0..OBJECTS).map(|_| clipped(boxes(&mut seed, 16.0))).collect();
    let simd: Vec<_> = rects.as_chunks::<4>().0.iter().copied().map(Aabb4::from_lanes).collect();
    let masks: Vec<_> = rects.iter().map(|&rect| TileMask64::for_bounds(viewport, rect)).collect();
    let queries: Vec<_> = (0..QUERIES).map(|_| clipped(boxes(&mut seed, 16.0))).collect();
    let (scalar, scalar_hits) = nanos_per_query(&queries, |query| rects.iter().filter(|&&rect| rect.intersects(query)).count() as u32);
    let (simd, simd_hits) = nanos_per_query(&queries, |query| simd.iter().map(|bounds| bounds.intersection_mask(query).count_ones()).sum());
    let (tile, tile_hits) = nanos_per_query(&queries, |query| {
        let mask = TileMask64::for_bounds(viewport, query);
        masks.iter().filter(|&&rect| rect.overlaps(mask)).count() as u32
    });
    assert_eq!(scalar_hits, simd_hits);
    assert_eq!(scalar_hits, tile_hits);
    eprintln!(
        "{OBJECTS} boxes per query: scalar {scalar:.0} ns, SIMD {simd:.0} ns ({:.2}×), tiles {tile:.0} ns ({:.2}×)",
        scalar / simd,
        scalar / tile
    );
}
