//! Kit styling for caller-authored elements and Headless parts.

use crate::headless::action::interactive;
use crate::{ButtonVariant, ControlSize, TOUCH_TARGET};
use octara::prelude::*;

/// Gives a control a keyboard-visible focus outline and disabled styling.
pub fn focus_outline<C>(element: El<C>) -> El<C> {
    outline(element, State::FOCUS_VISIBLE)
}

/// Gives an editor a keyboard-visible focus outline.
pub fn input_outline<C>(element: El<C>) -> El<C> {
    outline(element, State::FOCUS_VISIBLE)
}

/// Gives a compound input a shared focus ring when any child has focus.
pub fn input_group_outline<C>(element: El<C>) -> El<C> {
    outline(element, State::FOCUS_WITHIN)
}

fn outline<C>(element: El<C>, state: State) -> El<C> {
    element
        .animation(Animation::ease_out(0.14))
        .ring(2)
        .ring_color(ColorToken::Focus.alpha(0.0))
        .for_state(state, |p| p.ring_color(ColorToken::Focus.alpha(0.55)))
        .disabled_style(|p| p.opacity(0.5))
}

pub(crate) fn button_root<C>(element: El<C>) -> El<C> {
    focus_outline(interactive::button(element))
}

/// Applies Kit button styling and Headless button behavior to a custom element.
#[track_caller]
pub(crate) fn button_part<C>(element: El<C>, size: ControlSize, variant: ButtonVariant) -> El<C> {
    let (height, horizontal, vertical, font) = match size {
        ControlSize::Small => (26.0, 2.0, 1.0, Font::Caption),
        ControlSize::Regular => (32.0, 3.0, 1.5, Font::Subheadline),
        ControlSize::Large => (40.0, 4.0, 2.0, Font::Body),
    };
    let element = button_root(element)
        .padding(octara::Edges::horizontal(spacing_steps(horizontal)))
        .padding(octara::Edges::vertical(spacing_steps(vertical)))
        .min_height(spacing_steps(height / 4.0))
        .for_input_mode(InputMode::Touch, |p| {
            p.min_width(TOUCH_TARGET).min_height(TOUCH_TARGET).padding(octara::Edges::vertical(spacing_steps(3.0)))
        })
        .align(octara::Align::Center)
        .distribute(octara::Distribute::Center)
        .shape(Shape::Concentric)
        .font_size(font)
        .font_weight(500)
        .foreground(ColorToken::Label)
        .style_in_env(|read, env, style| {
            read.with(env.theme, |theme| match theme.terminal_cell_size() {
                Some(cell) => style.padding(octara::Edges::xy(cell.width, 0.0)).min_height(cell.height),
                None => style,
            })
        });
    match variant {
        ButtonVariant::Primary => element
            .style_in_env(|read, env, style| {
                if read.get(env.appears_active) {
                    style.background(ColorToken::Accent).foreground(ColorToken::OnAccent)
                } else {
                    style.background(ColorToken::FillPressed).foreground(ColorToken::Label)
                }
            })
            .pressed(|style| style.background(ColorToken::AccentPressed)),
        ButtonVariant::Secondary => element
            .style_in_env(|read, env, style| {
                read.with(env.theme, |theme| {
                    if theme.terminal_cell_size().is_some() {
                        return style.background(ColorToken::Fill);
                    }
                    let style = style.border(1);
                    match theme.scheme {
                        ColorScheme::Light => {
                            style.background(ColorToken::Elevated).border_color(ColorToken::Border).shadow(Elevation::Subtle)
                        }
                        ColorScheme::Dark => {
                            let edge = theme.get(ColorToken::Border);
                            style.background(ColorToken::Fill).border_color(edge.with_alpha(edge.components[3] * 0.65))
                        }
                    }
                })
            })
            .for_state(State::HOVER, |p| p.background(ColorToken::FillHover))
            .for_state(State::PRESSED, |p| p.background(ColorToken::FillPressed)),
        ButtonVariant::Ghost => element
            .background(Color::TRANSPARENT)
            .animation(Animation::fade(0.12))
            .for_state(State::HOVER, |p| p.background(ColorToken::FillHover).animation(Animation::fade(0.05)))
            .for_state(State::PRESSED, |p| p.background(ColorToken::FillPressed)),
        ButtonVariant::Destructive => element
            .background(ColorToken::Danger.alpha(0.10))
            .foreground(ColorToken::Danger)
            .for_state(State::HOVER, |p| p.background(ColorToken::Danger.alpha(0.16)))
            .for_state(State::PRESSED, |p| p.background(ColorToken::Danger.alpha(0.22))),
    }
}

