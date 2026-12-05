//! Scope-owned sizing and collapse behavior for a two-pane layout.

use octara::prelude::*;

use crate::headless::{core::control::Control, core::id::Id, data::splitter::SplitterState};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    Primary,
    Secondary,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplitPaneValue {
    /// Desired primary extent in logical pixels, preserved when a pane collapses.
    pub primary_size: f32,
    pub collapsed: Option<Pane>,
}

impl SplitPaneValue {
    pub fn new(primary_size: f32) -> Self {
        Self { primary_size, collapsed: None }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplitPaneOptions {
    /// Horizontal places panes side by side. Vertical stacks them.
    pub axis: Orientation,
    pub min_primary: f32,
    pub max_primary: f32,
    pub min_secondary: f32,
}

impl Default for SplitPaneOptions {
    fn default() -> Self {
        Self { axis: Orientation::Horizontal, min_primary: 120.0, max_primary: 720.0, min_secondary: 120.0 }
    }
}

#[derive(Clone, Copy)]
pub struct SplitPaneState {
    id: Id,
    options: SplitPaneOptions,
    value: Binding<SplitPaneValue>,
    active: Signal<Option<Pane>>,
    pane_space: ReadSignal<Option<f32>>,
    frame: Signal<Option<LayoutBox>>,
    divider_frame: Signal<Option<LayoutBox>>,
    splitter: SplitterState,
}

impl SplitPaneState {
    pub fn new(build: &mut BuildCx<'_>, value: impl Into<Control<SplitPaneValue>>, options: SplitPaneOptions) -> Self {
        assert!(options.min_primary.is_finite() && options.max_primary.is_finite() && options.min_secondary.is_finite());
        assert!(0.0 <= options.min_primary && options.min_primary <= options.max_primary && 0.0 <= options.min_secondary);
        let value = value.into().bind(build);
        let default_extent = build.read(|r| r.with(value, |value| clamp(value.primary_size, options, None)));
        let frame = build.signal(None::<LayoutBox>);
        let divider_frame = build.signal(None::<LayoutBox>);
        let pane_space = build.memo(move |r| {
            let size = |frame: LayoutBox| match options.axis {
                Orientation::Horizontal => frame.rect.w,
                Orientation::Vertical => frame.rect.h,
            };
            let total = r.get(frame).map(size)?;
            let divider = r.get(divider_frame).map_or(0.0, size);
            Some((total - divider).max(0.0))
        });
        let resize = build.binding(
            move |r| {
                let value = r.get(value);
                match value.collapsed {
                    Some(Pane::Primary) => 0.0,
                    Some(Pane::Secondary) => r.get(pane_space).unwrap_or(options.max_primary),
                    None => clamp(value.primary_size, options, r.get(pane_space)),
                }
            },
            move |w, size| {
                let mut current = w.get(value);
                if current.collapsed.is_none() && size.is_finite() {
                    let next = clamp(size, options, w.get(pane_space));
                    if next != clamp(current.primary_size, options, w.get(pane_space)) {
                        current.primary_size = next;
                        w.set(value, current);
                    }
                }
            },
        );
        Self {
            id: Id::new(),
            options,
            value,
            active: build.signal(None),
            pane_space,
            frame,
            divider_frame,
            splitter: SplitterState::new(build, resize).axis(options.axis).reset_on_double_press(default_extent),
        }
    }

    pub fn axis(self) -> Orientation {
        self.options.axis
    }

    pub fn value(self) -> Binding<SplitPaneValue> {
        self.value
    }

    /// Explicitly selected pane in compact mode, if a selection was made.
    pub fn active_pane(self, read: &mut ReadCx<'_>) -> Option<Pane> {
        read.get(self.active)
    }

    /// Selects the visible pane in compact mode without changing the regular split.
    pub fn show_secondary(self, write: &mut WriteCx<'_>, secondary: bool) {
        write.set_if_changed(self.active, Some(if secondary { Pane::Secondary } else { Pane::Primary }));
    }

    pub(crate) fn frame(self, read: &mut ReadCx<'_>) -> Option<LayoutBox> {
        read.get(self.frame)
    }

    pub fn primary_size(self, read: &mut ReadCx<'_>) -> f32 {
        let value = read.get(self.value);
        clamp(value.primary_size, self.options, read.get(self.pane_space))
    }

    pub fn is_collapsed(self, read: &mut ReadCx<'_>, pane: Pane) -> bool {
        read.with(self.value, |value| value.collapsed == Some(pane))
    }

    pub fn toggle(self, write: &mut WriteCx<'_>, pane: Pane) {
        let mut value = write.get(self.value);
        value.collapsed = (value.collapsed != Some(pane)).then_some(pane);
        write.set(self.value, value);
    }

    pub fn root(self, element: El) -> El {
        element.semantic_role(SemanticRole::Container).observe_geometry(self.frame)
    }

    pub fn pane(self, element: El, pane: Pane) -> El {
        self.named_pane(element, pane).visible_when(bind(move |r| !self.is_collapsed(r, pane)))
    }

    pub(crate) fn named_pane(self, element: El, pane: Pane) -> El {
        element.id(self.pane_id(pane))
    }

    pub fn collapse_button(self, element: El, pane: Pane) -> El {
        element
            .semantic_role(SemanticRole::Button)
            .focusable()
            .controls(self.pane_id(pane))
            .expanded(move |r: &mut ReadCx<'_>| !self.is_collapsed(r, pane))
            .behavior_first(|behavior| behavior.on_tap(move |w| self.toggle(w, pane)))
    }

    /// Enter toggles the primary pane. Shift+Enter toggles the secondary pane.
    pub fn divider(self, element: El) -> El {
        self.splitter
            .bounded(element.observe_geometry(self.divider_frame).controls(self.pane_id(Pane::Primary)), move |r| {
                let space = r.get(self.pane_space);
                let (min, max) = limits(self.options, space);
                match r.get(self.value).collapsed {
                    Some(Pane::Primary) => (0.0, max),
                    Some(Pane::Secondary) => (min, space.unwrap_or(max)),
                    None => (min, max),
                }
            })
            .on_key(move |w, key| {
                if key.key != Key::Enter || !(key.modifiers - Modifiers::SHIFT).is_empty() {
                    return false;
                }
                if !key.repeat {
                    let pane = if key.modifiers.contains(Modifiers::SHIFT) { Pane::Secondary } else { Pane::Primary };
                    self.toggle(w, pane);
                }
                true
            })
    }

    fn pane_id(self, pane: Pane) -> String {
        self.id.part(match pane {
            Pane::Primary => "primary",
            Pane::Secondary => "secondary",
        })
    }
}

fn clamp(size: f32, options: SplitPaneOptions, pane_space: Option<f32>) -> f32 {
    let (min, max) = limits(options, pane_space);
    if size.is_finite() { size.clamp(min, max) } else { min }
}

fn limits(options: SplitPaneOptions, pane_space: Option<f32>) -> (f32, f32) {
    let max = pane_space.map_or(options.max_primary, |space| (space - options.min_secondary).clamp(0.0, options.max_primary));
    (options.min_primary.min(max), max)
}
