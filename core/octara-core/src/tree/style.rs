//! Style resolution for authored declarations, inherited values, and viewport state.

mod compiled;
mod conditions;
mod intern;
mod props;
mod radii;
pub(crate) mod sensitivity;
mod storage;
mod tree;
pub(crate) use compiled::CompiledCache;
pub(crate) use intern::StyleInterner;
pub use intern::{LayoutStyleId, StyleIds, TextStyleId, VisualStyleId};

#[cfg(test)]
mod kernel_tests;

use crate::model::{
    input::CursorStyle,
    motion::{Animation, GeometryMatch, PeriodicMotion, Transition, TranslationTrack},
    scroll::{ScrollAxes, ScrollPolicy},
    style::{
        CompiledStyle, Direction, FontSize, Inherited, LayoutStyle, LineHeight, Ring, Shadows, State, StyleCondition, StyleProp, Tracking,
        Transform3D, UserSelect, Visual,
    },
    text::{TextAlign, TextStyle, Wrap},
    theme::{
        Breakpoint, ColorScheme, ColorToken, ColorValue, Family, Fill, Font, Gradient, Material, ResponsiveBreakpoint, TextScale, Theme,
    },
};
use radii::radius;
use smallvec::SmallVec;

/// Visual properties with colors still as tokens (lengths are already in pixels).
#[derive(Clone, Copy)]
struct Unresolved {
    background: Option<Fill>,
    interaction_fill: Option<ColorToken>,
    material: Option<Material>,
    scroll_edges: u8,
    text: ColorValue,
    border: ColorValue,
    ring_width: f32,
    ring_offset: f32,
    ring_color: Option<ColorValue>,
    radius: [f32; 4],
    parent_corner_radius: Option<f32>,
    z_index: i32,
    direction: Direction,
    text_scale: f32,
    font_size: FontSize,
    line_height: Option<LineHeight>,
    font_weight: u16,
    family: Family,
    italic: bool,
    underline: bool,
    strike: bool,
    letter_spacing: Option<Tracking>,
    tabular_nums: bool,
    wrap: Wrap,
    align: TextAlign,
    max_lines: Option<u16>,
    opacity: f32,
    transform: Option<Transform3D>,
    pressed_ancestor_scale: Option<[f32; 2]>,
    translation: Option<TranslationTrack>,
    shadow: Shadows,
    pointer_events: Option<bool>,
    scrollbar: crate::model::style::ScrollbarVisibility,
    scroll_policy: Option<ScrollPolicy>,
    user_select: Option<UserSelect>,
    cursor: Option<CursorStyle>,
    animation: Animation,
    layout_animation: Animation,
    transition: Option<Transition>,
    matched_geometry: Option<GeometryMatch>,
    periodic_motion: Option<PeriodicMotion>,
}

impl Unresolved {
    /// Starts from what the parent passes down.
    fn new(from: &Inherited) -> Self {
        Unresolved {
            background: None,
            interaction_fill: None,
            material: None,
            scroll_edges: 0,
            text: from.text,
            border: ColorValue::Token(ColorToken::Border),
            ring_width: 0.0,
            ring_offset: 0.0,
            ring_color: None,
            radius: [0.0; 4],
            parent_corner_radius: from.corner_radius,
            z_index: 0,
            direction: from.direction,
            text_scale: from.text_scale,
            font_size: from.font_size,
            line_height: from.line_height,
            font_weight: from.font_weight,
            family: from.family,
            italic: from.italic,
            underline: from.underline,
            strike: from.strike,
            letter_spacing: from.letter_spacing,
            tabular_nums: from.tabular_nums,
            wrap: from.wrap,
            align: from.align,
            max_lines: from.max_lines,
            opacity: 1.0,
            transform: None,
            pressed_ancestor_scale: None,
            translation: None,
            shadow: Shadows::None,
            pointer_events: None,
            scrollbar: Default::default(),
            scroll_policy: None,
            user_select: None,
            cursor: None,
            animation: from.animation,
            layout_animation: from.layout_animation,
            transition: None,
            matched_geometry: None,
            periodic_motion: None,
        }
    }

    /// What this node passes down to its children.
    fn inherited(&self, letter_spacing: f32, child_radius: Option<f32>) -> Inherited {
        Inherited {
            corner_radius: child_radius,
            direction: self.direction,
            text_scale: self.text_scale,
            text: self.text,
            font_size: self.font_size,
            line_height: self.line_height,
            font_weight: self.font_weight,
            family: self.family,
            italic: self.italic,
            underline: self.underline,
            strike: self.strike,
            letter_spacing: self.letter_spacing.map(|_| Tracking::Px(letter_spacing)),
            tabular_nums: self.tabular_nums,
            wrap: self.wrap,
            align: self.align,
            max_lines: self.max_lines,
            animation: self.animation,
            layout_animation: self.layout_animation,
        }
    }

