//! Value-polymorphic style methods shared by elements and conditional style patches.

use crate::TextOverflow;
use octara_core::model::motion::{Curve, FlipMode};
use octara_core::model::style::{
    AlignItems, Contain, Direction, Display, FlexDirection, FlexWrap, JustifyContent, Overflow, Position, StyleProp, Transform3D,
};
pub use octara_core::model::style::{FontSize, Length, LineHeight, Radius, Ring, Shadows, State, When};
use octara_core::model::text::{FontWeight, TextAlign, Wrap};
use octara_core::model::theme::{
    ColorToken, ColorValue, Family, Fill, FontSizeToken, MaterialToken, MotionToken, RadiusToken, ShadowToken,
};
use smallvec::SmallVec;

/// A length in logical pixels.
pub const fn px(n: f32) -> Length {
    Length::Px(n)
}

/// A fraction of the parent size.
pub const fn rel(n: f32) -> Length {
    Length::Pct(n)
}

/// A fraction of the parent size plus a signed offset in logical pixels.
pub const fn calc(pct: f32, px: f32) -> Length {
    Length::calc(pct, px)
}

/// A length in theme spacing steps.
pub const fn sp(n: f32) -> Length {
    Length::Spacing(n)
}

/// A reusable sequence of style properties.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StylePatch(pub(crate) SmallVec<[StyleProp; 4]>);

impl Styled for StylePatch {
    fn style(mut self, property: StyleProp) -> Self {
        self.0.push(property);
        self
    }

    fn push_styles(mut self, properties: &[StyleProp]) -> Self {
        self.0.extend(properties.iter().cloned());
        self
    }
}

macro_rules! properties {
    ($($method:ident($value:ty) => $property:ident),* $(,)?) => {$(
        fn $method(self, value: $value) -> Self {
            self.style(StyleProp::$property(value.into()))
        }
    )*};
}

macro_rules! shorthands {
    ($($method:ident => $setter:ident($value:expr)),* $(,)?) => {$(
        fn $method(self) -> Self {
            self.$setter($value)
        }
    )*};
}

/// Style declarations with typed values and shorthands for common theme tokens.
///
/// Numeric length arguments use logical pixels. Spacing shorthands such as `gap_2`
/// use the same theme units as `gap(sp(2.0))`.
pub trait Styled: Sized {
    #[doc(hidden)]
    fn push_styles(self, properties: &[StyleProp]) -> Self;

    fn style(self, property: StyleProp) -> Self {
        self.push_styles(&[property])
    }

