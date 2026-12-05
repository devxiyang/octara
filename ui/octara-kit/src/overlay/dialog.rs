//! Styled modal dialogs with Headless focus and dismissal.

pub use crate::headless::overlay::dialog::DialogState;
use crate::headless::{core::close::close_button, overlay::sheet::SheetState};
use crate::{
    KitLocale, icon_button,
    theme::{
        builder::{Root, impl_styled},
        parts::{SurfaceChrome, surface_chrome},
    },
};
use octara::Rect;
use octara::prelude::*;

use super::sheet::SheetEdge;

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
                let size_class = build.env().size_class;
                let enabled = build
                    .memo(move |read| cfg!(any(target_os = "ios", target_os = "android")) || read.get(size_class) == SizeClass::Compact);
                let geometry = build.signal(None::<LayoutBox>);
                let travel = build.memo(move |read| {
                    let available = panel_height(&read.get(viewport)) * MAX_SHEET_HEIGHT;
                    read.get(geometry).map_or(available, |bounds| bounds.rect.h).max(1.0)
                });
                let sheet = SheetState::adaptive(build, state, enabled, travel);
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
    hstack().position(Position::Absolute).size(0.0)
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
        let title = state.title(text(self.title.clone()).test_id(format!("{id}-title")).level(2).grow(1.0).min_width(0).font_weight(600));
        let header = vstack()
            .fill_width()
            .min_width(0)
            .shrink(0.0)
            .align(octara::Align::Center)
            .spacing(spacing_steps(1.0))
            .padding(spacing_steps(4.0));
        let header = if matches!(layout, PanelLayout::Centered) {
            header
        } else {
            header
                .test_id(format!("{id}-handle"))
                .style_with(move |read, style| {
                    if matches!(layout, PanelLayout::Side(..)) || layout.is_bottom(&read.get(viewport)) {
                        style.style(StyleProp::Cursor(CursorStyle::OpenHand)).style(StyleProp::UserSelect(UserSelect::None))
                    } else {
                        style
                    }
                })
                .child(
                    hstack()
                        .width(spacing_steps(9.0))
                        .height(spacing_steps(1.0))
                        .corner_radius(Radius::Full)
                        .background(ColorToken::LabelTertiary)
                        .pointer_events_none()
                        .decorative()
                        .visible_when(move |read: &mut ReadCx<'_>| layout.is_bottom(&read.get(viewport))),
                )
        };
        let header = bind_header(
            header.style_patch(&self.header).child(
                hstack()
                    .fill_width()
                    .align(octara::Align::Center)
                    .spacing(spacing_steps(3.0))
                    .child(title)
                    .child(close_button(icon_button(crate::icons::X).label(locale.close).build()).test_id(format!("{id}-close"))),
            ),
        );
        let helper = (!self.description.trim().is_empty()).then(|| {
            state.description(
                text(self.description.clone())
                    .test_id(format!("{id}-description"))
                    .font(Font::Subheadline)
                    .foreground(ColorToken::LabelSecondary),
            )
        });
        let body = vstack()
            .test_id(format!("{id}-body"))
            .fill_width()
            .min_width(0)
            .min_height(0)
            .grow(1.0)
            .scroll(octara::Axis::Vertical)
            .spacing(spacing_steps(3.0))
            .padding(octara::Edges::horizontal(spacing_steps(4.0)))
            .padding(octara::Edges::bottom(spacing_steps(4.0)))
            .style_patch(&self.body)
            .children(helper)
            .children(self.content.as_mut().map(|render| render(build)));
        let panel = surface_chrome(vstack(), SurfaceChrome::Glass, Elevation::Modal)
            .corner_radius(RadiusToken::Large)
            .test_id(id.clone())
            .padding(0)
            .min_width(0)
            .animation(Animation::snappy())
            .foreground(ColorToken::Label)
            .child(header)
            .child(body);
        let panel = layout.panel(panel, viewport).style_patch(&self.root_style).style_patch(&self.panel);
        let backdrop = state.backdrop(
            hstack()
                .test_id(format!("{id}-scrim"))
                .position(Position::Absolute)
                .inset(0)
                .size(fraction(1.0))
                .background(Color::BLACK.multiply_alpha(0.35))
                .animation(Animation::snappy())
                .transition(Transition::asymmetric(
                    TransitionPhase::new(Animation::fade(0.18), 1.0, TransitionOffset::None),
                    TransitionPhase::new(Animation::fade(0.18), 1.0, TransitionOffset::None),
                ))
                .style_patch(&self.backdrop),
        );
        let frame = vstack()
            .position(Position::Absolute)
            .inset(0)
            .size(fraction(1.0))
            .align(octara::Align::Center)
            .distribute(octara::Distribute::Center)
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
    Side(SheetEdge, Length),
}

