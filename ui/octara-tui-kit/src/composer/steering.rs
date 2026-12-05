use super::{Composer, ComposerAttachment, ComposerOptions, mount_composer};
use octara::prelude::*;
use std::rc::Rc;

type Steer = dyn Fn(&mut WriteCx<'_>, String, Vec<ComposerAttachment>);
type Stop = dyn Fn(&mut WriteCx<'_>);

/// Lets a composer send follow-up instructions and stop running work.
/// The caller owns the running state and updates it as work starts or stops.
#[derive(Clone)]
pub struct ComposerSteering {
    running: ReadSignal<bool>,
    steer: Rc<Steer>,
    stop: Rc<Stop>,
}

impl ComposerSteering {
    pub fn new(
        running: ReadSignal<bool>,
        on_steer: impl Fn(&mut WriteCx<'_>, String, Vec<ComposerAttachment>) + 'static,
        on_stop: impl Fn(&mut WriteCx<'_>) + 'static,
    ) -> Self {
        Self { running, steer: Rc::new(on_steer), stop: Rc::new(on_stop) }
    }

    pub(super) fn running(&self) -> ReadSignal<bool> {
        self.running
    }

    pub(super) fn editor(self, state: Composer, field: TextInput) -> TextInput {
        let keyboard = self.clone();
        let stop = self.clone();
        field
            .semantic_label("Composer input")
            .semantic_action("steer", "steer(text)", move |write, args| {
                if !write.get(self.running) {
                    return false;
                }
                if let Some(args) = args {
                    let Some(text) = args.as_str() else { return false };
                    write.set(state.value, text.to_owned());
                }
                self.submit(write, state)
            })
            .semantic_action("stop", "stop()", move |write, _| {
                if !write.get(stop.running) {
                    return false;
                }
                (stop.stop)(write);
                true
            })
            .on_key(move |write, event| {
                if !event.modifiers.is_empty() || !matches!(event.key, Key::Enter | Key::Escape) || !write.get(keyboard.running) {
                    return false;
                }
                if !event.repeat {
                    if event.key == Key::Escape {
                        (keyboard.stop)(write);
                    } else {
                        keyboard.submit(write, state);
                    }
                }
                true
            })
    }

    fn submit(&self, write: &mut WriteCx<'_>, state: Composer) -> bool {
        if !write.read(|read| state.has_submission(read)) {
            return false;
        }
        let (draft, attachments) = state.take_submission(write);
        (self.steer)(write, draft, attachments);
        true
    }

}

/// Mounts a composer with live steering. The steering signal drives the running hint.
///
/// Handle idle submission in `configure` and let bare Enter and Escape reach the
/// composer while running. Configured completion handlers can consume those
/// keys first. While the input is focused, Escape requests stop and preserves
/// the draft. Enter submits nonblank text or attachments to the steering callback.
pub fn composer_with_steering(
    build: &mut BuildCx<'_>,
    state: Composer,
    options: ComposerOptions,
    steering: ComposerSteering,
    configure: impl FnOnce(&mut BuildCx<'_>, TextInput) -> TextInput,
) -> El {
    mount_composer(build, state, options, Some(steering), configure)
}
