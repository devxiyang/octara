//! Fade and status animation clocks for cell-native views.

use octara::tui::CellEffectHint;
use octara_core::tree::{DirtyBitmap, NodeId, Tree};
use std::time::Duration;

const FADE_TIME: f64 = 0.12;

struct Effect {
    node: NodeId,
    hint: CellEffectHint,
    started: f64,
    amount: f32,
}

#[derive(Default)]
pub(crate) struct Effects {
    active: Vec<Effect>,
}

impl Effects {
    pub(crate) fn sample(&mut self, tree: &Tree, now: f64, enabled: bool, interval: Duration, dirty: &mut DirtyBitmap) -> Option<Duration> {
        self.active.retain(|effect| {
            tree.is_shown(effect.node) && tree.cell_metadata(effect.node).and_then(|metadata| metadata.effect) == Some(effect.hint)
        });
        let mut deadline = None;
        for (node, hint) in tree.cell_effects().filter(|&(node, _)| tree.is_shown(node)) {
            let effect = match self.active.iter_mut().find(|effect| effect.node == node) {
                Some(effect) => effect,
                None => {
                    self.active.push(Effect { node, hint, started: now, amount: 1.0 });
                    self.active.last_mut().expect("inserted effect")
                }
            };
            if !enabled {
                effect.started = now - FADE_TIME;
            }
            let elapsed = (now - effect.started).max(0.0);
            let amount = match hint {
                CellEffectHint::FadeOverlay if enabled => (elapsed / FADE_TIME).min(1.0) as f32,
                CellEffectHint::FadeOverlay => 1.0,
                CellEffectHint::StatusPulse if enabled => ((1.0 - (elapsed * std::f64::consts::TAU / 1.6).cos()) * 0.065) as f32,
                CellEffectHint::StatusPulse => 0.0,
            };
            if amount != effect.amount {
                effect.amount = amount;
                dirty.insert(node);
            }
            if enabled {
                let seconds = match hint {
                    CellEffectHint::FadeOverlay if amount < 1.0 => interval.as_secs_f64().min(FADE_TIME - elapsed),
                    CellEffectHint::StatusPulse => interval.as_secs_f64().max(0.1),
                    _ => continue,
                };
                let next = Duration::from_secs_f64(now + seconds);
                deadline = Some(deadline.map_or(next, |old: Duration| old.min(next)));
            }
        }
        deadline
    }

    pub(crate) fn amount(&self, node: NodeId) -> Option<(CellEffectHint, f32)> {
        self.active.iter().find(|effect| effect.node == node).map(|effect| (effect.hint, effect.amount))
    }
}
