use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Weak};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use super::{TaskId, TaskState};
use crate::kernel::{TimerId, TimingWheel, coalesced_deadline_ms};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum TimerKey {
    Wheel(TimerId),
    Exact(Duration, u64),
}

fn millis(time: Duration) -> u64 {
    u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
}

/// Aligns to the shared timer grid when the complete delay is within the slack.
pub fn coalesced_deadline(deadline: Duration, slack_ms: u64) -> Duration {
    let base = millis(deadline);
    let rounded = base.saturating_add(u64::from(!deadline.subsec_nanos().is_multiple_of(1_000_000)));
    let candidate = Duration::from_millis(coalesced_deadline_ms(rounded, 7));
    if candidate >= deadline && candidate - deadline <= Duration::from_millis(slack_ms) { candidate } else { deadline }
}

struct Timer {
    owner: Option<TaskId>,
    waker: Waker,
}

#[derive(Default)]
struct TimerQueue {
    wheel: Option<Box<TimingWheel<Timer>>>,
    exact: BTreeMap<(Duration, u64), Timer>,
    by_owner: BTreeMap<TaskId, BTreeSet<TimerKey>>,
}

impl TimerQueue {
    fn insert(&mut self, now: Duration, deadline: Duration, sequence: u64, timer: Timer) -> TimerKey {
        let owner = timer.owner;
        let tick = millis(deadline);
        let key = if Duration::from_millis(tick) == deadline {
            let wheel = self.wheel.get_or_insert_with(|| Box::new(TimingWheel::with_capacity(millis(now), 0, 0)));
            TimerKey::Wheel(wheel.insert(tick, 0, timer))
        } else {
            self.exact.insert((deadline, sequence), timer);
            TimerKey::Exact(deadline, sequence)
        };
        if let Some(owner) = owner {
            self.by_owner.entry(owner).or_default().insert(key);
        }
        key
    }

    fn get_mut(&mut self, key: TimerKey) -> Option<&mut Timer> {
        match key {
            TimerKey::Wheel(id) => self.wheel.as_mut()?.get_mut(id),
            TimerKey::Exact(at, sequence) => self.exact.get_mut(&(at, sequence)),
        }
    }

    fn take(&mut self, key: TimerKey) -> Option<Timer> {
        match key {
            TimerKey::Wheel(id) => self.wheel.as_mut()?.cancel(id),
            TimerKey::Exact(at, sequence) => self.exact.remove(&(at, sequence)),
        }
    }

    fn forget_owner(&mut self, owner: Option<TaskId>, key: TimerKey) {
        if let Some(owner) = owner
            && let std::collections::btree_map::Entry::Occupied(mut entry) = self.by_owner.entry(owner)
        {
            let keys = entry.get_mut();
            keys.remove(&key);
            if keys.is_empty() {
                entry.remove();
            }
        }
    }

    fn remove(&mut self, key: TimerKey) -> Option<Timer> {
        let timer = self.take(key)?;
        self.forget_owner(timer.owner, key);
        Some(timer)
    }

    fn next(&self) -> Option<Duration> {
        self.wheel
            .as_ref()
            .and_then(|wheel| wheel.next_deadline().map(Duration::from_millis))
            .into_iter()
            .chain(self.exact.first_key_value().map(|(&(deadline, _), _)| deadline))
            .min()
    }

    fn pop_due(&mut self, now: Duration) -> Option<Timer> {
        // Fractional millisecond deadlines cannot tie a wheel timer. Drain
        // the wheel up to the next exact deadline to preserve wake order.
        let exact = self.exact.first_key_value().map(|(&key, _)| key).filter(|&(deadline, _)| deadline <= now);
        let until = exact.map_or(now, |(deadline, _)| deadline);
        if let Some((id, timer)) = self.wheel.as_mut().and_then(|wheel| wheel.pop_due(millis(until))) {
            self.forget_owner(timer.owner, TimerKey::Wheel(id));
            return Some(timer);
        }
        exact.and_then(|(deadline, sequence)| self.remove(TimerKey::Exact(deadline, sequence)))
    }

    fn remove_owner(&mut self, owner: TaskId) -> Vec<Timer> {
        self.by_owner.remove(&owner).into_iter().flatten().filter_map(|key| self.take(key)).collect()
    }
}

#[derive(Default)]
struct ClockState {
    now: Cell<Duration>,
    sequence: Cell<u64>,
    timers: RefCell<TimerQueue>,
}

/// A monotonic clock advanced by the host or by a test.
#[derive(Clone, Default)]
pub struct VirtualClock {
    state: Arc<ClockState>,
}

