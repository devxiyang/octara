use crate::headless::{
    FieldState,
    input::{field as headless, form::FormState},
};
use crate::{
    TOUCH_TARGET,
    input::test_part,
    theme::builder::{Root, impl_styled},
};
use octara::prelude::*;

/// The helper text and application validation of a field.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[must_use]
pub struct FieldInfo {
    pub description: String,
    pub error: Option<String>,
    pub required: bool,
}

impl IntoProp<FieldInfo> for FieldInfo {
    fn into_prop(self) -> Prop<FieldInfo> {
        Prop::Static(self)
    }
}

impl FieldInfo {
    fn error(&self) -> Option<&str> {
        self.error.as_deref().filter(|error| !error.trim().is_empty())
    }

    fn description(&self) -> String {
        match (self.description.trim().is_empty(), self.error()) {
            (false, Some(error)) => format!("{}\n{error}", self.description),
            (true, Some(error)) => error.to_owned(),
            (false, None) => self.description.clone(),
            (true, None) => String::new(),
        }
    }
}

type BuildControl = Box<dyn FnOnce(FieldState, &str, bool, ReadSignal<FieldInfo>) -> View>;
type ReadInfo = Box<dyn FnMut(&mut ReadCx<'_>) -> FieldInfo>;

/// A label and validation feedback associated with a control.
pub struct Field {
    root: Root,
    id: Option<String>,
    label: Prop<String>,
    control: Option<BuildControl>,
    info: ReadInfo,
}

#[ui]
pub fn field(label: impl IntoProp<String>) -> Field {
    Field::new(label)
}

impl Field {
    pub(crate) fn new(label: impl IntoProp<String>) -> Self {
        Self { root: Root::default(), id: None, label: label.into_prop(), control: None, info: Box::new(|_| FieldInfo::default()) }
    }

    pub fn test_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    pub fn label(mut self, label: impl IntoProp<String>) -> Self {
        self.label = label.into_prop();
        self
    }

    /// Attaches the label and validation semantics to the supplied control element.
    pub fn control<C>(mut self, control: El<C>) -> Self
    where
        El<C>: IntoView + 'static,
    {
        self.control = Some(Box::new(move |state, id, has_test_id, info| {
            let control = if has_test_id { control.test_id(id.to_owned()) } else { control.id(id.to_owned()) };
            state
                .control(control)
                .description(move |r: &mut ReadCx<'_>| r.with(info, FieldInfo::description))
                .required(move |r: &mut ReadCx<'_>| r.with(info, |info| info.required))
                .invalid_when(move |r| r.with(info, |info| info.error().is_some()))
                .into_view()
        }));
        self
    }

    pub fn info(mut self, info: impl IntoProp<FieldInfo>) -> Self {
        self.info = match info.into_prop() {
            Prop::Static(info) => Box::new(move |_| info.clone()),
            Prop::Dyn(read) => read,
        };
        self
    }

    /// Associates the field's test ID with the same ID in the form declaration.
    pub(crate) fn with_form(mut self, form: FormState) -> Self {
        if let Some(id) = self.id.clone() {
            let mut read_info = self.info;
            self.info = Box::new(move |r| {
                let mut info = read_info(r);
                info.error = form.error_for(r, &id).or(info.error);
                info
            });
        }
        self
    }

    pub fn build(self, b: &mut BuildCx<'_>) -> El {
        let Self { root, id, label, control, info } = self;
        let state = FieldState::new(b, false);
        let info = b.memo(info);
        let focus_id = id.clone().unwrap_or_else(|| format!("{}-control", state.label_id()));
        let control = control.map(|control| control(state, &focus_id, id.is_some(), info)).unwrap_or_else(View::empty);
        let label = test_part(state.label(text(label)), id.as_deref(), "label")
            .text_size(FontSizeToken::Sm)
            .text_weight(500)
            .text_color(ColorToken::Text)
            .when(When::Touch, |p| p.min_h(TOUCH_TARGET))
            .select_none()
            .preserve_focus_on_press()
            .on_press(move |w| w.focus(&focus_id));
        let support = show(move |r| r.with(info, |info| !info.description.trim().is_empty() || info.error().is_some()), {
            let id = id.clone();
            move |_| support_part(state, info, id.clone())
        });
        let frame = test_part(col(), id.as_deref(), "field").min_w(0).gap(sp(1.5));
        root.apply(headless::field(frame, state, move |_| View::fragment([label.into_view(), control, support])))
    }
}

fn support_part(state: FieldState, info: ReadSignal<FieldInfo>, id: Option<String>) -> El {
    let help_id = id.clone();
    let help = show(
        move |r| r.with(info, |info| !info.description.trim().is_empty()),
        move |_| {
            test_part(text(move |r: &mut ReadCx<'_>| r.with(info, |info| info.description.clone())), help_id.as_deref(), "help")
                .text_size(FontSizeToken::Sm)
                .text_color(ColorToken::TextMuted)
        },
    );
    let error = show(
        move |r| r.with(info, |info| info.error().is_some()),
        move |_| {
            test_part(
                text(move |r: &mut ReadCx<'_>| r.with(info, |info| info.error().unwrap_or_default().to_owned())),
                id.as_deref(),
                "error",
            )
            .role(Role::Alert)
            .live(Live::Polite)
            .text_size(FontSizeToken::Sm)
            .text_color(ColorToken::Danger)
        },
    );
    state.description(col().gap(sp(1.5)).child(help).child(error))
}

impl_styled!(Field);

impl IntoView for Field {
    fn into_view(self) -> View {
        scoped(move |b| self.build(b))
    }

    fn with_component(mut self, component: Component) -> Self {
        self.root = self.root.configure(move |element| element.with_component(component));
        self
    }
}