    properties! {
        layout_motion(impl Into<Curve>) => LayoutMotion,
        flip_mode(FlipMode) => FlipMode,
        display(Display) => Display,
        direction(FlexDirection) => Direction,
        text_direction(Direction) => TextDirection,
        wrap(FlexWrap) => FlexWrap,
        align(AlignItems) => AlignItems,
        justify(JustifyContent) => Justify,
        position(Position) => Position,
        contain(Contain) => Contain,
        overflow_x(Overflow) => OverflowX,
        overflow_y(Overflow) => OverflowY,
        grid_cols(u16) => GridCols,
        grid_rows(u16) => GridRows,
        grow(f32) => Grow,
        shrink(f32) => Shrink,
        basis(impl Into<Length>) => Basis,
        w(impl Into<Length>) => Width,
        h(impl Into<Length>) => Height,
        min_w(impl Into<Length>) => MinWidth,
        min_h(impl Into<Length>) => MinHeight,
        max_w(impl Into<Length>) => MaxWidth,
        max_h(impl Into<Length>) => MaxHeight,
        pt(impl Into<Length>) => PaddingTop,
        pr(impl Into<Length>) => PaddingRight,
        pb(impl Into<Length>) => PaddingBottom,
        pl(impl Into<Length>) => PaddingLeft,
        ps(impl Into<Length>) => PaddingStart,
        pe(impl Into<Length>) => PaddingEnd,
        mt(impl Into<Length>) => MarginTop,
        mr(impl Into<Length>) => MarginRight,
        mb(impl Into<Length>) => MarginBottom,
        ml(impl Into<Length>) => MarginLeft,
        ms(impl Into<Length>) => MarginStart,
        me(impl Into<Length>) => MarginEnd,
        top(impl Into<Length>) => Top,
        right(impl Into<Length>) => Right,
        bottom(impl Into<Length>) => Bottom,
        left(impl Into<Length>) => Left,
        start(impl Into<Length>) => InsetStart,
        end(impl Into<Length>) => InsetEnd,
        gap(impl Into<Length>) => Gap,
        gap_x(impl Into<Length>) => GapX,
        gap_y(impl Into<Length>) => GapY,
        border_t(impl Into<Length>) => BorderTop,
        border_r(impl Into<Length>) => BorderRight,
        border_b(impl Into<Length>) => BorderBottom,
        border_l(impl Into<Length>) => BorderLeft,
        border_s(impl Into<Length>) => BorderStart,
        border_e(impl Into<Length>) => BorderEnd,
        border_color(impl Into<ColorValue>) => border_color,
        ring(impl Into<Length>) => RingWidth,
        ring_color(impl Into<ColorValue>) => ring_color,
        ring_offset(impl Into<Length>) => RingOffset,
        rounded_tl(impl Into<Radius>) => RadiusTopLeft,
        rounded_tr(impl Into<Radius>) => RadiusTopRight,
        rounded_br(impl Into<Radius>) => RadiusBottomRight,
        rounded_bl(impl Into<Radius>) => RadiusBottomLeft,
        z(i32) => ZIndex,
        shadow(impl Into<Shadows>) => shadow,
        text_color(impl Into<ColorValue>) => text_color,
        text_size(impl Into<FontSize>) => FontSize,
        text_weight(FontWeight) => FontWeight,
        text_overflow(TextOverflow) => TextWrap,
        text_family(impl Into<Family>) => font_family,
        italic(bool) => Italic,
        underline(bool) => Underline,
        strike(bool) => Strike,
        letter_spacing(f32) => LetterSpacing,
        letter_spacing_em(f32) => LetterSpacingEm,
        tabular_nums(bool) => TabularNums,
        text_align(TextAlign) => TextAlign,
        text_wrap(Wrap) => TextWrap,
        line_height(impl Into<LineHeight>) => LineHeight,
        opacity(f32) => Opacity,
        color_motion(impl Into<Curve>) => ColorMotion,
        translate_x(impl Into<Length>) => TranslateX,
        material(MaterialToken) => Material,
        motion(MotionToken) => MotionToken,
    }

    shorthands! {
        gap_0 => gap(sp(0.0)),
        gap_1 => gap(sp(1.0)),
        gap_1_5 => gap(sp(1.5)),
        gap_2 => gap(sp(2.0)),
        gap_3 => gap(sp(3.0)),
        gap_4 => gap(sp(4.0)),
        gap_5 => gap(sp(5.0)),
        gap_6 => gap(sp(6.0)),
        gap_8 => gap(sp(8.0)),
        p_0 => p(sp(0.0)),
        p_1 => p(sp(1.0)),
        p_1_5 => p(sp(1.5)),
        p_2 => p(sp(2.0)),
        p_3 => p(sp(3.0)),
        p_4 => p(sp(4.0)),
        p_5 => p(sp(5.0)),
        p_6 => p(sp(6.0)),
        p_8 => p(sp(8.0)),
        px_0 => px(sp(0.0)),
        px_1 => px(sp(1.0)),
        px_1_5 => px(sp(1.5)),
        px_2 => px(sp(2.0)),
        px_3 => px(sp(3.0)),
        px_4 => px(sp(4.0)),
        px_6 => px(sp(6.0)),
        px_8 => px(sp(8.0)),
        py_0 => py(sp(0.0)),
        py_1 => py(sp(1.0)),
        py_1_5 => py(sp(1.5)),
        py_2 => py(sp(2.0)),
        py_3 => py(sp(3.0)),
        py_4 => py(sp(4.0)),
        py_6 => py(sp(6.0)),
        py_8 => py(sp(8.0)),
        mt_1 => mt(sp(1.0)),
        mt_2 => mt(sp(2.0)),
        mt_3 => mt(sp(3.0)),
        mt_4 => mt(sp(4.0)),
        mb_1 => mb(sp(1.0)),
        mb_2 => mb(sp(2.0)),
        mb_3 => mb(sp(3.0)),
        mb_4 => mb(sp(4.0)),
        size_full => size(rel(1.0)),
        min_w_0 => min_w(0),
        min_h_0 => min_h(0),
        shrink_0 => shrink(0.0),
        relative => position(Position::Relative),
        absolute => position(Position::Absolute),
        flex_wrap => wrap(FlexWrap::Wrap),
        rounded_sm => rounded(RadiusToken::Sm),
        rounded_md => rounded(RadiusToken::Md),
        rounded_lg => rounded(RadiusToken::Lg),
        rounded_xl => rounded(RadiusToken::Xl),
        rounded_2xl => rounded(RadiusToken::Xl2),
        rounded_full => rounded(Radius::Full),
        rounded_concentric => rounded(Radius::Concentric),
        bg_background => bg(ColorToken::Background),
        bg_surface => bg(ColorToken::Surface),
        bg_surface_elevated => bg(ColorToken::SurfaceElevated),
        bg_surface_hover => bg(ColorToken::SurfaceHover),
        bg_surface_pressed => bg(ColorToken::SurfacePressed),
        bg_accent => bg(ColorToken::Accent),
        bg_accent_hover => bg(ColorToken::AccentHover),
        text_muted => text_color(ColorToken::TextMuted),
        text_subtle => text_color(ColorToken::TextSubtle),
        text_xs => text_size(FontSizeToken::Xs),
        text_sm => text_size(FontSizeToken::Sm),
        text_base => text_size(FontSizeToken::Base),
        text_lg => text_size(FontSizeToken::Lg),
        shadow_sm => shadow(ShadowToken::Sm),
        shadow_md => shadow(ShadowToken::Md),
        shadow_lg => shadow(ShadowToken::Lg),
        glass_thin => material(MaterialToken::GlassThin),
        glass_regular => material(MaterialToken::GlassRegular),
        glass_thick => material(MaterialToken::GlassThick),
        glass_chrome => material(MaterialToken::GlassChrome),
        motion_instant => motion(MotionToken::Instant),
        motion_tactile => motion(MotionToken::Tactile),
        motion_snappy => motion(MotionToken::Snappy),
        motion_smooth => motion(MotionToken::Smooth),
        motion_color => motion(MotionToken::Color),
    }

