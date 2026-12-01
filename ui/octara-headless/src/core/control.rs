use octara::prelude::{Binding, BuildCx, Signal};

/// An external binding or the initial value of a scope-owned control.
pub enum Control<T> {
    Controlled(Binding<T>),
    Uncontrolled(T),
}

impl<T: 'static> Control<T> {
    /// Resolves the control to the binding its parts will share.
    pub fn bind(self, build: &mut BuildCx<'_>) -> Binding<T> {
        match self {
            Self::Controlled(binding) => binding,
            Self::Uncontrolled(initial) => build.signal(initial).into(),
        }
    }
}

impl<T> From<Binding<T>> for Control<T> {
    fn from(binding: Binding<T>) -> Self {
        Self::Controlled(binding)
    }
}

impl<T> From<Signal<T>> for Control<T> {
    fn from(signal: Signal<T>) -> Self {
        Self::Controlled(signal.into())
    }
}

impl<T> From<T> for Control<T> {
    fn from(initial: T) -> Self {
        Self::Uncontrolled(initial)
    }
}
