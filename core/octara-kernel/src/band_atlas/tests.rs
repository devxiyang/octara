use super::*;
use alloc::vec::Vec;

#[derive(Clone, Copy)]
struct Glyph {
    id: NonZeroU64,
    origin: [u32; 2],
    size: [u32; 2],
    frame: u64,
}

impl Glyph {
    fn overlaps(self, other: Self) -> bool {
        (0..2).all(|i| self.origin[i] < other.origin[i] + other.size[i] && other.origin[i] < self.origin[i] + self.size[i])
    }
}

// Reference placement exhaustively searches a tiny canvas. Glyphs in different
// band classes cannot share any row, even if their rectangles do not overlap.
fn can_place(reference: &[Glyph], glyph: Glyph, allow_eviction: bool) -> bool {
    reference.iter().all(|&other| {
        if glyph.origin[1] != other.origin[1] || glyph.size[1] != other.size[1] {
            return glyph.origin[1] >= other.origin[1] + other.size[1] || other.origin[1] >= glyph.origin[1] + glyph.size[1];
        }
        !glyph.overlaps(other) || (allow_eviction && other.frame != glyph.frame)
    })
}

#[test]
fn matches_canvas_oracle_for_100_000_operations() {
    const EDGE: u32 = 128;
    let mut atlas = BandAtlas::new(EDGE);
    let mut reference = Vec::<Glyph>::new();
    let mut seed = 0x51a7_ace5_71a1_f23c_u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed >> 32
    };
    for step in 1..=100_000 {
        let id = NonZeroU64::new(step).unwrap();
        let frame = step / 12;
        match next() % 8 {
            0 | 1 if !reference.is_empty() => {
                let index = next() as usize % reference.len();
                let glyph = &mut reference[index];
                assert!(atlas.pin(glyph.origin, glyph.id, frame));
                glyph.frame = frame;
            }
            2 if !reference.is_empty() => {
                let glyph = reference.swap_remove(next() as usize % reference.len());
                assert!(atlas.release(glyph.origin, glyph.id));
                assert!(!atlas.release(glyph.origin, glyph.id));
            }
            _ => {
                let size = [(next() % 48 + 1) as u32, (next() % 48 + 1) as u32];
                let size_in_tiles = size.map(|value| value.next_multiple_of(16));
                let mut expected = Glyph { id, origin: [0, 0], size: size_in_tiles, frame };
                let origins =
                    (0..=EDGE - size_in_tiles[1]).step_by(16).flat_map(|y| (0..=EDGE - size_in_tiles[0]).step_by(16).map(move |x| [x, y]));
                let possible = |origin, eviction| can_place(&reference, Glyph { origin, ..expected }, eviction);
                if let Some(origin) = atlas.allocate(size, id, frame) {
                    assert!(possible(origin, false));
                    expected.origin = origin;
                    reference.push(expected);
                } else {
                    assert!(!origins.clone().any(|origin| possible(origin, false)));
                    if let Some(eviction) = atlas.allocate_evicting(size, id, frame) {
                        assert!(possible(eviction.origin, true));
                        expected.origin = eviction.origin;
                        let mut victims: Vec<_> = eviction.victims().collect();
                        reference.retain(|&other| {
                            if expected.overlaps(other) {
                                let victim = victims.iter().position(|&id| id == other.id).expect("all overlapping IDs are evicted");
                                victims.swap_remove(victim);
                                assert!(!atlas.release(other.origin, other.id));
                                false
                            } else {
                                true
                            }
                        });
                        assert!(victims.is_empty());
                        reference.push(expected);
                    } else {
                        // Eviction does not change a band's height class.
                        assert!(!origins.clone().any(|origin| {
                            possible(origin, true)
                                && reference.iter().any(|other| other.origin[1] == origin[1] && other.size[1] == size_in_tiles[1])
                        }));
                    }
                }
            }
        }
        assert_eq!(atlas.bands.iter().map(|band| band.starts.count_ones() as usize).sum::<usize>(), reference.len());
    }
}

#[test]
fn oversized_pixels_leave_regular_bands_and_tiny_pages_intact() {
    let mut atlas = BandAtlas::new(256);
    let id = NonZeroU64::MIN;
    assert_eq!(atlas.allocate([1, 129], id, 1), None);
    assert!(atlas.allocate_evicting([1, 129], id, 1).is_none());
    assert_eq!(atlas.allocate([256, 128], id, 1), Some([0, 0]));
    assert!(atlas.release([0, 0], id));
    assert_eq!(atlas.allocate([1, 1], id, 1), Some([0, 0]));

    let mut tiny = BandAtlas::new(4);
    assert_eq!(tiny.allocate([4, 4], id, 1), Some([0, 0]));
    assert!(tiny.allocate_evicting([1, 1], NonZeroU64::new(2).unwrap(), 1).is_none());
    assert_eq!(tiny.allocate_evicting([1, 1], NonZeroU64::new(2).unwrap(), 2).unwrap().victims().collect::<Vec<_>>(), [id]);
}

#[test]
#[ignore = "run in release mode with --ignored --nocapture"]
fn band_atlas_pressure_against_sorted_victims() {
    use std::{hint::black_box, time::Instant};

    const GLYPHS: u64 = 4096;
    const CHURN: u64 = 10_000;
    let mut atlas = BandAtlas::new(1024);
    let mut legacy: Vec<_> = (1..=GLYPHS).map(|id| (1, NonZeroU64::new(id).unwrap())).collect();
    for &(_, id) in &legacy {
        assert!(atlas.allocate([16; 2], id, 1).is_some());
    }

    let start = Instant::now();
    for new in 1..=CHURN {
        let id = NonZeroU64::new(GLYPHS + new).unwrap();
        let atlas = black_box(&mut atlas);
        assert!(atlas.allocate([16; 2], id, new + 1).is_none());
        let eviction = atlas.allocate_evicting([16; 2], id, new + 1).unwrap();
        assert_eq!(black_box(eviction).victims().count(), 1);
    }
    let band = start.elapsed() / CHURN as u32;

    let start = Instant::now();
    for new in 1..=CHURN {
        let legacy = black_box(&mut legacy);
        let mut cold = legacy.clone();
        cold.sort_unstable();
        let victim = black_box(cold[0]);
        let index = legacy.iter().position(|&item| item == victim).unwrap();
        legacy[index] = (new + 1, NonZeroU64::new(GLYPHS + new).unwrap());
    }
    let sorted = start.elapsed() / CHURN as u32;
    std::eprintln!("BandAtlas full-page churn: {band:?}/placement vs {sorted:?} collect+sort ({:.2}×)", sorted.div_duration_f64(band));
}
