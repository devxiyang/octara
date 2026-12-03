//! Browser projection of the shared analytic layout tracks.

use super::DomEngine;
use js_sys::{Array, Float32Array};
use octara::tree::{NodeId, Tree};
use octara_core::model::geometry::Rect;
use octara_core::model::motion::{Curve, FlipTrack};
use octara_core::model::style::{Mat4, Visual};
use rustc_hash::FxHashMap;
use std::cell::RefCell;
use std::fmt::Write;
use std::rc::Rc;
use std::time::Duration;
use wasm_bindgen::prelude::*;
use web_sys::{HtmlElement, Window};

#[wasm_bindgen(module = "/src/flip.js")]
extern "C" {
    fn octara_flip_boxes(elements: &Array, out: &Float32Array);
}

#[derive(Clone)]
pub(super) struct DomFlip {
    element: HtmlElement,
    parent: Option<NodeId>,
    target: Rect,
    track: FlipTrack,
    visual: Visual,
}

pub(super) type FlipProjection = (FxHashMap<NodeId, DomFlip>, f64);

pub(super) struct BrowserFlipAnimator(Rc<RefCell<BrowserFrame>>);

struct BrowserFrame {
    window: Window,
    start: f64,
    entries: Vec<DomFlip>,
    requested: bool,
}

impl BrowserFlipAnimator {
    pub(super) fn new(window: Window, start: f64) -> Self {
        Self(Rc::new(RefCell::new(BrowserFrame { window, start, entries: Vec::new(), requested: false })))
    }

    fn set(&self, entries: Vec<DomFlip>) {
        self.0.borrow_mut().entries = entries;
        BrowserFrame::schedule(&self.0);
    }
}

impl BrowserFrame {
    fn schedule(state: &Rc<RefCell<Self>>) {
        let mut frame = state.borrow_mut();
        if frame.requested || frame.entries.is_empty() {
            return;
        }
        let weak = Rc::downgrade(state);
        let callback = Closure::once_into_js(move |time: f64| {
            let Some(state) = weak.upgrade() else { return };
            {
                let mut frame = state.borrow_mut();
                frame.requested = false;
                let now = (time - frame.start).max(0.0) / 1000.0;
                frame.entries.retain(|entry| entry.apply_at(now));
            }
            Self::schedule(&state);
        });
        match frame.window.request_animation_frame(callback.unchecked_ref()) {
            Ok(_) => frame.requested = true,
            Err(error) => web_sys::console::error_1(&error),
        }
    }
}

impl DomEngine {
    pub(super) fn stage_flips(&mut self, tree: &Tree, now: f64, measure: bool) -> Option<Duration> {
        let previous = self.pending.as_ref().and_then(|pending| pending.flips.as_ref()).map_or(&self.flips, |(tracks, _)| tracks);
        if !measure && previous.values().all(|entry| entry.rest_at(self.flip_sampled_at).is_none()) {
            return None;
        }
        let mut tracks = if measure { FxHashMap::default() } else { previous.clone() };
        if measure {
            let mut candidates = Vec::new();
            let elements = Array::new();
            for &node in self.entries.keys() {
                if !tree.is_live(node) || !tree.is_shown(node) {
                    continue;
                }
                let visual = tree.visual(node);
                if visual.motion.layout == Curve::Instant && visual.translation.is_none() {
                    continue;
                }
                let Some(element) = self.projected_element(node) else { continue };
                let parent = tree.physical_parent(node);
                if visual.motion.layout == Curve::Instant {
                    let target = Rect::default();
                    tracks.insert(node, DomFlip { element, parent, target, track: FlipTrack::new(target), visual });
                    continue;
                }
                let parent_element = parent.and_then(|parent| self.projected_element(parent)).unwrap_or_else(|| self.surface.clone());
                elements.push(&element);
                elements.push(&parent_element);
                candidates.push((node, parent, visual, element));
            }

            let samples = Float32Array::new_with_length((candidates.len() * 4) as u32);
            if !candidates.is_empty() {
                octara_flip_boxes(&elements, &samples);
            }
            for ((node, parent, visual, element), &[x, y, w, h]) in candidates.into_iter().zip(samples.to_vec().as_chunks::<4>().0) {
                let target = Rect::new(x, y, w, h);
                let mut track =
                    previous.get(&node).filter(|entry| entry.parent == parent).map_or_else(|| FlipTrack::new(target), |entry| entry.track);
                let curve = if self.reduced_motion { Curve::Instant } else { visual.motion.layout };
                track.retarget(target, now, curve);
                tracks.insert(node, DomFlip { element, parent, target, track, visual });
            }
        }
        let rest = tracks.values().filter_map(|entry| entry.rest_at(now)).reduce(f64::max);
        self.pending().flips = Some((tracks, now));
        rest.filter(|_| self.flip_animator.is_none()).map(|rest| {
            let rest = Duration::from_secs_f64(rest);
            if self.frame_interval.is_zero() {
                Duration::from_secs_f64(now)
            } else {
                rest.min(Duration::from_secs_f64(now) + self.frame_interval)
            }
        })
    }

