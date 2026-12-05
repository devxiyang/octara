//! Applies authored declarations to the layout and visual cascade.

use super::{StyleResolver, Unresolved, radius};
use crate::model::geometry::Size;
use crate::model::style::{ColorTarget, FontSize, LayoutStyle, Length, LineHeight, Shadows, StyleProp, Tracking};
use crate::model::theme::{Family, Fill};
use smallvec::SmallVec;

pub(super) fn apply<'a>(
    prop: &'a StyleProp,
    layout: &mut LayoutStyle,
    visual: &mut Unresolved,
    inline: &mut SmallVec<[&'a StyleProp; 8]>,
    resolver: &StyleResolver<'_>,
) {
    let theme = resolver.theme;
    let resolve = |length: Length| length.resolved_at_scale(theme, resolver.scale);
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
            let gap = resolve(*g).unwrap_or_default();
            layout.gap = Size { width: gap, height: gap };
        }
        StyleProp::GapX(g) => layout.gap.width = resolve(*g).unwrap_or_default(),
        StyleProp::GapY(g) => layout.gap.height = resolve(*g).unwrap_or_default(),
        StyleProp::PaddingTop(p) => layout.padding.top = resolve(*p).unwrap_or_default(),
        StyleProp::PaddingBottom(p) => layout.padding.bottom = resolve(*p).unwrap_or_default(),
        StyleProp::Width(d) => layout.size.width = resolve(*d),
        StyleProp::Height(d) => layout.size.height = resolve(*d),
        StyleProp::MinWidth(d) => layout.min_size.width = resolve(*d),
        StyleProp::MinHeight(d) => layout.min_size.height = resolve(*d),
        StyleProp::MaxWidth(d) => layout.max_size.width = resolve(*d),
        StyleProp::MaxHeight(d) => layout.max_size.height = resolve(*d),
        StyleProp::Basis(d) => layout.flex_basis = resolve(*d),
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
        StyleProp::Top(d) => layout.inset.top = resolve(*d),
        StyleProp::Bottom(d) => layout.inset.bottom = resolve(*d),
        StyleProp::Grow(g) => layout.flex_grow = *g,
        StyleProp::Shrink(s) => layout.flex_shrink = *s,
        StyleProp::BorderTop(w) => layout.border.top = resolve(*w).unwrap_or_default(),
        StyleProp::BorderBottom(w) => layout.border.bottom = resolve(*w).unwrap_or_default(),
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
        StyleProp::RingWidth(w) => visual.ring_width = nonnegative_px(*w, resolver),
        StyleProp::RingOffset(o) => visual.ring_offset = nonnegative_px(*o, resolver),
        StyleProp::RadiusTopLeft(r) => visual.radius[0] = radius(*r, theme, visual.parent_corner_radius),
        StyleProp::RadiusTopRight(r) => visual.radius[1] = radius(*r, theme, visual.parent_corner_radius),
        StyleProp::RadiusBottomRight(r) => visual.radius[2] = radius(*r, theme, visual.parent_corner_radius),
        StyleProp::RadiusBottomLeft(r) => visual.radius[3] = radius(*r, theme, visual.parent_corner_radius),
        StyleProp::ZIndex(index) => visual.z_index = *index,
        StyleProp::FontSize(FontSize::Len(Length::Hairline)) => {
            visual.font_size = FontSize::Len(resolved_hairline(resolver));
        }
        StyleProp::FontSize(FontSize::Len(n)) if n.resolve_pixels(theme).is_none() => {}
        StyleProp::FontSize(size) => visual.font_size = *size,
        StyleProp::LineHeight(LineHeight::Len(Length::Hairline)) => {
            visual.line_height = Some(LineHeight::Len(resolved_hairline(resolver)));
        }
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
pub(super) fn apply_inline(prop: &StyleProp, rtl: bool, layout: &mut LayoutStyle, resolver: &StyleResolver<'_>) {
    use StyleProp::*;
    let resolve = |length: Length| length.resolved_at_scale(resolver.theme, resolver.scale);
    match (prop, rtl) {
        (PaddingLeft(p), _) | (PaddingStart(p), false) | (PaddingEnd(p), true) => {
            layout.padding.left = resolve(*p).unwrap_or_default();
        }
        (PaddingRight(p), _) | (PaddingEnd(p), false) | (PaddingStart(p), true) => {
            layout.padding.right = resolve(*p).unwrap_or_default();
        }
        (Left(d), _) | (InsetStart(d), false) | (InsetEnd(d), true) => layout.inset.left = resolve(*d),
        (Right(d), _) | (InsetEnd(d), false) | (InsetStart(d), true) => layout.inset.right = resolve(*d),
        (BorderLeft(w), _) | (BorderStart(w), false) | (BorderEnd(w), true) => {
            layout.border.left = resolve(*w).unwrap_or_default();
        }
        (BorderRight(w), _) | (BorderEnd(w), false) | (BorderStart(w), true) => {
            layout.border.right = resolve(*w).unwrap_or_default();
        }
        _ => unreachable!("only inline edges are deferred"),
    }
}

fn nonnegative_px(length: Length, resolver: &StyleResolver<'_>) -> f32 {
    length.resolve_pixels_at_scale(resolver.theme, resolver.scale).filter(|value| value.is_finite()).unwrap_or_default().max(0.0)
}

fn resolved_hairline(resolver: &StyleResolver<'_>) -> Length {
    Length::Px(nonnegative_px(Length::Hairline, resolver))
}
