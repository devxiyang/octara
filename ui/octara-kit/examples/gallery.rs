//! Renders icons to a PNG with the native GPU renderer:
//!
//! ```text
//! cargo run -p octara-kit --example gallery -- gallery.png [query]
//! ```
//!
//! With a query, the icons `icons::search` finds; without, a sample in several sizes, weights
//! (Regular and Fill), and colors, inside buttons and on both themes.

use octara::prelude::*;
use octara_core::model::{
    style::{AlignItems, FlexWrap},
    text::Wrap,
    theme::{RadiusToken, rgb},
};
use octara_kit::icons::{self as icons, IconWeight};
use octara_pipeline::{NativeEngine, NativeEngineConfig};

fn tile(e: &'static icons::Entry) -> El {
    col()
        .w(88)
        .align(AlignItems::Center)
        .gap(sp(1.0))
        .child(icon(e.icon.into()).size(sp(6.0)))
        .child(text(e.name).text_size(FontSizeToken::Xs).text_color(ColorToken::TextMuted).text_wrap(Wrap::Truncate))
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
    let row_of = |size: fn(El) -> El, weight: IconWeight| row().gap(sp(4.0)).children(sample.map(|entry| size(icon(entry.weight(weight)))));
    let button = |label: &'static str, i: icons::PhosphorIcon, primary: bool| {
        let b = row()
            .gap(sp(2.0))
            .align(AlignItems::Center)
            .px(sp(4.0))
            .py(sp(2.0))
            .rounded(RadiusToken::Md)
            .child(icon(if primary { i.filled() } else { i.into() }))
            .child(text(label));
        if primary { b.bg(ColorToken::Accent).text_color(ColorToken::AccentText) } else { b.border(1.0).border_color(ColorToken::Border) }
    };
    col()
        .size(rel(1.0))
        .p(sp(6.0))
        .gap(sp(4.0))
        .bg(ColorToken::Background)
        .child(
            text("Phosphor Regular · 12 px · 16 px · 20 px · 24 px · 32 px").text_size(FontSizeToken::Sm).text_color(ColorToken::TextMuted),
        )
        .child(row_of(|e| e.size(sp(3.0)), IconWeight::Regular))
        .child(row_of(|e| e.size(sp(4.0)), IconWeight::Regular))
        .child(row_of(|e| e.size(sp(5.0)), IconWeight::Regular))
        .child(row_of(|e| e.size(sp(6.0)), IconWeight::Regular))
        .child(row_of(|e| e.size(sp(8.0)), IconWeight::Regular))
        .child(text("Phosphor Fill · 16 px · 24 px").text_size(FontSizeToken::Sm).text_color(ColorToken::TextMuted))
        .child(row_of(|e| e.size(sp(4.0)), IconWeight::Fill))
        .child(row_of(|e| e.size(sp(6.0)), IconWeight::Fill))
        .child(text("In buttons & tinted fills: icons inherit text color").text_size(FontSizeToken::Sm).text_color(ColorToken::TextMuted))
        .child(
            row()
                .gap(sp(3.0))
                .child(button("Search", icons::MAGNIFYING_GLASS, true))
                .child(button("Save", icons::FLOPPY_DISK, false))
                .child(button("Delete", icons::TRASH, false).text_color(ColorToken::Danger))
                .child(
                    row().gap(sp(3.0)).children(
                        [rgb(0xef4444), rgb(0xf59e0b), rgb(0x10b981), rgb(0x3b82f6), rgb(0x8b5cf6)]
                            .map(|c| icon(icons::HEART.filled()).size(sp(6.0)).text_color(c)),
                    ),
                ),
        )
        .into()
}

use octara_render::frame::{RamFrameWriter, assets::CpuAssetResolver};

fn main() {
    let mut args = std::env::args().skip(1);
    let out = args.next().unwrap_or_else(|| "gallery.png".into());
    let query: Option<String> = args.next();
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let mut capture =
        octara_render_metal::MetalFrameSession::new(octara_render_metal::GpuContext::system_default_frame().unwrap()).unwrap();
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let mut capture = octara_render_vulkan::VulkanFrameCapture::new(octara_render_vulkan::GpuContext::headless_frame().unwrap()).unwrap();
    let mut shots = Vec::new();
    for theme in [Theme::light(), Theme::dark()] {
        let q = query.clone();
        let mut app = App::new(|_, _| Box::new(NativeEngine::direct(NativeEngineConfig::default())));
        let options = WindowOptions {
            viewport: WindowViewport { size: Size::new(720.0, 520.0), scale: 2.0, safe_area: None, keyboard_inset: 0.0 },
            presentation: WindowPresentation { theme, ..Default::default() },
            ..Default::default()
        };
        let viewport = options.viewport;
        let window = app
            .open_window(options, move |_| match &q {
                Some(q) => row()
                    .size(rel(1.0))
                    .p(sp(4.0))
                    .gap(sp(2.0))
                    .wrap(FlexWrap::Wrap)
                    .align(AlignItems::Start)
                    .bg(ColorToken::Background)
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