    pub(super) fn publish_flips(&mut self, projection: Option<FlipProjection>) {
        let Some((tracks, now)) = projection else { return };
        for (&node, entry) in &self.flips {
            if tracks.get(&node).is_none_or(|next| next.element != entry.element) {
                entry.apply(None, None);
            }
            if entry.visual.translation.is_some()
                && tracks.get(&node).is_none_or(|next| next.element != entry.element || next.visual.translation.is_none())
            {
                let _ = entry.element.style().remove_property("translate");
            }
        }
        let mut active = Vec::new();
        for (&node, entry) in &tracks {
            if entry.rest_at(now).is_none() && self.flips.get(&node).is_none_or(|previous| previous.rest_at(self.flip_sampled_at).is_none())
            {
                continue;
            }
            if entry.apply_at(now) && self.flip_animator.is_some() {
                active.push(entry.clone());
            }
        }
        if let Some(animator) = &self.flip_animator {
            animator.set(active);
        }
        self.flips = tracks;
        self.flip_sampled_at = now;
    }
}

impl DomFlip {
    fn rest_at(&self, now: f64) -> Option<f64> {
        self.track.rest_at(now).into_iter().chain(self.visual.translation.and_then(|track| track.distance.rest_at(now))).reduce(f64::max)
    }

    fn apply_at(&self, now: f64) -> bool {
        let motion = self.track.sample(self.visual.motion.flip, self.target, now);
        let transform = motion.map(|sample| {
            let mut css = String::new();
            matrix(&mut css, sample.transform.matrix());
            if let Some(authored) = self.visual.transform {
                css.push(' ');
                matrix(&mut css, authored.device_matrix(Rect::new(0.0, 0.0, self.target.w, self.target.h), 1.0));
            }
            css
        });
        self.apply(transform.as_deref(), motion.and_then(|sample| sample.clip));
        if let Some(track) = self.visual.translation {
            let offset = track.offset(now);
            let _ = self.element.style().set_property("translate", &format!("{}px {}px", offset.x, offset.y));
        }
        self.rest_at(now).is_some()
    }

    fn apply(&self, transform: Option<&str>, clip: Option<Rect>) {
        let style = self.element.style();
        let _ = style.set_property("--octara-motion-transform", transform.unwrap_or("initial"));
        let _ = style.set_property("--octara-motion-origin", if transform.is_some() { "0 0" } else { "initial" });
        if transform.is_some() {
            let _ = self.element.set_attribute("data-octara-flipping", "");
        } else {
            let _ = self.element.remove_attribute("data-octara-flipping");
        }
        if let Some(clip) = clip {
            let [tl, tr, br, bl] = clip.corner_radii(self.visual.radius);
            let right = self.target.w - clip.w;
            let bottom = self.target.h - clip.h;
            let _ = style.set_property("clip-path", &format!("inset(0px {right}px {bottom}px 0px round {tl}px {tr}px {br}px {bl}px)"));
            let _ = self.element.set_attribute("data-octara-flip-clip", &format!("{} {}", clip.w, clip.h));
        } else {
            let _ = style.remove_property("clip-path");
            let _ = self.element.remove_attribute("data-octara-flip-clip");
        }
    }
}

fn matrix(css: &mut String, matrix: Mat4) {
    css.push_str("matrix3d(");
    for (index, value) in matrix.into_iter().flatten().enumerate() {
        if index != 0 {
            css.push(',');
        }
        let _ = write!(css, "{value}");
    }
    css.push(')');
}