/// Gives nested controls the radius remaining after the surface's theme padding.
pub fn concentric<C>(element: El<C>, radius: RadiusToken, padding_steps: f32) -> El<C> {
    element
        .corner_radius(radius)
        .padding(spacing_steps(padding_steps))
        .theme(move |theme| theme.set_concentric_radius(radius, padding_steps))
}

/// Styles light and dark elevated surfaces, including their hairline edges.
pub fn elevated_surface<C>(element: El<C>) -> El<C> {
    element
        .background(ColorToken::Elevated)
        .border(1)
        .light(|s| s.border_color(rgb(0x000000).with_alpha(0.07)).shadow(Elevation::Floating))
        .dark(|s| s.border(0).border_top(1).border_color(rgb(0xffffff).with_alpha(0.08)).shadow(Shadows::None))
}

/// Styles the surface of an anchored popup.
pub fn popup_surface<C>(element: El<C>) -> El<C> {
    element
        .shape(Shape::Concentric)
        .padding(8)
        .shadow(Elevation::Floating)
        .spacing(spacing_steps(2.0))
        .material(Material::GlassRegular)
        .animation(Animation::snappy())
        .transition(Transition::popover())
        .foreground(ColorToken::Label)
}

/// Applies the Kit surface, border and focus ring to a standalone editor.
pub fn editor_style(editor: TextInput) -> TextInput {
    field_surface(editor_content(input_outline(editor)))
}

pub(crate) fn field_surface<C>(element: El<C>) -> El<C> {
    element.shape(Shape::Concentric).style_in_env(|read, env, style| {
        read.with(env.theme, |theme| {
            if theme.terminal_cell_size().is_some() {
                return style.background(ColorToken::Fill);
            }
            let surface = if theme.scheme == ColorScheme::Light { ColorToken::Canvas } else { ColorToken::Surface };
            style.background(surface).border(1).border_color(ColorToken::Border)
        })
    })
}

/// Styles an editor embedded in a compound input with its own surface and focus ring.
pub fn plain_editor_style(editor: TextInput) -> TextInput {
    editor_content(editor).border(0).ring(0)
}

pub(crate) fn editor_content(editor: TextInput) -> TextInput {
    editor
        .padding(octara::Edges::horizontal(spacing_steps(3.0)))
        .padding(octara::Edges::vertical(spacing_steps(1.5)))
        .for_input_mode(InputMode::Touch, |p| {
            p.padding(octara::Edges::vertical(spacing_steps(3.0))).min_height(TOUCH_TARGET).min_width(TOUCH_TARGET)
        })
        .font(Font::Subheadline)
        .foreground(ColorToken::Label)
        .background(Color::TRANSPARENT)
        .style_in_env(|read, env, style| {
            read.with(env.theme, |theme| match theme.terminal_cell_size() {
                Some(cell) => style.padding(octara::Edges::xy(cell.width, 0.0)),
                None => style,
            })
        })
}

/// Styles the scrolling container that holds a picker's options.
pub fn option_list<C>(element: El<C>) -> El<C> {
    element.spacing(spacing_steps(0.5)).shrink(1.0).scroll(octara::Axis::Vertical)
}

/// Styles a picker's option, including its selected, disabled and hover states.
pub fn option_row<C>(element: El<C>) -> El<C> {
    element
        .fill_width()
        .min_width(0)
        .shrink(0.0)
        .padding(octara::Edges::horizontal(spacing_steps(3.0)))
        .padding(octara::Edges::vertical(spacing_steps(1.5)))
        .for_input_mode(InputMode::Touch, |p| p.min_height(TOUCH_TARGET))
        .shape(Shape::Concentric)
        .monospaced_digits(true)
        .font(Font::Subheadline)
        .font_weight(500)
        .foreground(ColorToken::Label)
        .for_state(State::SELECTED, |p| p.foreground(ColorToken::Accent))
        .disabled_style(|p| p.opacity(0.5))
        .hover(|p| p.background(ColorToken::FillHover))
}