    /// The visual, and custom tokens the theme lacks (shown as `MISSING`).
    fn resolve(&self, theme: &Theme, layout: &LayoutStyle, missing: &mut Vec<&'static str>) -> (Visual, TextStyle, Inherited) {
        let mut paint = |p: ColorValue| {
            let (c, m) = p.resolve(theme);
            missing.extend(m);
            c
        };
        let scale = match self.font_size {
            FontSize::Token(token) => theme.text_scale_of(token),
            FontSize::Len(length) => length
                .resolve_pixels(theme)
                .map_or_else(|| theme.text_scale_of(Font::Body), |size| TextScale::new(size, size * theme.metrics.line_height)),
        };
        let line_height = match self.line_height {
            Some(LineHeight::Len(length)) => length.resolve_pixels(theme).unwrap_or(scale.line_height),
            Some(LineHeight::Relative(ratio)) => ratio * scale.size,
            None => scale.line_height,
        };
        let (background, gradient) = match self.interaction_fill.map(|color| Fill::Solid(color.into())).or(self.background) {
            None => (self.material.map(|token| token.resolve(theme, false, 0.0, false).fallback), None),
            Some(Fill::Solid(p)) => (Some(paint(p)), None),
            Some(Fill::Linear(g)) => {
                let from = (paint(g.from.color), g.from.percentage);
                let to = (paint(g.to.color), g.to.percentage);
                (None, Some(Gradient { angle: g.angle, from, to, space: g.space }))
            }
        };
        let text = paint(self.text);
        let ring = (self.ring_width > 0.0 && (self.ring_width + self.ring_offset).is_finite()).then(|| Ring {
            width: self.ring_width,
            offset: self.ring_offset,
            color: self.ring_color.map_or(text, &mut paint),
        });
        let letter_spacing = match self.letter_spacing {
            Some(Tracking::Px(px)) => px,
            Some(Tracking::Em(em)) => em * scale.size,
            None => scale.tracking_pixels(),
        };
        let letter_spacing = if letter_spacing.is_finite() { letter_spacing } else { 0.0 };
        let typography = TextStyle {
            direction: self.direction,
            text_scale: self.text_scale,
            font_size: scale.size * self.text_scale,
            line_height: line_height * self.text_scale,
            weight: self.font_weight,
            family: theme.family(self.family),
            italic: self.italic,
            underline: self.underline,
            strike: self.strike,
            letter_spacing: letter_spacing * self.text_scale,
            tabular_nums: self.tabular_nums,
            wrap: self.wrap,
            align: self.align,
            max_lines: self.max_lines,
        };
        let visual = Visual {
            background,
            gradient,
            material: self.material,
            scroll_edges: self.scroll_edges,
            text,
            border: paint(self.border),
            ring,
            radius: self.radius,
            z_index: self.z_index,
            opacity: self.opacity,
            transform: self.transform,
            pressed_ancestor_scale: self.pressed_ancestor_scale,
            translation: self.translation,
            shadow: self.shadow,
            pointer_events: self.pointer_events,
            scrollbar: self.scrollbar,
            user_select: self.user_select,
            cursor: self.cursor,
            animation: self.animation.scaled(theme.motion.duration_scale),
            layout_animation: self.layout_animation.scaled(theme.motion.duration_scale),
            transition: self.transition.map(|mut transition| {
                transition.insert.animation = transition.insert.animation.scaled(theme.motion.duration_scale);
                transition.remove.animation = transition.remove.animation.scaled(theme.motion.duration_scale);
                transition
            }),
            periodic_motion: self.periodic_motion,
            matched_geometry: self.matched_geometry,
        };
        let child_radius = radii::child_radius(self.radius, self.parent_corner_radius, layout.padding, theme.min_control_radius());
        (visual, typography, self.inherited(letter_spacing, child_radius))
    }
}

/// Resolves declarations using a single theme and viewport context.
pub struct StyleResolver<'a> {
    theme: &'a Theme,
    breakpoint: Breakpoint,
    responsive_breakpoint: Option<ResponsiveBreakpoint>,
    touch: bool,
    inactive_window: bool,
    scale: f32,
    reduced_motion: bool,
    reduced_transparency: bool,
}

pub struct StyleResolution {
    pub layout: LayoutStyle,
    pub visual: Visual,
    pub text: TextStyle,
    pub inherited: Inherited,
    pub scroll_policy: Option<ScrollPolicy>,
    pub missing_tokens: Vec<&'static str>,
}

struct Declarations<'a> {
    base: &'a [StyleProp],
    overrides: &'a [(StyleCondition, Vec<StyleProp>)],
    preset: Option<&'static CompiledStyle>,
}

impl<'a> StyleResolver<'a> {
    pub fn new(theme: &'a Theme, breakpoint: Breakpoint, responsive_breakpoint: Option<ResponsiveBreakpoint>, touch: bool) -> Self {
        Self {
            theme,
            breakpoint,
            responsive_breakpoint,
            touch,
            scale: 1.0,
            inactive_window: false,
            reduced_motion: false,
            reduced_transparency: false,
        }
    }

    pub(crate) fn window_active(mut self, active: bool) -> Self {
        self.inactive_window = !active;
        self
    }

