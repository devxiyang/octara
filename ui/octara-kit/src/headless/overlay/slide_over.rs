//! Modal slide-over panels with direct manipulation and analytic spring motion.

use crate::headless::{
    Control, DialogState,
    gesture::swipeable::{SwipeDirection, Swipeable},
};
use octara::prelude::*;
use std::time::Duration;

/// The bottom attachment used by a bottom sheet.
#[derive(Clone, Copy)]
pub struct BottomSheetEdge;

/// The physical window edge a drawer opens from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DrawerSide {
    Left,
    #[default]
    Right,
}

/// A modal panel that slides toward the bottom of the window to dismiss.
pub type BottomSheetState = SlideOverState<BottomSheetEdge>;

/// A modal panel that slides toward its side of the window to dismiss.
pub type DrawerState = SlideOverState<DrawerSide>;

/// Shared behavior for gesture-driven modal panels.
#[derive(Clone, Copy)]
pub struct SlideOverState<Edge> {
    dialog: DialogState,
    motion: SlideMotion,
    edge: Edge,
}

#[derive(Clone, Copy)]
struct SlideMotion {
    owner: ScopeId,
    shown: Signal<bool>,
    swipe: Swipeable,
    release_velocity: Signal<Option<f64>>,
    exit: Signal<Option<TaskId>>,
    enabled: Option<ReadSignal<bool>>,
}

impl BottomSheetState {
    /// Creates a sheet. Set `travel` to its full dismissal distance in logical pixels.
    pub fn new(build: &mut BuildCx<'_>, open: impl Into<Control<bool>>, travel: f32) -> Self {
        let dialog = DialogState::new(build, open);
        Self::create(build, dialog, BottomSheetEdge, SwipeDirection::Down, travel, None)
    }

    /// Adapts an existing dialog to slide as a sheet while enabled.
    /// Supply the displayed sheet's positive height as `travel`.
    pub fn adaptive(build: &mut BuildCx<'_>, dialog: DialogState, enabled: ReadSignal<bool>, travel: ReadSignal<f32>) -> Self {
        let initial_travel = build.sample(travel);
        Self::create(build, dialog, BottomSheetEdge, SwipeDirection::Down, initial_travel, Some((enabled, travel)))
    }
}

impl DrawerState {
    /// Creates a drawer. Set `travel` to its full dismissal distance in logical pixels.
    pub fn new(build: &mut BuildCx<'_>, open: impl Into<Control<bool>>, side: DrawerSide, travel: f32) -> Self {
        let dialog = DialogState::new(build, open);
        let direction = match side {
            DrawerSide::Left => SwipeDirection::Left,
            DrawerSide::Right => SwipeDirection::Right,
        };
        Self::create(build, dialog, side, direction, travel, None)
    }

    /// The edge used for gesture direction and panel placement.
    pub fn side(self) -> DrawerSide {
        self.edge
    }
}

impl<Edge: Copy + 'static> SlideOverState<Edge> {
    fn create(
        build: &mut BuildCx<'_>,
        dialog: DialogState,
        edge: Edge,
        direction: SwipeDirection,
        travel: f32,
        adaptive: Option<(ReadSignal<bool>, ReadSignal<f32>)>,
    ) -> Self {
        assert!(travel.is_finite() && travel > 0.0, "slide-over travel must be finite and positive");
        let shown = build.read(|read| dialog.is_open(read));
        let preferences = build.system_preferences();
        let motion = SlideMotion {
            owner: build.scope(),
            shown: build.signal(shown),
            swipe: Swipeable::new(build, direction, [0.0, travel], usize::from(!shown)).snap_fraction(0.35),
            release_velocity: build.signal(None),
            exit: build.signal(None),
            enabled: adaptive.map(|(enabled, _)| enabled),
        };
        build.watch(
            move |read| {
                (
                    dialog.is_open(read),
                    read.get(preferences).reduced_motion,
                    motion.is_enabled(read),
                    adaptive.map(|(_, travel)| read.get(travel)),
                )
            },
            move |write, &(open, reduced, enabled, travel), previous| {
                let changed = travel.is_some_and(|distance| motion.swipe.set_final_detent(write, distance));
                if !enabled || previous.is_some_and(|&(_, _, was_enabled, _)| !was_enabled) {
                    motion.jump(write, open);
                } else if changed || previous.is_some_and(|&(was_open, _, _, _)| was_open != open) || reduced {
                    motion.settle(write, open);
                }
            },
        );
        Self { dialog, motion, edge }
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
        self.dialog.portal_when(owner, move |read| read.get(self.motion.shown), content)
    }

    /// Applies modal semantics and the animated translation to the panel.
    pub fn panel<C>(self, element: El<C>) -> El<C> {
        let motion = self.motion;
        self.dialog
            .panel(element)
            .translation_track(move |read: &mut ReadCx<'_>| motion.is_enabled(read).then(|| motion.swipe.translation(read)))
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
            if write.read(|read| self.is_open(read) && self.motion.is_enabled(read)) {
                self.drag(write, drag);
            }
        })
    }

    fn drag(self, write: &mut WriteCx<'_>, drag: DragEvent) {
        let motion = self.motion;
        let Some((detent, velocity)) = motion.swipe.update_drag(write, drag) else { return };
        write.set(motion.release_velocity, Some(velocity));
        if detent == 1 {
            self.set_open(write, false);
            if !write.read(|read| self.is_open(read)) {
                return;
            }
        }
        motion.settle(write, true);
    }
}

impl SlideMotion {
    fn is_enabled(self, read: &mut ReadCx<'_>) -> bool {
        self.enabled.is_none_or(|enabled| read.get(enabled))
    }

    fn cancel_exit(self, write: &mut WriteCx<'_>) {
        if let Some(task) = write.get(self.exit) {
            write.cancel_task(task);
            write.set(self.exit, None);
        }
    }

    fn jump(self, write: &mut WriteCx<'_>, open: bool) {
        self.cancel_exit(write);
        write.set_if_changed(self.release_velocity, None);
        self.swipe.jump_to(write, usize::from(!open));
        write.set_if_changed(self.shown, open);
    }

    fn settle(self, write: &mut WriteCx<'_>, open: bool) {
        self.cancel_exit(write);
        let now = write.now().as_secs_f64();
        let velocity = write.get(self.release_velocity);
        write.set_if_changed(self.release_velocity, None);
        let track = self.swipe.settle(write, usize::from(!open), velocity);
        if open {
            write.set_if_changed(self.shown, true);
        } else if let Some(rest) = track.rest_at(now) {
            let deadline = Duration::from_secs_f64(rest);
            let task = write.spawn_in(self.owner, "slide-over exit", move |task| async move {
                task.sleep_until(deadline).await;
                task.write(|write| {
                    write.set(self.exit, None);
                    write.set_if_changed(self.shown, false);
                });
            });
            write.set(self.exit, Some(task));
        } else {
            write.set_if_changed(self.shown, false);
        }
    }
}
