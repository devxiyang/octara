use super::{Composer, ComposerAttachment, ComposerOptions, mount_composer};
use octara::prelude::*;

type Steer = dyn Fn(&mut WriteCx<'_>, String, Vec<ComposerAttachment>);
type Stop = dyn Fn(&mut WriteCx<'_>);

/// Lets a composer send follow-up instructions and stop running work.
/// The caller owns the running state and updates it as work starts or stops.
pub struct ComposerSteering {
    running: ReadSignal<bool>,
    steer: Box<Steer>,
    stop: Box<Stop>,
}

impl ComposerSteering {
    pub fn new(
        running: ReadSignal<bool>,
        on_steer: impl Fn(&mut WriteCx<'_>, String, Vec<ComposerAttachment>) + 'static,
        on_stop: impl Fn(&mut WriteCx<'_>) + 'static,
    ) -> Self {
        Self { running, steer: Box::new(on_steer), stop: Box::new(on_stop) }
    }

    pub(super) fn running(&self) -> ReadSignal<bool> {
        self.running
    }

    pub(super) fn editor(self, build: &mut BuildCx<'_>, state: Composer, field: TextInput) -> TextInput {
        let running = self.running;
        let callbacks = build.alloc_scoped_state(self);
        field
            .semantic_label("Composer input")
            .semantic_action("steer", "steer(text)", move |write, args| {
                if !write.get(running) {
                    return false;
                }
                let text = match args {
                    None => None,
                    Some(SemanticValue::String(text)) => Some(text),
                    Some(_) => return false,
                };
                if text.is_some_and(|value| value.trim().is_empty()) && write.with(state.attachments, Vec::is_empty) {
                    return false;
                }
                write
                    .with_scoped_state(callbacks, |write, callbacks| {
                        if let Some(text) = text {
                            write.set(state.value, text.clone());
                        }
                        callbacks.submit(write, state)
                    })
                    .unwrap_or(false)
            })
            .semantic_action("stop", "stop()", move |write, _| {
                write.get(running) && write.with_scoped_state(callbacks, |write, callbacks| (callbacks.stop)(write)).is_some()
            })
            .on_key(move |write, event| {
                if !event.modifiers.is_empty() || !matches!(event.key, Key::Enter | Key::Escape) || !write.get(running) {
                    return false;
                }
                if !event.repeat {
                    write.with_scoped_state(callbacks, |write, callbacks| {
                        if event.key == Key::Escape {
                            (callbacks.stop)(write);
                        } else {
                            callbacks.submit(write, state);
                        }
                    });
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