    /// Starts a newly mounted surface at a scaled, translated, transparent pose.
    fn enter_from(self, scale: f32, offset: crate::Vec2) -> Self {
        self.style(StyleProp::EnterFrom([scale, offset.x, offset.y]))
    }

    /// Applies a paint transform to the element and its descendants. Pass `None` to clear it.
    fn transform_3d(self, value: impl Into<Option<Transform3D>>) -> Self {
        self.style(StyleProp::transform_3d(value.into()))
    }

    fn size(self, length: impl Into<Length>) -> Self {
        let length = length.into();
        self.push_styles(&[StyleProp::Width(length), StyleProp::Height(length)])
    }

    fn p(self, length: impl Into<Length>) -> Self {
        let length = length.into();
        self.push_styles(&[
            StyleProp::PaddingLeft(length),
            StyleProp::PaddingRight(length),
            StyleProp::PaddingTop(length),
            StyleProp::PaddingBottom(length),
        ])
    }

    fn px(self, length: impl Into<Length>) -> Self {
        let length = length.into();
        self.push_styles(&[StyleProp::PaddingLeft(length), StyleProp::PaddingRight(length)])
    }

    fn py(self, length: impl Into<Length>) -> Self {
        let length = length.into();
        self.push_styles(&[StyleProp::PaddingTop(length), StyleProp::PaddingBottom(length)])
    }

    fn m(self, length: impl Into<Length>) -> Self {
        let length = length.into();
        self.push_styles(&[
            StyleProp::MarginLeft(length),
            StyleProp::MarginRight(length),
            StyleProp::MarginTop(length),
            StyleProp::MarginBottom(length),
        ])
    }

    fn mx(self, length: impl Into<Length>) -> Self {
        let length = length.into();
        self.push_styles(&[StyleProp::MarginLeft(length), StyleProp::MarginRight(length)])
    }

    fn my(self, length: impl Into<Length>) -> Self {
        let length = length.into();
        self.push_styles(&[StyleProp::MarginTop(length), StyleProp::MarginBottom(length)])
    }

    fn inset(self, length: impl Into<Length>) -> Self {
        let length = length.into();
        self.push_styles(&[StyleProp::Top(length), StyleProp::Right(length), StyleProp::Bottom(length), StyleProp::Left(length)])
    }

    fn border(self, width: impl Into<Length>) -> Self {
        let width = width.into();
        self.push_styles(&[
            StyleProp::BorderTop(width),
            StyleProp::BorderRight(width),
            StyleProp::BorderBottom(width),
            StyleProp::BorderLeft(width),
        ])
    }

