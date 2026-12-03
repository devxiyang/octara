//! Built-in theme palettes.

use super::{ColorScheme, Theme, palette, rgb};

impl Theme {
    pub fn light() -> Theme {
        use palette::{BLUE, EMERALD, ROSE, WHITE, ZINC};
        Theme::base(
            "light",
            ColorScheme::Light,
            [
                WHITE,
                ZINC.s100,
                ZINC.s50,
                ZINC.s200,
                ZINC.s300,
                BLUE.s100,
                ZINC.s900,
                ZINC.s700,
                ZINC.s600,
                ZINC.s500,
                ZINC.s200,
                ZINC.s600,
                BLUE.s600,
                BLUE.s700,
                WHITE,
                BLUE.s600,
                BLUE.s200,
                BLUE.s700,
                EMERALD.s800,
                rgb(0x854B00),
                ROSE.s800,
                BLUE.s800,
                BLUE.s50,
                BLUE.s500,
            ],
        )
    }

    pub fn dark() -> Theme {
        use palette::{AMBER, BLUE, CYAN, EMERALD, ROSE, SLATE, WHITE, ZINC};
        Theme::base(
            "dark",
            ColorScheme::Dark,
            [
                ZINC.s950,
                ZINC.s900,
                ZINC.s800,
                SLATE.s800,
                ZINC.s700,
                BLUE.s950,
                ZINC.s50,
                ZINC.s300,
                SLATE.s300,
                SLATE.s400,
                ZINC.s700,
                ZINC.s400,
                rgb(0x0062D6),
                rgb(0x0A6EE2),
                WHITE,
                BLUE.s400,
                BLUE.s800,
                CYAN.s300,
                EMERALD.s300,
                AMBER.s300,
                ROSE.s300,
                rgb(0x0052B5),
                BLUE.s950,
                BLUE.s400,
            ],
        )
    }

    /// A dark high-contrast palette with distinct surfaces and strong outlines.
    pub fn high_contrast() -> Theme {
        use palette::{AMBER, BLACK, CYAN, EMERALD, ROSE, WHITE, ZINC};
        Theme::base(
            "high-contrast",
            ColorScheme::Dark,
            [
                BLACK,
                rgb(0x141414),
                rgb(0x1c1c1c),
                rgb(0x222222),
                rgb(0x303030),
                rgb(0x252b35),
                WHITE,
                ZINC.s100,
                ZINC.s200,
                ZINC.s200,
                ZINC.s400,
                WHITE,
                AMBER.s300,
                AMBER.s200,
                BLACK,
                CYAN.s200,
                rgb(0x203759),
                CYAN.s200,
                EMERALD.s200,
                AMBER.s200,
                ROSE.s200,
                AMBER.s100,
                rgb(0x373018),
                AMBER.s300,
            ],
        )
    }
}
