//! Fluent element builders.

macro_rules! prop_setters {
    ($($name:ident($value:ty) => $field:ident),* $(,)?) => {$(
        #[inline(never)]
        fn $name(&mut self, value: $value) {
            self.$field = Some(value);
        }
    )*};
}

mod events;
mod media;
#[path = "mount.rs"]
mod mount;
mod native;
mod overlay;
mod scroll;
mod semantics;
mod style;
mod terminal;
mod text_content;

pub use media::{canvas, icon, image, image_source, video};
pub(crate) use mount::build_el;
pub use native::typed_native_view;
pub use text_content::{input, text, textarea};

use super::behavior::Behavior;
use super::control::Portal;
use super::prop::{IntoProp, Prop, ReadValue};
use super::style::{StylePatch, Styled};
use super::text::TextContent;
use super::{Component, IntoView, View};
use octara_core::model::{
    geometry::{LayoutBox, Rect, Vec2},
    image::{ImageSource, ImageState, VideoSource},
    input::CopyFormat,
    motion::Animation,
    native::TypedNativeProps,
    paint::{Canvas, ObjectFit, PaintInput, PaintProgram},
    scroll::{ScrollState, ScrollWindow},
    style::{CompiledStyle, FlexDirection, StyleCondition, StyleProp},
    theme::Theme,
};
use octara_core::runtime::{ReadCx, ReadSignal, Signal, WriteCx, window::CopiedText};
use octara_core::tree::{
    NodeContent, NodeFlags,
    editor::{EditorBackend, EditorRichText, EditorSlot, EditorState},
    overlay::{LayerGroupId, LayerPolicy},
    tables::{DragDrop, SemanticsSlot},
};
use smallvec::SmallVec;
use std::{marker::PhantomData, panic::Location, sync::Arc};

