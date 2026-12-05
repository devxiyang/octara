//! CSS declarations for the resolved layout and visual properties.

mod backdrop;
mod values;

pub(crate) use values::{color, font_family, object_fit, text_decoration};
use values::{containment, length, length_or_auto, transitions};

use octara::tree::{NodeFlags, NodeId, NodeKind, Tree, resolve_cursor, tables::HandlerKind};
use octara_core::model::geometry::{Align, Placed, Point, Side, SlotOrigin, WindowViewport};
use octara_core::model::input::CursorStyle;
use octara_core::model::scroll::ScrollAxes;
use octara_core::model::style::{
    AlignItems, Contain, Direction, Display, FlexDirection, FlexWrap, GridPos, JustifyContent, LayoutLength, Overflow, Position,
    ScrollbarVisibility, State, UserSelect, Visual,
};
use octara_core::model::text::{TextAlign, Wrap};
use octara_core::model::theme::{ColorScheme, ColorToken};
use std::fmt::Write;

pub(crate) fn text_direction(direction: Direction) -> &'static str {
    if direction == Direction::Rtl { "rtl" } else { "ltr" }
}

pub(crate) fn virtual_slot(tree: &Tree, node: NodeId) -> Option<(SlotOrigin, NodeId)> {
    let origin = tree.slot_origin(node)?;
    let parent = tree.physical_parent(node)?;
    tree.virtual_extent(parent)?;
    Some((origin, parent))
}

pub(crate) fn scroll_axes(tree: &Tree, node: NodeId) -> ScrollAxes {
    tree.scroll(node).map_or(ScrollAxes::Both, |scroll| scroll.policy.axes)
}

