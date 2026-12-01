extern crate std;

use self::std::hint::black_box;
use self::std::time::{Duration, Instant};
use super::*;

fn reference(rects: &[ScanRect], grid: &mut [u8], size: i32) {
    grid.fill(0);
    for rect in rects {
        for y in rect.min[1]..rect.max[1] {
            for x in rect.min[0]..rect.max[0] {
                grid[(y * size + x) as usize] += 1;
            }
        }
    }
}

#[test]
fn differential_oracle() {
    const SIZE: i32 = 13;
    let mut seed = 0xA715_4A49_18B3_7D24u64;
    let mut random = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % (SIZE as u64 + 1)) as i32
    };
    let mut scanner = Scanline::default();
    let mut output = Vec::new();
    let mut counts = [0; (SIZE * SIZE) as usize];
    let mut covered = counts;
    for step in 0..100_000 {
        let input = [(); 8].map(|_| {
            let [x, y, r, b] = [random(), random(), random(), random()];
            ScanRect::new(x.min(r), y.min(b), x.max(r), y.max(b))
        });
        let input = &input[..step % (input.len() + 1)];
        reference(input, &mut counts, SIZE);
        scanner.union(input, &mut output);
        reference(&output, &mut covered, SIZE);
        assert!(counts.iter().zip(covered).all(|(&want, got)| u8::from(want != 0) == got), "step {step}");
        let subject = ScanRect::new(2, 2, SIZE - 2, SIZE - 2);
        scanner.uncovered(subject, input, &mut output);
        assert_eq!(scanner.covers(subject, input), output.is_empty(), "step {step}");
        reference(&output, &mut covered, SIZE);
        for y in 0..SIZE {
            for x in 0..SIZE {
                let index = (y * SIZE + x) as usize;
                let inside = x >= subject.min[0] && x < subject.max[0] && y >= subject.min[1] && y < subject.max[1];
                assert_eq!(covered[index], u8::from(inside && counts[index] == 0), "step {step}");
            }
        }
    }
}

#[test]
fn touching_ranges_merge_without_coordinate_arithmetic() {
    let left = ScanRect::new(i32::MIN, i32::MIN, 0, i32::MAX);
    let right = ScanRect::new(0, i32::MIN, i32::MAX, i32::MAX);
    let whole = ScanRect::new(i32::MIN, i32::MIN, i32::MAX, i32::MAX);
    let mut scanner = Scanline::default();
    let mut strips = Vec::new();
    scanner.union(&[left, right], &mut strips);
    assert_eq!(strips, [whole]);
    assert!(scanner.covers(whole, &[left, right]));
    scanner.uncovered(whole, &[left], &mut strips);
    assert_eq!(strips, [right]);
}

#[test]
#[ignore = "microbenchmark, run in release mode with --ignored --nocapture"]
fn comparison() {
    const SIZE: i32 = 1024;
    const FRAMES: usize = 300;
    let rects: Vec<_> = (0..160)
        .map(|i| {
            let [x, y] = [41 * i % 740, 17 * i % 790];
            ScanRect::new(x, y, x + 190, y + 160)
        })
        .collect();
    let mut scanner = Scanline::default();
    let mut output = Vec::new();
    let mut grid = alloc::vec![0; (SIZE * SIZE) as usize];
    scanner.union(&rects, &mut output);
    let area: i32 = output.iter().map(|rect| (rect.max[0] - rect.min[0]) * (rect.max[1] - rect.min[1])).sum();
    reference(&rects, &mut grid, SIZE);
    assert_eq!(area as usize, grid.iter().filter(|&&count| count != 0).count());
    let mut sweep = [Duration::ZERO; FRAMES];
    let mut pixels = [Duration::ZERO; FRAMES];
    for (sweep, pixels) in sweep.iter_mut().zip(&mut pixels) {
        let start = Instant::now();
        scanner.union(black_box(&rects), &mut output);
        black_box(&output);
        *sweep = start.elapsed();
        let start = Instant::now();
        reference(black_box(&rects), &mut grid, SIZE);
        black_box(&grid);
        *pixels = start.elapsed();
    }
    sweep.sort_unstable();
    pixels.sort_unstable();
    let (sweep, pixels) = (sweep[FRAMES / 2], pixels[FRAMES / 2]);
    self::std::eprintln!(
        "160 rectangles took a median of {sweep:?} with scanline and {pixels:?} with a pixel mask ({:.2}x)",
        pixels.as_secs_f64() / sweep.as_secs_f64()
    );
}
