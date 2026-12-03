use std::cell::RefCell;
use std::future::{Future, pending, poll_fn};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll, Wake, Waker};
use std::time::Duration;

use octara_core::runtime::app::AppCommands;
use octara_core::runtime::arena::ReactiveWorld;

#[cfg(not(target_family = "wasm"))]
use octara_core::runtime::task::channel;
use octara_core::runtime::task::{ResourceState, TaskCx, TaskScheduler, VirtualClock};

#[test]
fn task_writes_borrow_locals_and_close_between_polls() {
    let mut world = ReactiveWorld::new();
    let mut commands = AppCommands::default();
    let mut tasks = TaskScheduler::new();
    let scope = world.root_scope();
    let signal = world.build(scope, None).signal(0);
    #[expect(clippy::arc_with_non_send_sync, reason = "the test retains a local task context across polls")]
    let retained = Arc::new(RefCell::new(None::<TaskCx>));
    let task_handle = retained.clone();

    tasks.spawn(scope, None, "task", move |task| async move {
        *task_handle.borrow_mut() = Some(task.clone());
        let mut local = 0;
        task.write(|write| {
            assert!(task.write(|_| ()).is_none());
            local += write.get(signal) + 1;
            write.set(signal, local);
        });
        task.sleep(Duration::from_nanos(1)).await;

        let panic = catch_unwind(AssertUnwindSafe(|| task.write(|_| panic!("task write"))));
        assert!(panic.is_err());
        task.write(|write| write.set(signal, local + 1));
    });

    assert_eq!(tasks.poll_ready(&mut world, &mut commands), 1);
    assert_eq!(world.read().get(signal), 1);
    let retained = retained.borrow().clone().unwrap();
    assert!(retained.write(|_| ()).is_none());
    tasks.advance_to(Duration::from_nanos(1));
    assert_eq!(tasks.poll_ready(&mut world, &mut commands), 1);
    assert_eq!(world.read().get(signal), 2);
    assert!(retained.write(|_| ()).is_none());
    assert!(tasks.pending().is_empty());
}

#[test]
fn retiring_a_scope_cancels_its_moveable_wait_and_stale_waker() {
    let mut world = ReactiveWorld::new();
    let mut commands = AppCommands::default();
    let mut tasks = TaskScheduler::new();
    let parent = world.new_scope(world.root_scope());
    let child = world.new_scope(parent);
    #[expect(clippy::arc_with_non_send_sync, reason = "the test moves a local timer out of its task")]
    let stored_wait = Arc::new(RefCell::new(None));
    let stored_waker = Arc::new(OnceLock::new());
    tasks.spawn(child, None, "cancelled before poll", |_| async { panic!("retired task polled") });
    tasks.cancel_scope(child);

    // Keep its future pending after moving the registered Sleep out.
    let wait = stored_wait.clone();
    let waker = stored_waker.clone();
    tasks.spawn(child, None, "pending child", move |task| {
        let mut sleep = Some(task.sleep(Duration::from_secs(1)));
        poll_fn(move |cx| {
            let mut sleep = sleep.take().expect("poll once");
            assert!(Pin::new(&mut sleep).poll(cx).is_pending());
            *wait.borrow_mut() = Some(sleep);
            waker.set(cx.waker().clone()).unwrap();
            Poll::Pending
        })
    });
    assert_eq!(tasks.poll_ready(&mut world, &mut commands), 1);
    assert_eq!(tasks.next_deadline(), Some(Duration::from_secs(1)));

    world.dispose(parent);
    tasks.cancel_retired_scopes(&world);
    assert!(tasks.pending().is_empty());
    assert!(tasks.next_deadline().is_none());
    stored_waker.get().unwrap().wake_by_ref();
    assert!(!tasks.has_ready());
}

#[derive(Default)]
struct WakeCounter(AtomicUsize);