    fn rounded(self, radius: impl Into<Radius>) -> Self {
        let radius = radius.into();
        self.push_styles(&[
            StyleProp::RadiusTopLeft(radius),
            StyleProp::RadiusTopRight(radius),
            StyleProp::RadiusBottomLeft(radius),
            StyleProp::RadiusBottomRight(radius),
        ])
    }

    fn rounded_t(self, radius: impl Into<Radius>) -> Self {
        let radius = radius.into();
        self.rounded_tl(radius).rounded_tr(radius)
    }

    fn rounded_b(self, radius: impl Into<Radius>) -> Self {
        let radius = radius.into();
        self.rounded_bl(radius).rounded_br(radius)
    }

    fn rounded_l(self, radius: impl Into<Radius>) -> Self {
        let radius = radius.into();
        self.rounded_tl(radius).rounded_bl(radius)
    }

    fn rounded_r(self, radius: impl Into<Radius>) -> Self {
        let radius = radius.into();
        self.rounded_tr(radius).rounded_br(radius)
    }

    fn border_x(self, width: impl Into<Length>) -> Self {
        let width = width.into();
        self.push_styles(&[StyleProp::BorderLeft(width), StyleProp::BorderRight(width)])
    }

    fn border_y(self, width: impl Into<Length>) -> Self {
        let width = width.into();
        self.push_styles(&[StyleProp::BorderTop(width), StyleProp::BorderBottom(width)])
    }

    fn align_self(self, align: AlignItems) -> Self {
        self.style(StyleProp::AlignSelf(Some(align)))
    }

    fn aspect_ratio(self, ratio: f32) -> Self {
        self.style(StyleProp::AspectRatio(Some(ratio)))
    }

    fn bg(self, fill: impl Into<Fill>) -> Self {
        self.style(StyleProp::background(Some(fill.into())))
    }

    fn max_lines(self, count: u16) -> Self {
        self.style(StyleProp::MaxLines(Some(count)))
    }

    fn flex_row(self) -> Self {
        self.display(Display::Flex).direction(FlexDirection::Row)
    }

    fn flex_col(self) -> Self {
        self.display(Display::Flex).direction(FlexDirection::Column)
    }

    fn items_center(self) -> Self {
        self.align(AlignItems::Center)
    }

    fn items_start(self) -> Self {
        self.align(AlignItems::FlexStart)
    }

    fn items_end(self) -> Self {
        self.align(AlignItems::FlexEnd)
    }

    fn items_stretch(self) -> Self {
        self.align(AlignItems::Stretch)
    }

    fn justify_center(self) -> Self {
        self.justify(JustifyContent::Center)
    }

    fn justify_between(self) -> Self {
        self.justify(JustifyContent::SpaceBetween)
    }

    fn justify_start(self) -> Self {
        self.justify(JustifyContent::FlexStart)
    }

    fn justify_end(self) -> Self {
        self.justify(JustifyContent::FlexEnd)
    }

    /// Fills available flex space and allows the item to shrink below its content size.
    fn flex_1(self) -> Self {
        self.push_styles(&[
            StyleProp::Grow(1.0),
            StyleProp::Shrink(1.0),
            StyleProp::Basis(Length::Px(0.0)),
            StyleProp::MinWidth(Length::Px(0.0)),
            StyleProp::MinHeight(Length::Px(0.0)),
        ])
    }

    fn w_full(self) -> Self {
        self.w(rel(1.0))
    }

    fn h_full(self) -> Self {
        self.h(rel(1.0))
    }

    /// Isolate layout and clip painted descendants to this box.
    fn contain_content(self) -> Self {
        self.contain(Contain::CONTENT)
    }

    /// Isolate layout, intrinsic size, and paint.
    fn contain_strict(self) -> Self {
        self.contain(Contain::STRICT)
    }

    fn scroll_y(self) -> Self {
        self.push_styles(&[StyleProp::OverflowY(Overflow::Scroll), StyleProp::MinHeight(Length::Px(0.0))])
    }

    fn scroll_x(self) -> Self {
        self.push_styles(&[StyleProp::OverflowX(Overflow::Scroll), StyleProp::MinWidth(Length::Px(0.0))])
    }

    /// Configure a scrollport and select its scrollable axes.
    fn scroll_policy(self, policy: octara_core::model::scroll::ScrollPolicy) -> Self {
        self.style(StyleProp::scroll_policy(policy))
    }

    fn truncate(self) -> Self {
        self.text_wrap(Wrap::Truncate)
    }
}
