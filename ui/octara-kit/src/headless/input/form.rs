//! Declarative validation of scope-owned field bindings.

use std::{
    future::{Future, poll_fn},
    pin::Pin,
    sync::Arc,
    task::Poll,
};

use octara::prelude::*;

type RuleResult = Result<(), String>;
type SyncRule<T> = Box<dyn Fn(&T) -> RuleResult>;
type AsyncRule<T> = Arc<dyn Fn(T, TaskCx) -> RuleFuture>;
type RuleFuture = Pin<Box<dyn Future<Output = RuleResult>>>;
type AsyncJob = Box<dyn FnOnce(TaskCx) -> RuleFuture>;
type FieldBuilder = Box<dyn FnOnce(&mut BuildCx<'_>, Signal<Vec<FieldError>>, Signal<Option<TaskId>>) -> RegisteredField>;
type PrepareField = Box<dyn Fn(&mut ReadCx<'_>) -> FieldValidation>;
type CheckSnapshot = Box<dyn Fn(&mut ReadCx<'_>) -> bool>;
type RecordSnapshot = Box<dyn FnOnce(&mut WriteCx<'_>)>;

/// A typed field declaration. The ID must match the focusable control's test ID or authored ID.
pub struct FormField<T> {
    id: String,
    label: String,
    binding: Binding<T>,
    sync: Vec<SyncRule<T>>,
    asynchronous: Vec<AsyncRule<T>>,
}

impl<T: 'static> FormField<T> {
    pub fn new(id: impl Into<String>, label: impl Into<String>, binding: Binding<T>) -> Self {
        Self { id: id.into(), label: label.into(), binding, sync: Vec::new(), asynchronous: Vec::new() }
    }

    /// Adds a synchronous rule. A failure should contain the message to present for the field.
    pub fn validate(mut self, rule: impl Fn(&T) -> RuleResult + 'static) -> Self {
        self.sync.push(Box::new(rule));
        self
    }

    /// Adds a scope-owned asynchronous rule that evaluates the submitted snapshot.
    pub fn validate_async<Fut>(mut self, rule: impl Fn(T, TaskCx) -> Fut + 'static) -> Self
    where
        Fut: Future<Output = RuleResult> + 'static,
    {
        self.asynchronous.push(Arc::new(move |value, task| Box::pin(rule(value, task))));
        self
    }
}

/// An ordered declaration of the fields included in a submission.
#[derive(Default)]
pub struct Form {
    fields: Vec<FieldBuilder>,
}

impl Form {
    pub fn new() -> Self {
        Self::default()
    }

    /// Includes a field in validation and sets its position in the error summary.
    pub fn field<T: Clone + PartialEq + 'static>(mut self, field: FormField<T>) -> Self {
        self.fields.push(Box::new(move |b, errors, task| {
            let FormField { id, label, binding, sync, asynchronous } = field;
            let field_id = id.clone();
            let submitted = b.signal(None::<T>);
            b.watch(
                move |r| r.with2(binding, submitted, |current, submitted| submitted.as_ref().is_some_and(|value| value != current)),
                move |w, stale, _| {
                    if *stale {
                        cancel(w, task);
                        w.set(submitted, None);
                        if w.with(errors, |errors| errors.iter().any(|error| error.field_id == field_id)) {
                            w.update(errors, |errors| errors.retain(|error| error.field_id != field_id));
                        }
                    }
                },
            );
            RegisteredField {
                id,
                label,
                prepare: Box::new(move |r| {
                    let value = r.get(binding);
                    let errors = sync.iter().filter_map(|rule| rule(&value).err()).collect();
                    let jobs = asynchronous
                        .iter()
                        .map(|rule| {
                            let rule = rule.clone();
                            let value = value.clone();
                            Box::new(move |task| rule(value, task)) as AsyncJob
                        })
                        .collect();
                    let snapshot = value.clone();
                    let current = Box::new(move |r: &mut ReadCx<'_>| r.with(binding, |current| *current == snapshot));
                    let record = Box::new(move |w: &mut WriteCx<'_>| w.set(submitted, Some(value)));
                    FieldValidation { errors, jobs, current, record }
                }),
            }
        }));
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldError {
    pub field_id: String,
    pub label: String,
    pub message: String,
}

/// Manages submissions, error announcements, and focus without imposing a layout.
#[derive(Clone, Copy)]
pub struct FormState {
    fields: ReadSignal<Arc<[RegisteredField]>>,
    errors: Signal<Vec<FieldError>>,
    task: Signal<Option<TaskId>>,
    scope: ScopeId,
}

impl FormState {
    /// Creates the controller in the scope that owns the form's submit handlers.
    #[track_caller]
    pub fn new(b: &mut BuildCx<'_>, form: Form) -> Self {
        let errors = b.signal(Vec::new());
        let task = b.signal(None);
        let fields: Vec<_> = form.fields.into_iter().map(|build| build(b, errors, task)).collect();
        let mut ids = std::collections::HashSet::new();
        assert!(fields.iter().all(|field| !field.id.is_empty() && ids.insert(&field.id)), "form field IDs must be nonempty and unique");
        Self { fields: b.signal(Arc::from(fields)).into(), errors, task, scope: b.scope() }
    }

    pub fn errors(self) -> ReadSignal<Vec<FieldError>> {
        self.errors.into()
    }

    pub fn error_for(self, r: &mut ReadCx<'_>, id: &str) -> Option<String> {
        r.with(self.errors, |errors| {
            let messages: Vec<_> = errors.iter().filter(|error| error.field_id == id).map(|error| error.message.as_str()).collect();
            (!messages.is_empty()).then(|| messages.join("\n"))
        })
    }

    pub fn is_pending(self, r: &mut ReadCx<'_>) -> bool {
        r.get(self.task).is_some()
    }

    /// Gives a form's root element a semantic role.
    pub fn root<C>(self, element: El<C>) -> El<C> {
        element.role(Role::Form)
    }

    /// Announces the submitted errors while leaving focus on the first invalid control.
    pub fn error_summary<C>(self, element: El<C>) -> El<C> {
        element.role(Role::Alert).live(Live::Polite)
    }

    /// Makes an error summary entry focus its associated control.
    pub fn error_link<C>(self, element: El<C>, error: RowSignal<FieldError>) -> El<C> {
        crate::headless::action::interactive::button(element).behavior_first(|behavior| {
            behavior.on_press(move |w| {
                if let Some(id) = w.read(|r| r.try_with(error, |entry| entry.field_id.clone())) {
                    w.focus(&id);
                }
            })
        })
    }

    /// Associates an authored control with its declared field.
    pub fn control<C>(self, element: El<C>, id: impl Into<String>) -> El<C> {
        let id = id.into();
        element.test_id(id.clone()).invalid_when(move |r| self.error_for(r, &id).is_some())
    }

    /// Adds validation to the activation behavior of the submit element.
    pub fn submit_button<C>(self, element: El<C>, on_valid: impl Fn(&mut WriteCx<'_>) + Clone + 'static) -> El<C> {
        crate::headless::action::interactive::button(element)
            .disabled_when(bind(move |r| self.is_pending(r)))
            .behavior_first(|behavior| behavior.on_press(move |w| self.submit(w, on_valid.clone())))
    }

    /// Submits when an eligible single-line editor receives its Enter action.
    /// The editor's committed input is already in its bound field when validation runs.
    pub fn submit_on_enter(self, element: TextInput, on_valid: impl Fn(&mut WriteCx<'_>) + Clone + 'static) -> TextInput {
        element.submit_on_enter().on_submit(move |w| {
            if w.get(self.task).is_none() {
                self.submit(w, on_valid.clone());
            }
        })
    }

    /// Cancels validation in progress. Editing a field or starting a new submission also cancels it.
    pub fn cancel(self, w: &mut WriteCx<'_>) {
        cancel(w, self.task);
    }

    /// Evaluates every synchronous rule before starting asynchronous rules for a valid snapshot.
    /// Asynchronous rules run concurrently. Errors retain field and rule declaration order.
    pub fn submit(self, w: &mut WriteCx<'_>, on_valid: impl FnOnce(&mut WriteCx<'_>) + 'static) {
        self.cancel(w);
        let fields = w.get(self.fields);
        let validation = w.read(|r| fields.iter().map(|field| (field, (field.prepare)(r))).collect::<Vec<_>>());
        let mut errors = Vec::new();
        let mut snapshots = Vec::new();
        let mut jobs = Vec::new();
        for (field, result) in validation {
            (result.record)(w);
            let id = &field.id;
            let label = &field.label;
            errors.extend(result.errors.into_iter().map(|message| FieldError { field_id: id.clone(), label: label.clone(), message }));
            snapshots.push(result.current);
            jobs.extend(result.jobs.into_iter().map(|job| (id.clone(), label.clone(), job)));
        }
        if !errors.is_empty() {
            self.show_errors(w, errors);
            return;
        }
        w.set_if_changed(self.errors, Vec::new());
        if jobs.is_empty() {
            on_valid(w);
            return;
        }
        let task = w.spawn_in(self.scope, "form-validation", move |task| async move {
            let mut jobs: Vec<_> = jobs.into_iter().map(|(id, label, job)| (id, label, Some(job(task.clone())), None)).collect();
            poll_fn(|cx| {
                let mut ready = true;
                for (_, _, job, message) in &mut jobs {
                    if let Some(future) = job {
                        match future.as_mut().poll(cx) {
                            Poll::Ready(result) => {
                                *message = result.err();
                                *job = None;
                            }
                            Poll::Pending => ready = false,
                        }
                    }
                }
                if ready { Poll::Ready(()) } else { Poll::Pending }
            })
            .await;
            task.write(move |w| {
                w.set(self.task, None);
                if !w.read(|r| snapshots.iter().all(|current| current(r))) {
                    return;
                }
                let errors: Vec<_> = jobs
                    .into_iter()
                    .filter_map(|(field_id, label, _, message)| Some(FieldError { field_id, label, message: message? }))
                    .collect();
                if errors.is_empty() {
                    on_valid(w);
                } else {
                    self.show_errors(w, errors);
                }
            });
        });
        w.set(self.task, Some(task));
    }

    fn show_errors(self, w: &mut WriteCx<'_>, errors: Vec<FieldError>) {
        if let Some(first) = errors.iter().find(|error| w.named_interactive(&error.field_id) == Some(true)) {
            w.focus(&first.field_id);
        }
        w.set_if_changed(self.errors, errors);
    }
}

struct RegisteredField {
    id: String,
    label: String,
    prepare: PrepareField,
}

struct FieldValidation {
    errors: Vec<String>,
    jobs: Vec<AsyncJob>,
    current: CheckSnapshot,
    record: RecordSnapshot,
}

fn cancel(w: &mut WriteCx<'_>, pending: Signal<Option<TaskId>>) {
    if let Some(task) = w.get(pending) {
        w.cancel_task(task);
        w.set(pending, None);
    }
}