const MAX_SHEET_HEIGHT: f32 = 0.85;
const COMPACT_WINDOW_WIDTH: f32 = 600.0;

impl PanelLayout {
    fn is_bottom(self, viewport: &WindowViewport) -> bool {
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
        if matches!(self, Self::Bottom(_) | Self::Side(..)) {
            return frame;
        }
        frame.style_with(move |read, style| {
            let window = read.get(viewport);
            if self.is_bottom(&window) {
                return style;
            }
            let Some(bounds) = panel_bounds(&window) else { return style.padding(spacing_steps(4.0)) };
            let height = window.unobscured_size().height;
            let pad = 16.0_f32.min(bounds.w.min(bounds.h) * 0.25);
            style.padding(octara::Edges::from([
                Some(Length::Px(bounds.y + pad)),
                Some(Length::Px((window.size.width - bounds.right()).max(0.0) + pad)),
                Some(Length::Px((height - bounds.bottom()).max(0.0) + pad)),
                Some(Length::Px(bounds.x + pad)),
            ]))
        })
    }

    fn panel(self, panel: El, viewport: ReadSignal<WindowViewport>) -> El {
        let centered = |style: StylePatch, available: f32| {
            style.fill_width().max_width(384).max_height((available - 32.0).max(0.0)).transition(Transition::dialog())
        };
        let bottom = |style: StylePatch, window: &WindowViewport, height_limit: f32| {
            let mut style = style.position(Position::Absolute).left(0).right(0).bottom(0).corner_radius_bottom(0);
            if let Some(bounds) = panel_bounds(window) {
                style = style
                    .left(bounds.x)
                    .right((window.size.width - bounds.right()).max(0.0))
                    .bottom((window.unobscured_size().height - bounds.bottom()).max(0.0));
            }
            style.max_height(panel_height(window) * height_limit)
        };
        match self {
            Self::Centered => panel.style_with(move |read, style| centered(style, panel_height(&read.get(viewport)))),
            Self::Adaptive => panel.style_with(move |read, style| {
                let window = read.get(viewport);
                if self.is_bottom(&window) { bottom(style, &window, MAX_SHEET_HEIGHT) } else { centered(style, panel_height(&window)) }
            }),
            Self::Bottom(height) => panel.height(height).style_with(move |read, style| bottom(style, &read.get(viewport), 1.0)),
            Self::Side(side, width) => {
                let panel = panel.position(Position::Absolute).top(0).width(width).max_width(fraction(1.0)).height(fraction(1.0));
                let panel = match side {
                    SheetEdge::Leading => panel.left(0).corner_radius_left(0),
                    SheetEdge::Trailing => panel.right(0).corner_radius_right(0),
                    SheetEdge::Bottom => panel,
                };
                panel.style_with(move |read, style| {
                    let window = read.get(viewport);
                    let Some(bounds) = panel_bounds(&window) else { return style.max_height(window.unobscured_size().height) };
                    let style = style.top(bounds.y).max_width(bounds.w).height(bounds.h).max_height(bounds.h);
                    match side {
                        SheetEdge::Leading => style.left(bounds.x),
                        SheetEdge::Trailing => style.right((window.size.width - bounds.right()).max(0.0)),
                        SheetEdge::Bottom => style,
                    }
                })
            }
        }
    }
}

fn panel_bounds(viewport: &WindowViewport) -> Option<Rect> {
    (viewport.fold.is_some() || !viewport.occlusions.is_empty()).then(|| viewport.overlay_bounds_for(None))
}

fn panel_height(viewport: &WindowViewport) -> f32 {
    panel_bounds(viewport).map_or_else(|| viewport.unobscured_size().height, |bounds| bounds.h)
}
