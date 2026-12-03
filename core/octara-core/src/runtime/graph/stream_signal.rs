//! Append-only reactive values with independent cursors.

use super::stream_capacity::reserve_items;
use super::value::Signal;
use crate::runtime::arena::ReactiveId;
use crate::runtime::cx::{BuildCx, ReadCx, Writable, WriteCx};

/// A scope-owned contiguous stream. Appends notify reactive readers, and each
/// reader can borrow only the items added since its previous read.
#[repr(transparent)]
pub struct StreamSignal<T: 'static>(Signal<Vec<T>>);

impl<T> Copy for StreamSignal<T> {}

impl<T> Clone for StreamSignal<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> StreamSignal<T> {
    pub const fn id(self) -> ReactiveId {
        self.0.id()
    }
}

const _: () = assert!(size_of::<StreamSignal<u8>>() == 8);

/// The next item for one reader. A default cursor requests the full stream.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamCursor {
    stream: Option<ReactiveId>,
    next: usize,
}

impl StreamCursor {
    /// The number of items the cursor has observed.
    pub const fn position(self) -> usize {
        self.next
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum StreamChanges<'a, T> {
    /// The tail added since the cursor last sampled this stream.
    Append(&'a [T]),
    /// The authoritative snapshot when the cursor starts or switches streams.
    Reset(&'a [T]),
}

impl BuildCx<'_> {
    /// Creates an empty stream in the current scope.
    #[track_caller]
    pub fn stream_signal<T: 'static>(&mut self) -> StreamSignal<T> {
        StreamSignal(self.signal(Vec::new()))
    }
}

impl ReadCx<'_> {
    /// Borrows all items while tracking the stream.
    #[track_caller]
    pub fn with_stream<T: 'static, R>(&mut self, stream: StreamSignal<T>, read: impl FnOnce(&[T]) -> R) -> R {
        self.with(stream.0, |items| read(items))
    }

    /// Starts a cursor at the end of the current stream.
    #[track_caller]
    pub fn stream_cursor<T: 'static>(&mut self, stream: StreamSignal<T>) -> StreamCursor {
        StreamCursor { stream: Some(stream.id()), next: self.with(stream.0, Vec::len) }
    }

    /// Borrows the new tail and advances the cursor without cloning any items.
    #[track_caller]
    pub fn stream_changes<T: 'static>(&mut self, stream: StreamSignal<T>, cursor: &mut StreamCursor) -> StreamChanges<'_, T> {
        self.track_id(stream.id());
        let items = self.world.value::<Vec<T>>(stream.id());
        let previous = std::mem::replace(cursor, StreamCursor { stream: Some(stream.id()), next: items.len() });
        if previous.stream == Some(stream.id()) { StreamChanges::Append(&items[previous.next..]) } else { StreamChanges::Reset(items) }
    }
}

impl WriteCx<'_> {
    /// Appends one item and advances the stream frontier.
    #[track_caller]
    pub fn append_stream<T: 'static>(&mut self, stream: StreamSignal<T>, item: T) {
        self.update(stream.0, |items| {
            reserve_items(items, 1);
            items.push(item);
        });
    }

    /// Appends a batch and notifies readers once. Returns the number of new items.
    #[track_caller]
    pub fn extend_stream<T: 'static>(&mut self, stream: StreamSignal<T>, items: impl IntoIterator<Item = T>) -> usize {
        let mut items = items.into_iter();
        let Some(first) = items.next() else { return 0 };
        stream.0.edit(self, |buffer| {
            let start = buffer.len();
            reserve_items(buffer, items.size_hint().0.saturating_add(1));
            buffer.push(first);
            for item in items {
                reserve_items(buffer, 1);
                buffer.push(item);
            }
            (buffer.len() - start, true)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::AppRuntime;
    use std::time::Duration;

    #[test]
    fn virtual_tasks_publish_ordered_stream_tails_to_independent_readers() {
        #[derive(Debug, PartialEq, Eq)]
        struct Token(i32);

        let mut app = AppRuntime::new(|_, _| unreachable!("the stream uses the app scope"));
        let (stream, observed) = app
            .build(|build| {
                let stream = build.stream_signal();
                let observed =
                    build.memo(move |read| read.with_stream(stream, |tokens| tokens.iter().map(|&Token(value)| value).sum::<i32>()));
                build.spawn("tokens", move |task| async move {
                    task.write(|write| write.append_stream(stream, Token(1)));
                    task.sleep(Duration::from_millis(16)).await;
                    assert_eq!(task.write(|write| write.extend_stream(stream, [Token(2), Token(3)])), Some(2));
                });
                (stream, observed)
            })
            .unwrap();
        app.settle().unwrap();
        let mut first = StreamCursor::default();
        assert_eq!(app.world.read().stream_changes(stream, &mut first), StreamChanges::Reset(&[Token(1)]));
        assert_eq!(app.world.read().get(observed), 1);
        let mut second = app.world.read().stream_cursor(stream);
        app.advance_to(Duration::from_millis(15)).unwrap();
        assert_eq!(app.world.read().stream_changes(stream, &mut first), StreamChanges::Append(&[]));
        app.advance_to(Duration::from_millis(16)).unwrap();
        for cursor in [&mut first, &mut second] {
            assert_eq!(app.world.read().stream_changes(stream, cursor), StreamChanges::Append(&[Token(2), Token(3)]));
            assert_eq!(cursor.position(), 3);
        }
        assert_eq!(app.world.read().get(observed), 6);
        let another = app.build(|build| build.stream_signal()).unwrap();
        assert_eq!(app.world.read().stream_changes(another, &mut first), StreamChanges::Reset::<Token>(&[]));
        assert_eq!(first.position(), 0);
    }

    #[test]
    fn typed_preallocation_is_bounded_in_bytes_and_handles_empty_items() {
        use crate::runtime::graph::stream_capacity::MIB;
        let mut app = AppRuntime::new(|_, _| unreachable!("the stream uses the app scope"));
        let (stream, empty) = app.build(|build| (build.stream_signal::<u64>(), build.stream_signal::<()>())).unwrap();
        let scope = app.world.root_scope();
        let mut write = app.world.write(scope, None);
        let threshold = MIB / size_of::<u64>();
        let half = threshold / 2;
        assert_eq!(write.extend_stream(stream, (0..half).map(|i| i as u64)), half);
        assert_eq!(write.with(stream.0, Vec::capacity), threshold);
        assert_eq!(write.extend_stream(stream, (half..threshold).map(|i| i as u64)), half);
        assert_eq!(write.with(stream.0, Vec::capacity), threshold);
        write.append_stream(stream, threshold as u64);
        assert_eq!(write.with(stream.0, Vec::capacity), 2 * threshold + 1);
        assert_eq!(write.extend_stream(empty, std::iter::repeat_n((), 128)), 128);
        assert_eq!(write.with(empty.0, Vec::len), 128);
    }
}