impl VirtualClock {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn now(&self) -> Duration {
        self.state.now.get()
    }

    /// Advances to a timestamp on this clock and wakes all due waits.
    #[track_caller]
    pub fn advance_to(&self, now: Duration) {
        assert!(now >= self.now(), "virtual time cannot go backwards");
        self.state.now.set(now);
        loop {
            let timer = self.state.timers.borrow_mut().pop_due(self.now());
            let Some(timer) = timer else { break };
            timer.waker.wake();
        }
    }

    /// Advances by an elapsed duration.
    pub fn advance(&self, by: Duration) {
        self.advance_to(self.now().saturating_add(by));
    }

    /// Returns the earliest registered wait, if any.
    pub fn next_deadline(&self) -> Option<Duration> {
        self.state.timers.borrow().next()
    }

    pub fn sleep(&self, duration: Duration) -> Sleep {
        self.sleep_until(self.now().saturating_add(duration))
    }

    pub fn sleep_until(&self, deadline: Duration) -> Sleep {
        self.wait(deadline, None)
    }

    #[track_caller]
    pub fn interval(&self, period: Duration) -> Interval {
        self.periodic_wait(period, None)
    }

    pub(super) fn sleep_for_task(&self, deadline: Duration, owner: &Arc<TaskState>) -> Sleep {
        self.wait(deadline, Some(Arc::downgrade(owner)))
    }

    #[track_caller]
    pub(super) fn interval_for_task(&self, period: Duration, owner: &Arc<TaskState>) -> Interval {
        self.periodic_wait(period, Some(Arc::downgrade(owner)))
    }

    fn wait(&self, deadline: Duration, owner: Option<Weak<TaskState>>) -> Sleep {
        Sleep { clock: self.clone(), deadline, owner, registration: None }
    }

    #[track_caller]
    fn periodic_wait(&self, period: Duration, owner: Option<Weak<TaskState>>) -> Interval {
        assert!(!period.is_zero(), "interval period must be greater than zero");
        Interval { clock: self.clone(), period, owner, next: self.now().checked_add(period) }
    }

    pub(super) fn cancel_task(&self, owner: TaskId) {
        let retired = self.state.timers.borrow_mut().remove_owner(owner);
        drop(retired);
    }
}

/// A cancellable wait on a virtual deadline.
pub struct Sleep {
    clock: VirtualClock,
    deadline: Duration,
    owner: Option<Weak<TaskState>>,
    registration: Option<TimerKey>,
}

impl Sleep {
    fn unregister(&mut self) {
        if let Some(key) = self.registration.take() {
            let retired = self.clock.state.timers.borrow_mut().remove(key);
            drop(retired);
        }
    }
}

impl Drop for Sleep {
    fn drop(&mut self) {
        self.unregister();
    }
}

impl Future for Sleep {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.clock.now() >= self.deadline {
            self.unregister();
            return Poll::Ready(());
        }

        let waker = cx.waker().clone();
        // Cloning a custom waker may execute code that advances the clock.
        if self.clock.now() >= self.deadline {
            self.unregister();
            return Poll::Ready(());
        }

        let owner = match &self.owner {
            Some(owner) => match owner.upgrade().filter(|task| task.live.get()) {
                Some(task) => Some(task.info.id),
                None => return Poll::Pending,
            },
            None => None,
        };

        let state = &self.clock.state;
        let mut queue = state.timers.borrow_mut();
        if let Some(timer) = self.registration.and_then(|key| queue.get_mut(key)) {
            let retired = std::mem::replace(&mut timer.waker, waker);
            drop(queue);
            drop(retired);
        } else {
            let sequence = state.sequence.get();
            state.sequence.set(sequence.checked_add(1).expect("timer sequence exhausted"));
            let key = queue.insert(state.now.get(), self.deadline, sequence, Timer { owner, waker });
            drop(queue);
            self.registration = Some(key);
        }
        Poll::Pending
    }
}

/// Periodically waits on the virtual clock without drifting after delayed polls.
pub struct Interval {
    clock: VirtualClock,
    period: Duration,
    owner: Option<Weak<TaskState>>,
    next: Option<Duration>,
}

impl Interval {
    /// Returns the scheduled timestamp of the next tick.
    pub async fn tick(&mut self) -> Duration {
        let Some(deadline) = self.next else {
            return std::future::pending().await;
        };
        self.clock.wait(deadline, self.owner.clone()).await;
        self.next = deadline.checked_add(self.period);
        deadline
    }
}
