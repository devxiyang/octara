use crate::ansi::FrameWriter;
use crate::cell::{Cell, Grid};
use crate::screen::{Frame, Screen};
use crate::{Capabilities, TuiOptions};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell as Counter;
use std::io;

thread_local! { static ALLOCATIONS: Counter<Option<usize>> = const { Counter::new(None) }; }

struct Allocations;

// The allocator records calls only on the test thread while sampling, then
// forwards the same pointer and layout to System.
unsafe impl GlobalAlloc for Allocations {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, len: usize) -> *mut u8 {
        count();
        unsafe { System.realloc(ptr, layout, len) }
    }
}

#[global_allocator]
static ALLOCATOR: Allocations = Allocations;

fn count() {
    let _ = ALLOCATIONS.try_with(|counter| {
        if let Some(n) = counter.get() {
            counter.set(Some(n + 1));
        }
    });
}

struct CountFrames(usize);

impl FrameWriter for CountFrames {
    fn write_frame(&mut self, frame: &[u8]) -> io::Result<()> {
        assert!(frame.starts_with(b"\x1b[?2026h") && frame.ends_with(b"\x1b[?2026l"));
        self.0 += 1;
        Ok(())
    }
}

#[test]
fn warmed_cell_arena_hit_grid_and_frame_emitter_allocate_zero() {
    let mut screen = Screen::default();
    let mut grid = Grid::default();
    let mut writer = CountFrames(0);
    let mut hit_grid = crate::compositor::HitGrid::default();
    let mut paint = |screen: &mut Screen, grid: &mut Grid, writer: &mut CountFrames, generation: u64| {
        grid.reset(200, 60, generation);
        hit_grid.begin(grid);
        hit_grid.cover(grid, crate::raster::Area { x: 2, y: 2, right: 198, bottom: 58 }, octara_core::tree::NodeId::SYNTHETIC);
        let glyph = if generation.is_multiple_of(2) { "👩‍💻" } else { "👨‍💻" };
        for y in 0..60 {
            for x in (0..200).step_by(2) {
                grid.draw(x, y, glyph, 2, Cell { fg: 0x01_ffcc00, ..Cell::default() });
            }
        }
        screen
            .present(
                grid,
                Frame {
                    terminal: (200, 60),
                    history: Default::default(),
                    caret: None,
                    tint: None,
                    options: TuiOptions { screen: crate::ScreenMode::AlternateScreen, ..TuiOptions::default() },
                    capabilities: Capabilities { color: crate::ColorTier::TrueColor, ..Capabilities::default() },
                },
                writer,
            )
            .unwrap();
    };
    for generation in 1..=8 {
        paint(&mut screen, &mut grid, &mut writer, generation);
    }
    ALLOCATIONS.with(|n| n.set(Some(0)));
    for generation in 9..=128 {
        paint(&mut screen, &mut grid, &mut writer, generation);
    }
    let allocations = ALLOCATIONS.with(|n| n.replace(None)).unwrap();
    assert_eq!(allocations, 0, "allocator calls over 1.44 million rendered cells");
    assert_eq!(writer.0, 128);
}
