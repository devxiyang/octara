//! Style resolution for authored declarations, inherited values, and viewport state.

mod compiled;
mod intern;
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
    motion::{Motion, TranslationTrack},
    scroll::{ScrollAxes, ScrollPolicy},
    style::{
        ColorTarget, CompiledStyle, Direction, FontSize, Inherited, LayoutStyle, Length, LineHeight, Radius, Ring, Shadows, State,
        StyleProp, Tracking, Transform3D, UserSelect, Visual, When,
    },
    text::{TextAlign, TextStyle, Wrap},
    theme::{
        Breakpoint, ColorScheme, ColorToken, ColorValue, Family, Fill, FontSizeToken, Gradient, MaterialToken, ResponsiveBreakpoint,
        TextScale, Theme,
    },
};
use smallvec::SmallVec;

fn apply<'a>(
    prop: &'a StyleProp,
    layout: &mut LayoutStyle,
    visual: &mut Unresolved,
    inline: &mut SmallVec<[&'a StyleProp; 8]>,
    theme: &Theme,
    reduced_motion: bool,
) {
    match prop {
        StyleProp::Display(d) => layout.display = *d,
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
        StyleProp::MarginTop(m) => layout.margin.top = m.resolved(theme),
        StyleProp::MarginBottom(m) => layout.margin.bottom = m.resolved(theme),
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
        StyleProp::GridCols(n) => layout.grid_columns = *n,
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
        | StyleProp::MarginLeft(_)
        | StyleProp::MarginRight(_)
        | StyleProp::MarginStart(_)
        | StyleProp::MarginEnd(_)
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
        StyleProp::Material(token) => visual.material = Some(*token),
        StyleProp::RingWidth(w) => visual.ring_width = nonnegative_px(*w, theme),
        StyleProp::RingOffset(o) => visual.ring_offset = nonnegative_px(*o, theme),
        StyleProp::RadiusTopLeft(r) => visual.radius[0] = radius(*r, theme),
        StyleProp::RadiusTopRight(r) => visual.radius[1] = radius(*r, theme),
        StyleProp::RadiusBottomRight(r) => visual.radius[2] = radius(*r, theme),
        StyleProp::RadiusBottomLeft(r) => visual.radius[3] = radius(*r, theme),
        StyleProp::ZIndex(index) => visual.z_index = *index,
        StyleProp::FontSize(FontSize::Len(n)) if n.px(theme).is_none() => {}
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
        StyleProp::TranslateX(length) => {
            visual.transform.get_or_insert_default().translation[0] =
                length.px(theme).filter(|value| value.is_finite()).unwrap_or_default();
        }
        StyleProp::TranslationTrack(track) => visual.translation = track.as_deref().copied(),
        StyleProp::StaticTranslationTrack(track) => visual.translation = Some(**track),
        StyleProp::ShadowToken(token) => visual.shadow = token.map_or(Shadows::None, Shadows::Token),
        StyleProp::Shadow(shadows) => visual.shadow = Shadows::Custom(**shadows),
        StyleProp::StaticShadow(shadows) => visual.shadow = Shadows::Custom(**shadows),
        StyleProp::PointerEvents(enabled) => visual.pointer_events = Some(*enabled),
        StyleProp::UserSelect(selection) => visual.user_select = Some(*selection),
        StyleProp::Cursor(cursor) => visual.cursor = Some(*cursor),
        StyleProp::Motion(m) => visual.motion = **m,
        StyleProp::StaticMotion(m) => visual.motion = **m,
        StyleProp::MotionToken(token) => visual.motion = theme.motion_of(*token, reduced_motion, false),
        StyleProp::ColorMotion(c) => visual.motion.color = *c,
        StyleProp::OpacityMotion(c) => visual.motion.opacity = *c,
        StyleProp::LayoutMotion(c) => visual.motion.layout = *c,
        StyleProp::EnterFrom(transform) => visual.enter_from = transform.iter().all(|value| value.is_finite()).then_some(*transform),
        StyleProp::FlipMode(mode) => visual.motion.flip = *mode,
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
        (MarginLeft(m), _) | (MarginStart(m), false) | (MarginEnd(m), true) => layout.margin.left = m.resolved(theme),
        (MarginRight(m), _) | (MarginEnd(m), false) | (MarginStart(m), true) => layout.margin.right = m.resolved(theme),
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
    length.px(theme).filter(|value| value.is_finite()).unwrap_or_default().max(0.0)
}

fn radius(radius: Radius, theme: &Theme) -> f32 {
    match radius {
        Radius::Px(pixels) => pixels.max(0.0),
        Radius::Token(token) => theme.radius_of(token).max(0.0),
        Radius::Full => f32::INFINITY,
        Radius::Concentric => theme.concentric_radius(),
    }
}

/// Visual properties with colors still as tokens (lengths are already in pixels).
#[derive(Clone, Copy)]
struct Unresolved {
    background: Option<Fill>,
    material: Option<MaterialToken>,
    text: ColorValue,
    border: ColorValue,
    ring_width: f32,
    ring_offset: f32,
    ring_color: Option<ColorValue>,
    radius: [f32; 4],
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
    translation: Option<TranslationTrack>,
    shadow: Shadows,
    pointer_events: Option<bool>,
    scrollbar: crate::model::style::ScrollbarVisibility,
    scroll_policy: Option<ScrollPolicy>,
    user_select: Option<UserSelect>,
    cursor: Option<CursorStyle>,
    motion: Motion,
    enter_from: Option<[f32; 3]>,
}

impl Unresolved {
    /// Starts from what the parent passes down.
    fn new(from: &Inherited) -> Self {
        Unresolved {
            background: None,
            material: None,
            text: from.text,
            border: ColorValue::Token(ColorToken::Border),
            ring_width: 0.0,
            ring_offset: 0.0,
            ring_color: None,
            radius: [0.0; 4],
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
            translation: None,
            shadow: Shadows::None,
            pointer_events: None,
            scrollbar: Default::default(),
            scroll_policy: None,
            user_select: None,
            cursor: None,
            motion: from.motion,
            enter_from: None,
        }
    }

    /// What this node passes down to its children.
    fn inherited(&self, letter_spacing: f32) -> Inherited {
        Inherited {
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
            motion: self.motion,
        }
    }

    /// The visual, and custom tokens the theme lacks (shown as `MISSING`).
    fn resolve(&self, theme: &Theme, missing: &mut Vec<&'static str>) -> (Visual, TextStyle, Inherited) {
        let mut paint = |p: ColorValue| {
            let (c, m) = p.resolve(theme);
            missing.extend(m);
            c
        };
        let scale = match self.font_size {
            FontSize::Token(token) => theme.text_scale_of(token),
            FontSize::Len(length) => length
                .px(theme)
                .map_or_else(|| theme.text_scale_of(FontSizeToken::Base), |size| TextScale::new(size, size * theme.line_height)),
        };
        let line_height = match self.line_height {
            Some(LineHeight::Len(length)) => length.px(theme).unwrap_or(scale.line_height),
            Some(LineHeight::Relative(ratio)) => ratio * scale.size,
            None => scale.line_height,
        };
        let (background, gradient) = match self.background {
            None => (self.material.map(|token| token.resolve(theme, false, false).fallback), None),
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
            text,
            border: paint(self.border),
            ring,
            radius: self.radius,
            z_index: self.z_index,
            opacity: self.opacity,
            transform: self.transform,
            translation: self.translation,
            shadow: self.shadow,
            pointer_events: self.pointer_events,
            scrollbar: self.scrollbar,
            user_select: self.user_select,
            cursor: self.cursor,
            motion: self.motion,
            enter_from: self.enter_from,
        };
        (visual, typography, self.inherited(letter_spacing))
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
    pub opacity_motion_authored: bool,
    pub scroll_policy: Option<ScrollPolicy>,
    pub missing_tokens: Vec<&'static str>,
}

struct Declarations<'a> {
    base: &'a [StyleProp],
    overrides: &'a [(When, Vec<StyleProp>)],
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
        Unresolved::new(inherited).resolve(theme, missing)
    }

    /// Repeated declarations apply in authored order within each precedence level.
    pub fn resolve(
        &self,
        layout: LayoutStyle,
        from: &Inherited,
        base: &[StyleProp],
        overrides: &[(When, Vec<StyleProp>)],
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
        let mut opacity_motion_authored = false;
        let mut scroll_axes_authored = false;
        let mut apply_props = |props: &'p [StyleProp]| {
            for prop in props {
                opacity_motion_authored |= matches!(
                    prop,
                    StyleProp::Motion(_) | StyleProp::StaticMotion(_) | StyleProp::MotionToken(_) | StyleProp::OpacityMotion(_)
                );
                scroll_axes_authored |= matches!(prop, StyleProp::ScrollPolicy(_) | StyleProp::StaticScrollPolicy(_));
                apply(prop, &mut layout, &mut visual, &mut inline, self.theme, self.reduced_motion);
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
            apply_when(When::Screen(breakpoint));
        }
        if let Some(max) = self.responsive_breakpoint {
            for breakpoint in ResponsiveBreakpoint::ALL.into_iter().take_while(|breakpoint| *breakpoint <= max) {
                apply_when(When::Responsive(breakpoint));
            }
        }
        if self.touch {
            apply_when(When::Touch);
        }
        apply_when(match self.theme.scheme {
            ColorScheme::Light => When::Light,
            ColorScheme::Dark => When::Dark,
        });
        for flag in state.iter() {
            apply_when(When::State(flag));
        }
        if self.reduced_motion {
            apply_when(When::ReducedMotion);
        }
        if self.reduced_transparency {
            apply_when(When::ReducedTransparency);
        }
        for (when, props) in declarations() {
            if let When::GroupHover(group) = when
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
        let (visual, text, inherited) = visual.resolve(self.theme, &mut missing_tokens);
        StyleResolution { layout, visual, text, inherited, opacity_motion_authored, scroll_policy, missing_tokens }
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
