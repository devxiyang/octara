//! Styled modal dialogs with Headless focus and dismissal.

pub use crate::headless::DialogState;
use crate::headless::{BottomSheetState, core::close::close_button};
use crate::{
    KitLocale, icon_button,
    theme::{
        builder::{Root, impl_styled},
        parts::{concentric, elevated_surface},
    },
};
use octara::prelude::*;

use super::slide_over::DrawerSide;

/// Modal dialog builder. Build the content in the dialog's scope to use its close action.
pub struct Dialog {
    root: Root,
    state: DialogState,
    adaptive: bool,
    parts: ModalParts,
}

/// An important message or confirmation presented in a modal dialog.
pub type AlertDialog = Dialog;

/// Creates a centered dialog that dismisses on an outside press by default.
pub fn dialog(state: DialogState) -> Dialog {
    Dialog { root: Root::default(), state, adaptive: false, parts: ModalParts::new("dialog", "Dialog") }
}

/// Creates an alert dialog that stays open on an outside press by default.
pub fn alert_dialog(state: DialogState) -> AlertDialog {
    Dialog {
        root: Root::default(),
        state: state.alert().dismiss_on_outside_press(false),
        adaptive: false,
        parts: ModalParts::new("alert-dialog", "Alert"),
    }
}

impl_styled!(Dialog);

macro_rules! modal_slots {
    () => {
        pub fn test_id(mut self, id: impl Into<String>) -> Self {
            self.parts.id = id.into();
            self
        }

        pub fn title(mut self, title: impl Into<String>) -> Self {
            self.parts.title = title.into();
            self
        }

        pub fn description(mut self, description: impl Into<String>) -> Self {
            self.parts.description = description.into();
            self
        }

        pub fn content<V: IntoView + 'static>(mut self, mut render: impl FnMut(&mut BuildCx<'_>) -> V + 'static) -> Self {
            self.parts.content = Some(Box::new(move |build| render(build).into_view()));
            self
        }

        pub fn style_panel(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
            self.parts.panel = style(self.parts.panel);
            self
        }

        pub fn style_header(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
            self.parts.header = style(self.parts.header);
            self
        }

        pub fn style_body(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
            self.parts.body = style(self.parts.body);
            self
        }

        pub fn style_backdrop(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
            self.parts.backdrop = style(self.parts.backdrop);
            self
        }
    };
}

pub(super) use modal_slots;

impl Dialog {
    modal_slots!();

    pub(super) fn with_parts(state: DialogState, root: Root, parts: ModalParts, adaptive: bool) -> Self {
        Self { root, state, parts, adaptive }
    }

    pub fn dismiss_on_outside_press(mut self, enabled: bool) -> Self {
        self.state = self.state.dismiss_on_outside_press(enabled);
        self
    }

    /// Uses a bottom sheet on touch platforms and windows narrower than 600 logical pixels.
    pub fn adaptive_sheet(mut self, enabled: bool) -> Self {
        self.adaptive = enabled;
        self
    }

    pub fn build(mut self) -> El {
        let state = self.state;
        self.parts.apply_root(&mut self.root);
        let owner = self.root.apply(portal_owner());
        let mut parts = self.parts;
        if self.adaptive {
            return owner.child(scoped(move |build| {
                let viewport = build.viewport();
                let layout = PanelLayout::Adaptive;
                let enabled = build.memo(move |read| layout.is_bottom(read.get(viewport)));
                let geometry = build.signal(None::<LayoutBox>);
                let travel = build.memo(move |read| {
                    let available = read.get(viewport).unobscured_size().height * MAX_SHEET_HEIGHT;
                    read.get(geometry).map_or(available, |bounds| bounds.rect.h).max(1.0)
                });
                let sheet = BottomSheetState::adaptive(build, state, enabled, travel);
                sheet.root(portal_owner(), move |build| {
                    parts.render(
                        build,
                        state,
                        layout,
                        |header| sheet.drag_handle(header),
                        |panel| sheet.panel(panel.observe_geometry(geometry)),
                    )
                })
            }));
        }

        state.root(owner, move |build| parts.render(build, state, PanelLayout::Centered, |header| header, |panel| state.panel(panel)))
    }
}

impl IntoView for Dialog {
    fn into_view(self) -> View {
        self.build().into_view()
    }
}

pub(super) fn portal_owner() -> El {
    el().position(Position::Absolute).size(0.0).a11y_hidden()
}

pub(super) type Content = Box<dyn FnMut(&mut BuildCx<'_>) -> View>;

pub(super) struct ModalParts {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) description: String,
    pub(super) content: Option<Content>,
    root_style: StylePatch,
    pub(super) panel: StylePatch,
    pub(super) header: StylePatch,
    pub(super) body: StylePatch,
    pub(super) backdrop: StylePatch,
}

