//! Element styles, theme scopes, and custom paint.

use super::super::{
    prop::{IntoProp, Prop},
    style::{StylePatch, Styled},
};
use super::{El, HotProps, RareProps, StyleEntry};
use octara_core::model::{
    motion::{Animation, TranslationTrack},
    paint::{PaintInput, PaintProgram},
    style::{CompiledStyle, Display, State, StyleCondition, StyleProp, Transform3D},
    theme::{ColorValue, Fill, Theme},
};
use octara_core::runtime::ReadCx;

type StyleOverride = fn(StylePatch) -> StylePatch;

impl RareProps {
    prop_setters! {
        set_group(&'static str) => group,
        set_paint((PaintProgram, Prop<PaintInput>)) => custom_paint,
        set_transition_paint((PaintProgram, Prop<u64>, Animation)) => transition_paint,
    }
}

impl HotProps {
    #[inline(never)]
    fn push_style(&mut self, entry: StyleEntry) {
        self.styles.push(entry);
    }

    #[inline(never)]
    fn push_styles(&mut self, properties: &[StyleProp]) {
        self.styles.extend(properties.iter().cloned().map(StyleEntry::Static));
    }

    #[inline(never)]
    fn push_override(&mut self, condition: StyleCondition, patch: StylePatch) {
        self.rare_mut().overrides.push((condition, patch.0.into_vec()));
    }

    fn configure_override(&mut self, condition: StyleCondition, configure: StyleOverride) {
        self.push_override(condition, configure(StylePatch::default()));
    }
}

impl<C> Styled for El<C> {
    fn style(mut self, property: StyleProp) -> Self {
        self.props.push_style(StyleEntry::Static(property));
        self
    }

    fn push_styles(mut self, properties: &[StyleProp]) -> Self {
        self.props.push_styles(properties);
        self
    }
}

impl<C> El<C> {
    /// Specializes the permitted environment values for this element and its descendants.
    pub fn environment(mut self, overrides: octara_core::runtime::EnvOverrides) -> Self {
        self.props.rare_mut().environment = Some(Box::new(overrides));
        self
    }

    /// Applies a style when the element has the specified interaction state.
    pub fn for_state(mut self, state: State, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.props.push_override(StyleCondition::State(state), style(StylePatch::default()));
        self
    }

    pub fn at_breakpoint(
        mut self,
        breakpoint: octara_core::model::theme::Breakpoint,
        style: impl FnOnce(StylePatch) -> StylePatch,
    ) -> Self {
        self.props.push_override(StyleCondition::Screen(breakpoint), style(StylePatch::default()));
        self
    }

    pub fn at_width(
        mut self,
        breakpoint: octara_core::model::theme::ResponsiveBreakpoint,
        style: impl FnOnce(StylePatch) -> StylePatch,
    ) -> Self {
        self.props.push_override(StyleCondition::Responsive(breakpoint), style(StylePatch::default()));
        self
    }

    /// Applies a conditional style through the retained style cascade.
    pub fn when(mut self, condition: StyleCondition, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.props.push_override(condition, style(StylePatch::default()));
        self
    }

    pub fn for_input_mode(self, mode: octara_core::runtime::InputMode, style: StyleOverride) -> Self {
        use octara_core::runtime::InputMode;
        self.when(
            match mode {
                InputMode::Pointer => StyleCondition::Pointer,
                InputMode::Touch => StyleCondition::Touch,
            },
            style,
        )
    }

    pub fn hover(mut self, style: StyleOverride) -> Self {
        self.props.configure_override(StyleCondition::State(State::HOVER), style);
        self
    }

    pub fn pressed(mut self, style: StyleOverride) -> Self {
        self.props.configure_override(StyleCondition::State(State::PRESSED), style);
        self
    }

    pub fn focus_visible(mut self, style: StyleOverride) -> Self {
        self.props.configure_override(StyleCondition::State(State::FOCUS_VISIBLE), style);
        self
    }

    pub fn focus_within(mut self, style: StyleOverride) -> Self {
        self.props.configure_override(StyleCondition::State(State::FOCUS_WITHIN), style);
        self
    }

    pub fn disabled_style(mut self, style: StyleOverride) -> Self {
        self.props.configure_override(StyleCondition::State(State::DISABLED), style);
        self
    }

    pub fn group_hover(mut self, name: &'static str, style: StyleOverride) -> Self {
        self.props.configure_override(StyleCondition::GroupHover(name), style);
        self
    }

    pub fn dark(mut self, style: StyleOverride) -> Self {
        self.props.configure_override(StyleCondition::Dark, style);
        self
    }

    pub fn light(mut self, style: StyleOverride) -> Self {
        self.props.configure_override(StyleCondition::Light, style);
        self
    }

    pub fn color_scheme(mut self, scheme: octara_core::model::theme::ColorScheme) -> Self {
        self.props.rare_mut().environment.get_or_insert_default().color_scheme = Some(scheme);
        self
    }

    pub fn tint(mut self, tint: octara_core::model::theme::Color) -> Self {
        self.props.rare_mut().environment.get_or_insert_default().tint = Some(tint);
        self
    }

