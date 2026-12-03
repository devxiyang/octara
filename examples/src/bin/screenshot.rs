//! Offscreen GPU capture of the native example applications.

use octara::{CaptureSource, Picture, prelude::*};
use octara_examples::{apps, capture, design_gallery, showcase, window_options};
use octara_pipeline::{NativeEngine, NativeEngineConfig};
use std::{path::Path, time::Duration};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (flags, args): (Vec<String>, Vec<String>) = std::env::args().skip(1).partition(|arg| arg.starts_with("--"));
    let gallery = flags.iter().any(|flag| flag == "--gallery");
    let bundled = !cfg!(feature = "system-fonts") || flags.iter().any(|flag| flag == "--bundled");
    let size = flags
        .iter()
        .find_map(|flag| flag.strip_prefix("--size="))
        .map(|size| {
            let (width, height) = size.split_once('x').ok_or("--size expects WIDTHxHEIGHT")?;
            Ok::<_, Box<dyn std::error::Error>>((width.parse::<f32>()?, height.parse::<f32>()?))
        })
        .transpose()?
        .unwrap_or(if gallery { design_gallery::SIZE } else { (800.0, 600.0) });
    let dir = args.first().map_or(Path::new("screenshots"), |arg| Path::new(arg));
    let scale = args.get(1).map(|arg| arg.parse::<f32>()).transpose()?.unwrap_or(2.0);
    if !scale.is_finite() || scale <= 0.0 {
        return Err("capture scale must be finite and positive".into());
    }
    std::fs::create_dir_all(dir)?;
    type Case = (&'static str, fn(&mut BuildCx<'_>) -> El);
    let examples: [Case; 8] = [
        ("showcase", showcase::showcase),
        ("workspace", |b| showcase::page(b, "workspace").expect("workspace card")),
        ("counter", apps::counter),
        ("todo", |b| apps::todo(b, 8)),
        ("chat", |b| apps::chat(b, 12)),
        ("settings", apps::settings),
        ("contacts", |b| apps::contacts(b, 20)),
        ("chat_virtual", |b| apps::chat_virtual(b, 1000)),
    ];
    type ViewFactory = Box<dyn FnOnce(&mut BuildCx<'_>) -> El>;
    type Capture = (String, ViewFactory);
    let cases: Vec<Capture> = if gallery {
        design_gallery::capture_cases()
            .map(|(name, options)| {
                let view: ViewFactory = Box::new(move |b| design_gallery::view_with(b, options));
                (name, view)
            })
            .collect()
    } else {
        examples
            .into_iter()
            .map(|(name, view)| {
                let view: ViewFactory = Box::new(view);
                (name.to_owned(), view)
            })
            .collect()
    };
    let mut capture = capture::provider();
    for (name, view) in cases {
        let mut app = App::new(move |_, _| {
            let mut engine = NativeEngine::direct(NativeEngineConfig { system_fonts: !bundled, ..Default::default() });
            if bundled {
                for data in [octara_render::fonts::cjk::REGULAR, octara_render::fonts::cjk::SEMIBOLD] {
                    engine.register_font_data(data.into(), &octara_render::fonts::cjk::SCRIPTS);
                }
            }
            Box::new(engine)
        });
        let mut options = window_options(name.as_str(), size.0, size.1);
        options.viewport.scale = scale;
        let window = app.open_window(options, view)?;
        if gallery {
            app.advance_to(Duration::from_millis(500))?;
        }
        let path = dir.join(format!("{name}.png"));
        let pixels = capture.capture_window(&mut app, window, CaptureSource::Painted)?.picture;
        write_png(&path, &pixels)?;
        println!("{}", path.display());
    }
    Ok(())
}

fn write_png(path: &Path, picture: &Picture) -> Result<(), Box<dyn std::error::Error>> {
    let mut png = png::Encoder::new(std::fs::File::create(path)?, picture.width(), picture.height());
    png.set_color(png::ColorType::Rgba);
    png.set_depth(png::BitDepth::Eight);
    png.write_header()?.write_image_data(picture.rgba())?;
    Ok(())
}
