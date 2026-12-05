//! One field order for semantic tokens and the build-time palette generator.

macro_rules! palette_fields {
    ($define:ident) => {
        $define! {
            Canvas => canvas = 0,
            Surface => surface = 1,
            Elevated => elevated = 2,
            Fill => fill = 3,
            FillHover => fill_hover = 4,
            FillPressed => fill_pressed = 5,
            FillSelected => fill_selected = 6,
            Label => label = 7,
            LabelSecondary => label_secondary = 8,
            LabelTertiary => label_tertiary = 9,
            LabelQuaternary => label_quaternary = 10,
            Border => border = 11,
            Separator => separator = 12,
            Outline => outline = 13,
            Accent => accent = 14,
            AccentHover => accent_hover = 15,
            OnAccent => on_accent = 16,
            Focus => focus = 17,
            Selection => selection = 18,
            Info => info = 19,
            Success => success = 20,
            Warning => warning = 21,
            Danger => danger = 22,
            AccentPressed => accent_pressed = 23,
            AccentSubtle => accent_subtle = 24,
            AccentBorder => accent_border = 25,
            /// The inset surface of a control track or well.
            Recessed => recessed = 26,
            /// The resting face of an interactive control.
            ControlSurface => control_surface = 27,
            /// The interactive control stroke, distinct from decorative edges.
            ControlBorder => control_border = 28,
        }
    };
}

pub(super) use palette_fields;
