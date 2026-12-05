//! Browser projection of the shared analytic layout tracks.

use super::DomEngine;
use js_sys::{Array, Float32Array};
use octara::tree::{NodeId, Tree, TreeDelta};
use octara_core::model::geometry::{Rect, Vec2};
use octara_core::model::motion::{Animation, FlipTrack, GeometryMatch, PeriodicMotion};
use octara_core::model::style::{Mat4, Visual};
use rustc_hash::FxHashMap;
use std::cell::RefCell;
use std::fmt::Write;
use std::rc::Rc;
use std::time::Duration;
use wasm_bindgen::prelude::*;
use web_sys::{HtmlElement, Window};

use super::exit::EntryTransition;

#[wasm_bindgen(module = "/src/flip.js")]
extern "C" {
    fn octara_flip_boxes(elements: &Array, out: &Float32Array);
    fn octara_periodic(element: &HtmlElement, kind: u8, period: f64, start: f32, end: f32);
}

#[derive(Clone)]
pub(super) struct DomFlip {
    element: HtmlElement,
    parent: Option<NodeId>,
    target: Rect,
    track: FlipTrack,
    visual: Visual,
    scale_content: bool,
    transition: Option<EntryTransition>,
}

#[derive(Default)]
pub(super) struct Departures {
    matches: FxHashMap<GeometryMatch, Option<(Rect, Option<Vec2>)>>,
    transactions: FxHashMap<NodeId, Rect>,
}

