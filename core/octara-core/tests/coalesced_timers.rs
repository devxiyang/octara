use octara_core::runtime::{
    app::AppCommands,
    arena::ReactiveWorld,
    task::{TaskScheduler, coalesced_deadline},
};
use std::time::Duration;

#[test]
fn non_animation_waits_share_a_wake_and_exact_waits_keep_their_deadline() {
    let at = Duration::from_millis;
    let mut world = ReactiveWorld::new();
    let mut commands = AppCommands::default();
    let mut tasks = TaskScheduler::new();
    let root = world.root_scope();
    let finished = world.build(root, None).signal(Vec::new());
    let strict = Duration::from_micros(23_500);
    for (label, delay, slack) in [("debounce", at(17), 7), ("idle timeout", at(22), 7), ("exact", strict, 0), ("cancelled", at(19), 7)] {
        let id = tasks.spawn(root, None, label, move |task| async move {
            task.sleep_with_slack(delay, slack).await;
            task.write(|write| write.update(finished, |list| list.push(label)));
        });
        if label == "cancelled" {
            tasks.poll_ready(&mut world, &mut commands);
            assert!(tasks.cancel(id));
            tasks.poll_ready(&mut world, &mut commands);
        }
    }

    assert_eq!(coalesced_deadline(at(10), 2), at(10));
    assert_eq!(coalesced_deadline(Duration::from_micros(21_001), 3), at(24));
    assert_eq!(tasks.next_deadline(), Some(strict));
    tasks.advance_to(strict);
    tasks.poll_ready(&mut world, &mut commands);
    assert_eq!(world.read().get(finished), ["exact"]);
    assert_eq!(tasks.next_deadline(), Some(at(24)));
    tasks.advance_to(at(24));
    tasks.poll_ready(&mut world, &mut commands);
    assert_eq!(world.read().get(finished), ["exact", "debounce", "idle timeout"]);
    assert_eq!(tasks.next_deadline(), None);
}

#[test]
fn bounded_channel_returns_the_unsent_value_and_reuses_capacity() {
    use octara_core::runtime::task::bounded_channel;
    use std::{
        future::Future,
        pin::pin,
        task::{Context, Poll, Waker},
    };

    let (sender, mut receiver) = bounded_channel(1);
    assert_eq!(sender.send(1), Ok(()));
    assert_eq!(sender.send(2), Err(2));
    assert_eq!(pin!(receiver.recv()).poll(&mut Context::from_waker(Waker::noop())), Poll::Ready(Some(1)));
    assert_eq!(sender.send(2), Ok(()));
    assert_eq!(pin!(receiver.recv()).poll(&mut Context::from_waker(Waker::noop())), Poll::Ready(Some(2)));
}