    pub fn density(mut self, density: octara_core::model::theme::Density) -> Self {
        self.props.rare_mut().environment.get_or_insert_default().density = Some(density);
        self
    }

    /// Sets glass opacity for this element and its descendants, from clear to opaque.
    pub fn glass_opacity(mut self, opacity: f32) -> Self {
        self.props.rare_mut().environment.get_or_insert_default().glass_opacity = Some(opacity);
        self
    }

    /// Applies a shared static style preset before local declarations.
    ///
    /// Calling this method again replaces the preset.
    pub fn compiled_style(mut self, style: &'static CompiledStyle) -> Self {
        self.props.preset = Some(style);
        self
    }

    /// Applies reusable style properties in declaration order.
    pub fn style_patch(self, patch: &StylePatch) -> Self {
        self.push_styles(&patch.0)
    }

    /// Derives a subtree theme from the inherited theme.
    pub fn theme(self, mut configure: impl FnMut(&mut Theme) + 'static) -> Self {
        self.theme_with(move |_, theme| configure(theme))
    }

    /// Derives a subtree theme with tracked inputs.
    pub fn theme_with(mut self, configure: impl FnMut(&mut ReadCx<'_>, &mut Theme) + 'static) -> Self {
        self.props.rare_mut().theme_override = Some(Box::new(configure));
        self
    }

    pub fn style_with(mut self, mut style: impl FnMut(&mut ReadCx<'_>, StylePatch) -> StylePatch + 'static) -> Self {
        self.props.push_style(StyleEntry::Dynamic(Box::new(move |r| style(r, StylePatch::default()))));
        self
    }

    /// Derives styles from the element's inherited environment.
    pub fn style_in_env(
        mut self,
        mut style: impl FnMut(&mut ReadCx<'_>, octara_core::runtime::Env, StylePatch) -> StylePatch + 'static,
    ) -> Self {
        self.props.push_style(StyleEntry::Environment(Box::new(move |read, env| style(read, env, StylePatch::default()))));
        self
    }

    /// Hides this element from layout while the condition is false and keeps its subtree mounted.
    pub fn visible_when(self, visible: impl IntoProp<bool>) -> Self {
        match visible.into_prop() {
            Prop::Static(true) => self,
            Prop::Static(false) => self.display(Display::None),
            Prop::Dyn(mut visible) => self.style_with(move |read, style| if visible(read) { style } else { style.display(Display::None) }),
        }
    }

    pub fn group(mut self, name: &'static str) -> Self {
        self.props.rare_mut().set_group(name);
        self
    }

    pub fn background(self, value: impl IntoProp<Fill>) -> Self {
        self.style_prop(style_entry(value.into_prop(), |fill| StyleProp::background(Some(fill))))
    }

    pub fn foreground(self, value: impl IntoProp<ColorValue>) -> Self {
        self.style_prop(style_entry(value.into_prop(), StyleProp::text_color))
    }

    pub fn border_color(self, value: impl IntoProp<ColorValue>) -> Self {
        self.style_prop(style_entry(value.into_prop(), StyleProp::border_color))
    }

    pub fn opacity(self, value: impl IntoProp<f32>) -> Self {
        self.style_prop(style_entry(value.into_prop(), StyleProp::Opacity))
    }

    /// Applies a fixed or reactive paint transform to the element and its descendants.
    pub fn transform_3d(self, value: impl IntoProp<Option<Transform3D>>) -> Self {
        self.style_prop(style_entry(value.into_prop(), StyleProp::transform_3d))
    }

    /// Applies a translation sampled by the host without changing layout.
    pub fn translation_track(self, value: impl IntoProp<Option<TranslationTrack>>) -> Self {
        self.style_prop(style_entry(value.into_prop(), StyleProp::translation_track))
    }

    fn style_prop(mut self, entry: StyleEntry) -> Self {
        self.props.push_style(entry);
        self
    }

    /// Paints the node with a program and retains its inputs with the node.
    ///
    /// For native GPU materials and meshes, pass a registered material or mesh binding
    /// from `octara-render`. The four input parameters become the draw's shader uniforms.
    pub fn paint(mut self, program: impl Into<PaintProgram>, input: impl IntoProp<PaintInput>) -> Self {
        self.props.rare_mut().set_paint((program.into(), input.into_prop()));
        self
    }

    /// Filters the content behind this box using its corner radii and clip.
    /// The filter supplies the fill and the ordinary border draws over its result.
    pub fn backdrop_filter(self, filter: octara_core::model::backdrop::BackdropFilter) -> Self {
        self.paint(filter, PaintInput::default())
    }

    pub fn paint_transition(mut self, program: impl Into<PaintProgram>, key: impl IntoProp<u64>, curve: impl Into<Animation>) -> Self {
        self.props.rare_mut().set_transition_paint((program.into(), key.into_prop(), curve.into()));
        self
    }
}

#[inline(never)]
fn style_entry<T: 'static>(prop: Prop<T>, make_style: fn(T) -> StyleProp) -> StyleEntry {
    match prop {
        Prop::Static(value) => StyleEntry::Static(make_style(value)),
        Prop::Dyn(mut read) => StyleEntry::Dynamic(Box::new(move |r| StylePatch::default().style(make_style(read(r))))),
    }
}
