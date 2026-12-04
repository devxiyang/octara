//! Four-channel Oklab tracks for the node's authored paint roles.

use super::properties::{Clock, update};
use octara_core::model::{
    motion::{Animation, PropClass, Track},
    style::Visual,
    theme::Color,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::native::sample) enum ColorRole {
    Background,
    Foreground,
    Border,
    Ring,
}

#[derive(Clone, Copy, Default)]
pub(in crate::native::sample) struct SampledColors([Option<Color>; 4]);

impl SampledColors {
    pub(in crate::native::sample) fn ring_shape(
        self,
        rect: octara_core::model::geometry::Rect,
        radii: [f32; 4],
        goal: Color,
    ) -> (octara_core::model::geometry::Rect, [f32; 4]) {
        let Some(color) = self.0[ColorRole::Ring as usize] else { return (rect, radii) };
        let target = goal.components[3];
        if target <= 0.0 {
            return (rect, radii);
        }
        let outset = 3.0 * (1.0 - (color.components[3] / target).clamp(0.0, 1.0));
        (
            octara_core::model::geometry::Rect::new(rect.x - outset, rect.y - outset, rect.w + 2.0 * outset, rect.h + 2.0 * outset),
            radii.map(|radius| if radius > 0.0 { radius + outset } else { radius }),
        )
    }

    pub(in crate::native::sample) fn color(self, role: Option<ColorRole>, authored: Color) -> Color {
        role.and_then(|role| self.0[role as usize]).unwrap_or(authored)
    }
}

#[derive(Clone)]
pub(super) struct ColorTracks {
    target: [Option<Color>; 4],
    running: [Option<Box<[Track; 4]>>; 4],
}

impl ColorTracks {
    pub(super) fn new(visual: &Visual) -> Self {
        Self { target: targets(visual), running: Default::default() }
    }

    pub(super) fn sample(&mut self, visual: &Visual, clock: Clock) -> (SampledColors, bool) {
        let targets = targets(visual);
        let now = clock.now.as_secs_f64();
        let mut sampled = SampledColors::default();
        for (index, next) in targets.into_iter().enumerate() {
            let previous = std::mem::replace(&mut self.target[index], next);
            let running = &mut self.running[index];
            if clock.resizing || (clock.animation(visual.animation) == Animation::None && previous != next) {
                *running = None;
                continue;
            }
            if previous != next {
                let Some(pigment) = next.or(previous) else { continue };
                let transparent = pigment.with_alpha(0.0);
                let start = previous.unwrap_or(transparent).convert::<color::Oklab>().components;
                let end = next.unwrap_or(transparent).convert::<color::Oklab>().components;
                let tracks = running.get_or_insert_with(|| Box::new(start.map(|channel| Track::new(f64::from(channel)))));
                let animation = if index == ColorRole::Ring as usize { Animation::ease_out(0.14) } else { visual.animation };
                for (track, target) in tracks.iter_mut().zip(end) {
                    update(track, f64::from(target), clock, animation, PropClass::Color);
                }
            }
            if let Some(tracks) = running.as_ref().filter(|tracks| tracks.iter().any(|track| track.moving(now))) {
                let mut channels = tracks.map(|track| track.value(now) as f32);
                channels[3] = channels[3].clamp(0.0, 1.0);
                sampled.0[index] = Some(color::AlphaColor::<color::Oklab>::new(channels).convert::<color::Srgb>());
            } else {
                *running = None;
            }
        }
        (sampled, sampled.0.iter().any(Option::is_some))
    }
}

fn targets(visual: &Visual) -> [Option<Color>; 4] {
    [visual.background, Some(visual.text), Some(visual.border), visual.ring.map(|ring| ring.color)]
}