    /// Uses the viewport's physical pixels per logical pixel when resolving hairlines.
    pub fn with_scale(mut self, scale: f32) -> Self {
        self.scale = scale;
        self
    }

    pub(crate) fn preferences(mut self, reduced_motion: bool, reduced_transparency: bool) -> Self {
        self.reduced_motion = reduced_motion;
        self.reduced_transparency = reduced_transparency;
        self
    }

    pub fn initial(theme: &Theme) -> (Inherited, Visual, TextStyle) {
        let inherited = Inherited::root();
        let (visual, text, _) = Self::initial_values(theme, &inherited, &mut Vec::new());
        (inherited, visual, text)
    }

    pub(crate) fn initial_values(theme: &Theme, inherited: &Inherited, missing: &mut Vec<&'static str>) -> (Visual, TextStyle, Inherited) {
        Unresolved::new(inherited).resolve(theme, &LayoutStyle::default(), missing)
    }

    /// Repeated declarations apply in authored order within each precedence level.
    pub fn resolve(
        &self,
        layout: LayoutStyle,
        from: &Inherited,
        base: &[StyleProp],
        overrides: &[(StyleCondition, Vec<StyleProp>)],
        state: State,
        group_hovered: impl Fn(&str) -> bool,
    ) -> StyleResolution {
        self.resolve_cascade(layout, from, Declarations { base, overrides, preset: None }, state, group_hovered)
    }

    pub(crate) fn resolve_authored(
        &self,
        from: &Inherited,
        style: &crate::tree::tables::AuthoredStyle,
        state: State,
        group_hovered: impl Fn(&str) -> bool,
    ) -> StyleResolution {
        let declarations = Declarations { base: &style.base, overrides: &style.overrides, preset: style.compiled };
        self.resolve_cascade(LayoutStyle::default(), from, declarations, state, group_hovered)
    }

    fn resolve_cascade<'p>(
        &self,
        mut layout: LayoutStyle,
        from: &Inherited,
        declarations: Declarations<'p>,
        state: State,
        group_hovered: impl Fn(&str) -> bool,
    ) -> StyleResolution {
        let Declarations { base, overrides, preset } = declarations;
        let mut visual = Unresolved::new(from);
        let mut inline = SmallVec::new();
        let mut scroll_axes_authored = false;
        let mut apply_props = |props: &'p [StyleProp]| {
            for prop in props {
                if self.reduced_motion && matches!(prop, StyleProp::PressScale(_)) {
                    continue;
                }
                scroll_axes_authored |= matches!(prop, StyleProp::ScrollPolicy(_) | StyleProp::StaticScrollPolicy(_));
                props::apply(prop, &mut layout, &mut visual, &mut inline, self);
            }
        };
        let static_overrides = preset.map_or(&[][..], |style| style.overrides);
        if let Some(preset) = preset {
            for props in [preset.layout, preset.visual, preset.text] {
                apply_props(props);
            }
        }
        apply_props(base);
        let declarations = || {
            static_overrides
                .iter()
                .map(|&(when, props)| (when, props))
                .chain(overrides.iter().map(|(when, props)| (*when, props.as_slice())))
        };
        let apply_when = |when| {
            for (_, props) in declarations().filter(|(condition, _)| *condition == when) {
                apply_props(props);
            }
        };
        self.apply_conditions(state, apply_when);
        for (when, props) in declarations() {
            if let StyleCondition::GroupHover(group) = when
                && group_hovered(group)
            {
                apply_props(props);
            }
        }
        if visual.direction == Direction::Inherit {
            visual.direction = from.direction;
        }
        for &prop in &inline {
            props::apply_inline(prop, visual.direction == Direction::Rtl, &mut layout, self);
        }
        if let Some(mut policy) = visual.scroll_policy {
            if scroll_axes_authored {
                use crate::model::style::Overflow;
                let overflow = |enabled: bool, authored: Overflow| {
                    if !enabled {
                        Overflow::Hidden
                    } else if authored.scrolls() {
                        authored
                    } else {
                        Overflow::Scroll
                    }
                };
                layout.overflow_x = overflow(policy.axes.allows_x(), layout.overflow_x);
                layout.overflow_y = overflow(policy.axes.allows_y(), layout.overflow_y);
            } else {
                policy.axes = scroll_axes(&layout).unwrap_or_default();
                visual.scroll_policy = Some(policy);
            }
        }
        let mut missing_tokens = Vec::new();
        let scroll_policy = visual.scroll_policy;
        let (visual, text, inherited) = visual.resolve(self.theme, &layout, &mut missing_tokens);
        StyleResolution { layout, visual, text, inherited, scroll_policy, missing_tokens }
    }
}

pub(crate) fn scroll_axes(layout: &LayoutStyle) -> Option<ScrollAxes> {
    match (layout.overflow_x.scrolls(), layout.overflow_y.scrolls()) {
        (true, false) => Some(ScrollAxes::X),
        (false, true) => Some(ScrollAxes::Y),
        (true, true) => Some(ScrollAxes::Both),
        (false, false) => None,
    }
}

#[cfg(test)]
mod resolver_tests;