pub(super) fn bounds(element: &HtmlElement) -> Rect {
    let bounds = element.get_bounding_client_rect();
    Rect::new(bounds.x() as f32, bounds.y() as f32, bounds.width() as f32, bounds.height() as f32)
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
    pub(super) fn capture_departures(&self, delta: &TreeDelta, now: f64) -> Departures {
        let mut departures = Departures::default();
        for (&node, &key) in &delta.matched_departures {
            let Some(element) = self.projected_element(node) else { continue };
            let velocity = self.flips.get(&node).map(|entry| entry.track.translation_velocity(now));
            departures.matches.entry(key).and_modify(|entry| *entry = None).or_insert(Some((bounds(&element), velocity)));
        }
        for &node in delta.animations.keys() {
            if let Some(element) = self.projected_element(node) {
                departures.transactions.insert(node, bounds(&element));
            }
        }
        departures
    }

    pub(super) fn stage_flips(
        &mut self,
        tree: &Tree,
        delta: &TreeDelta,
        now: f64,
        measure: bool,
        mut departures: Departures,
    ) -> Option<Duration> {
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
                if visual.layout_animation == Animation::None
                    && visual.translation.is_none()
                    && visual.matched_geometry.is_none()
                    && visual.periodic_motion.is_none()
                    && visual.transition.is_none()
                    && !delta.animations.contains_key(&node)
                {
                    continue;
                }
                let Some(element) = self.projected_element(node) else { continue };
                let parent = tree.physical_parent(node);
                let parent_element = parent.and_then(|parent| self.projected_element(parent)).unwrap_or_else(|| self.surface.clone());
                elements.push(&element);
                elements.push(&parent_element);
                candidates.push((node, parent, visual, element, parent_element));
            }

            let samples = Float32Array::new_with_length((candidates.len() * 4) as u32);
            if !candidates.is_empty() {
                octara_flip_boxes(&elements, &samples);
            }
            for ((node, parent, visual, element, parent_element), &[x, y, w, h]) in
                candidates.into_iter().zip(samples.to_vec().as_chunks::<4>().0)
            {
                let target = Rect::new(x, y, w, h);
                let previous = previous.get(&node).filter(|entry| entry.parent == parent);
                let transaction = delta.animations.get(&node);
                let created = delta.created.contains(&node);
                let shared = created.then_some(visual.matched_geometry).flatten().and_then(|key| departures.matches.remove(&key).flatten());
                let authored = if shared.is_some() && visual.layout_animation == Animation::None {
                    Animation::snappy()
                } else {
                    visual.layout_animation
                };
                let curve = if self.reduced_motion { Animation::None } else { transaction.map_or(authored, |change| change.animation) };
                let mut velocity = transaction.and_then(|change| change.velocity);
                let origin = shared.or_else(|| departures.transactions.remove(&node).map(|rect| (rect, None)));
                let mut track = previous.map_or_else(
                    || {
                        let Some((mut origin, inherited_velocity)) = origin else { return FlipTrack::new(target) };
                        velocity = velocity.or(inherited_velocity);
                        let parent = bounds(&parent_element);
                        origin.x += parent_element.scroll_left() as f32 - parent.x;
                        origin.y += parent_element.scroll_top() as f32 - parent.y;
                        FlipTrack::new(origin)
                    },
                    |entry| entry.track,
                );
                track.retarget_with_velocity(target, now, curve, velocity);
                let transition = if created && self.viewport.is_some() {
                    self.entry_transition(tree, delta, node, &element, now)
                } else {
                    previous
                        .and_then(|entry| entry.transition.clone())
                        .map(|transition| if self.reduced_motion { transition.reduce(now) } else { transition })
                };
                tracks.insert(
                    node,
                    DomFlip { element, parent, target, track, visual, scale_content: tree.scales_layout_animation(node), transition },
                );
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

    pub(super) fn include_dependent_styles(&self, tree: &Tree, delta: &TreeDelta, styles: &mut octara::tree::DirtyBitmap) {
        if !styles.is_empty() || !delta.topology_dirty.is_empty() {
            let descendants = self
                .entries
                .keys()
                .copied()
                .filter(|&node| {
                    (tree.visual(node).pressed_ancestor_scale.is_some()
                        || tree.visual(node).material.is_some()
                        || tree.backdrop_style(node).is_some())
                        && std::iter::successors(tree.logical_parent(node), |&parent| tree.logical_parent(parent))
                            .any(|parent| styles.contains(&parent) || delta.topology_dirty.contains(&parent))
                })
                .collect::<Vec<_>>();
            styles.extend(descendants);
        }
    }

    pub(super) fn patch_concentric_radii(&mut self, tree: &Tree) -> Result<(), JsValue> {
        use octara_core::model::geometry::{Edges, LayoutBox, Rect};
        let Some(window) = self.document.default_view() else { return Ok(()) };
        for node in self.entries.keys().copied().collect::<Vec<_>>() {
            if !tree.is_live(node) || !tree.visual(node).radius.contains(&f32::NEG_INFINITY) {
                continue;
            }
            let Some(element) = self.projected_element(node) else { continue };
            let radii = tree.layout_corner_radii(node, |ancestor| {
                let ancestor = self.projected_element(ancestor)?;
                let style = window.get_computed_style(&ancestor).ok().flatten()?;
                let width = ancestor.offset_width() as f32;
                let height = ancestor.offset_height() as f32;
                let padding = ["padding-top", "padding-right", "padding-bottom", "padding-left"]
                    .map(|edge| style.get_property_value(edge).ok().and_then(|px| px.strip_suffix("px")?.parse().ok()).unwrap_or_default());
                Some(LayoutBox { rect: Rect::new(0.0, 0.0, width, height), padding: padding.into(), border: Edges::default() })
            });
            let corner = tree.visual(node).radius.iter().position(|radius| *radius == f32::NEG_INFINITY).unwrap();
            let value = format!("{}px", radii[corner]);
            if element.style().get_property_value("--octara-concentric-radius")? != value {
                let style = format!("{};--octara-concentric-radius:{value}", element.style().css_text());
                self.pending().undo.attr(&element, "style", Some(&style))?;
            }
        }
        Ok(())
    }

    pub(super) fn clear_periodic(&self) {
        for entry in self.flips.values() {
            octara_periodic(&entry.element, 0, 0.0, 0.0, 0.0);
        }
    }

    pub(super) fn publish_flips(&mut self, projection: Option<FlipProjection>) {
        let Some((tracks, now)) = projection else { return };
        for (&node, entry) in &self.flips {
            if tracks.get(&node).is_none_or(|next| next.element != entry.element) {
                entry.apply(None, None, false);
                octara_periodic(&entry.element, 0, 0.0, 0.0, 0.0);
            }
            if entry.visual.translation.is_some()
                && tracks.get(&node).is_none_or(|next| next.element != entry.element || next.visual.translation.is_none())
            {
                let _ = entry.element.style().remove_property("translate");
            }
        }
        let mut active = Vec::new();
        for (&node, entry) in &tracks {
            entry.publish_periodic(self.reduced_motion);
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
        self.track
            .rest_at(now)
            .into_iter()
            .chain(self.visual.translation.and_then(|track| track.distance.rest_at(now)))
            .chain(self.transition.as_ref().and_then(|transition| transition.rest_at(now)))
            .reduce(f64::max)
    }

    fn apply_at(&self, now: f64) -> bool {
        let motion = self.track.sample(self.scale_content, self.target, now);
        let transition = self.transition.as_ref().and_then(|transition| transition.sample(now));
        let transform = (motion.is_some() || transition.is_some_and(|(transform, _, _)| transform.is_some())).then(|| {
            let mut css = String::new();
            if let Some(sample) = motion {
                matrix(&mut css, sample.transform.matrix());
                css.push(' ');
            }
            if let Some((Some(transform), _, _)) = transition {
                matrix(&mut css, transform);
                css.push(' ');
            }
            if !transition.is_some_and(|(_, _, absolute)| absolute)
                && let Some(authored) = self.visual.transform
            {
                matrix(&mut css, authored.device_matrix(Rect::new(0.0, 0.0, self.target.w, self.target.h), 1.0));
            }
            css
        });
        if let Some(entry) = &self.transition {
            entry.record_velocity(&self.element, now, self.visual.opacity);
            let alpha = transition.map_or(1.0, |(_, alpha, _)| alpha);
            let _ = self.element.style().set_property("opacity", &(self.visual.opacity * alpha).to_string());
        }
        self.apply(transform.as_deref(), motion.and_then(|sample| sample.clip), transition.is_some());
        if let Some(track) = self.visual.translation {
            let offset = track.offset(now);
            let _ = self.element.style().set_property("translate", &format!("{}px {}px", offset.x, offset.y));
        }
        self.rest_at(now).is_some()
    }

    fn publish_periodic(&self, reduced: bool) {
        match self.visual.periodic_motion.filter(|_| !reduced) {
            Some(PeriodicMotion::Pulse { start, end, period }) if start.is_finite() && end.is_finite() && start != end => {
                octara_periodic(&self.element, 1, period.as_secs_f64() * 1000.0, start * self.visual.opacity, end * self.visual.opacity);
            }
            Some(PeriodicMotion::Spin { period }) => octara_periodic(&self.element, 2, period.as_secs_f64() * 1000.0, 0.0, 0.0),
            _ => octara_periodic(&self.element, 0, 0.0, 0.0, 0.0),
        }
    }

    fn apply(&self, transform: Option<&str>, clip: Option<Rect>, transitioning: bool) {
        let style = self.element.style();
        let _ = style.set_property("--octara-sampled-transition", if transform.is_some() || transitioning { "none" } else { "initial" });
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
            let _ = style
                .set_property("--octara-motion-clip", &format!("inset(0px {right}px {bottom}px 0px round {tl}px {tr}px {br}px {bl}px)"));
            let _ = self.element.set_attribute("data-octara-flip-clip", &format!("{} {}", clip.w, clip.h));
        } else {
            let _ = style.set_property("--octara-motion-clip", "initial");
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
