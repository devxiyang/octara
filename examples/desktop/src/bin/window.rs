//! Launch an individual Octara example using the native host.

use octara_examples::{apps, design_gallery, failure, showcase, window_options};
use octara_examples_desktop::native;
use octara_host_native::ShellError;

fn main() -> Result<(), ShellError> {
    let mut args = std::env::args().skip(1);
    let name = args.next().unwrap_or_else(|| "showcase".into());
    if name == "counter" {
        return native::run_named_app(apps::counter_app(), Some("octara_examples::apps::counter_app"));
    }
    if name == "undo" {
        let (width, height) = apps::UNDO_DOCUMENT_SIZE;
        return native::run(window_options(apps::UNDO_DOCUMENT_TITLE, width, height), |b| apps::undo_document(b, "A"));
    }
    if name == "gallery" {
        let (width, height) = design_gallery::SIZE;
        return native::run(window_options(design_gallery::TITLE, width, height), design_gallery::view);
    }
    let options = window_options(format!("Octara — {name}"), 800.0, 700.0);
    match name.as_str() {
        "failure" => native::run(options, failure::view),
        "styles" => native::run(options, apps::styles),
        "gestures" => native::run(options, apps::gestures),
        "chat" => native::run(options, |b| apps::chat(b, 50)),
        "settings" => native::run(options, apps::settings),
        "contacts" => native::run(options, |b| apps::contacts(b, 200)),
        "contacts_virtual" => native::run(options, |b| apps::contacts_virtual(b, 100_000)),
        "chat_virtual" => native::run(options, |b| apps::chat_virtual(b, 100_000)),
        "todo" => native::run(options, |b| apps::todo(b, 30)),
        "windows" => native::run(options, apps::windows),
        "showcase" => match args.next() {
            Some(card) if showcase::CARDS.iter().any(|(name, _)| *name == card) => {
                native::run(options, move |b| showcase::page(b, &card).expect("a known showcase card"))
            }
            Some(card) => Err(ShellError(format!("Unknown showcase card {card:?}"))),
            None => native::run(options, showcase::showcase),
        },
        _ => Err(ShellError(format!("Unknown example {name:?}"))),
    }
}
