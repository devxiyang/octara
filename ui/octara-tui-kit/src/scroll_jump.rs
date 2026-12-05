use octara::prelude::*;
use octara::{NodeId, TaskId};
use std::{sync::Arc, time::Duration};

const DURATION: Duration = Duration::from_millis(90);
const STEP: Duration = Duration::from_millis(15);

#[derive(Clone, Copy)]
pub(crate) struct ScrollJump {
    env: Env,
    task: Signal<Option<TaskId>>,
}

impl ScrollJump {
    pub fn new(build: &mut BuildCx<'_>) -> Self {
        Self { env: build.env(), task: build.signal(None) }
    }

    pub fn cancel(self, write: &mut WriteCx<'_>) {
        if let Some(task) = write.get(self.task) {
            write.cancel_task(task);
            write.set(self.task, None);
        }
    }

    pub fn run(self, write: &mut WriteCx<'_>, port: NodeId, target: Vec2, follow: Option<Arc<str>>, enabled: bool) {
        self.cancel(write);
        let Some((origin, max)) = write.scroll_position(port) else { return };
        let target = bound(target, max);
        let finish = move |write: &mut WriteCx<'_>| {
            if let Some(id) = &follow {
                write.scroll_to_end(id);
            } else {
                write.scroll_to(port, target);
            }
        };
        if !enabled || !write.get(self.env.appears_active) || write.get(self.env.reduce_motion) || (target.y - origin.y).abs() <= 1.0 {
            finish(write);
            return;
        }
        let start = write.now();
        let id = write.spawn("terminal scroll jump", move |task| async move {
            let mut last = origin;
            loop {
                let elapsed = task.now().saturating_sub(start);
                let next = (elapsed.as_millis() / STEP.as_millis() + 1) as u32;
                task.sleep_until(start + (STEP * next).min(DURATION)).await;
                let elapsed = task.now().saturating_sub(start);
                let go = task.write(|write| {
                    // Wheel and drag updates own the position as soon as input arrives.
                    if write.scroll_offset_at(port) != Some(last) {
                        return false;
                    }
                    if elapsed >= DURATION || write.get(self.env.reduce_motion) || !write.get(self.env.appears_active) {
                        finish(write);
                        return false;
                    }
                    let progress = elapsed.as_secs_f32() / DURATION.as_secs_f32();
                    let eased = 1.0 - (1.0 - progress).powi(3);
                    let y = (origin.y + (target.y - origin.y) * eased).round();
                    let next = bound(Vec2::new(target.x, y), max);
                    if next != last {
                        write.scroll_to(port, next);
                        last = next;
                    }
                    true
                });
                if go != Some(true) {
                    task.write(|write| write.set(self.task, None));
                    return;
                }
            }
        });
        write.set(self.task, Some(id));
    }
}

fn bound(position: Vec2, max: Vec2) -> Vec2 {
    Vec2::new(position.x.clamp(0.0, max.x.max(0.0)), position.y.clamp(0.0, max.y.max(0.0)))
}
