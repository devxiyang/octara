//! Style resolution for authored declarations, inherited values, and viewport state.

mod compiled;
mod intern;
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
    geometry::Size,
    input::CursorStyle,
    motion::{Animation, GeometryMatch, PeriodicMotion, Transition, TranslationTrack},
    scroll::{ScrollAxes, ScrollPolicy},
    style::{
        ColorTarget, CompiledStyle, Direction, FontSize, Inherited, LayoutStyle, Length, LineHeight, Radius, Ring, Shadows, State,
        StyleCondition, StyleProp, Tracking, Transform3D, UserSelect, Visual,
    },
    text::{TextAlign, TextStyle, Wrap},
    theme::{
        Breakpoint, ColorScheme, ColorToken, ColorValue, Family, Fill, Font, Gradient, Material, ResponsiveBreakpoint, TextScale, Theme,
    },
};
use smallvec::SmallVec;

fn apply<'a>(
    prop: &'a StyleProp,
    layout: &mut LayoutStyle,
    visual: &mut Unresolved,
    inline: &mut SmallVec<[&'a StyleProp; 8]>,
    theme: &Theme,
) {
    match prop {
        StyleProp::Display(d) => layout.display = *d,
        StyleProp::Divider => layout.divider = true,
        StyleProp::ScrollEdge(edge, effect) => {
            let bit = 1 << *edge as u8;
            match effect {
                crate::model::scroll::ScrollEdge::None => visual.scroll_edges &= !bit,
                crate::model::scroll::ScrollEdge::Soft => visual.scroll_edges |= bit,
            }
        }
        StyleProp::Direction(d) => layout.flex_direction = *d,
        StyleProp::TextDirection(d) => visual.direction = *d,
        StyleProp::FlexWrap(w) => layout.flex_wrap = *w,
        StyleProp::AlignItems(a) => layout.align_items = *a,
        StyleProp::AlignSelf(a) => layout.align_self = *a,
        StyleProp::Justify(j) => layout.justify_content = *j,
        StyleProp::Gap(g) => {
            let gap = g.resolved(theme).unwrap_or_default();
            layout.gap = Size { width: gap, height: gap };
        }
        StyleProp::GapX(g) => layout.gap.width = g.resolved(theme).unwrap_or_default(),
        StyleProp::GapY(g) => layout.gap.height = g.resolved(theme).unwrap_or_default(),
        StyleProp::PaddingTop(p) => layout.padding.top = p.resolved(theme).unwrap_or_default(),
        StyleProp::PaddingBottom(p) => layout.padding.bottom = p.resolved(theme).unwrap_or_default(),
        StyleProp::Width(d) => layout.size.width = d.resolved(theme),
        StyleProp::Height(d) => layout.size.height = d.resolved(theme),
        StyleProp::MinWidth(d) => layout.min_size.width = d.resolved(theme),
        StyleProp::MinHeight(d) => layout.min_size.height = d.resolved(theme),
        StyleProp::MaxWidth(d) => layout.max_size.width = d.resolved(theme),
        StyleProp::MaxHeight(d) => layout.max_size.height = d.resolved(theme),
        StyleProp::Basis(d) => layout.flex_basis = d.resolved(theme),
        StyleProp::AspectRatio(r) => layout.aspect_ratio = *r,
        StyleProp::Position(p) => layout.position = *p,
        StyleProp::Contain(value) => layout.contain = *value,
        StyleProp::GridColumns(n) => layout.grid_columns = *n,
        StyleProp::GridRows(n) => layout.grid_rows = *n,
        StyleProp::ColStart(p) => layout.grid_column.start = *p,
        StyleProp::ColEnd(p) => layout.grid_column.end = *p,
        StyleProp::RowStart(p) => layout.grid_row.start = *p,
        StyleProp::RowEnd(p) => layout.grid_row.end = *p,
        StyleProp::OverflowX(o) => layout.overflow_x = *o,
        StyleProp::OverflowY(o) => layout.overflow_y = *o,
        StyleProp::ScrollPolicy(policy) => visual.scroll_policy = Some(**policy),
        StyleProp::StaticScrollPolicy(policy) => visual.scroll_policy = Some(**policy),
        StyleProp::ScrollAnchor(anchor) => visual.scroll_policy.get_or_insert_default().anchor = *anchor,
        StyleProp::Scrollbar(visibility) => visual.scrollbar = *visibility,
        StyleProp::Top(d) => layout.inset.top = d.resolved(theme),
        StyleProp::Bottom(d) => layout.inset.bottom = d.resolved(theme),
        StyleProp::Grow(g) => layout.flex_grow = *g,
        StyleProp::Shrink(s) => layout.flex_shrink = *s,
        StyleProp::BorderTop(w) => layout.border.top = w.resolved(theme).unwrap_or_default(),
        StyleProp::BorderBottom(w) => layout.border.bottom = w.resolved(theme).unwrap_or_default(),
        StyleProp::PaddingLeft(_)
        | StyleProp::PaddingRight(_)
        | StyleProp::PaddingStart(_)
        | StyleProp::PaddingEnd(_)
        | StyleProp::Left(_)
        | StyleProp::Right(_)
        | StyleProp::InsetStart(_)
        | StyleProp::InsetEnd(_)
        | StyleProp::BorderLeft(_)
        | StyleProp::BorderRight(_)
        | StyleProp::BorderStart(_)
        | StyleProp::BorderEnd(_) => inline.push(prop),
        StyleProp::InlineColor(..) | StyleProp::Color(..) | StyleProp::StaticColor(..) => {
            if let Some((target, color)) = prop.color() {
                match target {
                    ColorTarget::Background => visual.background = Some(Fill::Solid(color)),
                    ColorTarget::Text => visual.text = color,
                    ColorTarget::Border => visual.border = color,
                    ColorTarget::Ring => visual.ring_color = Some(color),
                }
            }
        }
        StyleProp::Gradient(_) | StyleProp::StaticGradient(_) => visual.background = prop.gradient().map(Fill::Linear),
        StyleProp::ClearBackground => visual.background = None,
        StyleProp::InteractionFill(color) => visual.interaction_fill = Some(**color),
        StyleProp::Material(token) => visual.material = Some(*token),
        StyleProp::RingWidth(w) => visual.ring_width = nonnegative_px(*w, theme),
        StyleProp::RingOffset(o) => visual.ring_offset = nonnegative_px(*o, theme),
        StyleProp::RadiusTopLeft(r) => visual.radius[0] = radius(*r, theme, visual.parent_corner_radius),
        StyleProp::RadiusTopRight(r) => visual.radius[1] = radius(*r, theme, visual.parent_corner_radius),
        StyleProp::RadiusBottomRight(r) => visual.radius[2] = radius(*r, theme, visual.parent_corner_radius),
        StyleProp::RadiusBottomLeft(r) => visual.radius[3] = radius(*r, theme, visual.parent_corner_radius),
        StyleProp::ZIndex(index) => visual.z_index = *index,
        StyleProp::FontSize(FontSize::Len(n)) if n.resolve_pixels(theme).is_none() => {}
        StyleProp::FontSize(size) => visual.font_size = *size,
        StyleProp::LineHeight(h) => visual.line_height = Some(*h),
        StyleProp::FontWeight(w) => visual.font_weight = *w,
        StyleProp::FontSans => visual.family = Family::Sans,
        StyleProp::FontMono => visual.family = Family::Mono,
        StyleProp::FontFamily(f) => visual.family = **f,
        StyleProp::StaticFontFamily(f) => visual.family = **f,
        StyleProp::Italic(italic) => visual.italic = *italic,
        StyleProp::Underline(underline) => visual.underline = *underline,
        StyleProp::Strike(strike) => visual.strike = *strike,
        StyleProp::LetterSpacing(px) => visual.letter_spacing = Some(Tracking::Px(*px)),
        StyleProp::LetterSpacingEm(em) => visual.letter_spacing = Some(Tracking::Em(*em)),
        StyleProp::TabularNums(tabular_nums) => visual.tabular_nums = *tabular_nums,
        StyleProp::TextWrap(w) => visual.wrap = *w,
        StyleProp::MaxLines(n) => visual.max_lines = *n,
        StyleProp::TextAlign(a) => visual.align = *a,
        StyleProp::Opacity(o) => visual.opacity = *o,
        StyleProp::Transform3D(transform) => visual.transform = transform.as_deref().copied(),
        StyleProp::StaticTransform3D(transform) => visual.transform = Some(**transform),
        StyleProp::PressedAncestorScale(value) => {
            visual.pressed_ancestor_scale = value.iter().all(|value| value.is_finite() && *value > 0.0).then_some(*value);
        }
        StyleProp::PressScale(factor) => {
            let factor = factor.unwrap_or(theme.motion.press_scale);
            if factor.is_finite() && factor > 0.0 {
                visual.transform.get_or_insert_default().scale = [factor, factor, 1.0];
            }
        }
        StyleProp::Scale(factor) => visual.transform.get_or_insert_default().scale = [*factor, *factor, 1.0],
        StyleProp::Offset([x, y]) => visual.transform.get_or_insert_default().translation = [*x, *y, 0.0],
        StyleProp::Rotation(degrees) => visual.transform.get_or_insert_default().rotation[2] = *degrees,
        StyleProp::TranslationTrack(track) => visual.translation = track.as_deref().copied(),
        StyleProp::StaticTranslationTrack(track) => visual.translation = Some(**track),
        StyleProp::Elevation(token) => visual.shadow = token.map_or(Shadows::None, Shadows::Token),
        StyleProp::Shadow(shadows) => visual.shadow = Shadows::Custom(**shadows),
        StyleProp::StaticShadow(shadows) => visual.shadow = Shadows::Custom(**shadows),
        StyleProp::PointerEvents(enabled) => visual.pointer_events = Some(*enabled),
        StyleProp::UserSelect(selection) => visual.user_select = Some(*selection),
        StyleProp::Cursor(cursor) => visual.cursor = Some(*cursor),
        StyleProp::Animation(animation) => visual.animation = *animation,
        StyleProp::LayoutAnimation(animation) => visual.layout_animation = *animation,
        StyleProp::MatchedGeometry(key) => visual.matched_geometry = Some(**key),
        StyleProp::Transition(transition) => visual.transition = Some(**transition),
        StyleProp::PeriodicMotion(periodic) => visual.periodic_motion = Some(**periodic),
    }
}

