use octara::prelude::*;

fn main() -> Result<(), octara_host_native::ShellError> {
    let solid = std::env::args_os().skip(1).any(|arg| arg == "--solid");
    let definition = AppDefinition::new().window(WindowDefinition::new(WindowOptions::default(), move |cx| {
        if solid {
            return hstack().width(logical_pixels(120.0)).height(logical_pixels(80.0)).background(rgb(0x20_80_e0));
        }
        let field = cx.signal(String::from("Octara v2"));
        vstack()
            .padding(24)
            .spacing(8)
            .child(text("Native presentation").font_size(22))
            .child(input().value(field).test_id("name").autofocus().on_input(move |write, value| write.set(field, value.into())))
    }));
    octara_host_native::run_app_with_first_frame(definition, |receipt| {
        assert!(receipt.gpu_complete);
        println!("presented frame {}", receipt.stamp.frame);
    })
}
