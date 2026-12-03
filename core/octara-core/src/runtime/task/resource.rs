use std::future::Future;
use std::sync::Arc;

use crate::runtime::cx::{BuildCx, ReadCx, Readable, WriteCx};
use crate::runtime::graph::value::{ReadSignal, Signal};

use super::TaskCx;

/// The current state of a scope-owned asynchronous request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResourceState<T, E = String> {
    /// A request is pending and there is no previous successful value.
    Loading,
    /// A request is pending and the last successful value can still be used.
    Refreshing(T),
    Ready(T),
    Error {
        error: E,
        previous: Option<T>,
    },
}

impl<T, E> ResourceState<T, E> {
    /// Returns the last successful value, including during refresh or after failure.
    pub fn value(&self) -> Option<&T> {
        match self {
            Self::Refreshing(value) | Self::Ready(value) => Some(value),
            Self::Error { previous, .. } => previous.as_ref(),
            Self::Loading => None,
        }
    }

    pub fn error(&self) -> Option<&E> {
        match self {
            Self::Error { error, .. } => Some(error),
            _ => None,
        }
    }

    /// Whether an attempt is in flight.
    pub fn is_loading(&self) -> bool {
        matches!(self, Self::Loading | Self::Refreshing(_))
    }
}

/// A scope-owned request whose state can be read through a reactive context.
pub struct Resource<T: 'static, E: 'static = String> {
    state: Signal<ResourceState<T, E>>,
    refreshes: Signal<u64>,
}

impl<T, E> Copy for Resource<T, E> {}

impl<T, E> Clone for Resource<T, E> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T, E> Resource<T, E> {
    pub fn read_only(self) -> ReadSignal<ResourceState<T, E>> {
        self.state.read_only()
    }

    /// Starts a new attempt for the current key and keeps any successful value visible.
    pub fn refresh(self, write: &mut WriteCx<'_>) {
        write.update(self.refreshes, |refreshes| *refreshes = refreshes.checked_add(1).expect("resource refreshes exhausted"));
    }
}

impl<T, E> Readable<ResourceState<T, E>> for Resource<T, E> {
    type Prepared = ReadSignal<ResourceState<T, E>>;

    fn prepare(self, read: &mut ReadCx<'_>) -> Self::Prepared {
        self.read_only().prepare(read)
    }
}

impl<T, E> From<Resource<T, E>> for ReadSignal<ResourceState<T, E>> {
    fn from(resource: Resource<T, E>) -> Self {
        resource.read_only()
    }
}

impl BuildCx<'_> {
    /// Starts a request on the first watch flush and whenever its key changes.
    /// Equal keys share the current attempt. Changing the key, refreshing, or
    /// disposing this scope cancels any pending attempt.
    #[track_caller]
    pub fn resource<K, T, E, Fut>(&mut self, key: impl Readable<K>, fetch: impl Fn(K, TaskCx) -> Fut + 'static) -> Resource<T, E>
    where
        K: Clone + PartialEq + 'static,
        T: 'static,
        E: 'static,
        Fut: Future<Output = Result<T, E>> + 'static,
    {
        let state = self.signal(ResourceState::Loading);
        let refreshes = self.signal(0u64);
        let request = self.memo(move |read| (read.get(key), read.get(refreshes)));
        let mut running = None;
        let fetch = Arc::new(fetch);
        self.watch(
            move |read| read.get(request),
            move |write, requested, _| {
                if let Some(previous) = running.take() {
                    write.cancel_task(previous);
                }
                transition(write, state, None);
                let requested = requested.clone();
                let fetch = fetch.clone();
                running = Some(write.spawn("resource", move |task| async move {
                    let outcome = fetch(requested.0.clone(), task.clone()).await;
                    task.write(|write| {
                        // The request may change during this poll before the watch runs.
                        if write.with(request, |current| current == &requested) {
                            transition(write, state, Some(outcome));
                        }
                    });
                }));
            },
        );
        Resource { state, refreshes }
    }
}

fn transition<T: 'static, E: 'static>(write: &mut WriteCx<'_>, state: Signal<ResourceState<T, E>>, outcome: Option<Result<T, E>>) {
    let mut retired = (None, None);
    write.mutate(state, |state| {
        if outcome.is_none() && state.is_loading() {
            return false;
        }
        let previous = match std::mem::replace(state, ResourceState::Loading) {
            ResourceState::Refreshing(value) | ResourceState::Ready(value) => Some(value),
            ResourceState::Error { error, previous } => {
                retired.1 = Some(error);
                previous
            }
            ResourceState::Loading => None,
        };
        *state = match outcome {
            None => previous.map_or(ResourceState::Loading, ResourceState::Refreshing),
            Some(Ok(value)) => {
                retired.0 = previous;
                ResourceState::Ready(value)
            }
            Some(Err(error)) => ResourceState::Error { error, previous },
        };
        true
    });
    drop(retired);
}
