//! Compile the standard and increased-contrast palettes from the runtime generator.

#[path = "src/model/theme/palette_fields.rs"]
mod palette_fields;
#[path = "src/model/theme/perceptual.rs"]
mod perceptual;
#[path = "src/model/theme/system_palette.rs"]
mod system_palette;

use color::{AlphaColor, Srgb};
use std::{env, fmt::Write, fs, path::PathBuf};
use system_palette::{ColorScheme, Contrast, ThemeSeed};

type Color = AlphaColor<Srgb>;

macro_rules! palette {
    ($($(#[$doc:meta])* $token:ident => $field:ident = $index:literal),+ $(,)?) => {
        struct Palette {
            $($field: Color,)+
        }

        impl Palette {
            fn write_fields(&self, source: &mut String) {
                $(writeln!(source, "    {}: Color::new({:?}),", stringify!($field), self.$field.components).unwrap();)+
            }
        }
    };
}

palette_fields::palette_fields!(palette);

fn main() {
    for file in ["build.rs", "src/model/theme/palette_fields.rs", "src/model/theme/perceptual.rs", "src/model/theme/system_palette.rs"] {
        println!("cargo:rerun-if-changed={file}");
    }
    let mut source = String::new();
    for (name, scheme) in [("LIGHT", ColorScheme::Light), ("DARK", ColorScheme::Dark)] {
        for (prefix, contrast) in [("SYSTEM", Contrast::Standard), ("INCREASED", Contrast::Increased)] {
            let seed = ThemeSeed { contrast, ..ThemeSeed::system(scheme) };
            writeln!(source, "const {prefix}_{name}: Palette = Palette {{").unwrap();
            seed.palette(false).write_fields(&mut source);
            writeln!(source, "}};").unwrap();
        }
    }
    let dir = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo supplies OUT_DIR"));
    fs::write(dir.join("system_palette.rs"), source).expect("write the compiled system palettes");
}
