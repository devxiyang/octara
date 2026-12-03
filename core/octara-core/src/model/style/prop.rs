use std::{
    mem::{Discriminant, discriminant},
    sync::Arc,
};

use super::{
    AlignItems, Contain, Direction, Display, FlexDirection, FlexWrap, FontSize, GridPos, JustifyContent, Length, LineHeight, Overflow,
    Position, Radius, ScrollbarVisibility, Shadows, Transform3D, UserSelect,
};
use crate::model::input::CursorStyle;
use crate::model::motion::{Curve, FlipMode, Motion, TranslationTrack};
use crate::model::scroll::ScrollPolicy;
use crate::model::text::{TextAlign, Wrap};
use crate::model::theme::{
    BoxShadow, Color, ColorToken, ColorValue, Family, Fill, LinearGradient, MaterialToken, MotionToken, ShadowToken,
};

/// One authored style property for a node.
#[derive(Clone, PartialEq, Debug)]
pub enum StyleProp {
    Display(Display),
    Direction(FlexDirection),
    TextDirection(Direction),
    FlexWrap(FlexWrap),
    AlignItems(AlignItems),
    AlignSelf(Option<AlignItems>),
    Justify(JustifyContent),
    /// Row and column gap.
    Gap(Length),
    /// Gap between columns (`gap_x`).
    GapX(Length),
    /// Gap between rows (`gap_y`).
    GapY(Length),
    PaddingTop(Length),
    PaddingRight(Length),
    PaddingBottom(Length),
    PaddingLeft(Length),
    PaddingStart(Length),
    PaddingEnd(Length),
    MarginTop(Length),
    MarginRight(Length),
    MarginBottom(Length),
    MarginLeft(Length),
    MarginStart(Length),
    MarginEnd(Length),
    Width(Length),
    Height(Length),
    MinWidth(Length),
    MinHeight(Length),
    MaxWidth(Length),
    MaxHeight(Length),
    Basis(Length),
    AspectRatio(Option<f32>),
    Position(Position),
    Contain(Contain),
    /// `n` equal columns (`grid_cols`).
    GridCols(u16),
    /// `n` equal rows (`grid_rows`).
    GridRows(u16),
    ColStart(GridPos),
    ColEnd(GridPos),
    RowStart(GridPos),
    RowEnd(GridPos),
    /// Horizontal overflow behavior. Scrolling uses overlay scrollbars.
    OverflowX(Overflow),
    OverflowY(Overflow),
    ScrollPolicy(Arc<ScrollPolicy>),
    StaticScrollPolicy(&'static ScrollPolicy),
    /// Overrides only the anchor of the resolved scroll policy.
    ScrollAnchor(crate::model::scroll::ScrollAnchorPolicy),
    Scrollbar(ScrollbarVisibility),
    Top(Length),
    Right(Length),
    Bottom(Length),
    Left(Length),
    InsetStart(Length),
    InsetEnd(Length),
    Grow(f32),
    Shrink(f32),
    BorderTop(Length),
    BorderRight(Length),
    BorderBottom(Length),
    BorderLeft(Length),
    BorderStart(Length),
    BorderEnd(Length),
    InlineColor(ColorTarget, InlineColor),
    Color(ColorTarget, Arc<ColorValue>),
    StaticColor(ColorTarget, &'static ColorValue),
    Gradient(Arc<LinearGradient>),
    StaticGradient(&'static LinearGradient),
    ClearBackground,
    Material(MaterialToken),
    RingWidth(Length),
    RingOffset(Length),
    RadiusTopLeft(Radius),
    RadiusTopRight(Radius),
    RadiusBottomRight(Radius),
    RadiusBottomLeft(Radius),
    ZIndex(i32),
    FontSize(FontSize),
    LineHeight(LineHeight),
    FontWeight(u16),
    FontSans,
    FontMono,
    FontFamily(Arc<Family>),
    StaticFontFamily(&'static Family),
    Italic(bool),
    Underline(bool),
    Strike(bool),
    /// Additional tracking in logical pixels.
    LetterSpacing(f32),
    /// Additional tracking relative to the resolved font size.
    LetterSpacingEm(f32),
    TabularNums(bool),
    TextWrap(Wrap),
    TextAlign(TextAlign),
    MaxLines(Option<u16>),
    Opacity(f32),
    Transform3D(Option<Arc<Transform3D>>),
    StaticTransform3D(&'static Transform3D),
    TranslateX(Length),
    TranslationTrack(Option<Arc<TranslationTrack>>),
    StaticTranslationTrack(&'static TranslationTrack),
    ShadowToken(Option<ShadowToken>),
    Shadow(Arc<[Option<BoxShadow>; 4]>),
    StaticShadow(&'static [Option<BoxShadow>; 4]),
    /// Whether this node can be the direct hit target. Descendants can still be hit.
    PointerEvents(bool),
    UserSelect(UserSelect),
    Cursor(CursorStyle),
    /// How changes move here and below (`motion`).
    Motion(Arc<Motion>),
    StaticMotion(&'static Motion),
    MotionToken(MotionToken),
    ColorMotion(Curve),
    OpacityMotion(Curve),
    LayoutMotion(Curve),
    /// Arrival scale and x/y offset in logical pixels.
    EnterFrom([f32; 3]),
    FlipMode(FlipMode),
}

const _: () = assert!(size_of::<StyleProp>() <= 16);

/// The authored color slot affected by a property.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorTarget {
    Background,
    Text,
    Border,
    Ring,
}

/// A color that fits inline in an authored style property without losing precision.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InlineColor(InlineColorValue);

#[derive(Clone, Copy, Debug, PartialEq)]
enum InlineColorValue {
    Rgba8([u8; 4]),
    Token(u8),
    Alpha { base: u8, alpha: f32 },
    Mix { a: u8, b: u8, weight: f32 },
    MixAlpha { a: u8, b: u8, weight: f32, alpha: f32 },
}

impl InlineColor {
    fn pack(color: ColorValue) -> Option<Self> {
        let packed = match color {
            ColorValue::Color(color) => {
                let [r, g, b, a] = color.to_rgba8().to_u8_array();
                let round_trip = Color::from_rgba8(r, g, b, a);
                if round_trip.components.map(f32::to_bits) != color.components.map(f32::to_bits) {
                    return None;
                }
                InlineColorValue::Rgba8([r, g, b, a])
            }
            ColorValue::Token(token) => InlineColorValue::Token(token.builtin_index()?),
            ColorValue::Alpha { base, alpha } => InlineColorValue::Alpha { base: base.builtin_index()?, alpha },
            ColorValue::Mix { a, b, weight } => InlineColorValue::Mix { a: a.builtin_index()?, b: b.builtin_index()?, weight },
            ColorValue::MixAlpha { a, b, weight, alpha } => {
                InlineColorValue::MixAlpha { a: a.builtin_index()?, b: b.builtin_index()?, weight, alpha }
            }
        };
        Some(Self(packed))
    }

    fn unpack(self) -> ColorValue {
        let token = |index: u8| ColorToken::BUILTIN[usize::from(index)];
        match self.0 {
            InlineColorValue::Rgba8([r, g, b, a]) => ColorValue::Color(Color::from_rgba8(r, g, b, a)),
            InlineColorValue::Token(index) => ColorValue::Token(token(index)),
            InlineColorValue::Alpha { base, alpha } => ColorValue::Alpha { base: token(base), alpha },
            InlineColorValue::Mix { a, b, weight } => ColorValue::Mix { a: token(a), b: token(b), weight },
            InlineColorValue::MixAlpha { a, b, weight, alpha } => ColorValue::MixAlpha { a: token(a), b: token(b), weight, alpha },
        }
    }
}

impl StyleProp {
    /// A built-in theme color in a static or dynamic style.
    ///
    /// # Panics
    ///
    /// Panics for custom tokens. Use [`Self::StaticColor`] for custom tokens in a static style.
    pub const fn color_token(target: ColorTarget, token: ColorToken) -> Self {
        let Some(index) = token.builtin_index() else {
            panic!("color_token expects a built-in color token");
        };
        Self::InlineColor(target, InlineColor(InlineColorValue::Token(index)))
    }

    /// An exact eight-bit RGBA color in a static or dynamic style.
    pub const fn rgba8(target: ColorTarget, rgba: [u8; 4]) -> Self {
        Self::InlineColor(target, InlineColor(InlineColorValue::Rgba8(rgba)))
    }

    fn authored_color(target: ColorTarget, value: ColorValue) -> Self {
        match InlineColor::pack(value) {
            Some(color) => Self::InlineColor(target, color),
            None => Self::Color(target, Arc::new(value)),
        }
    }

    pub fn background(fill: Option<Fill>) -> Self {
        match fill {
            Some(Fill::Solid(color)) => Self::authored_color(ColorTarget::Background, color),
            Some(Fill::Linear(gradient)) => Self::Gradient(Arc::new(gradient)),
            None => Self::ClearBackground,
        }
    }

    pub fn text_color(color: ColorValue) -> Self {
        Self::authored_color(ColorTarget::Text, color)
    }

    pub fn border_color(color: ColorValue) -> Self {
        Self::authored_color(ColorTarget::Border, color)
    }

    pub fn ring_color(color: ColorValue) -> Self {
        Self::authored_color(ColorTarget::Ring, color)
    }

    pub fn color(&self) -> Option<(ColorTarget, ColorValue)> {
        match self {
            Self::InlineColor(target, color) => Some((*target, color.unpack())),
            Self::Color(target, color) => Some((*target, **color)),
            Self::StaticColor(target, color) => Some((*target, **color)),
            _ => None,
        }
    }

    pub fn gradient(&self) -> Option<LinearGradient> {
        match self {
            Self::Gradient(gradient) => Some(**gradient),
            Self::StaticGradient(gradient) => Some(**gradient),
            _ => None,
        }
    }

    pub fn font_family(family: Family) -> Self {
        match family {
            Family::Sans => Self::FontSans,
            Family::Mono => Self::FontMono,
            Family::Named(_) => Self::FontFamily(Arc::new(family)),
        }
    }

    pub fn scroll_policy(policy: ScrollPolicy) -> Self {
        Self::ScrollPolicy(Arc::new(policy))
    }

    pub fn transform_3d(transform: Option<Transform3D>) -> Self {
        Self::Transform3D(transform.map(Arc::new))
    }

    pub fn translation_track(track: Option<TranslationTrack>) -> Self {
        Self::TranslationTrack(track.map(Arc::new))
    }

    pub fn shadow(shadow: Shadows) -> Self {
        match shadow {
            Shadows::None => Self::ShadowToken(None),
            Shadows::Token(token) => Self::ShadowToken(Some(token)),
            Shadows::Custom(list) => Self::Shadow(Arc::new(list)),
        }
    }

    pub fn motion(motion: Motion) -> Self {
        Self::Motion(Arc::new(motion))
    }

    #[doc(hidden)]
    pub fn same_slot(&self, other: &Self) -> bool {
        self.slot() == other.slot()
    }

    fn slot(&self) -> StyleSlot {
        match self {
            Self::InlineColor(target, _) | Self::Color(target, _) | Self::StaticColor(target, _) => StyleSlot::Color(*target),
            Self::Gradient(_) | Self::StaticGradient(_) | Self::ClearBackground => StyleSlot::Color(ColorTarget::Background),
            Self::FontSans | Self::FontMono | Self::FontFamily(_) | Self::StaticFontFamily(_) => StyleSlot::FontFamily,
            Self::ScrollPolicy(_) | Self::StaticScrollPolicy(_) => StyleSlot::ScrollPolicy,
            Self::Transform3D(_) | Self::StaticTransform3D(_) => StyleSlot::Transform,
            Self::TranslationTrack(_) | Self::StaticTranslationTrack(_) => StyleSlot::Translation,
            Self::ShadowToken(_) | Self::Shadow(_) | Self::StaticShadow(_) => StyleSlot::Shadow,
            Self::MotionToken(_) | Self::Motion(_) | Self::StaticMotion(_) => StyleSlot::Motion,
            Self::LetterSpacing(_) | Self::LetterSpacingEm(_) => StyleSlot::LetterSpacing,
            _ => StyleSlot::Variant(discriminant(self)),
        }
    }
}

#[derive(PartialEq, Eq)]
enum StyleSlot {
    Color(ColorTarget),
    FontFamily,
    ScrollPolicy,
    Transform,
    Translation,
    Shadow,
    Motion,
    LetterSpacing,
    Variant(Discriminant<StyleProp>),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::theme::{linear_color_stop, linear_gradient, rgb};

    #[test]
    fn built_in_tokens_and_exact_rgba8_use_inline_storage() {
        for token in ColorToken::BUILTIN {
            let value = ColorValue::Token(token);
            let property = StyleProp::color_token(ColorTarget::Text, token);
            assert_eq!(property, StyleProp::text_color(value));
            assert_eq!(property.color(), Some((ColorTarget::Text, value)));
        }

        let colors = [ColorToken::Accent.mix(ColorToken::Surface, 0.37).with_alpha(0.51), rgb(0x125f92).into()];
        for color in colors {
            let property = StyleProp::border_color(color);
            assert!(matches!(property, StyleProp::InlineColor(ColorTarget::Border, _)));
            assert_eq!(property.color(), Some((ColorTarget::Border, color)));
        }
    }

    #[test]
    fn shared_and_static_colors_retain_precision_and_slot_order() {
        static CUSTOM: ColorValue = ColorValue::Token(ColorToken::custom("brand"));
        let custom = StyleProp::StaticColor(ColorTarget::Background, &CUSTOM);
        let precise = ColorValue::Color(Color::new([0.11, 0.23, 0.37, 0.53]));
        let background = StyleProp::background(Some(Fill::Solid(precise)));
        assert!(matches!(background, StyleProp::Color(ColorTarget::Background, _)));
        assert_eq!(background.clone().color(), Some((ColorTarget::Background, precise)));
        assert_eq!(custom.color(), Some((ColorTarget::Background, CUSTOM)));

        let gradient = StyleProp::background(Some(linear_gradient(
            90.0,
            linear_color_stop(ColorToken::Surface, 0.0),
            linear_color_stop(ColorToken::Accent, 1.0),
        )));
        assert!(background.same_slot(&custom));
        assert!(background.same_slot(&gradient));
        assert!(background.same_slot(&StyleProp::ClearBackground));
        assert!(!background.same_slot(&StyleProp::text_color(precise)));
    }
}