pub(crate) fn style(
    tree: &Tree,
    node: NodeId,
    mut v: Visual,
    viewport: &WindowViewport,
    activatable: bool,
    reduced_motion: bool,
    backdrop_property: Option<&str>,
) -> String {
    if let Some(scale) = v.pressed_ancestor_scale
        && !reduced_motion
        && std::iter::successors(tree.logical_parent(node), |&ancestor| tree.logical_parent(ancestor))
            .any(|ancestor| tree.node(ancestor).is_some_and(|core| core.state.contains(State::PRESSED)))
    {
        let transform = v.transform.get_or_insert_default();
        transform.scale[0] *= scale[0];
        transform.scale[1] *= scale[1];
    }
    let core = tree.node(node).expect("style for a retained node");
    let kind = core.kind;
    let l = tree.layout_style_ref(node);
    let text_style = tree.text_style(node);
    let extent = tree.virtual_extent(node);
    let virtual_extent = extent.is_some();
    let virtual_slot = virtual_slot(tree, node);
    let parent_scroll_axes = virtual_slot.map(|(_, parent)| scroll_axes(tree, parent));
    let stretch_width = parent_scroll_axes == Some(ScrollAxes::Y) && l.size.width.is_none();
    let stretch_height = parent_scroll_axes == Some(ScrollAxes::X) && l.size.height.is_none();
    let theme = tree.theme_at(node);
    let scheme = if kind == NodeKind::Root || tree.has_authored_theme(node) {
        match theme.scheme {
            ColorScheme::Light => "light",
            ColorScheme::Dark => "dark",
        }
    } else {
        "inherit"
    };
    let positioned_content = matches!(kind, NodeKind::Canvas | NodeKind::Icon | NodeKind::Media)
        || tree.paint(node).is_some_and(|slot| slot.custom.is_some())
        || tree.editor(node).is_some_and(|editor| editor.is_rich())
        || tree.native(node).is_some_and(|slot| slot.props.is_some());
    let display = match l.display {
        Display::None => "none",
        Display::Flex if kind == NodeKind::Link => "inline",
        Display::Flex if matches!(kind, NodeKind::Text | NodeKind::TextInput | NodeKind::Image | NodeKind::Media) => "block",
        Display::Flex => "flex",
        Display::Grid | Display::Overlay => "grid",
    };
    let direction = match l.flex_direction {
        FlexDirection::Row => "row",
        FlexDirection::Column => "column",
        FlexDirection::RowReverse => "row-reverse",
        FlexDirection::ColumnReverse => "column-reverse",
    };
    let wrap = match l.flex_wrap {
        FlexWrap::NoWrap => "nowrap",
        FlexWrap::Wrap => "wrap",
        FlexWrap::WrapReverse => "wrap-reverse",
    };
    let positioned_inline = kind == NodeKind::Link && v.z_index != 0;
    let needs_position = positioned_content || positioned_inline || virtual_extent;
    let position = match l.position {
        Position::Static if needs_position => "relative",
        Position::Static => "static",
        Position::Absolute => "absolute",
        Position::Relative => "relative",
        Position::Fixed => "fixed",
        Position::Sticky => "sticky",
    };
    let mut css = format!(
        "box-sizing:border-box;--octara-fold-clip:initial;--octara-motion-clip:initial;clip-path:var(--octara-fold-clip,var(--octara-motion-clip,none));color-scheme:{scheme};display:{display};position:{position};flex-direction:{direction};flex-wrap:{wrap};flex-grow:{};flex-shrink:{};",
        l.flex_grow, l.flex_shrink,
    );
    let has_text = matches!(kind, NodeKind::Text | NodeKind::TextInput | NodeKind::Link);
    if !has_text {
        // Structural layout and scroll offsets use the same physical axes as Taffy.
        css.push_str("direction:ltr;");
    } else {
        let _ =
            write!(css, "--octara-text-scale:{};--octara-text-direction:{};", text_style.text_scale, text_direction(text_style.direction));
    }
    let _ = write!(css, "isolation:isolate;z-index:{};", v.z_index);
    if let Some(link) = tree.link(node)
        && let Some(text) = tree.physical_parent(node).and_then(|parent| tree.text(parent))
        && text.runs.iter().any(|(range, _)| range.contains(&link.range.start))
    {
        css.push_str("text-decoration:none;");
    }
    for (name, value) in [
        ("width", l.size.width),
        ("height", l.size.height),
        ("min-width", l.min_size.width),
        ("min-height", l.min_size.height),
        ("max-width", l.max_size.width),
        ("max-height", l.max_size.height),
        ("flex-basis", l.flex_basis),
    ] {
        if matches!(name, "max-width" | "max-height") && value.is_none() {
            let _ = write!(css, "{name}:none;");
        } else {
            let _ = write!(css, "{name}:{};", length_or_auto(value));
        }
    }
    if let Some(extent) = extent
        && !l.contain.contains(Contain::SIZE)
        && node != tree.root()
        && node != tree.overlay_root()
    {
        let axes = scroll_axes(tree, node);
        let border_px = |length| match length {
            LayoutLength::Px(px) | LayoutLength::Calc { px, .. } => px.max(0.0),
            LayoutLength::Pct(_) => 0.0,
        };
        // The extent starts at the padding edge, so only the borders add to its preferred size.
        if axes.allows_x() && l.overflow_x.scrolls() && l.size.width.is_none() && !stretch_width {
            let width = extent.content_size.width + border_px(l.border.left) + border_px(l.border.right);
            let _ = write!(css, "width:{width}px;");
        }
        if axes.allows_y() && l.overflow_y.scrolls() && l.size.height.is_none() && !stretch_height {
            let height = extent.content_size.height + border_px(l.border.top) + border_px(l.border.bottom);
            let _ = write!(css, "height:{height}px;");
        }
    }
    for (name, value) in [
        ("padding-top", l.padding.top),
        ("padding-right", l.padding.right),
        ("padding-bottom", l.padding.bottom),
        ("padding-left", l.padding.left),
        ("column-gap", l.gap.width),
        ("row-gap", l.gap.height),
    ] {
        let _ = write!(css, "{name}:{};", length(value));
    }
    for (name, value) in [
        ("border-top-width", l.border.top),
        ("border-right-width", l.border.right),
        ("border-bottom-width", l.border.bottom),
        ("border-left-width", l.border.left),
    ] {
        // CSS border widths take absolute lengths.
        let value = match value {
            LayoutLength::Calc { px, .. } => LayoutLength::Px(px.max(0.0)),
            value => value,
        };
        let _ = write!(css, "{name}:{};", length(value));
    }
    for (name, value) in [("top", l.inset.top), ("right", l.inset.right), ("bottom", l.inset.bottom), ("left", l.inset.left)] {
        if needs_position && l.position == Position::Static && matches!(name, "top" | "right" | "bottom" | "left") {
            continue;
        }
        let _ = write!(css, "{name}:{};", length_or_auto(value));
    }
    for (name, value) in [("align-items", Some(l.align_items)), ("align-self", l.align_self)] {
        if let Some(value) = value {
            let word = match value {
                AlignItems::Normal => "normal",
                // Text direction does not change the direction of the item's layout box.
                AlignItems::Start | AlignItems::SelfStart => "start",
                AlignItems::End | AlignItems::SelfEnd => "end",
                AlignItems::FlexStart => "flex-start",
                AlignItems::FlexEnd => "flex-end",
                AlignItems::Center => "center",
                AlignItems::Baseline => "baseline",
                AlignItems::Stretch => "stretch",
            };
            let _ = write!(css, "{name}:{word};");
        }
    }
    {
        let word = match l.justify_content {
            JustifyContent::Normal => "normal",
            JustifyContent::Start => "start",
            JustifyContent::End => "end",
            JustifyContent::FlexStart => "flex-start",
            JustifyContent::FlexEnd => "flex-end",
            JustifyContent::Center => "center",
            JustifyContent::Stretch => "stretch",
            JustifyContent::SpaceBetween => "space-between",
            JustifyContent::SpaceEvenly => "space-evenly",
            JustifyContent::SpaceAround => "space-around",
        };
        let _ = write!(css, "justify-content:{word};");
    }
    if virtual_slot.is_some() {
        css.push_str(if l.contain.contains(Contain::SIZE) { "contain:size layout style paint;" } else { "contain:layout style paint;" });
    } else {
        containment(&mut css, l.contain);
    }
    for (name, value) in [("overflow-x", l.overflow_x), ("overflow-y", l.overflow_y)] {
        let word = match value {
            Overflow::Visible => "visible",
            Overflow::Clip => "clip",
            Overflow::Hidden => "hidden",
            Overflow::Auto => "auto",
            Overflow::Scroll => "scroll",
        };
        let _ = write!(css, "{name}:{word};");
    }
    if let Some(ratio) = l.aspect_ratio {
        let _ = write!(css, "aspect-ratio:{ratio};");
    }
    for (name, n) in [("grid-template-columns", l.grid_columns), ("grid-template-rows", l.grid_rows)] {
        if n != 0 {
            let _ = write!(css, "{name}:repeat({n},minmax(0,1fr));");
        }
    }
    for (name, placement) in [
        ("grid-column-start", l.grid_column.start),
        ("grid-column-end", l.grid_column.end),
        ("grid-row-start", l.grid_row.start),
        ("grid-row-end", l.grid_row.end),
    ] {
        match placement {
            GridPos::Line(line) => {
                let _ = write!(css, "{name}:{line};");
            }
            GridPos::Span(span) => {
                let _ = write!(css, "{name}:span {span};");
            }
            GridPos::Auto => {}
        }
    }
    if let Some(parent) = tree.physical_parent(node) {
        let style = tree.layout_style_ref(parent);
        if style.display == Display::Overlay {
            css.push_str("grid-area:1/1;");
        }
        if l.divider {
            let dimension = match style.flex_direction {
                FlexDirection::Row | FlexDirection::RowReverse => "width",
                FlexDirection::Column | FlexDirection::ColumnReverse => "height",
            };
            let _ = write!(css, "{dimension}:1px;align-self:stretch;flex-shrink:0;");
        }
    }
    let family = font_family(text_style.family);
    let _ = write!(
        css,
        "font-family:{family};font-size:{}px;line-height:{}px;font-weight:{};font-style:{};letter-spacing:{}px;font-variant-numeric:{};color:{};border-style:solid;border-color:{};opacity:{};",
        text_style.font_size,
        text_style.line_height,
        text_style.weight,
        if text_style.italic { "italic" } else { "normal" },
        text_style.letter_spacing,
        if text_style.tabular_nums { "tabular-nums" } else { "normal" },
        color(v.text),
        color(v.border),
        v.opacity,
    );
    css.push_str("border-radius:");
    for (corner, radius) in v.radius.into_iter().enumerate() {
        if corner != 0 {
            css.push(' ');
        }
        if radius == f32::INFINITY {
            css.push_str("calc(infinity * 1px)");
        } else if radius == f32::NEG_INFINITY {
            css.push_str("var(--octara-concentric-radius,0px)");
        } else {
            let _ = write!(css, "{radius}px");
        }
    }
    css.push(';');
    let motion_transform =
        v.layout_animation.is_animated() || v.matched_geometry.is_some() || v.transition.is_some() || v.animation.is_animated();
    if virtual_slot.is_some() || v.transform.is_some() || motion_transform {
        css.push_str("--octara-motion-transform:initial;--octara-motion-origin:initial;--octara-slot-transform:initial;");
        css.push_str("--octara-authored-transform:initial;--octara-authored-origin:initial;");
    }
    if let Some((SlotOrigin(origin), _)) = virtual_slot {
        let _ = write!(css, "--octara-slot-transform:translate3d({}px,{}px,0);", origin.x, origin.y);
    }
    if let Some(transform) = v.transform {
        css.push_str("--octara-authored-transform:");
        if let Some(distance) = transform.perspective.filter(|distance| distance.is_finite() && *distance >= 0.0) {
            let _ = write!(css, "perspective({}px) ", distance.max(1.0));
        }
        css.push_str("matrix3d(");
        let local = octara_core::model::style::Transform3D { perspective: None, ..transform };
        for (index, value) in local.matrix().into_iter().flatten().enumerate() {
            if index != 0 {
                css.push(',');
            }
            let _ = write!(css, "{value}");
        }
        let origin = transform.origin;
        let _ = write!(css, ");--octara-authored-origin:{} {} {}px;", length(origin.x), length(origin.y), origin.z);
    }
    if virtual_slot.is_some() || v.transform.is_some() {
        css.push_str(
            "transform:var(--octara-slot-transform,) var(--octara-motion-transform,var(--octara-authored-transform,translate3d(0,0,0)));",
        );
    } else if motion_transform {
        css.push_str("transform:var(--octara-motion-transform,none);");
    }
    if v.transform.is_some() || motion_transform {
        css.push_str("transform-origin:var(--octara-motion-origin,var(--octara-authored-origin,50% 50%));");
    }
    let gradient = v.gradient.map(|gradient| {
        format!(
            "linear-gradient({}deg,{} {}%,{} {}%)",
            gradient.angle,
            color(gradient.from.0),
            gradient.from.1 * 100.0,
            color(gradient.to.0),
            gradient.to.1 * 100.0
        )
    });
    backdrop::resolve(&mut css, tree, node, viewport.scale, v, backdrop_property, gradient);
    let shadows = v.shadow.resolve(theme);
    if !shadows.is_empty() {
        css.push_str("box-shadow:");
        for (index, shadow) in shadows.iter().enumerate() {
            if index != 0 {
                css.push(',');
            }
            let _ = write!(
                css,
                "{}px {}px {}px {}px {}",
                shadow.offset.0,
                shadow.offset.1,
                shadow.blur_radius,
                shadow.spread_radius,
                color(shadow.color)
            );
        }
        css.push(';');
    }
    if let Some(ring) = v.ring {
        let _ = write!(css, "outline:{}px solid {};outline-offset:{}px;", ring.width, color(ring.color), ring.offset);
    }
    if !reduced_motion {
        transitions(&mut css, v.animation, true);
    } else {
        transitions(&mut css, octara_core::model::motion::PropClass::Opacity.reduced(v.animation), false);
    }
    if kind == NodeKind::Text {
        css.push_str(match l.text_block_align() {
            Align::Start | Align::Stretch => "",
            Align::Center => "align-content:safe center;",
            Align::End => "align-content:safe end;",
        });
        css.push_str(match text_style.wrap {
            Wrap::Words => "white-space:pre-wrap;overflow-wrap:break-word;",
            Wrap::Balance => "white-space:pre-wrap;overflow-wrap:break-word;text-wrap:balance;",
            Wrap::Pretty => "white-space:pre-wrap;overflow-wrap:break-word;text-wrap:pretty;",
            Wrap::None => "white-space:pre;",
            Wrap::Truncate => "white-space:nowrap;overflow:hidden;text-overflow:ellipsis;",
        });
        if l.min_size.width.is_none() && text_style.wrap != Wrap::None {
            css.push_str("min-inline-size:0;");
        }
        if display != "none"
            && text_style.wrap.allows_soft_wrap()
            && let Some(lines) = text_style.max_lines.filter(|lines| *lines > 0)
        {
            let _ = write!(css, "display:-webkit-box;-webkit-box-orient:vertical;-webkit-line-clamp:{lines};overflow:hidden;");
        }
    }
    if let Some(image) = tree.image(node) {
        let _ = write!(css, "object-fit:{};", object_fit(image.fit));
    }
    if let Some(media) = tree.media_source(node) {
        let (width, height) = media.natural_size().unwrap_or((300, 150));
        if width > 0 && height > 0 {
            let _ = write!(css, "aspect-ratio:{width}/{height};");
        }
        if l.size.width.is_none() && l.size.height.is_none() && !(l.inset.left.is_some() && l.inset.right.is_some()) {
            let _ = write!(css, "width:{width}px;");
        }
    }
    if matches!(kind, NodeKind::Text | NodeKind::TextInput) || activatable {
        let align = match text_style.align {
            TextAlign::Start => "start",
            TextAlign::Center => "center",
            TextAlign::End => "end",
            TextAlign::Left => "left",
            TextAlign::Right => "right",
            TextAlign::Justify => "justify",
        };
        let _ = write!(css, "text-align:{align};");
    }
    if matches!(kind, NodeKind::Text | NodeKind::TextInput) {
        text_decoration(&mut css, text_style.underline, text_style.strike);
    }
    let cursor = match resolve_cursor(tree, Some(node)) {
        CursorStyle::Auto => "auto",
        CursorStyle::Arrow => "default",
        CursorStyle::IBeam => "text",
        CursorStyle::PointingHand => "pointer",
        CursorStyle::Crosshair => "crosshair",
        CursorStyle::OpenHand => "grab",
        CursorStyle::ClosedHand => "grabbing",
        CursorStyle::ResizeLeftRight => "ew-resize",
        CursorStyle::ResizeUpDown => "ns-resize",
        CursorStyle::ResizeColumn => "col-resize",
        CursorStyle::ResizeRow => "row-resize",
        CursorStyle::OperationNotAllowed => "not-allowed",
        CursorStyle::Wait => "wait",
        CursorStyle::Move => "move",
        CursorStyle::Help => "help",
        CursorStyle::None => "none",
        CursorStyle::ContextMenu => "context-menu",
        CursorStyle::Progress => "progress",
        CursorStyle::Cell => "cell",
        CursorStyle::VerticalText => "vertical-text",
        CursorStyle::Alias => "alias",
        CursorStyle::Copy => "copy",
        CursorStyle::NoDrop => "no-drop",
        CursorStyle::AllScroll => "all-scroll",
        CursorStyle::ResizeNorth => "n-resize",
        CursorStyle::ResizeEast => "e-resize",
        CursorStyle::ResizeSouth => "s-resize",
        CursorStyle::ResizeWest => "w-resize",
        CursorStyle::ResizeNorthEast => "ne-resize",
        CursorStyle::ResizeNorthWest => "nw-resize",
        CursorStyle::ResizeSouthEast => "se-resize",
        CursorStyle::ResizeSouthWest => "sw-resize",
        CursorStyle::ResizeNorthEastSouthWest => "nesw-resize",
        CursorStyle::ResizeNorthWestSouthEast => "nwse-resize",
        CursorStyle::ZoomIn => "zoom-in",
        CursorStyle::ZoomOut => "zoom-out",
    };
    let _ = write!(css, "cursor:{cursor};");
    if kind == NodeKind::TextInput {
        css.push_str("appearance:none;resize:none;");
        if let Some(editor) = tree.editor(node).filter(|editor| editor.is_rich()) {
            if editor.multiline {
                css.push_str("white-space:pre-wrap;overflow-wrap:break-word;");
                if l.min_size.height.is_none() {
                    let height = text_style.line_height * f32::from(editor.rows.0.max(1));
                    let _ = write!(css, "min-block-size:{height}px;");
                }
            } else {
                css.push_str("white-space:pre;overflow-x:auto;overflow-y:hidden;");
            }
        }
    }
    let drag_source = tree.drag_drop(node).is_some_and(|slot| slot.source.is_some());
    let managed_touch_scroll = tree.scroll(node).is_some()
        && (tree.handler(node, HandlerKind::Overscroll).is_some()
            || core.flags.intersects(NodeFlags::DISMISS_KEYBOARD_IMMEDIATELY | NodeFlags::DISMISS_KEYBOARD_INTERACTIVELY));
    if drag_source || managed_touch_scroll || tree.handler(node, HandlerKind::Drag).is_some() {
        css.push_str("touch-action:none;");
    }
    let selection = v.user_select.or_else(|| {
        if drag_source {
            Some(UserSelect::None)
        } else if kind != NodeKind::TextInput {
            tree.user_select(node).or_else(|| {
                (tree.logical_parent(node) != tree.physical_parent(node))
                    .then(|| if tree.region_of(node).is_some() { UserSelect::Text } else { UserSelect::None })
            })
        } else {
            None
        }
    });
    match selection {
        Some(UserSelect::None) => css.push_str("user-select:none;"),
        Some(UserSelect::Text) => css.push_str("user-select:text;"),
        None => {}
    }
    if let Some(scroll) = tree.scroll(node) {
        use octara_core::model::scroll::{OverscrollBehavior, ScrollChaining};
        // CSS has no value that suppresses overscroll affordances while allowing chaining.
        // An explicit clamp takes precedence over chaining in the browser.
        if scroll.policy.overscroll == OverscrollBehavior::Clamp {
            css.push_str("overscroll-behavior:none;");
        } else if scroll.policy.chaining == ScrollChaining::Stop {
            css.push_str("overscroll-behavior:contain;");
        }
        let anchors = !virtual_extent && tree.maintains_scroll_anchor(node);
        css.push_str(if anchors { "overflow-anchor:auto;" } else { "overflow-anchor:none;" });
        match v.scrollbar {
            ScrollbarVisibility::Auto => css.push_str("scrollbar-width:thin;"),
            ScrollbarVisibility::Always => {
                let (thumb, _) = ColorToken::LabelTertiary.alpha(0.55).resolve(theme);
                let _ = write!(css, "scrollbar-width:thin;scrollbar-color:{} transparent;", color(thumb));
            }
            ScrollbarVisibility::Hidden => css.push_str("scrollbar-width:none;"),
        }
    } else if core.flags.contains(NodeFlags::DECORATIVE) {
        css.push_str("overflow-anchor:none;");
    }
    if node == tree.root() {
        css.push_str("position:relative;width:100%;height:100%;");
    }
    if node == tree.overlay_root() {
        css.push_str("position:absolute;inset:0;z-index:2147483647;");
    }
    if node == tree.overlay_root() || core.flags.contains(NodeFlags::POINTER_EVENTS_NONE) {
        css.push_str("pointer-events:none;");
    } else if v.pointer_events == Some(true)
        || tree.physical_parent(node).is_some_and(|parent| {
            parent == tree.overlay_root() || tree.node(parent).is_some_and(|parent| parent.flags.contains(NodeFlags::POINTER_EVENTS_NONE))
        })
    {
        css.push_str("pointer-events:auto;");
    }
    if tree.overlay(node).is_some_and(|slot| slot.target.is_some() || slot.mount.is_some()) && !tree.is_shown(node) {
        css.push_str("display:none;");
    }
    if let Some(slot) = tree.overlay(node)
        && let Some((_, placement)) = slot.target
    {
        css.push_str("position:absolute;right:auto;bottom:auto;");
        if slot.placed.is_none() {
            css.push_str("visibility:hidden;");
        }
        let safe = viewport.visible_bounds();
        let available = viewport.overlay_bounds_for(slot.placed.map(|placed| Point::new(placed.x, placed.y)));
        let restricted = available != safe;
        let inset = if restricted { placement.viewport_inset.min(available.w.min(available.h) * 0.25) } else { placement.viewport_inset };
        if placement.fit || restricted {
            let (property, extent) = match placement.side {
                Side::Top | Side::Bottom => ("max-width", available.w),
                Side::Left | Side::Right => ("max-height", available.h),
            };
            let _ = write!(css, "{property}:{}px;", (extent - 2.0 * inset).max(0.0));
        }
        if restricted {
            css.push_str("min-width:0;min-height:0;");
        }
        if let Some(Placed { x, y, side, limit, .. }) = slot.placed {
            let _ = write!(css, "left:{x}px;top:{y}px;");
            if restricted {
                let mut width = (available.right() - x - inset).max(0.0);
                let mut height = (available.bottom() - y - inset).max(0.0);
                if let Some(limit) = limit {
                    match side {
                        Side::Top | Side::Bottom => height = height.min(limit),
                        Side::Left | Side::Right => width = width.min(limit),
                    }
                }
                let _ = write!(css, "max-width:{width}px;max-height:{height}px;overflow:auto;");
                let (left, top, right, bottom) = (available.x - x, available.y - y, available.right() - x, available.bottom() - y);
                let _ =
                    write!(css, "--octara-fold-clip:polygon({left}px {top}px,{right}px {top}px,{right}px {bottom}px,{left}px {bottom}px);");
            } else if let Some(limit) = limit {
                let axis = match side {
                    Side::Top | Side::Bottom => "height",
                    Side::Left | Side::Right => "width",
                };
                let _ = write!(css, "max-{axis}:{limit}px;overflow:auto;");
            }
        } else {
            css.push_str("left:0;top:0;visibility:hidden;");
        }
    }
    if virtual_slot.is_some() {
        let right = if stretch_width { "0" } else { "auto" };
        let bottom = if stretch_height { "0" } else { "auto" };
        // Use the border-box origin and constrain the auto cross-axis size to the scrollport.
        let _ = write!(css, "position:absolute;top:0;left:0;right:{right};bottom:{bottom};margin:0;grid-area:auto;");
    }
    css
}
