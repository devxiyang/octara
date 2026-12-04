//! Window content for the macOS presentation timing probe.

use octara::prelude::*;

fn main() -> Result<(), octara_host_native::ShellError> {
    let definition = AppDefinition::new().window(WindowDefinition::new(WindowOptions::default(), |cx| {
        let panel = cx.signal(false);
        let transition = cx.signal(false);
        cx.on_chord("ctrl+t".parse().expect("panel shortcut"), move |write| write.update(panel, |open| *open = !*open));
        cx.on_chord("ctrl+s".parse().expect("transition shortcut"), move |write| write.update(transition, |value| *value = !*value));
        hstack()
            .size(fraction(1.0))
            .background(rgb(0x252932))
            .child(show(move |read| read.get(panel), |_| hstack().width(180).height(fraction(1.0)).background(rgb(0x3d735a))))
            .child(
                hstack()
                    .width(220)
                    .height(160)
                    .paint_transition(
                        TransitionEffect::Crossfade,
                        move |read: &mut ReadCx<'_>| u64::from(read.get(transition)),
                        Animation::EaseInOut(2.0),
                    )
                    .child(keyed(
                        move |read| read.get(transition),
                        |_, active| hstack().size(fraction(1.0)).background(rgb(if *active { 0x5f3b72 } else { 0x253b56 })),
                    )),
            )
    }));
    octara_host_native::run_app(definition)
}