impl Wake for WakeCounter {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
fn virtual_timers_keep_the_original_schedule_and_notify_the_latest_waker() {
    let clock = VirtualClock::new();
    let period = Duration::from_micros(16_667);
    let mut interval = clock.interval(period);
    let first = Arc::new(WakeCounter::default());
    let latest = Arc::new(WakeCounter::default());
    let first_waker = Waker::from(first.clone());
    let latest_waker = Waker::from(latest.clone());

    {
        let tick = std::pin::pin!(interval.tick());
        assert!(tick.poll(&mut Context::from_waker(&first_waker)).is_pending());
    }
    assert!(clock.next_deadline().is_none());

    {
        let mut tick = std::pin::pin!(interval.tick());
        assert!(tick.as_mut().poll(&mut Context::from_waker(&first_waker)).is_pending());
        assert!(tick.as_mut().poll(&mut Context::from_waker(&latest_waker)).is_pending());
        assert_eq!(clock.next_deadline(), Some(period));
        clock.advance_to(period * 3);
        assert_eq!(tick.poll(&mut Context::from_waker(&latest_waker)), Poll::Ready(period));
    }
    assert_eq!(first.0.load(Ordering::Relaxed), 0);
    assert_eq!(latest.0.load(Ordering::Relaxed), 1);

    for expected in [period * 2, period * 3] {
        let tick = std::pin::pin!(interval.tick());
        assert_eq!(tick.poll(&mut Context::from_waker(&latest_waker)), Poll::Ready(expected));
    }
}

#[test]
#[cfg(not(target_family = "wasm"))]
fn queued_wakes_from_other_threads_deliver_channel_values() {
    let mut world = ReactiveWorld::new();
    let mut commands = AppCommands::default();
    let mut tasks = TaskScheduler::new();
    let scope = world.root_scope();
    let finished = world.build(scope, None).signal(Vec::<u32>::new());
    let (send, mut receive) = channel();
    tasks.spawn(scope, None, "channel", move |task| async move {
        let mut values = Vec::new();
        while let Some(value) = task.recv(&mut receive).await {
            values.push(value);
        }
        task.write(|write| write.set(finished, values));
    });
    assert_eq!(tasks.poll_ready(&mut world, &mut commands), 1);
    assert!(!tasks.has_ready());

    std::thread::spawn(move || {
        send.send(1).unwrap();
        send.send(2).unwrap();
    })
    .join()
    .unwrap();
    assert!(tasks.has_ready());
    assert_eq!(tasks.poll_ready(&mut world, &mut commands), 1);
    assert_eq!(world.read().get(finished), [1, 2]);
}

#[test]
#[cfg(not(target_family = "wasm"))]
fn background_work_wakes_the_host_and_publishes_on_the_task_thread() {
    let mut world = ReactiveWorld::new();
    let mut commands = AppCommands::default();
    let mut tasks = TaskScheduler::new();
    tasks.set_worker_pool(octara_core::runtime::task::WorkerPool::native());
    let scope = world.root_scope();
    let signal = world.build(scope, None).signal(0);
    let (start, wait) = std::sync::mpsc::channel();
    let (wake, host) = std::sync::mpsc::channel();
    tasks.set_wake(Some(Arc::new(move || wake.send(()).unwrap())));
    let task_thread = std::thread::current().id();
    tasks.spawn(scope, None, "background", move |task| async move {
        let value = task
            .background(move || {
                wait.recv().unwrap();
                assert_ne!(std::thread::current().id(), task_thread);
                7
            })
            .await;
        assert_eq!(std::thread::current().id(), task_thread);
        task.write(|write| write.set(signal, value));
    });
    assert_eq!(host.try_recv(), Ok(()));
    assert_eq!(tasks.poll_ready(&mut world, &mut commands), 1);
    assert!(!tasks.has_ready());
    start.send(()).unwrap();
    assert_eq!(host.recv_timeout(Duration::from_secs(5)), Ok(()));
    assert_eq!(tasks.poll_ready(&mut world, &mut commands), 1);
    assert_eq!(world.read().get(signal), 7);
}

#[test]
#[cfg(not(target_family = "wasm"))]
fn virtual_task_work_runs_inline_in_every_class() {
    use octara_core::runtime::task::WorkerQos;

    let mut world = ReactiveWorld::new();
    let mut commands = AppCommands::default();
    let mut tasks = TaskScheduler::new();
    let scope = world.root_scope();
    let finished = world.build(scope, None).signal(Vec::<u32>::new());
    let current = std::thread::current().id();

    tasks.spawn(scope, None, "inline worker classes", move |task| async move {
        let mut values = Vec::new();
        for (qos, value) in [(WorkerQos::Background, 1), (WorkerQos::Utility, 2), (WorkerQos::UserInteractive, 3)] {
            let value = task
                .work(qos, move || {
                    assert_eq!(std::thread::current().id(), current);
                    value
                })
                .await;
            values.push(value);
        }
        task.write(|write| write.set(finished, values));
    });
    assert_eq!(tasks.poll_ready(&mut world, &mut commands), 1);
    assert!(!tasks.has_ready());
    assert_eq!(world.read().get(finished), [1, 2, 3]);
}

#[test]
fn a_large_ready_batch_does_not_starve_its_later_tasks() {
    let mut world = ReactiveWorld::new();
    let mut commands = AppCommands::default();
    let mut tasks = TaskScheduler::new();
    let scope = world.root_scope();
    for _ in 0..256 {
        tasks.spawn(scope, None, "self waking", |_| {
            poll_fn(|cx| {
                cx.waker().wake_by_ref();
                Poll::Pending
            })
        });
    }
    let ran_last = Arc::new(AtomicBool::new(false));
    let result = ran_last.clone();
    tasks.spawn(scope, None, "last", |_| async move { result.store(true, Ordering::Relaxed) });

    assert_eq!(tasks.poll_ready(&mut world, &mut commands), 256);
    assert!(!ran_last.load(Ordering::Relaxed));
    assert_eq!(tasks.poll_ready(&mut world, &mut commands), 1);
    assert!(ran_last.load(Ordering::Relaxed));
}

#[test]
fn resource_rejects_a_result_if_its_input_changes_in_the_final_poll() {
    let mut world = ReactiveWorld::new();
    let mut commands = AppCommands::default();
    let mut tasks = TaskScheduler::new();
    let scope = world.root_scope();
    let mut build = world.build(scope, None).with_tasks(tasks.spawner());
    let input = build.signal(1);
    let resource = build.resource(input, move |key, task| async move {
        match key {
            1 => {
                task.write(|write| write.set(input, 2));
                Ok::<_, ()>("stale")
            }
            2 => pending().await,
            _ => Ok("fresh"),
        }
    });

    world.flush_watches();
    world.run_watch_effects_with(&mut commands, &tasks.spawner());
    assert_eq!(tasks.poll_ready(&mut world, &mut commands), 1);
    assert_eq!(world.read().get(resource), ResourceState::Loading);

    world.flush_watches();
    world.run_watch_effects_with(&mut commands, &tasks.spawner());
    assert_eq!(tasks.poll_ready(&mut world, &mut commands), 1);
    world.write(scope, None).set(input, 3);
    world.flush_watches();
    world.run_watch_effects_with(&mut commands, &tasks.spawner());
    assert_eq!(tasks.poll_ready(&mut world, &mut commands), 1);
    assert_eq!(world.read().get(resource), ResourceState::Ready("fresh"));
    assert!(tasks.pending().is_empty());
}

#[test]
fn resources_deduplicate_keys_refresh_with_stale_values_and_cancel_on_scope_disposal() {
    struct Attempts {
        started: AtomicUsize,
        dropped: AtomicUsize,
    }

    struct Attempt(Arc<Attempts>);

    impl Drop for Attempt {
        fn drop(&mut self) {
            self.0.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn forward(world: &mut ReactiveWorld, tasks: &mut TaskScheduler, commands: &mut AppCommands) -> usize {
        world.flush_watches();
        world.run_watch_effects_with(commands, &tasks.spawner());
        tasks.poll_ready(world, commands)
    }

    let mut world = ReactiveWorld::new();
    let mut tasks = TaskScheduler::new();
    let mut commands = AppCommands::default();
    let parent = world.root_scope();
    let child = world.new_scope(parent);
    let mut build = world.build(child, None).with_tasks(tasks.spawner());
    let key = build.signal(1);
    let attempts = Arc::new(Attempts { started: AtomicUsize::new(0), dropped: AtomicUsize::new(0) });
    let loads = attempts.clone();
    let resource = build.resource(key, move |value, task| {
        let attempt = Attempt(loads.clone());
        async move {
            attempt.0.started.fetch_add(1, Ordering::Relaxed);
            task.sleep(Duration::from_millis(10)).await;
            if value == 2 { Err("unavailable") } else { Ok(value) }
        }
    });
    assert_eq!(world.read().get(resource), ResourceState::Loading);
    assert_eq!(forward(&mut world, &mut tasks, &mut commands), 1);
    world.write(child, None).set(key, 1);
    assert_eq!(forward(&mut world, &mut tasks, &mut commands), 0);
    assert_eq!(attempts.started.load(Ordering::Relaxed), 1);

    tasks.advance_to(Duration::from_millis(10));
    assert_eq!(forward(&mut world, &mut tasks, &mut commands), 1);
    assert_eq!(world.read().get(resource), ResourceState::Ready(1));
    resource.refresh(&mut world.write(child, None));
    assert_eq!(forward(&mut world, &mut tasks, &mut commands), 1);
    assert_eq!(world.read().get(resource), ResourceState::Refreshing(1));
    assert_eq!(attempts.dropped.load(Ordering::Relaxed), 1);

    world.write(child, None).set(key, 2);
    assert_eq!(forward(&mut world, &mut tasks, &mut commands), 1);
    assert_eq!(attempts.dropped.load(Ordering::Relaxed), 2);
    tasks.advance_to(Duration::from_millis(20));
    assert_eq!(forward(&mut world, &mut tasks, &mut commands), 1);
    assert_eq!(world.read().get(resource), ResourceState::Error { error: "unavailable", previous: Some(1) });

    world.write(child, None).set(key, 3);
    assert_eq!(forward(&mut world, &mut tasks, &mut commands), 1);
    assert_eq!(world.read().get(resource), ResourceState::Refreshing(1));
    world.dispose(child);
    tasks.cancel_retired_scopes(&world);
    assert_eq!(attempts.started.load(Ordering::Relaxed), 4);
    assert_eq!(attempts.dropped.load(Ordering::Relaxed), 4);
    assert!(tasks.pending().is_empty());
    assert_eq!(tasks.next_deadline(), None);
    tasks.advance_to(Duration::from_millis(30));
    assert_eq!(tasks.poll_ready(&mut world, &mut commands), 0);
}

#[test]
fn urgent_input_and_cancellation_preempt_offscreen_work_under_virtual_time() {
    use octara_core::runtime::task::{WORK_QUANTUM, WorkPriority};
    use std::sync::Mutex;

    let mut world = ReactiveWorld::new();
    let mut commands = AppCommands::default();
    let mut tasks = TaskScheduler::new();
    let scope = world.root_scope();
    let clock = tasks.clock();
    let producer_clock = clock.clone();
    let urgent_wake = Arc::new(Mutex::new(None::<Waker>));
    let registration = urgent_wake.clone();
    let served = Arc::new(Mutex::new(None));
    let observed = served.clone();
    tasks.spawn_at(WorkPriority::P0, scope, None, "input", move |task| async move {
        poll_fn(|cx| {
            if registration.lock().unwrap().is_none() {
                *registration.lock().unwrap() = Some(cx.waker().clone());
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
        *observed.lock().unwrap() = Some(task.now());
    });
    assert_eq!(tasks.poll_ready(&mut world, &mut commands), 1);

    let arrival = Duration::from_micros(250);
    let step = Duration::from_micros(25);
    let offscreen = Arc::new(Mutex::new(0usize));
    let mounted = offscreen.clone();
    let batch = tasks.spawn_at(WorkPriority::P2, scope, None, "offscreen rows", move |task| async move {
        for row in 0..5_000 {
            producer_clock.advance(step);
            if row == 9 {
                urgent_wake.lock().unwrap().as_ref().unwrap().wake_by_ref();
            }
            *mounted.lock().unwrap() += 1;
            task.checkpoint().await;
        }
    });
    let cold = Arc::new(Mutex::new(false));
    let decoded = cold.clone();
    tasks.spawn_at(WorkPriority::P3, scope, None, "cold decode", move |_| async move { *decoded.lock().unwrap() = true });
    assert_eq!(tasks.poll_ready(&mut world, &mut commands), 2);
    let latency = served.lock().unwrap().expect("P0 work ran") - arrival;
    assert!(latency <= WORK_QUANTUM, "P0 waited {latency:?}");
    assert_eq!(*offscreen.lock().unwrap(), 10);
    assert!(!*cold.lock().unwrap(), "cold work did not overtake P2");
    assert!(tasks.cancel(batch));
    assert_eq!(tasks.poll_ready(&mut world, &mut commands), 1);
    assert!(*cold.lock().unwrap());
    eprintln!("DST: P0 latency {latency:?}, {} of 5,000 P2 rows before cancellation", *offscreen.lock().unwrap());
}

#[test]
fn priority_slices_stop_at_the_virtual_quantum() {
    use octara_core::runtime::task::{WORK_QUANTUM, WorkPriority};

    let mut world = ReactiveWorld::new();
    let mut commands = AppCommands::default();
    let mut tasks = TaskScheduler::new();
    let scope = world.root_scope();
    let clock = tasks.clock();
    let processed = Arc::new(AtomicUsize::new(0));
    let progress = processed.clone();
    tasks.spawn_at(WorkPriority::P1, scope, None, "visible work", move |task| async move {
        for _ in 0..4 {
            clock.advance(WORK_QUANTUM / 2);
            progress.fetch_add(1, Ordering::Relaxed);
            task.checkpoint().await;
        }
    });
    assert_eq!(tasks.poll_ready(&mut world, &mut commands), 1);
    assert_eq!(tasks.now(), WORK_QUANTUM);
    assert_eq!(processed.load(Ordering::Relaxed), 2);
    assert!(tasks.has_ready());
    assert_eq!(tasks.poll_ready(&mut world, &mut commands), 1);
    assert_eq!(tasks.now(), WORK_QUANTUM * 2);
    assert_eq!(processed.load(Ordering::Relaxed), 4);
    assert_eq!(tasks.poll_ready(&mut world, &mut commands), 1);
    assert!(!tasks.has_ready());
}
