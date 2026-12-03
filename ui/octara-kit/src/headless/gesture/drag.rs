//! Parts for guarded in-app drag and drop.

use std::sync::Arc;

use octara::prelude::{BuildCx, DragPayload, DragPreview, DropAxis, DropEvent, El, IntoView, ReadSignal, View, WriteCx, show};

/// A scope-owned drag source with pointer capture and optional sibling navigation by keyboard.
#[derive(Clone, Copy)]
pub struct Draggable {
    payload: ReadSignal<DragPayload>,
    keyboard: bool,
}

impl Draggable {
    pub fn new(build: &mut BuildCx<'_>, mut payload: DragPayload) -> Self {
        // A controller's preview follows its own payload allocation even when another source offers identical data.
        Arc::make_mut(&mut payload.data);
        Self { payload: build.signal(payload).read_only(), keyboard: true }
    }

    /// Enables or disables keyboard grabbing. It is enabled by default.
    pub fn keyboard(mut self, enabled: bool) -> Self {
        self.keyboard = enabled;
        self
    }

    /// Attaches the source and exposes `State::DRAGGING` during a transfer.
    ///
    /// Space or Enter grabs and drops, arrows navigate sibling receivers, and Escape cancels.
    pub fn attach<C>(self, build: &mut BuildCx<'_>, el: El<C>) -> El<C> {
        let el = el.draggable(build.sample(self.payload));
        if self.keyboard { el.reorder_keys() } else { el }
    }

    /// Observes this source's active transfer when built inside a window.
    pub fn preview(self, build: &mut BuildCx<'_>) -> ReadSignal<Option<DragPreview>> {
        let active = build.drag_preview();
        let payload = build.sample(self.payload);
        build.memo(move |read| {
            read.with(active, |preview| preview.as_ref().filter(|drag| Arc::ptr_eq(&drag.payload.data, &payload.data)).cloned())
        })
    }
}

/// Configures which drag payloads a receiver accepts and how position is resolved.
#[derive(Clone, Copy)]
pub struct Droppable<'a> {
    kinds: &'a [&'a str],
    axis: DropAxis,
}

impl<'a> Droppable<'a> {
    pub fn new(kinds: &'a [&'a str], axis: DropAxis) -> Self {
        Self { kinds, axis }
    }

    /// Attaches a receiver and exposes `State::DROP_HOVER` when it is selected.
    ///
    /// Use `El::on_drop_hover` for entry, position change, and departure callbacks.
    pub fn attach<C>(self, el: El<C>, on_drop: impl Fn(&mut WriteCx<'_>, &DropEvent) + 'static) -> El<C> {
        el.drop_target(self.kinds.iter().copied(), self.axis, on_drop)
    }
}

/// Mounts caller-authored preview content while a transfer is active.
///
/// The preview ignores pointer and accessibility targeting. The caller provides
/// its appearance and positioning, and can read `preview` to follow pointer motion.
pub fn drag_ghost<C, T: 'static>(
    preview: ReadSignal<Option<T>>,
    mut render: impl FnMut(&mut BuildCx<'_>, ReadSignal<Option<T>>) -> El<C> + 'static,
) -> View
where
    El<C>: IntoView + 'static,
{
    show(move |read| read.with(preview, Option::is_some), move |build| render(build, preview).inert().a11y_hidden())
}
