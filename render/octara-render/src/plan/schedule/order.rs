//! Painter dependency ranks for draw-state compaction.

use super::{Draw, DrawKey, FxHashMap, Rect};

#[derive(Clone, Copy, Default)]
struct Coverage {
    bounds: Rect,
    state: u32,
    rank: u32,
}

#[derive(Default)]
struct Tile {
    recent: [Coverage; 16],
    len: usize,
    // In dense tiles collapse older rectangles into conservative rank bounds.
    older: Option<(u32, u32)>,
}

impl Tile {
    fn rank(&self, bounds: Rect, state: u32) -> u32 {
        let older = self.older.map_or(0, |(rank, prior)| rank + u32::from(prior != state));
        self.recent[..self.len]
            .iter()
            .filter(|e| !bounds.intersect(&e.bounds).is_empty())
            .fold(older, |rank, e| rank.max(e.rank + u32::from(e.state != state)))
    }

    fn push(&mut self, coverage: Coverage) {
        if self.len == self.recent.len() {
            let state = self.recent[0].state;
            let (max_rank, mut same) = self.older.map_or((0, true), |(rank, prior)| (rank, prior == state));
            let rank = self.recent.iter().fold(max_rank, |rank, e| {
                same &= e.state == state;
                rank.max(e.rank)
            });
            self.older = Some((rank, if same { state } else { u32::MAX }));
            self.len = 0;
        }
        self.recent[self.len] = coverage;
        self.len += 1;
    }
}

#[derive(Default)]
pub(super) struct DrawOrder {
    edge: f32,
    states: FxHashMap<Draw, u32>,
    tiles: FxHashMap<(u32, u32), Tile>,
}

impl DrawOrder {
    pub(super) fn release_draws(&mut self) {
        self.states.clear();
    }

    pub(super) fn reset(&mut self, target: Rect) {
        self.edge = (target.w.max(target.h) / 32.0).ceil().max(32.0);
        self.states.clear();
        self.tiles.clear();
    }

    pub(super) fn key(&mut self, draw: &Draw, bounds: Rect) -> DrawKey {
        let state = if let Some(&state) = self.states.get(draw) {
            state
        } else {
            let state = self.states.len() as u32;
            self.states.insert(draw.clone(), state);
            state
        };
        let tile = |v: f32| (v / self.edge).floor() as u32;
        let x = tile(bounds.x)..=tile(bounds.right() - 1.0);
        let y = tile(bounds.y)..=tile(bounds.bottom() - 1.0);
        let coords = || y.clone().flat_map(|y| x.clone().map(move |x| (x, y)));
        let rank = coords().filter_map(|xy| self.tiles.get(&xy)).fold(0, |rank, tile| rank.max(tile.rank(bounds, state)));
        for xy in coords() {
            self.tiles.entry(xy).or_default().push(Coverage { bounds, state, rank });
        }
        DrawKey::new(rank, state)
    }
}
