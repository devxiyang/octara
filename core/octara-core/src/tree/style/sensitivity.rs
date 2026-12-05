use crate::model::style::{CompiledStyle, Length, State, StyleCondition, StyleProp};
use crate::model::theme::{Breakpoint, ColorToken, ColorValue, ResponsiveBreakpoint, Theme};

use crate::tree::tables::AuthoredStyle;

// Dedicated ranges keep unrelated events (especially hover and the default text and
// border colors) from colliding. Custom colors and hover groups each share a conservative bit.
pub(crate) const SCHEME: u64 = 1 << 58;
pub(crate) const TOUCH: u64 = 1 << 13;
pub(crate) const METRICS: u64 = 1 << 24;
pub(crate) const PATCH: u64 = 1 << 25;
pub(crate) const PROJECTION: u64 = 1 << 26;
pub(crate) const MONO_FONT: u64 = 1 << 56;
pub(crate) const PREFERENCES: u64 = 1 << 57;
pub(crate) const TERMINAL: u64 = 1 << 59;
pub(crate) const WINDOW_ACTIVE: u64 = 1 << 60;
pub(crate) const GROUP_MASK: u64 = 1 << 62;
const CUSTOM_COLOR: u64 = 1 << 61;
const TOKEN_START: u32 = 27;
pub(crate) const HAIRLINE: u64 = 1 << 63;
const BORDER_INDEX: usize = ColorToken::Border.builtin_index().unwrap() as usize;
const _: () = assert!(
    matches!(ColorToken::BUILTIN[BORDER_INDEX], ColorToken::Border)
        && TOKEN_START as usize + ColorToken::BUILTIN.len() <= MONO_FONT.trailing_zeros() as usize
);
const _: () = assert!((State::all().bits() as u64) < TOUCH);
pub(crate) const DEFAULT: u64 = METRICS | (1 << (TOKEN_START as usize + BORDER_INDEX));

pub(crate) fn state(state: State) -> u64 {
    u64::from(state.bits() & State::all().bits())
}

fn screen(breakpoint: Breakpoint) -> u64 {
    1 << (14 + breakpoint as u8)
}

fn responsive(breakpoint: ResponsiveBreakpoint) -> u64 {
    1 << (19 + breakpoint as u8)
}

pub(crate) fn group(_name: &str) -> u64 {
    GROUP_MASK
}

pub(crate) fn token(token: ColorToken) -> u64 {
    match token.builtin_index() {
        Some(index) => 1 << (TOKEN_START + u32::from(index)),
        None => CUSTOM_COLOR,
    }
}

pub(crate) fn color(value: ColorValue) -> u64 {
    match value {
        ColorValue::Token(base) | ColorValue::Alpha { base, .. } => token(base),
        ColorValue::Mix { a, b, .. } | ColorValue::MixAlpha { a, b, .. } => token(a) | token(b),
        ColorValue::Color(_) => 0,
    }
}

