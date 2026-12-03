//! Exact line-break decisions for measured, positive-width text segments.

use octara_core::kernel::{BumpVec, FrameBump};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Quality {
    Balance,
    Pretty,
}

/// An exact dyadic advance domain, measured in 2^-24-pixel units. It leaves
/// room for the squared slack of every segment in a paragraph.
pub(super) const UNIT: f64 = (1 << 24) as f64;
pub(super) const MAX_ADVANCE: u64 = 1 << 44;

#[derive(Default)]
pub(super) struct Scratch(Option<FrameBump>);

pub(super) struct Breaks<'a> {
    ends: BumpVec<'a, usize>,
    first: usize,
}

impl Breaks<'_> {
    pub(super) fn ranges(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.ends[self.first..].windows(2).map(|ends| (ends[0], ends[1]))
    }
}

impl Scratch {
    /// `starts` includes trailing space, while `ends` excludes it. Both
    /// arrays start at zero and are monotone. Line advance is ends[j]-starts[i].
    pub(super) fn solve(&mut self, starts: &[u64], ends: &[u64], width: u64, quality: Quality) -> Breaks<'_> {
        let len = starts.len();
        debug_assert!(len > 0 && len == ends.len());
        debug_assert!(*starts.last().unwrap() <= MAX_ADVANCE && width <= MAX_ADVANCE);
        let bytes = len * (size_of::<Score>() + 4 * size_of::<usize>()) + align_of::<Score>();
        let bump = self.0.get_or_insert_with(FrameBump::new);
        bump.reset();
        bump.reserve_capacity(bytes);
        let mut values = filled(bump, len, Score::ZERO);
        let mut prev = filled(bump, len, 0);
        let mut alternate = filled(bump, len, 0);
        let mut reduced = filled(bump, 2 * len, 0);
        let problem = Problem { starts, ends, width };
        let last = len - 1;
        let prefix_end = if quality == Quality::Pretty { last.saturating_sub(1) } else { last };
        solve_prefixes(problem, prefix_end, &mut values, &mut prev, &mut alternate, &mut reduced);
        if quality == Quality::Pretty && last != 0 {
            prev[last] = (0..last).min_by_key(|&start| problem.cost(values[start], start, last, true)).unwrap();
        }
        // Write the forward break sequence into the unused suffix of the
        // predecessor table while walking backward. Each step moves at least
        // one row, so the write cursor cannot overtake an unread predecessor.
        let mut first = last;
        let mut end = last;
        loop {
            let start = prev[end];
            prev[first] = end;
            if end == 0 {
                break;
            }
            first -= 1;
            end = start;
        }
        Breaks { ends: prev, first }
    }
}

fn filled<T: Copy>(bump: &FrameBump, len: usize, value: T) -> BumpVec<'_, T> {
    let mut storage = bump.try_vec(len).expect("reserved paragraph scratch");
    for _ in 0..len {
        assert!(storage.try_push(value).is_ok());
    }
    storage
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Score {
    // Excess advance in the high half, line count in the low half.
    excess_and_lines: u128,
    squared_slack: u128,
}

impl Score {
    const ZERO: Self = Self { excess_and_lines: 0, squared_slack: 0 };
    const INVALID: Self = Self { excess_and_lines: u128::MAX, squared_slack: u128::MAX };
}

#[derive(Clone, Copy)]
struct Problem<'a> {
    starts: &'a [u64],
    ends: &'a [u64],
    width: u64,
}

impl Problem<'_> {
    fn cost(self, prior: Score, start: usize, end: usize, pretty_last: bool) -> Score {
        if start >= end {
            return Score::INVALID;
        }
        let advance = self.ends[end] - self.starts[start];
        let excess = advance.saturating_sub(self.width);
        let squared = if pretty_last {
            // The last line is ragged. Prefer a multi-segment ending when it
            // fits without adding a line or increasing overflow.
            u128::from(end - start == 1) << 127
        } else {
            u128::from(self.width.abs_diff(advance)).pow(2)
        };
        Score { excess_and_lines: prior.excess_and_lines + (u128::from(excess) << 32) + 1, squared_slack: prior.squared_slack + squared }
    }
}

/// Wilber's online DP uses linear-size SMAWK searches on two rectangles.
/// If speculative costs need correction, their first disagreement eliminates
/// every preceding start from future consideration. Otherwise the solved
/// prefix grows by the size of the candidate interval.
/// <https://doi.org/10.1016/0196-6774(88)90032-6>
fn solve_prefixes(
    problem: Problem<'_>,
    end: usize,
    values: &mut [Score],
    prev: &mut [usize],
    alternate: &mut [usize],
    scratch: &mut [usize],
) {
    let (mut first, mut solved) = (0, 0);
    while solved < end {
        let next = (solved + (solved - first + 1)).min(end);
        minima(solved + 1, next - solved, 1, first..=solved, prev, scratch, &|start, end| problem.cost(values[start], start, end, false));
        for end in (solved + 1)..=next {
            let start = prev[end];
            values[end] = problem.cost(values[start], start, end, false);
        }
        if solved + 1 < next {
            minima(solved + 2, next - solved - 1, 1, (solved + 1)..next, alternate, scratch, &|start, end| {
                problem.cost(values[start], start, end, false)
            });
            if let Some((end, corrected)) = ((solved + 2)..=next).find_map(|end| {
                let corrected = problem.cost(values[alternate[end]], alternate[end], end, false);
                (corrected < values[end]).then_some((end, corrected))
            }) {
                values[end] = corrected;
                prev[end] = alternate[end];
                first = solved + 1;
                solved = end;
                continue;
            }
        }
        solved = next;
    }
}

/// SMAWK on an implicit totally monotone matrix. Both overflow and squared
/// slack are convex functions of the difference between two monotone advances,
/// so the preferred predecessor can only move forward as the line end advances.
/// Invalid starts occupy a triangular suffix in each column.
fn minima(
    first: usize,
    count: usize,
    stride: usize,
    candidates: impl IntoIterator<Item = usize>,
    output: &mut [usize],
    scratch: &mut [usize],
    score: &impl Fn(usize, usize) -> Score,
) {
    let (reduced, rest) = scratch.split_at_mut(count);
    let mut active = 0;
    for start in candidates {
        while active != 0 {
            let end = first + (active - 1) * stride;
            if score(start, end) >= score(reduced[active - 1], end) {
                break;
            }
            active -= 1;
        }
        if active < count {
            reduced[active] = start;
            active += 1;
        }
    }
    let candidates = &reduced[..active];
    if count == 1 {
        output[first] = candidates[0];
        return;
    }
    minima(first + stride, count / 2, stride * 2, candidates.iter().copied(), output, rest, score);

    let mut cursor = 0;
    for row in (0..count).step_by(2) {
        let end = first + row * stride;
        let bound = if row + 1 < count { output[end + stride] } else { candidates[active - 1] };
        let mut best = candidates[cursor];
        let mut best_score = score(best, end);
        while candidates[cursor] < bound {
            cursor += 1;
            let start = candidates[cursor];
            let next_score = score(start, end);
            if next_score < best_score {
                best = start;
                best_score = next_score;
            }
        }
        output[end] = best;
    }
}

#[cfg(test)]
pub(super) mod tests;