// Logical and physical declarations share edge slots once the cascade has chosen a direction.
fn apply_inline(prop: &StyleProp, rtl: bool, layout: &mut LayoutStyle, theme: &Theme) {
    use StyleProp::*;
    match (prop, rtl) {
        (PaddingLeft(p), _) | (PaddingStart(p), false) | (PaddingEnd(p), true) => {
            layout.padding.left = p.resolved(theme).unwrap_or_default();
        }
        (PaddingRight(p), _) | (PaddingEnd(p), false) | (PaddingStart(p), true) => {
            layout.padding.right = p.resolved(theme).unwrap_or_default();
        }
        (Left(d), _) | (InsetStart(d), false) | (InsetEnd(d), true) => layout.inset.left = d.resolved(theme),
        (Right(d), _) | (InsetEnd(d), false) | (InsetStart(d), true) => layout.inset.right = d.resolved(theme),
        (BorderLeft(w), _) | (BorderStart(w), false) | (BorderEnd(w), true) => {
            layout.border.left = w.resolved(theme).unwrap_or_default();
        }
        (BorderRight(w), _) | (BorderEnd(w), false) | (BorderStart(w), true) => {
            layout.border.right = w.resolved(theme).unwrap_or_default();
        }
        _ => unreachable!("only inline edges are deferred"),
    }
}

