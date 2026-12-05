//! Value-polymorphic style methods shared by elements and conditional style patches.

use crate::TextOverflow;
use octara_core::model::geometry::{Align, Axis, Distribute, Edges};
use octara_core::model::motion::{Animation, GeometryMatch, PeriodicMotion, Transition};
use octara_core::model::style::{
    AlignItems, Contain, Direction, Display, FlexDirection, FlexWrap, JustifyContent, Overflow, Position, StyleProp, Transform3D,
};
pub use octara_core::model::style::{FontSize, Length, LineHeight, Radius, Ring, Shadows, State, StyleCondition, hairline};
use octara_core::model::text::{TextAlign, Wrap};
use octara_core::model::theme::{ColorValue, Family, Fill, Font, Material};
use smallvec::SmallVec;

/// A length in logical pixels.
pub const fn logical_pixels(n: f32) -> Length {
    Length::Px(n)
}

/// A fraction of the parent size.
pub const fn fraction(n: f32) -> Length {
    Length::Pct(n)
}

/// A fraction of the parent size plus a signed offset in logical pixels.
pub const fn calc(pct: f32, px: f32) -> Length {
    Length::calc(pct, px)
}

/// A length in theme spacing steps.
pub const fn spacing_steps(n: f32) -> Length {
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

/// Style declarations with typed values. Numeric lengths are in logical pixels.
pub trait Styled: Sized {
    #[doc(hidden)]
    fn push_styles(self, properties: &[StyleProp]) -> Self;

    fn style(self, property: StyleProp) -> Self {
        self.push_styles(&[property])
    }

    properties! {
        layout_animation(impl Into<Animation>) => LayoutAnimation,
        display(Display) => Display,
        direction(FlexDirection) => Direction,
        text_direction(Direction) => TextDirection,
        wrap(FlexWrap) => FlexWrap,
        position(Position) => Position,
        contain(Contain) => Contain,
        overflow_x(Overflow) => OverflowX,
        overflow_y(Overflow) => OverflowY,
        grid_columns(u16) => GridColumns,
        grid_rows(u16) => GridRows,
        grow(f32) => Grow,
        shrink(f32) => Shrink,
        basis(impl Into<Length>) => Basis,
        width(impl Into<Length>) => Width,
        height(impl Into<Length>) => Height,
        min_width(impl Into<Length>) => MinWidth,
        min_height(impl Into<Length>) => MinHeight,
        max_width(impl Into<Length>) => MaxWidth,
        max_height(impl Into<Length>) => MaxHeight,
        padding_start(impl Into<Length>) => PaddingStart,
        padding_end(impl Into<Length>) => PaddingEnd,
        top(impl Into<Length>) => Top,
        right(impl Into<Length>) => Right,
        bottom(impl Into<Length>) => Bottom,
        left(impl Into<Length>) => Left,
        start(impl Into<Length>) => InsetStart,
        end(impl Into<Length>) => InsetEnd,
        spacing(impl Into<Length>) => Gap,
        border_top(impl Into<Length>) => BorderTop,
        border_right(impl Into<Length>) => BorderRight,
        border_bottom(impl Into<Length>) => BorderBottom,
        border_left(impl Into<Length>) => BorderLeft,
        border_start(impl Into<Length>) => BorderStart,
        border_end(impl Into<Length>) => BorderEnd,
        border_color(impl Into<ColorValue>) => border_color,
        ring(impl Into<Length>) => RingWidth,
        ring_color(impl Into<ColorValue>) => ring_color,
        ring_offset(impl Into<Length>) => RingOffset,
        corner_radius_top_left(impl Into<Radius>) => RadiusTopLeft,
        corner_radius_top_right(impl Into<Radius>) => RadiusTopRight,
        corner_radius_bottom_right(impl Into<Radius>) => RadiusBottomRight,
        corner_radius_bottom_left(impl Into<Radius>) => RadiusBottomLeft,
        z_index(i32) => ZIndex,
        shadow(impl Into<Shadows>) => shadow,
        foreground(impl Into<ColorValue>) => text_color,
        font_size(impl Into<FontSize>) => FontSize,
        text_overflow(TextOverflow) => TextWrap,
        font_family(impl Into<Family>) => font_family,
        italic(bool) => Italic,
        underline(bool) => Underline,
        strike(bool) => Strike,
        letter_spacing(f32) => LetterSpacing,
        letter_spacing_em(f32) => LetterSpacingEm,
        monospaced_digits(bool) => TabularNums,
        text_align(TextAlign) => TextAlign,
        text_wrap(Wrap) => TextWrap,
        line_height(impl Into<LineHeight>) => LineHeight,
        opacity(f32) => Opacity,
        animation(impl Into<Animation>) => Animation,
        scale(f32) => Scale,
        rotation(f32) => Rotation,
        material(Material) => Material,
    }

    shorthands! {
        fill => size(fraction(1.0)),
        relative => position(Position::Relative),
        absolute => position(Position::Absolute),
    }

    fn offset(self, x: f32, y: f32) -> Self {
        self.style(StyleProp::Offset([x, y]))
    }

    /// Sets the insertion and removal poses.
    fn transition(self, transition: Transition) -> Self {
        self.style(StyleProp::Transition(std::sync::Arc::new(transition)))
    }

    /// Flies from a departing view with the same identifier in the same scope.
    fn matched_geometry(self, id: &'static str, scope: octara_core::runtime::ScopeId) -> Self {
        self.style(StyleProp::MatchedGeometry(std::sync::Arc::new(GeometryMatch { scope: scope.geometry_identity(), id })))
    }

    /// Oscillates the element's opacity on the presentation clock.
    fn pulse(self, range: std::ops::RangeInclusive<f32>, period: std::time::Duration) -> Self {
        self.style(StyleProp::PeriodicMotion(std::sync::Arc::new(PeriodicMotion::pulse(range, period))))
    }

    /// Rotates the element at a constant rate on the presentation clock.
    fn spin(self, period: std::time::Duration) -> Self {
        self.style(StyleProp::PeriodicMotion(std::sync::Arc::new(PeriodicMotion::Spin { period })))
    }

    /// Applies a paint transform to the element and its descendants. Pass `None` to clear it.
    fn transform_3d(self, value: impl Into<Option<Transform3D>>) -> Self {
        self.style(StyleProp::transform_3d(value.into()))
    }

    fn monospaced(self) -> Self {
        self.font_family(Family::Mono)
    }

    fn font(self, font: Font) -> Self {
        self.push_styles(&[StyleProp::FontSize(FontSize::Token(font)), StyleProp::FontWeight(font.default_weight().value())])
    }

    fn font_weight(self, weight: impl Into<octara_core::model::theme::Weight>) -> Self {
        self.style(StyleProp::FontWeight(weight.into().value()))
    }

    fn size(self, length: impl Into<Length>) -> Self {
        let length = length.into();
        self.push_styles(&[StyleProp::Width(length), StyleProp::Height(length)])
    }

    fn padding(self, edges: impl Into<Edges<Option<Length>>>) -> Self {
        let Edges { top, right, bottom, left } = edges.into();
        let properties = left
            .map(StyleProp::PaddingLeft)
            .into_iter()
            .chain(right.map(StyleProp::PaddingRight))
            .chain(top.map(StyleProp::PaddingTop))
            .chain(bottom.map(StyleProp::PaddingBottom))
            .collect::<SmallVec<[_; 4]>>();
        self.push_styles(&properties)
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

    fn corner_radius(self, radius: impl Into<Radius>) -> Self {
        let radius = radius.into();
        self.push_styles(&[
            StyleProp::RadiusTopLeft(radius),
            StyleProp::RadiusTopRight(radius),
            StyleProp::RadiusBottomLeft(radius),
            StyleProp::RadiusBottomRight(radius),
        ])
    }

    fn corner_radius_top(self, radius: impl Into<Radius>) -> Self {
        let radius = radius.into();
        self.corner_radius_top_left(radius).corner_radius_top_right(radius)
    }

    fn corner_radius_bottom(self, radius: impl Into<Radius>) -> Self {
        let radius = radius.into();
        self.corner_radius_bottom_left(radius).corner_radius_bottom_right(radius)
    }

    fn corner_radius_left(self, radius: impl Into<Radius>) -> Self {
        let radius = radius.into();
        self.corner_radius_top_left(radius).corner_radius_bottom_left(radius)
    }

    fn corner_radius_right(self, radius: impl Into<Radius>) -> Self {
        let radius = radius.into();
        self.corner_radius_top_right(radius).corner_radius_bottom_right(radius)
    }

    fn border_horizontal(self, width: impl Into<Length>) -> Self {
        let width = width.into();
        self.push_styles(&[StyleProp::BorderLeft(width), StyleProp::BorderRight(width)])
    }

    fn border_vertical(self, width: impl Into<Length>) -> Self {
        let width = width.into();
        self.push_styles(&[StyleProp::BorderTop(width), StyleProp::BorderBottom(width)])
    }

    fn align_self(self, align: AlignItems) -> Self {
        self.style(StyleProp::AlignSelf(Some(align)))
    }

    fn aspect_ratio(self, ratio: f32) -> Self {
        self.style(StyleProp::AspectRatio(Some(ratio)))
    }

    fn background(self, fill: impl Into<Fill>) -> Self {
        self.style(StyleProp::background(Some(fill.into())))
    }

    fn line_limit(self, count: u16) -> Self {
        self.style(StyleProp::MaxLines(Some(count)))
    }

    fn align(self, value: Align) -> Self {
        let value = match value {
            Align::Start => AlignItems::Start,
            Align::Center => AlignItems::Center,
            Align::End => AlignItems::End,
            Align::Stretch => AlignItems::Stretch,
        };
        self.style(StyleProp::AlignItems(value))
    }

    fn distribute(self, value: Distribute) -> Self {
        let value = match value {
            Distribute::Start => JustifyContent::Start,
            Distribute::Center => JustifyContent::Center,
            Distribute::End => JustifyContent::End,
            Distribute::Between => JustifyContent::SpaceBetween,
            Distribute::Evenly => JustifyContent::SpaceEvenly,
        };
        self.style(StyleProp::Justify(value))
    }

    fn shape(self, shape: crate::Shape) -> Self {
        match shape {
            crate::Shape::Rounded(radius) => self.corner_radius(radius),
            crate::Shape::Capsule => self.corner_radius(Radius::Full),
            crate::Shape::Circle => self.style(StyleProp::AspectRatio(Some(1.0))).corner_radius(Radius::Full),
            crate::Shape::Concentric => self.corner_radius(Radius::Concentric),
        }
    }

    fn clip_shape(self, shape: crate::Shape) -> Self {
        self.shape(shape).clipped()
    }

    fn fixed(self) -> Self {
        self.shrink(0.0)
    }

    fn clipped(self) -> Self {
        self.push_styles(&[StyleProp::OverflowX(Overflow::Clip), StyleProp::OverflowY(Overflow::Clip)])
    }

    fn expand(self) -> Self {
        self.push_styles(&[
            StyleProp::Grow(1.0),
            StyleProp::Shrink(1.0),
            StyleProp::Basis(Length::Px(0.0)),
            StyleProp::MinWidth(Length::Px(0.0)),
            StyleProp::MinHeight(Length::Px(0.0)),
        ])
    }

    fn fill_width(self) -> Self {
        self.width(fraction(1.0))
    }

    fn fill_height(self) -> Self {
        self.height(fraction(1.0))
    }

    /// Isolate layout and clip painted descendants to this box.
    fn contain_content(self) -> Self {
        self.contain(Contain::CONTENT)
    }

    /// Isolate layout, intrinsic size, and paint.
    fn contain_strict(self) -> Self {
        self.contain(Contain::STRICT)
    }

    fn scroll(self, axis: Axis) -> Self {
        match axis {
            Axis::Vertical => self.style(StyleProp::OverflowY(Overflow::Scroll)),
            Axis::Horizontal => self.style(StyleProp::OverflowX(Overflow::Scroll)),
        }
    }

    /// Fades content passing beneath a scroll edge in the ordinary draw pass.
    fn scroll_edge_effect(self, edge: crate::Edge, effect: crate::ScrollEdge) -> Self {
        self.style(StyleProp::ScrollEdge(edge, effect))
    }

    /// Configure a scrollport and select its scrollable axes.
    fn scroll_policy(self, policy: octara_core::model::scroll::ScrollPolicy) -> Self {
        self.style(StyleProp::scroll_policy(policy))
    }

    fn truncate(self) -> Self {
        self.text_wrap(Wrap::Truncate)
    }
}
