//! Modal slide-over panels with direct manipulation and analytic spring motion.

use crate::headless::{
    core::control::Control,
    gesture::swipeable::{SwipeDirection, Swipeable},
    overlay::dialog::DialogState,
};
use octara::prelude::*;

/// The window edge to which a sheet is attached.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SheetEdge {
    #[default]
    Bottom,
    Leading,
    Trailing,
}

/// State for a modal sheet with an optional drag-to-dismiss gesture.
#[derive(Clone, Copy)]
pub struct SheetState {
    dialog: DialogState,
    swipe: Swipeable,
    enabled: Option<ReadSignal<bool>>,
    edge: SheetEdge,
}

impl SheetState {
    /// Set the positive travel distance in logical pixels.
    pub fn new(build: &mut BuildCx<'_>, open: impl Into<Control<bool>>, edge: SheetEdge, travel: f32) -> Self {
        let dialog = DialogState::new(build, open);
        let direction = match edge {
            SheetEdge::Bottom => SwipeDirection::Down,
            SheetEdge::Leading => SwipeDirection::Left,
            SheetEdge::Trailing => SwipeDirection::Right,
        };
        Self::create(build, dialog, edge, direction, travel, None)
    }

    /// Adapts an existing dialog to a bottom sheet while enabled.
    pub fn adaptive(build: &mut BuildCx<'_>, dialog: DialogState, enabled: ReadSignal<bool>, travel: ReadSignal<f32>) -> Self {
        let initial_travel = build.sample(travel);
        Self::create(build, dialog, SheetEdge::Bottom, SwipeDirection::Down, initial_travel, Some((enabled, travel)))
    }

    pub fn edge(self) -> SheetEdge {
        self.edge
    }

    fn create(
        build: &mut BuildCx<'_>,
        dialog: DialogState,
        edge: SheetEdge,
        direction: SwipeDirection,
        travel: f32,
        adaptive: Option<(ReadSignal<bool>, ReadSignal<f32>)>,
    ) -> Self {
        assert!(travel.is_finite() && travel > 0.0, "slide-over travel must be finite and positive");
        let swipe = Swipeable::new(build, direction, [0.0, travel], 0).snap_fraction(0.35);
        let enabled = adaptive.map(|(enabled, _)| enabled);
        build.watch(
            move |read| {
                (dialog.is_open(read), enabled.is_none_or(|enabled| read.get(enabled)), adaptive.map(|(_, travel)| read.get(travel)))
            },
            move |write, &(open, enabled, travel), _| {
                if let Some(travel) = travel {
                    swipe.set_final_detent(write, travel);
                }
                if !open || !enabled {
                    swipe.jump_to(write, 0);
                }
            },
        );
        Self { dialog, swipe, enabled, edge }
    }

    /// Accesses the shared dialog parts for rendering a slide-over panel.
    pub fn dialog(self) -> DialogState {
        self.dialog
    }

    /// Sets whether clicking the backdrop dismisses the panel.
    pub fn dismiss_on_outside_press(mut self, dismiss: bool) -> Self {
        self.dialog = self.dialog.dismiss_on_outside_press(dismiss);
        self
    }

    pub fn focus_trap(mut self, features: FocusTrapFeatures) -> Self {
        self.dialog = self.dialog.focus_trap(features);
        self
    }

    pub fn is_open(self, read: &mut ReadCx<'_>) -> bool {
        self.dialog.is_open(read)
    }

    pub fn set_open(self, write: &mut WriteCx<'_>, open: bool) {
        self.dialog.set_open(write, open);
    }

    /// Mounts a panel and its optional sibling backdrop in the window overlay.
    pub fn root<C>(self, owner: El<C>, content: impl FnMut(&mut BuildCx<'_>) -> El + 'static) -> El<C> {
        self.dialog.root(owner, content)
    }

    /// Applies modal semantics and the animated translation to the panel.
    pub fn panel<C>(self, element: El<C>) -> El<C> {
        let edge = match self.edge {
            SheetEdge::Bottom => Edge::Bottom,
            SheetEdge::Leading => Edge::Leading,
            SheetEdge::Trailing => Edge::Trailing,
        };
        self.dialog
            .panel(element)
            .style_with(move |read, style| {
                style.transition(if self.enabled.is_none_or(|enabled| read.get(enabled)) {
                    Transition::sheet(edge)
                } else {
                    Transition::dialog()
                })
            })
            .translation_track(move |read: &mut ReadCx<'_>| Some(self.swipe.translation(read)))
    }

    pub fn backdrop<C>(self, element: El<C>) -> El<C> {
        self.dialog.backdrop(element)
    }

    pub fn title<C>(self, element: El<C>) -> El<C> {
        self.dialog.title(element)
    }

    pub fn description<C>(self, element: El<C>) -> El<C> {
        self.dialog.description(element)
    }

    /// Makes an element draggable toward the panel's dismissal edge.
    pub fn drag_handle<C>(self, element: El<C>) -> El<C> {
        element.on_drag(move |write, drag| {
            if write.read(|read| self.is_open(read) && self.enabled.is_none_or(|enabled| read.get(enabled))) {
                self.drag(write, drag);
            }
        })
    }

    fn drag(self, write: &mut WriteCx<'_>, drag: DragEvent) {
        let Some((detent, velocity)) = self.swipe.update_drag(write, drag) else { return };
        if detent == 1 {
            let direction = write.read(|read| self.swipe.translation(read).direction);
            let release = Vec2::new(direction.x * velocity as f32, direction.y * velocity as f32);
            with_velocity(Animation::smooth(), release, || self.set_open(write, false));
            if !write.read(|read| self.is_open(read)) {
                return;
            }
        }
        self.swipe.settle(write, 0, Some(velocity));
    }
}
