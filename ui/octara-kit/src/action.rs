//! Buttons and grouped actions.

pub mod button;
pub mod button_group;
pub mod icon_button;
pub mod toggle_button;

/// Semantic colors shared by badges and callouts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Neutral,
    Accent,
    Success,
    Warning,
    Danger,
}
