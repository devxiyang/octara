//! App-owned delivery deadlines for platforms without native scheduling.

use std::collections::BTreeMap;
use std::future::poll_fn;
use std::pin::pin;
use std::task::Poll;
use std::time::Duration;

use octara::{Receiver, TaskCx};

use crate::notifications::LocalNotification;

#[derive(Default)]
pub(crate) struct DeliveryQueue {
    deadlines: BTreeMap<(Duration, u64), LocalNotification>,
    by_id: BTreeMap<String, (Duration, u64)>,
    sequence: u64,
}

impl DeliveryQueue {
    pub(crate) fn schedule(&mut self, deadline: Duration, notification: LocalNotification) {
        self.cancel(&notification.id);
        let key = (deadline, self.sequence);
        self.sequence = self.sequence.checked_add(1).expect("notification sequence exhausted");
        self.by_id.insert(notification.id.clone(), key);
        self.deadlines.insert(key, notification);
    }

    pub(crate) fn cancel(&mut self, id: &str) {
        if let Some(key) = self.by_id.remove(id) {
            self.deadlines.remove(&key);
        }
    }

    pub(crate) fn clear(&mut self) {
        self.deadlines.clear();
        self.by_id.clear();
    }

    pub(crate) fn deadline(&self) -> Option<Duration> {
        self.deadlines.first_key_value().map(|(&(deadline, _), _)| deadline)
    }

    pub(crate) fn pop_due(&mut self, now: Duration) -> Option<LocalNotification> {
        if self.deadline()? > now {
            return None;
        }
        let (_, notification) = self.deadlines.pop_first().expect("checked notification deadline");
        self.by_id.remove(&notification.id);
        Some(notification)
    }
}

pub(crate) enum Wake<T> {
    Command(T),
    Due,
}

/// Wait for a command or the earliest pending delivery on the app's clock.
pub(crate) async fn next<T>(task: &TaskCx, commands: &mut Receiver<T>, deadline: Option<Duration>) -> Option<Wake<T>> {
    let Some(deadline) = deadline else {
        return commands.recv().await.map(Wake::Command);
    };
    let mut command = pin!(commands.recv());
    let mut timer = pin!(task.sleep_until(deadline));
    poll_fn(|cx| {
        if let Poll::Ready(value) = command.as_mut().poll(cx) {
            return Poll::Ready(value.map(Wake::Command));
        }
        timer.as_mut().poll(cx).map(|()| Some(Wake::Due))
    })
    .await
}
