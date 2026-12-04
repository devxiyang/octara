use crate::headless::{input::field as headless, input::field::FieldState};
use crate::{
    TOUCH_TARGET,
    input::test_part,
    theme::builder::{Root, impl_styled},
};
use octara::prelude::*;

/// The helper text and application validation of a field.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[must_use]
pub struct FormRowInfo {
    pub description: String,
    pub error: Option<String>,
    pub required: bool,
}

impl IntoProp<FormRowInfo> for FormRowInfo {
    fn into_prop(self) -> Prop<FormRowInfo> {
        Prop::Static(self)
    }
}

impl FormRowInfo {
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

type BuildControl = Box<dyn FnOnce(FieldState, &str, bool, ReadSignal<FormRowInfo>) -> View>;
type ReadInfo = Box<dyn FnMut(&mut ReadCx<'_>) -> FormRowInfo>;

/// A label and validation feedback associated with a control.
pub struct FormRow {
    root: Root,
    id: Option<String>,
    label: Prop<String>,
    control: Option<BuildControl>,
    info: ReadInfo,
}

#[ui]
pub fn form_row(label: impl IntoProp<String>) -> FormRow {
    FormRow::new(label)
}

impl FormRow {
    pub(crate) fn new(label: impl IntoProp<String>) -> Self {
        Self { root: Root::default(), id: None, label: label.into_prop(), control: None, info: Box::new(|_| FormRowInfo::default()) }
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
                .description(move |r: &mut ReadCx<'_>| r.with(info, FormRowInfo::description))
                .required(move |r: &mut ReadCx<'_>| r.with(info, |info| info.required))
                .invalid_when(move |r| r.with(info, |info| info.error().is_some()))
                .into_view()
        }));
        self
    }

    pub fn info(mut self, info: impl IntoProp<FormRowInfo>) -> Self {
        self.info = match info.into_prop() {
            Prop::Static(info) => Box::new(move |_| info.clone()),
            Prop::Dyn(read) => read,
        };
        self
    }

    pub fn build(self, b: &mut BuildCx<'_>) -> El {
        let Self { root, id, label, control, info } = self;
        let state = FieldState::new(b, false);
        let info = b.memo(info);
        let focus_id = id.clone().unwrap_or_else(|| format!("{}-control", state.label_id()));
        let control = control.map(|control| control(state, &focus_id, id.is_some(), info)).unwrap_or_else(View::empty);
        let label = test_part(state.label(text(label)), id.as_deref(), "label")
            .font(Font::Subheadline)
            .font_weight(500)
            .foreground(ColorToken::Label)
            .for_input_mode(InputMode::Touch, |p| p.min_height(TOUCH_TARGET))
            .select_none()
            .preserve_focus_on_press()
            .on_tap(move |w| w.focus(&focus_id));
        let support = show(move |r| r.with(info, |info| !info.description.trim().is_empty() || info.error().is_some()), {
            let id = id.clone();
            move |_| support_part(state, info, id.clone())
        });
        let frame = test_part(vstack(), id.as_deref(), "field").min_width(0).spacing(spacing_steps(1.5));
        root.apply(headless::field(frame, state, move |_| View::fragment([label.into_view(), control, support])))
    }
}

fn support_part(state: FieldState, info: ReadSignal<FormRowInfo>, id: Option<String>) -> El {
    let help_id = id.clone();
    let help = show(
        move |r| r.with(info, |info| !info.description.trim().is_empty()),
        move |_| {
            test_part(text(move |r: &mut ReadCx<'_>| r.with(info, |info| info.description.clone())), help_id.as_deref(), "help")
                .font(Font::Subheadline)
                .foreground(ColorToken::LabelSecondary)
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
            .font(Font::Subheadline)
            .foreground(ColorToken::Danger)
        },
    );
    state.description(vstack().spacing(spacing_steps(1.5)).child(help).child(error))
}

impl_styled!(FormRow);

impl IntoView for FormRow {
    fn into_view(self) -> View {
        scoped(move |b| self.build(b))
    }

    fn with_component(mut self, component: Component) -> Self {
        self.root = self.root.configure(move |element| element.with_component(component));
        self
    }
}
