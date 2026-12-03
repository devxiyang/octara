//! Toast notifications and pull-to-refresh feedback.

pub use crate::headless::PullToRefresh;
pub use crate::headless::overlay::toast::{ToastId, ToastOptions, ToastPriority, ToastQueue};
use crate::{
    icon_button,
    theme::{
        builder::{Root, impl_styled},
        parts::popup_surface,
    },
};
use octara::prelude::*;

type RefreshAction = Box<dyn Fn(&mut WriteCx<'_>)>;

/// A vertical scrollport with a themed pull indicator and refresh spinner.
pub struct RefreshViewport {
    root: Root,
    state: PullToRefresh,
    scrollport: El,
    refresh: Option<RefreshAction>,
}

pub fn pull_to_refresh(state: PullToRefresh) -> RefreshViewport {
    RefreshViewport { root: Root::default(), state, scrollport: col().scroll_y(), refresh: None }
}

impl_styled!(RefreshViewport);

impl RefreshViewport {
    pub fn scrollport(mut self, scrollport: El) -> Self {
        self.scrollport = scrollport;
        self
    }

    pub fn on_refresh(mut self, refresh: impl Fn(&mut WriteCx<'_>) + 'static) -> Self {
        self.refresh = Some(Box::new(refresh));
        self
    }

    pub fn build(self) -> El {
        let Self { root, state, scrollport, refresh } = self;
        let scrollport = match refresh {
            Some(refresh) => state.attach(scrollport, refresh),
            None => scrollport,
        };
        root.apply(col().position(Position::Relative).min_h(0).child((
            scrollport,
            show(
                move |read| state.distance(read) > 0.5 || state.is_refreshing(read),
                move |_| {
                    row()
                        .position(Position::Absolute)
                        .left(0)
                        .right(0)
                        .justify(JustifyContent::Center)
                        .pointer_events_none()
                        .style_with(move |read, style| {
                            let top = if state.is_refreshing(read) { 8.0 } else { (state.distance(read) - 28.0).clamp(0.0, 24.0) };
                            style.top(top)
                        })
                        .child(
                            popup_surface(row())
                                .size(sp(8.0))
                                .align(AlignItems::Center)
                                .justify(JustifyContent::Center)
                                .pointer_events_none()
                                .child((
                                    show(move |read| state.is_refreshing(read), |_| crate::spinner().pointer_events_none()),
                                    show(
                                        move |read| !state.is_refreshing(read),
                                        move |_| {
                                            text("↓")
                                                .pointer_events_none()
                                                .opacity(move |read: &mut ReadCx<'_>| (state.distance(read) / state.threshold()).min(1.0))
                                        },
                                    ),
                                )),
                        )
                },
            ),
        )))
    }
}

impl IntoView for RefreshViewport {
    fn into_view(self) -> View {
        self.build().into_view()
    }
}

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
            col()
                .test_id(id.clone())
                .position(Position::Absolute)
                .right(sp(4.0))
                .bottom(sp(4.0))
                .w(ContainerWidthToken::Xs)
                .max_w(rel(0.85))
                .gap_2()
                .child(each(queue.items(), move |build, key, toast| {
                    let key = *key;
                    let locale = crate::KitLocale::get(build);
                    let message = text(move |read: &mut ReadCx<'_>| read.try_with(toast, |toast| toast.value.clone()).unwrap_or_default())
                        .min_w(0)
                        .grow(1.0)
                        .text_size(FontSizeToken::Sm);
                    let toast = popup_surface(row())
                        .motion_smooth()
                        .flip_mode(FlipMode::Clip)
                        .test_id(format!("{id}-{key}"))
                        .align(AlignItems::Center)
                        .style_patch(&item)
                        .child(queue.item(build, message, key))
                        .child(
                            icon_button(crate::icons::X)
                                .label(locale.dismiss_notification)
                                .test_id(format!("{id}-{key}-dismiss"))
                                .on_press(move |write| {
                                    queue.dismiss(write, key);
                                }),
                        );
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