type Draw = Box<dyn FnMut(&mut ReadCx<'_>, &mut Canvas)>;
type ReadSemantics = Box<dyn FnMut(&mut ReadCx<'_>, &mut SemanticsSlot)>;
type Command = (Arc<str>, Box<dyn Fn(&mut WriteCx<'_>)>);
type CopySelection = Box<dyn Fn(&mut ReadCx<'_>, &[CopiedText]) -> Option<String>>;

#[doc(hidden)]
pub enum ElementContent {}

enum Content {
    Node(NodeContent),
    Text(TextContent),
    Editor(EditorContent),
    Canvas(Draw),
    Media { source: Prop<ImageSource>, fit: ObjectFit },
    Video(VideoSource),
}

/// Marks an editor element constructed with [`input`] or [`textarea`].
pub enum Input {}

struct EditorContent {
    slot: Box<EditorSlot>,
    value: Option<Prop<String>>,
    rich: Option<Prop<EditorRichText>>,
    backend: Option<Arc<dyn EditorBackend>>,
    placeholder: Option<Prop<Arc<str>>>,
    secure: Option<Prop<bool>>,
    composing: Option<Signal<bool>>,
    editor_state: Option<Signal<Option<EditorState>>>,
}

/// A text field whose retained document can be controlled by a reactive string.
pub type TextInput = El<Input>;

type EnvStyle = Box<dyn FnMut(&mut octara_core::runtime::ReadCx<'_>, octara_core::runtime::Env) -> StylePatch>;

enum StyleEntry {
    Static(StyleProp),
    Dynamic(ReadValue<StylePatch>),
    Environment(EnvStyle),
}

#[derive(Default)]
struct Semantics {
    authored: SemanticsSlot,
    dynamic: SmallVec<[ReadSemantics; 2]>,
}

struct HotProps {
    content: Content,
    origin: &'static Location<'static>,
    flags: NodeFlags,
    preset: Option<&'static CompiledStyle>,
    children: SmallVec<[View; 4]>,
    styles: SmallVec<[StyleEntry; 4]>,
    rare: Option<Box<RareProps>>,
}

// HotProps is 440 bytes on arm64, down from the 1,592-byte ElementProps that
// stored all cold state and eight style entries inline. Keep at least 70% savings.
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<HotProps>() * 10 <= 1_592 * 3, "HotProps must be at least 70% smaller than ElementProps");

type ThemeOverride = Box<dyn FnMut(&mut octara_core::runtime::ReadCx<'_>, &mut Theme)>;

#[derive(Default)]
struct RareProps {
    component: Option<Component>,
    overrides: SmallVec<[(StyleCondition, Vec<StyleProp>); 2]>,
    theme_override: Option<ThemeOverride>,
    theme_source: Option<ReadSignal<Theme>>,
    environment: Option<Box<octara_core::runtime::EnvOverrides>>,
    group: Option<&'static str>,
    disabled: Option<Prop<bool>>,
    busy: Option<Prop<bool>>,
    geometry: SmallVec<[Signal<Option<LayoutBox>>; 1]>,
    layout_bounds: Option<Signal<Option<Rect>>>,
    scroll: Option<Signal<Vec2>>,
    scroll_window: Option<(ReadSignal<ScrollWindow>, Signal<ScrollState>)>,
    scroll_state: Option<Signal<ScrollState>>,
    text_reveal: Option<Prop<Option<octara_core::model::motion::TextReveal>>>,
    copy_selection: Option<CopySelection>,
    copy_formats: Vec<(CopyFormat, CopySelection)>,
    id: Option<Prop<Arc<str>>>,
    test_id: Option<Prop<Arc<str>>>,
    semantics: Option<Box<Semantics>>,
    agent_semantics: Option<Box<octara_core::runtime::semantic::AgentSemantics>>,
    behavior: Behavior,
    drag_drop: Option<Box<DragDrop>>,
    commands: SmallVec<[Command; 1]>,
    key_context: Option<Arc<str>>,
    layer: Option<LayerPolicy>,
    layer_group: Option<LayerGroupId>,
    portals: SmallVec<[Portal; 1]>,
    custom_paint: Option<(PaintProgram, Prop<PaintInput>)>,
    transition_paint: Option<(PaintProgram, Prop<u64>, Animation)>,
    native_props: Option<Prop<TypedNativeProps>>,
    terminal: Option<Box<octara_core::model::terminal::CellMetadata>>,
    terminal_frame: Option<ReadValue<Arc<octara_core::model::terminal::FrameBuffer>>>,
    terminal_caret: Option<ReadValue<octara_core::model::terminal::TuiCaret>>,
    image_state: Option<Signal<ImageState>>,
}

impl HotProps {
    #[inline(never)]
    fn boxed(content: Content, origin: &'static Location<'static>) -> Box<Self> {
        Box::new(Self {
            content,
            origin,
            flags: NodeFlags::empty(),
            preset: None,
            children: SmallVec::new(),
            styles: SmallVec::new(),
            rare: None,
        })
    }

    #[inline(never)]
    fn rare_mut(&mut self) -> &mut RareProps {
        self.rare.get_or_insert_with(Box::default)
    }

    #[inline(never)]
    fn push_child(&mut self, child: View) {
        self.children.push(child);
    }

    #[inline(never)]
    fn push_children(&mut self, children: &mut dyn Iterator<Item = View>) {
        self.children.extend(children);
    }

    fn insert_flags(&mut self, flags: NodeFlags) {
        self.flags.insert(flags);
    }

    fn set_flag(&mut self, flag: NodeFlags, enabled: bool) {
        self.flags.set(flag, enabled);
    }
}

impl RareProps {
    prop_setters! {
        set_test_id(Prop<Arc<str>>) => test_id,
        set_id(Prop<Arc<str>>) => id,
    }
}

/// A builder for one retained node. Static content, styles, and policies mount in one transaction.
///
/// Editor-only setters are available on [`TextInput`].
///
/// ```compile_fail
/// use octara::prelude::*;
/// let _ = hstack().value("text");
/// ```
#[must_use]
pub struct El<C = ElementContent> {
    props: Box<HotProps>,
    marker: PhantomData<fn() -> C>,
}

#[track_caller]
fn element<C>(content: Content) -> El<C> {
    El { props: HotProps::boxed(content, Location::caller()), marker: PhantomData }
}

#[track_caller]
pub fn hstack() -> El {
    element(Content::Node(NodeContent::Box))
}

#[track_caller]
pub fn vstack() -> El {
    hstack().direction(FlexDirection::Column)
}

#[track_caller]
pub fn zstack() -> El {
    hstack().display(octara_core::model::style::Display::Overlay).grid_rows(1).grid_columns(1)
}

/// A hairline between adjacent stack children.
#[track_caller]
pub fn divider() -> El {
    hstack()
        .style(octara_core::model::style::StyleProp::Divider)
        .align_self(octara_core::model::style::AlignItems::Stretch)
        .fixed()
        .background(octara_core::model::theme::ColorToken::Separator)
        .cell_rule()
}

#[track_caller]
pub fn scroll_view(axis: crate::Axis) -> El {
    match axis {
        crate::Axis::Vertical => vstack().scroll(axis),
        crate::Axis::Horizontal => hstack().scroll(axis),
    }
}

#[track_caller]
pub fn spacer() -> El {
    hstack().grow(1.0)
}

impl<C> IntoView for El<C> {
    fn into_view(self) -> View {
        View::element(El { props: self.props, marker: PhantomData })
    }

    fn with_component(mut self, component: Component) -> Self {
        self.props.rare_mut().component.get_or_insert(component);
        self
    }
}

impl<C> From<El<C>> for View {
    fn from(el: El<C>) -> Self {
        el.into_view()
    }
}

impl<C> El<C> {
    /// Appends a child or a tuple of up to twelve children in order.
    pub fn child(mut self, child: impl IntoView) -> Self {
        child.append_to(&mut self);
        self
    }

    #[inline(always)]
    pub(crate) fn push_child(&mut self, child: View) {
        self.props.push_child(child);
    }

    pub fn children(mut self, children: impl IntoIterator<Item = impl IntoView>) -> Self {
        self.props.push_children(&mut children.into_iter().map(IntoView::into_view));
        self
    }

    pub fn test_id(mut self, id: impl IntoProp<Arc<str>>) -> Self {
        self.props.rare_mut().set_test_id(id.into_prop());
        self
    }

    /// Names this element for semantic relationships, focus and virtual reveal.
    pub fn id(mut self, id: impl IntoProp<Arc<str>>) -> Self {
        self.props.rare_mut().set_id(id.into_prop());
        self
    }

    /// Publishes the latest computed geometry to a signal owned by the current build scope.
    /// Call this again to publish the same geometry to additional signals.
    pub fn observe_geometry(mut self, signal: Signal<Option<LayoutBox>>) -> Self {
        self.props.rare_mut().geometry.push(signal);
        self
    }

    /// Publishes the element's border box in window coordinates after layout.
    pub fn observe_layout_bounds(mut self, signal: Signal<Option<Rect>>) -> Self {
        self.props.rare_mut().layout_bounds = Some(signal);
        self
    }

    pub(crate) fn flags(mut self, flags: NodeFlags) -> Self {
        self.props.insert_flags(flags);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_elements_do_not_allocate_rare_props() {
        for element in [hstack(), vstack(), text("text"), spacer()] {
            assert!(element.props.rare.is_none());
        }
    }

    #[test]
    fn four_local_styles_stay_inline_with_a_preset() {
        static PRESET: CompiledStyle = CompiledStyle::new([0; 3], &[], &[], &[], &[]);
        let element = hstack().grow(1.0).shrink(1.0).opacity(0.5).width(10).compiled_style(&PRESET);
        assert_eq!(element.props.styles.len(), 4);
        assert!(!element.props.styles.spilled());
        assert!(element.props.rare.is_none());
    }

    #[test]
    fn direct_tuples_use_inline_child_storage() {
        let parent = hstack().child(((), Some((input(), "first")), (None::<El>, hstack(), ("second",))));
        assert_eq!(parent.props.children.len(), 4);
        assert!(!parent.props.children.spilled());
        assert!(parent.props.children.iter().all(|child| matches!(&child.kind, super::super::Kind::Element(_))));
    }
}