fn nonnegative_px(length: Length, theme: &Theme) -> f32 {
    length.resolve_pixels(theme).filter(|value| value.is_finite()).unwrap_or_default().max(0.0)
}

fn radius(radius: Radius, theme: &Theme, parent: Option<f32>) -> f32 {
    match radius {
        Radius::Px(pixels) => pixels.max(0.0),
        Radius::Token(token) => theme.radius_of(token).max(0.0),
        Radius::Full => f32::INFINITY,
        Radius::Concentric => match parent {
            Some(radius) if radius.is_finite() => radius.max(theme.radius_of(crate::model::theme::RadiusToken::Small)),
            Some(capsule) => capsule,
            None => theme.concentric_radius(),
        },
    }
}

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
        (visual, typography, self.inherited(letter_spacing, radii::child_radius(self.radius, self.parent_corner_radius, layout.padding)))
    }
}

/// Resolves declarations using a single theme and viewport context.
pub struct StyleResolver<'a> {
    theme: &'a Theme,
    breakpoint: Breakpoint,
    responsive_breakpoint: Option<ResponsiveBreakpoint>,
    touch: bool,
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
        Self { theme, breakpoint, responsive_breakpoint, touch, reduced_motion: false, reduced_transparency: false }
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
                apply(prop, &mut layout, &mut visual, &mut inline, self.theme);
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
        let mut apply_when = |when| {
            for (_, props) in declarations().filter(|(condition, _)| *condition == when) {
                apply_props(props);
            }
        };
        for breakpoint in Breakpoint::ALL.into_iter().filter(|breakpoint| *breakpoint <= self.breakpoint) {
            apply_when(StyleCondition::Screen(breakpoint));
        }
        if let Some(max) = self.responsive_breakpoint {
            for breakpoint in ResponsiveBreakpoint::ALL.into_iter().take_while(|breakpoint| *breakpoint <= max) {
                apply_when(StyleCondition::Responsive(breakpoint));
            }
        }
        if self.touch {
            apply_when(StyleCondition::Touch);
        }
        apply_when(match self.theme.scheme {
            ColorScheme::Light => StyleCondition::Light,
            ColorScheme::Dark => StyleCondition::Dark,
        });
        for flag in state.iter() {
            apply_when(StyleCondition::State(flag));
        }
        if self.reduced_motion {
            apply_when(StyleCondition::ReducedMotion);
        }
        if self.reduced_transparency {
            apply_when(StyleCondition::ReducedTransparency);
        }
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
            apply_inline(prop, visual.direction == Direction::Rtl, &mut layout, self.theme);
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