impl ModalParts {
    pub(super) fn new(id: &str, title: &str) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            description: String::new(),
            content: None,
            root_style: StylePatch::default(),
            panel: StylePatch::default(),
            header: StylePatch::default(),
            body: StylePatch::default(),
            backdrop: StylePatch::default(),
        }
    }

    pub(super) fn apply_root(&mut self, root: &mut Root) {
        self.root_style = root.take_style();
    }

    pub(super) fn render(
        &mut self,
        build: &mut BuildCx<'_>,
        state: DialogState,
        layout: PanelLayout,
        bind_header: impl FnOnce(El) -> El,
        bind_panel: impl FnOnce(El) -> El,
    ) -> El {
        let viewport = build.viewport();
        let id = &self.id;
        let locale = KitLocale::get(build);
        let title = state.title(text(self.title.clone()).test_id(format!("{id}-title")).level(2).grow(1.0).min_w(0).text_weight(600));
        let header = col().w_full().min_w(0).shrink(0.0).align(AlignItems::Center).gap_1().p_4();
        let header = if matches!(layout, PanelLayout::Centered) {
            header
        } else {
            header
                .test_id(format!("{id}-handle"))
                .style_with(move |read, style| {
                    if matches!(layout, PanelLayout::Side(..)) || layout.is_bottom(read.get(viewport)) {
                        style.style(StyleProp::Cursor(CursorStyle::OpenHand)).style(StyleProp::UserSelect(UserSelect::None))
                    } else {
                        style
                    }
                })
                .child(
                    el().w(sp(9.0))
                        .h(sp(1.0))
                        .rounded(Radius::Full)
                        .bg(ColorToken::TextSubtle)
                        .pointer_events_none()
                        .a11y_hidden()
                        .visible_when(move |read: &mut ReadCx<'_>| layout.is_bottom(read.get(viewport))),
                )
        };
        let header = bind_header(
            header.style_patch(&self.header).child(
                row()
                    .w_full()
                    .align(AlignItems::Center)
                    .gap_3()
                    .child(title)
                    .child(close_button(icon_button(crate::icons::X).label(locale.close).build()).test_id(format!("{id}-close"))),
            ),
        );
        let helper = (!self.description.trim().is_empty()).then(|| {
            state.description(
                text(self.description.clone())
                    .test_id(format!("{id}-description"))
                    .text_size(FontSizeToken::Sm)
                    .text_color(ColorToken::TextMuted),
            )
        });
        let body = col()
            .test_id(format!("{id}-body"))
            .w_full()
            .min_w(0)
            .min_h(0)
            .grow(1.0)
            .scroll_y()
            .gap_3()
            .px_4()
            .pb(sp(4.0))
            .style_patch(&self.body)
            .children(helper)
            .children(self.content.as_mut().map(|render| render(build)));
        let panel = concentric(elevated_surface(col()), RadiusToken::Lg, 4.0)
            .test_id(id.clone())
            .p(0)
            .min_w(0)
            .glass_regular()
            .motion_snappy()
            .enter_from(0.96, Vec2::new(0.0, 4.0))
            .text_color(ColorToken::Text)
            .child(header)
            .child(body);
        let panel = layout.panel(panel, viewport).style_patch(&self.root_style).style_patch(&self.panel);
        let backdrop = state.backdrop(
            el().test_id(format!("{id}-scrim"))
                .position(Position::Absolute)
                .inset(0)
                .size(rel(1.0))
                .bg(Color::BLACK.multiply_alpha(0.35))
                .motion_snappy()
                .enter_from(1.0, Vec2::default())
                .style_patch(&self.backdrop),
        );
        let frame = col()
            .position(Position::Absolute)
            .inset(0)
            .size(rel(1.0))
            .align(AlignItems::Center)
            .justify(JustifyContent::Center)
            .overflow_x(Overflow::Hidden)
            .overflow_y(Overflow::Hidden);
        layout.frame(frame, viewport).child(backdrop).child(bind_panel(panel))
    }
}

#[derive(Clone, Copy)]
pub(super) enum PanelLayout {
    Centered,
    Adaptive,
    Bottom(Length),
    Side(DrawerSide, Length),
}

const MAX_SHEET_HEIGHT: f32 = 0.85;
const COMPACT_WINDOW_WIDTH: f32 = 600.0;

impl PanelLayout {
    fn is_bottom(self, viewport: WindowViewport) -> bool {
        match self {
            Self::Bottom(_) => true,
            Self::Adaptive => {
                let width = viewport.size.width;
                cfg!(any(target_os = "ios", target_os = "android")) || (width > 0.0 && width < COMPACT_WINDOW_WIDTH)
            }
            Self::Centered | Self::Side(..) => false,
        }
    }

    fn frame(self, frame: El, viewport: ReadSignal<WindowViewport>) -> El {
        match self {
            Self::Centered => frame.p_4(),
            Self::Adaptive => frame.style_with(move |read, style| if self.is_bottom(read.get(viewport)) { style } else { style.p_4() }),
            Self::Bottom(_) | Self::Side(..) => frame,
        }
    }

    fn panel(self, panel: El, viewport: ReadSignal<WindowViewport>) -> El {
        let centered = |style: StylePatch, available: f32| style.w_full().max_w(ContainerWidthToken::Sm).max_h((available - 32.0).max(0.0));
        let bottom = |style: StylePatch, window: WindowViewport| {
            style
                .position(Position::Absolute)
                .left(0)
                .right(0)
                .bottom(0)
                .max_h(window.unobscured_size().height * MAX_SHEET_HEIGHT)
                .rounded_b(0)
        };
        match self {
            Self::Centered => panel.style_with(move |read, style| centered(style, read.get(viewport).unobscured_size().height)),
            Self::Adaptive => panel.style_with(move |read, style| {
                let window = read.get(viewport);
                if self.is_bottom(window) { bottom(style, window) } else { centered(style, window.unobscured_size().height) }
            }),
            Self::Bottom(height) => panel.h(height).style_with(move |read, style| {
                let window = read.get(viewport);
                bottom(style, window).max_h(window.unobscured_size().height)
            }),
            Self::Side(side, width) => {
                let panel = panel
                    .position(Position::Absolute)
                    .top(0)
                    .w(width)
                    .max_w(rel(1.0))
                    .h(rel(1.0))
                    .style_with(move |read, style| style.max_h(read.get(viewport).unobscured_size().height));
                match side {
                    DrawerSide::Left => panel.left(0).rounded_l(0),
                    DrawerSide::Right => panel.right(0).rounded_r(0),
                }
            }
        }
    }
}
