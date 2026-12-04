//! Toast notifications.

use crate::headless::gesture::{SwipeDirection, Swipeable};
pub use crate::headless::overlay::toast::{ToastId, ToastOptions, ToastPriority, ToastQueue};
use crate::{
    icon_button,
    theme::{
        builder::{Root, impl_styled},
        parts::popup_surface,
    },
};
use octara::prelude::*;

/// Mounts a stack of queued toasts in the bottom-right corner of its container.
pub struct ToastViewport {
    root: Root,
    queue: ToastQueue<String>,
    id: String,
    item: StylePatch,
}

pub fn toast_viewport(queue: ToastQueue<String>) -> ToastViewport {
    ToastViewport { root: Root::default(), queue, id: "toast-viewport".into(), item: StylePatch::default() }
}

impl_styled!(ToastViewport);

impl ToastViewport {
    pub fn test_id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }

    pub fn style_item(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.item = style(self.item);
        self
    }

    pub fn build(self) -> El {
        let Self { root, queue, id, item } = self;
        root.apply(
            vstack()
                .test_id(id.clone())
                .position(Position::Absolute)
                .right(spacing_steps(4.0))
                .bottom(spacing_steps(4.0))
                .width(320)
                .max_width(fraction(0.85))
                .spacing(spacing_steps(2.0))
                .child(each(queue.items(), move |build, key, toast| {
                    let key = *key;
                    let locale = crate::KitLocale::get(build);
                    let message = text(move |read: &mut ReadCx<'_>| read.try_with(toast, |toast| toast.value.clone()).unwrap_or_default())
                        .min_width(0)
                        .grow(1.0)
                        .font(Font::Subheadline);
                    let toast = popup_surface(hstack())
                        .layout_animation(Animation::smooth())
                        .transition(Transition::toast())
                        .test_id(format!("{id}-{key}"))
                        .align(octara::Align::Center)
                        .style_patch(&item)
                        .child(queue.item(build, message, key))
                        .child(
                            icon_button(crate::icons::X).label(locale.dismiss_notification).test_id(format!("{id}-{key}-dismiss")).on_tap(
                                move |write| {
                                    queue.dismiss(write, key);
                                },
                            ),
                        );
                    let swipe = Swipeable::new(build, SwipeDirection::Down, vec![0.0, 64.0], 0);
                    let toast = swipe.surface(toast).on_drag(move |write, drag| {
                        if let Some((detent, velocity)) = swipe.update_drag(write, drag)
                            && (detent == 0 || !with_velocity(Animation::smooth(), toast_release(velocity), || queue.dismiss(write, key)))
                        {
                            swipe.settle(write, 0, Some(velocity));
                        }
                    });
                    queue.pause_on_hover(toast, key)
                })),
        )
    }
}

impl IntoView for ToastViewport {
    fn into_view(self) -> View {
        self.build().into_view()
    }
}

fn toast_release(velocity: f64) -> Vec2 {
    Vec2::new(0.0, velocity.max(0.0) as f32)
}

#[cfg(test)]
#[test]
fn a_committed_swipe_does_not_rebound_on_reverse_release() {
    assert_eq!(toast_release(-50.0), Vec2::default());
    assert_eq!(toast_release(120.0), Vec2::new(0.0, 120.0));
}
