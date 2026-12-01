//! Exact union and subtraction of half-open pixel rectangles.

use alloc::vec::Vec;
use core::ops::Range;

/// An integer rectangle including `min` and excluding `max` on both axes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScanRect {
    pub min: [i32; 2],
    pub max: [i32; 2],
}

const _: () = assert!(size_of::<ScanRect>() == 16 && align_of::<ScanRect>() == 4);

impl ScanRect {
    pub const fn new(x: i32, y: i32, right: i32, bottom: i32) -> Self {
        Self { min: [x, y], max: [right, bottom] }
    }

    pub const fn is_empty(self) -> bool {
        self.min[0] >= self.max[0] || self.min[1] >= self.max[1]
    }

    pub fn intersection(self, other: Self) -> Self {
        Self::new(
            self.min[0].max(other.min[0]),
            self.min[1].max(other.min[1]),
            self.max[0].min(other.max[0]),
            self.max[1].min(other.max[1]),
        )
    }

    pub const fn contains(self, other: Self) -> bool {
        self.min[0] <= other.min[0] && self.min[1] <= other.min[1] && self.max[0] >= other.max[0] && self.max[1] >= other.max[1]
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Event {
    x: [i32; 2],
    y: i32,
    enters: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Node {
    count: usize,
    covered: usize,
}

const _: () = assert!(size_of::<Event>() == 16 && align_of::<Event>() == 4);
const _: () = assert!(size_of::<Node>() == 2 * size_of::<usize>() && align_of::<Node>() == align_of::<usize>());

/// Reusable storage for a coordinate-compressed sweep. Sorting and updating the
/// interval tree cost O(K log K). Output traversal depends on the number of slab
/// intervals visited, which can be quadratic for a grid of crossing rectangles.
#[derive(Default)]
pub struct Scanline {
    xs: Vec<i32>,
    events: Vec<Event>,
    nodes: Vec<Node>,
    intervals: Vec<[i32; 2]>,
    previous: Vec<usize>,
    current: Vec<usize>,
}

const _: () = assert!(size_of::<Scanline>() == 6 * size_of::<Vec<usize>>() && align_of::<Scanline>() == align_of::<usize>());

impl Scanline {
    /// Replaces `output` with disjoint strips covering exactly the input union.
    pub fn union(&mut self, rectangles: &[ScanRect], output: &mut Vec<ScanRect>) {
        output.clear();
        if let [rect] = rectangles {
            output.extend((!rect.is_empty()).then_some(*rect));
        } else if let Some(rows) = self.prepare(rectangles, None) {
            self.emit(rows, false, output);
        }
    }

    /// Replaces `output` with disjoint strips of `subject` outside the occluders.
    pub fn uncovered(&mut self, subject: ScanRect, occluders: &[ScanRect], output: &mut Vec<ScanRect>) {
        output.clear();
        if subject.is_empty() {
            return;
        }
        let mut overlaps = occluders.iter().map(|&rect| rect.intersection(subject)).filter(|rect| !rect.is_empty());
        let Some(first) = overlaps.next() else {
            output.push(subject);
            return;
        };
        if first == subject {
            return;
        }
        if overlaps.next().is_none() {
            let [x, y] = subject.min;
            let [right, bottom] = subject.max;
            let [left, top] = first.min;
            let [hole_right, hole_bottom] = first.max;
            output.extend(
                [
                    ScanRect::new(x, y, right, top),
                    ScanRect::new(x, hole_bottom, right, bottom),
                    ScanRect::new(x, top, left, hole_bottom),
                    ScanRect::new(hole_right, top, right, hole_bottom),
                ]
                .into_iter()
                .filter(|rect| !rect.is_empty()),
            );
            return;
        }
        if let Some(rows) = self.prepare(occluders, Some(subject)) {
            self.emit(rows, true, output);
        }
    }

    /// Returns whether the union of `occluders` covers all of `subject`.
    pub fn covers(&mut self, subject: ScanRect, occluders: &[ScanRect]) -> bool {
        if subject.is_empty() || occluders.iter().rev().any(|rect| rect.contains(subject)) {
            return true;
        }
        if occluders.iter().filter(|&&rect| !rect.intersection(subject).is_empty()).take(2).count() < 2 {
            return false;
        }
        let Some(rows) = self.prepare(occluders, Some(subject)) else { return true };
        self.sweep(rows, |scanner, _, _| scanner.nodes[1].covered == scanner.xs.len() - 1)
    }

    fn prepare(&mut self, rectangles: &[ScanRect], subject: Option<ScanRect>) -> Option<Range<i32>> {
        if subject.is_some_and(ScanRect::is_empty) {
            return None;
        }
        self.xs.clear();
        self.events.clear();
        if let Some(subject) = subject {
            self.xs.extend([subject.min[0], subject.max[0]]);
        }
        for &rect in rectangles {
            let rect = subject.map_or(rect, |subject| subject.intersection(rect));
            if rect.is_empty() {
                continue;
            }
            let x = [rect.min[0], rect.max[0]];
            self.xs.extend(x);
            self.events.push(Event { x, y: rect.min[1], enters: true });
            self.events.push(Event { x, y: rect.max[1], enters: false });
        }
        self.events.sort_unstable_by_key(|event| event.y);
        let rows = if let Some(subject) = subject { subject.min[1]..subject.max[1] } else { self.events.first()?.y..self.events.last()?.y };
        self.xs.sort_unstable();
        self.xs.dedup();
        self.nodes.clear();
        self.nodes.resize(2 * (self.xs.len() - 1).next_power_of_two(), Node::default());
        Some(rows)
    }

    fn sweep(&mut self, rows: Range<i32>, mut visit: impl FnMut(&mut Self, Range<i32>, bool) -> bool) -> bool {
        let mut index = 0;
        let mut top = rows.start;
        let cells = 0..self.xs.len() - 1;
        while top < rows.end {
            let mut changed = top == rows.start;
            while let Some(event) = self.events.get(index).filter(|event| event.y == top) {
                let [left, right] = event.x.map(|x| self.xs.binary_search(&x).expect("compressed event edge"));
                let covered = self.nodes[1].covered;
                update(&mut self.nodes, 1, cells.clone(), &(left..right), event.enters);
                // Each update is monotone. A stable count implies identical coverage for it.
                changed |= self.nodes[1].covered != covered;
                index += 1;
            }
            let bottom = self.events.get(index).map_or(rows.end, |event| event.y);
            if !visit(self, top..bottom, changed) {
                return false;
            }
            top = bottom;
        }
        true
    }

    fn emit(&mut self, rows: Range<i32>, inverted: bool, output: &mut Vec<ScanRect>) {
        self.previous.clear();
        self.current.clear();
        let mut visited_bottom = rows.start;
        let bottom = rows.end;
        self.sweep(rows, |scanner, y, changed| {
            if !changed {
                return true;
            }
            if visited_bottom != y.start {
                for &index in &scanner.previous {
                    output[index].max[1] = y.start;
                }
            }
            visited_bottom = y.end;
            scanner.intervals.clear();
            intervals(&scanner.nodes, &scanner.xs, 1, 0..scanner.xs.len() - 1, inverted, &mut scanner.intervals);
            let mut previous = scanner.previous.iter().copied().peekable();
            for &[left, right] in &scanner.intervals {
                while previous.peek().is_some_and(|&index| output[index].min[0] < left) {
                    previous.next();
                }
                if let Some(index) = previous.next_if(|&index| output[index].min[0] == left && output[index].max[0] == right) {
                    output[index].max[1] = y.end;
                    scanner.current.push(index);
                } else {
                    scanner.current.push(output.len());
                    output.push(ScanRect::new(left, y.start, right, y.end));
                }
            }
            core::mem::swap(&mut scanner.previous, &mut scanner.current);
            scanner.current.clear();
            true
        });
        if visited_bottom != bottom {
            for &index in &self.previous {
                output[index].max[1] = bottom;
            }
        }
    }
}

fn update(nodes: &mut [Node], node: usize, span: Range<usize>, edge: &Range<usize>, enters: bool) {
    if edge.start <= span.start && span.end <= edge.end {
        if enters {
            nodes[node].count += 1;
        } else {
            nodes[node].count -= 1;
        }
    } else {
        let mid = span.start + span.len() / 2;
        if edge.start < mid {
            update(nodes, node * 2, span.start..mid, edge, enters);
        }
        if edge.end > mid {
            update(nodes, node * 2 + 1, mid..span.end, edge, enters);
        }
    }
    nodes[node].covered = if nodes[node].count != 0 {
        span.len()
    } else if span.len() > 1 {
        nodes[node * 2].covered + nodes[node * 2 + 1].covered
    } else {
        0
    };
}

fn intervals(nodes: &[Node], xs: &[i32], node: usize, span: Range<usize>, inverted: bool, runs: &mut Vec<[i32; 2]>) {
    let covered = nodes[node].covered;
    let selected = if inverted { span.len() - covered } else { covered };
    if selected == 0 {
        return;
    }
    if selected == span.len() {
        let left = xs[span.start];
        let right = xs[span.end];
        if let Some(last) = runs.last_mut().filter(|last| last[1] == left) {
            last[1] = right;
        } else {
            runs.push([left, right]);
        }
    } else {
        let mid = span.start + span.len() / 2;
        intervals(nodes, xs, node * 2, span.start..mid, inverted, runs);
        intervals(nodes, xs, node * 2 + 1, mid..span.end, inverted, runs);
    }
}

#[cfg(test)]
mod tests;
