//! Convert the authored OKLCH system palette before compiling the runtime.

#[path = "src/model/theme/system_palette.rs"]
mod system_palette;

use color::Srgb;
use std::{env, fmt::Write, fs, path::PathBuf};
use system_palette::SYSTEM_SWATCHES;

fn main() {
    println!("cargo:rerun-if-changed=src/model/theme/system_palette.rs");
    let mut source = String::new();
    for (index, scheme) in ["LIGHT", "DARK"].into_iter().enumerate() {
        writeln!(source, "const SYSTEM_{scheme}: Palette = Palette {{").unwrap();
        for &(token, colors) in SYSTEM_SWATCHES {
            let color = colors[index].convert::<Srgb>();
            let [r, g, b, _] = color.to_rgba8().to_u8_array();
            let alpha = color.components[3];
            writeln!(source, "    {token}: rgb(0x{r:02x}{g:02x}{b:02x}).with_alpha({alpha:?}),").unwrap();
        }
        writeln!(source, "}};").unwrap();
    }
    let dir = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo supplies OUT_DIR"));
    fs::write(dir.join("system_palette.rs"), source).expect("write the compiled system palette");
}