fn props(props: &[StyleProp]) -> u64 {
    props.iter().fold(0, |mask, prop| {
        mask | if let Some((_, value)) = prop.color() {
            color(value)
        } else if let Some(gradient) = prop.gradient() {
            color(gradient.from.color) | color(gradient.to.color)
        } else {
            use StyleProp::*;
            match prop {
                Gap(Length::Hairline)
                | GapX(Length::Hairline)
                | GapY(Length::Hairline)
                | PaddingTop(Length::Hairline)
                | PaddingRight(Length::Hairline)
                | PaddingBottom(Length::Hairline)
                | PaddingLeft(Length::Hairline)
                | PaddingStart(Length::Hairline)
                | PaddingEnd(Length::Hairline)
                | Width(Length::Hairline)
                | Height(Length::Hairline)
                | MinWidth(Length::Hairline)
                | MinHeight(Length::Hairline)
                | MaxWidth(Length::Hairline)
                | MaxHeight(Length::Hairline)
                | Basis(Length::Hairline)
                | Top(Length::Hairline)
                | Right(Length::Hairline)
                | Bottom(Length::Hairline)
                | Left(Length::Hairline)
                | InsetStart(Length::Hairline)
                | InsetEnd(Length::Hairline)
                | BorderTop(Length::Hairline)
                | BorderRight(Length::Hairline)
                | BorderBottom(Length::Hairline)
                | BorderLeft(Length::Hairline)
                | BorderStart(Length::Hairline)
                | BorderEnd(Length::Hairline)
                | RingWidth(Length::Hairline)
                | RingOffset(Length::Hairline)
                | FontSize(crate::model::style::FontSize::Len(Length::Hairline))
                | LineHeight(crate::model::style::LineHeight::Len(Length::Hairline)) => HAIRLINE,
                StyleProp::OverflowX(overflow) | StyleProp::OverflowY(overflow) if overflow.scrolls() => token(ColorToken::LabelTertiary),
                StyleProp::ScrollPolicy(_) | StyleProp::StaticScrollPolicy(_) => token(ColorToken::LabelTertiary),
                StyleProp::Animation(_) | StyleProp::LayoutAnimation(_) | StyleProp::Transition(_) => METRICS,
                StyleProp::PressScale(_) => METRICS | PREFERENCES,
                // Both the scheme and theme-configured rim colors are resolved during painting.
                StyleProp::Elevation(Some(_)) => PROJECTION,
                StyleProp::Material(_) => {
                    PREFERENCES | SCHEME | token(ColorToken::Canvas) | token(ColorToken::Surface) | token(ColorToken::Elevated)
                }
                _ => 0,
            }
        }
    })
}

fn condition(when: StyleCondition) -> u64 {
    match when {
        StyleCondition::Light | StyleCondition::Dark => SCHEME,
        StyleCondition::GroupHover(name) => group(name),
        StyleCondition::State(flags) => state(flags),
        StyleCondition::Screen(breakpoint) => screen(breakpoint),
        StyleCondition::Responsive(breakpoint) => responsive(breakpoint),
        StyleCondition::Touch | StyleCondition::Pointer => TOUCH,
        StyleCondition::Terminal | StyleCondition::TerminalLogicalPixels => TERMINAL,
        StyleCondition::InactiveWindow => WINDOW_ACTIVE,
        StyleCondition::InactiveState(flags) => WINDOW_ACTIVE | state(flags),
        StyleCondition::ReducedMotion | StyleCondition::ReducedTransparency => PREFERENCES,
    }
}

pub(crate) fn authored(style: &AuthoredStyle) -> u64 {
    style.overrides.iter().fold(props(&style.base), |mask, (when, declarations)| mask | condition(*when) | props(declarations))
}

pub(super) fn preset(style: &CompiledStyle) -> u64 {
    style.overrides.iter().fold(props(style.layout) | props(style.visual) | props(style.text), |mask, (when, declarations)| {
        mask | condition(*when) | props(declarations)
    })
}

pub(crate) fn viewport(
    old: (Breakpoint, Option<ResponsiveBreakpoint>, bool),
    new: (Breakpoint, Option<ResponsiveBreakpoint>, bool),
) -> u64 {
    let mut changed = if old.2 != new.2 { TOUCH } else { 0 };
    for breakpoint in Breakpoint::ALL {
        if (breakpoint <= old.0) != (breakpoint <= new.0) {
            changed |= screen(breakpoint);
        }
    }
    for breakpoint in ResponsiveBreakpoint::ALL {
        if (Some(breakpoint) <= old.1) != (Some(breakpoint) <= new.1) {
            changed |= responsive(breakpoint);
        }
    }
    changed
}

pub(crate) fn theme(old: &Theme, new: &Theme) -> u64 {
    if old == new {
        return 0;
    }
    let mut changed = PATCH | PROJECTION;
    if old.scheme != new.scheme {
        changed |= SCHEME;
    }
    if old.terminal_cell_size() != new.terminal_cell_size() {
        changed |= TERMINAL;
    }
    if old.typography.mono != new.typography.mono {
        changed |= MONO_FONT;
    }
    if !old.same_effect_tokens(new) {
        changed |= PREFERENCES;
    }
    if !old.same_metrics(new) {
        changed |= METRICS;
    }
    for token_key in ColorToken::BUILTIN.into_iter().chain(old.custom_color_names().chain(new.custom_color_names()).map(ColorToken::Custom))
    {
        if old.try_get(token_key) != new.try_get(token_key) {
            changed |= token(token_key);
        }
    }
    changed
}
