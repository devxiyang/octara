//! Renders icons to a PNG with the native GPU renderer:
//!
//! ```text
//! cargo run -p octara-kit --example gallery -- gallery.png [query]
//! ```
//!
//! With a query, the icons `icons::search` finds; without, a sample in several sizes, weights
//! (Regular and Fill), and colors, inside buttons and on both themes.

#[cfg(target_arch = "wasm32")]
fn main() {}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    gallery::run();
}

#[cfg(not(target_arch = "wasm32"))]
mod gallery {
    use octara::prelude::*;
    use octara_core::model::{
        style::FlexWrap,
        text::Wrap,
        theme::{RadiusToken, rgb},
    };
    use octara_kit::icons::{self as icons, IconWeight};
    use octara_pipeline::{NativeEngine, NativeEngineConfig};

    fn tile(e: &'static icons::Entry) -> El {
        vstack()
            .width(88)
            .align(octara::Align::Center)
            .spacing(spacing_steps(1.0))
            .child(icon(e.icon.into()).size(spacing_steps(6.0)))
            .child(text(e.name).font(Font::Caption).foreground(ColorToken::LabelSecondary).text_wrap(Wrap::Truncate))
    }

    fn sample() -> View {
        let sample = [
            icons::MAGNIFYING_GLASS,
            icons::HOUSE,
            icons::GEAR,
            icons::USER,
            icons::BELL,
            icons::HEART,
            icons::STAR,
            icons::TRASH,
            icons::PENCIL,
            icons::PLUS,
            icons::X,
            icons::CHECK,
        ];
        let row_of = |size: fn(El) -> El, weight: IconWeight| {
            hstack().spacing(spacing_steps(4.0)).children(sample.map(|entry| size(icon(entry.weight(weight)))))
        };
        let button = |label: &'static str, i: icons::PhosphorIcon, primary: bool| {
            let b = hstack()
                .spacing(spacing_steps(2.0))
                .align(octara::Align::Center)
                .padding(octara::Edges::horizontal(spacing_steps(4.0)))
                .padding(octara::Edges::vertical(spacing_steps(2.0)))
                .corner_radius(RadiusToken::Medium)
                .child(icon(if primary { i.filled() } else { i.into() }))
                .child(text(label));
            if primary {
                b.background(ColorToken::Accent).foreground(ColorToken::OnAccent)
            } else {
                b.border(1.0).border_color(ColorToken::Border)
            }
        };
        vstack()
            .size(fraction(1.0))
            .padding(spacing_steps(6.0))
            .spacing(spacing_steps(4.0))
            .background(ColorToken::Canvas)
            .child(
                text("Phosphor Regular · 12 px · 16 px · 20 px · 24 px · 32 px")
                    .font(Font::Subheadline)
                    .foreground(ColorToken::LabelSecondary),
            )
            .child(row_of(|e| e.size(spacing_steps(3.0)), IconWeight::Regular))
            .child(row_of(|e| e.size(spacing_steps(4.0)), IconWeight::Regular))
            .child(row_of(|e| e.size(spacing_steps(5.0)), IconWeight::Regular))
            .child(row_of(|e| e.size(spacing_steps(6.0)), IconWeight::Regular))
            .child(row_of(|e| e.size(spacing_steps(8.0)), IconWeight::Regular))
            .child(text("Phosphor Fill · 16 px · 24 px").font(Font::Subheadline).foreground(ColorToken::LabelSecondary))
            .child(row_of(|e| e.size(spacing_steps(4.0)), IconWeight::Fill))
            .child(row_of(|e| e.size(spacing_steps(6.0)), IconWeight::Fill))
            .child(
                text("In buttons & tinted fills: icons inherit text color").font(Font::Subheadline).foreground(ColorToken::LabelSecondary),
            )
            .child(
                hstack()
                    .spacing(spacing_steps(3.0))
                    .child(button("Search", icons::MAGNIFYING_GLASS, true))
                    .child(button("Save", icons::FLOPPY_DISK, false))
                    .child(button("Delete", icons::TRASH, false).foreground(ColorToken::Danger))
                    .child(
                        hstack().spacing(spacing_steps(3.0)).children(
                            [rgb(0xef4444), rgb(0xf59e0b), rgb(0x10b981), rgb(0x3b82f6), rgb(0x8b5cf6)]
                                .map(|c| icon(icons::HEART.filled()).size(spacing_steps(6.0)).foreground(c)),
                        ),
                    ),
            )
            .into()
    }

    use octara_render::frame::{RamFrameWriter, assets::CpuAssetResolver};

    pub(super) fn run() {
        let mut args = std::env::args().skip(1);
        let out = args.next().unwrap_or_else(|| "gallery.png".into());
        let query: Option<String> = args.next();
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        let mut capture =
            octara_render_metal::MetalFrameSession::new(octara_render_metal::GpuContext::system_default_frame().unwrap()).unwrap();
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        let mut capture =
            octara_render_vulkan::VulkanFrameCapture::new(octara_render_vulkan::GpuContext::headless_frame().unwrap()).unwrap();
        let mut shots = Vec::new();
        for theme in [Theme::system(octara::ColorScheme::Light), Theme::system(octara::ColorScheme::Dark)] {
            let q = query.clone();
            let mut app = App::new(|_, _| Box::new(NativeEngine::new(NativeEngineConfig::default())));
            let options = WindowOptions {
                viewport: WindowViewport {
                    size: Size::new(720.0, 520.0),
                    scale: 2.0,
                    safe_area: None,
                    keyboard_inset: 0.0,
                    ..Default::default()
                },
                presentation: WindowPresentation { theme, ..Default::default() },
                ..Default::default()
            };
            let viewport = options.viewport.clone();
            let window = app
                .open_window(options, move |_| match &q {
                    Some(q) => hstack()
                        .size(fraction(1.0))
                        .padding(spacing_steps(4.0))
                        .spacing(spacing_steps(2.0))
                        .wrap(FlexWrap::Wrap)
                        .align(octara::Align::Start)
                        .background(ColorToken::Canvas)
                        .children(icons::search(q).into_iter().take(120).map(tile))
                        .into(),
                    None => sample(),
                })
                .unwrap();
            let at = app.runtime().now();
            let (frame, assets) = app
                .runtime_mut()
                .with_host_engine_mut::<NativeEngine, _>(window, |tree, engine| {
                    let sample = engine.sample_capture(tree, viewport, at).unwrap();
                    let mut writer = RamFrameWriter::new(sample.viewport_px(), sample.viewport.scale);
                    let mut resolver = CpuAssetResolver::default();
                    sample.emit(&mut writer, &mut resolver).unwrap();
                    (writer.finish().unwrap(), resolver.finish())
                })
                .unwrap();
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            let shot = capture.capture(frame.view(), &assets).unwrap();
            #[cfg(not(any(target_os = "macos", target_os = "ios")))]
            let shot = {
                let [width, height] = frame.view().header.viewport_px.map(|axis| axis.ceil() as u32);
                capture.capture(frame.view(), &assets, width, height, [0.0; 4]).unwrap()
            };
            shots.push(shot);
        }
        // Light above dark.
        let mut writer = std::io::BufWriter::new(std::fs::File::create(&out).unwrap());
        let mut encoder = png::Encoder::new(&mut writer, shots[0].width(), shots[0].height() * 2);
        encoder.set_color(png::ColorType::Rgba);
        let rgba = shots.into_iter().flat_map(|picture| picture.into_rgba()).collect::<Vec<_>>();
        encoder.write_header().unwrap().write_image_data(&rgba).unwrap();
        eprintln!("wrote {out}");
    }
}
