use super::*;
use crate::model::style::{LayoutLength, Length};

#[test]
fn resolves_override_order_and_passes_text_style_to_descendants() {
    let theme = Theme::system(crate::model::theme::ColorScheme::Light);
    let root = Inherited::root();
    let resolver = StyleResolver::new(&theme, Breakpoint::Expanded, None, true);
    let base = [StyleProp::Width(20.into()), StyleProp::TextAlign(TextAlign::Center)];
    let overrides = [
        (StyleCondition::GroupHover("row"), vec![StyleProp::Width(60.into())]),
        (StyleCondition::State(State::PRESSED), vec![StyleProp::Width(50.into())]),
        (StyleCondition::Touch, vec![StyleProp::Width(40.into())]),
        (StyleCondition::Screen(Breakpoint::Medium), vec![StyleProp::Width(30.into())]),
    ];

    let parent = resolver.resolve(LayoutStyle::default(), &root, &base, &overrides, State::PRESSED, |_| false);
    assert_eq!(parent.layout.size.width, Some(LayoutLength::Px(50.0)));
    assert_eq!(parent.text.align, TextAlign::Center);

    let child = resolver.resolve(LayoutStyle::default(), &parent.inherited, &[], &overrides, State::PRESSED, |group| group == "row");
    assert_eq!(child.layout.size.width, Some(LayoutLength::Px(60.0)));
    assert_eq!(child.text.align, TextAlign::Center);
}

#[test]
fn logical_edges_follow_the_final_direction_and_cascade_order() {
    use crate::model::style::Direction::{Inherit, Ltr, Rtl};
    use StyleProp::*;

    let theme = Theme::system(crate::model::theme::ColorScheme::Light);
    let resolver = StyleResolver::new(&theme, Breakpoint::Expanded, None, false);
    let base = [
        PaddingStart(3.into()),
        PaddingRight(4.into()),
        InsetStart(Length::Pct(0.2)),
        InsetEnd(5.into()),
        BorderStart(6.into()),
        BorderEnd(7.into()),
        TextDirection(Ltr),
    ];
    let overrides = [(StyleCondition::State(State::HOVER), vec![BorderRight(8.into()), TextDirection(Inherit)])];
    let root = Inherited { direction: Rtl, ..Inherited::root() };
    let resolve = |state| resolver.resolve(LayoutStyle::default(), &root, &base, &overrides, state, |_| false);
    let logical_pixels = LayoutLength::Px;
    let ltr = resolve(State::empty());
    assert_eq!(ltr.text.direction, Ltr);
    assert_eq!((ltr.layout.padding.left, ltr.layout.padding.right), (logical_pixels(3.0), logical_pixels(4.0)));
    assert_eq!((ltr.layout.inset.left, ltr.layout.inset.right), (Some(LayoutLength::Pct(0.2)), Some(logical_pixels(5.0))));
    assert_eq!((ltr.layout.border.left, ltr.layout.border.right), (logical_pixels(6.0), logical_pixels(7.0)));

    let rtl = resolve(State::HOVER);
    assert_eq!(rtl.text.direction, Rtl);
    assert_eq!((rtl.layout.padding.left, rtl.layout.padding.right), (logical_pixels(0.0), logical_pixels(4.0)));
    assert_eq!((rtl.layout.inset.left, rtl.layout.inset.right), (Some(logical_pixels(5.0)), Some(LayoutLength::Pct(0.2))));
    assert_eq!((rtl.layout.border.left, rtl.layout.border.right), (logical_pixels(7.0), logical_pixels(8.0)));
}

#[test]
fn resolves_ring_colors_and_metrics_in_the_effective_theme() {
    let theme = Theme::system(crate::model::theme::ColorScheme::Dark).spacing(6.0);
    let resolver = StyleResolver::new(&theme, Breakpoint::Expanded, None, false);
    let root = Inherited::root();
    let width = StyleProp::RingWidth(Length::Spacing(0.5));
    let color = StyleProp::ring_color(ColorToken::Focus.alpha(0.5));
    let offset = StyleProp::RingOffset(Length::Px(-2.0));
    let ring = resolver.resolve(LayoutStyle::default(), &root, &[width, color.clone(), offset], &[], State::empty(), |_| false);
    assert_eq!(ring.visual.ring, Some(Ring { width: 3.0, offset: 0.0, color: theme.get(ColorToken::Focus).with_alpha(0.5) }));
    assert_eq!(ring.layout, LayoutStyle::default());
    let absent = resolver.resolve(
        LayoutStyle::default(),
        &root,
        &[StyleProp::RingWidth(Length::Px(f32::INFINITY)), color],
        &[],
        State::empty(),
        |_| false,
    );
    assert_eq!(absent.visual.ring, None);
}
