//! The retained browser nodes and the pieces of their authored projection.

use crate::measure::MeasureMode;
use crate::undo::DomUndoLog;
use js_sys::WeakMap;
use octara::tree::{NodeFlags, NodeId, NodeKind, Tree};
use octara_core::model::capture::{PaintOutcome, PaintReceipt};
use octara_core::model::identity::TreeId;
use octara_core::model::input::ContactTarget;
use octara_core::model::semantics::{Checked, Live, Orientation, Role, SortDirection};
use octara_core::model::style::State;
use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::{Cell, OnceCell, RefCell};
use std::fmt::Write;
use std::rc::Rc;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{Document, Element, HtmlElement, ResizeObserver};

mod text;

pub(crate) use text::{editor_tag, update_editor, update_input_traits, update_rich_editor, update_text};

#[derive(Clone)]
pub(crate) struct DomHandle(Rc<DomStore>);

struct DomStore {
    // A speculative replacement can share a slot with the committed element.
    // Keep both generations until the projection commits or rolls back.
    entries: RefCell<FxHashMap<NodeId, Entry>>,
    paint: RefCell<FxHashMap<NodeId, PaintOutcome>>,
    ids: WeakMap,
    observer: OnceCell<ResizeObserver>,
    resized: RefCell<FxHashSet<NodeId>>,
    composing: Cell<Option<NodeId>>,
    projecting: Cell<bool>,
    mode: Cell<MeasureMode>,
    full_measure: Cell<bool>,
}

struct Entry {
    element: HtmlElement,
    action: Option<NodeId>,
}

impl Default for DomHandle {
    fn default() -> Self {
        Self(Rc::new(DomStore {
            entries: RefCell::default(),
            paint: RefCell::default(),
            ids: WeakMap::new(),
            observer: OnceCell::new(),
            resized: RefCell::default(),
            composing: Cell::default(),
            projecting: Cell::default(),
            mode: Cell::default(),
            full_measure: Cell::default(),
        }))
    }
}

impl DomHandle {
    pub(crate) fn paint_receipts(&self) -> Vec<PaintReceipt> {
        let mut receipts: Vec<_> = self.0.paint.borrow().iter().map(|(&source, &outcome)| PaintReceipt { source, outcome }).collect();
        receipts.sort_unstable_by_key(|receipt| receipt.source.bits());
        receipts
    }

    pub(crate) fn has_paint(&self, node: NodeId) -> bool {
        self.0.paint.borrow().contains_key(&node)
    }

    pub(crate) fn paint_nodes(&self) -> Vec<NodeId> {
        self.0.paint.borrow().keys().copied().collect()
    }

    pub(crate) fn publish_paint(&self, receipts: impl IntoIterator<Item = (NodeId, Option<PaintOutcome>)>) {
        let mut paint = self.0.paint.borrow_mut();
        for (source, outcome) in receipts {
            if let Some(outcome) = outcome {
                paint.insert(source, outcome);
            } else {
                paint.remove(&source);
            }
        }
    }

    pub(crate) fn clear_paint(&self) {
        self.0.paint.borrow_mut().clear();
    }

    pub fn element(&self, node: NodeId) -> Option<HtmlElement> {
        self.0.entries.borrow().get(&node).map(|entry| entry.element.clone())
    }

    pub fn node(&self, element: &JsValue) -> Option<NodeId> {
        let key = element.dyn_ref::<Element>()?;
        let packed = self.0.ids.get(key.as_ref()).as_f64()?;
        let bits = packed as u32;
        if f64::from(bits) != packed {
            return None;
        }
        let id = NodeId::from_bits(bits);
        self.0.entries.borrow().contains_key(&id).then_some(id)
    }

    pub fn owner(&self, element: &Element) -> Option<NodeId> {
        std::iter::successors(Some(element.clone()), |element| element.parent_element()).find_map(|element| self.node(&element))
    }

    pub fn target(&self, tree: &Tree, element: &JsValue) -> Option<ContactTarget> {
        let node = self.node(element).filter(|&node| tree.is_live(node))?;
        let action = self.0.entries.borrow().get(&node)?.action.filter(|&action| tree.is_live(action));
        Some(ContactTarget { hit: tree.guard(node), action: action.map(|action| tree.guard(action)) })
    }

    pub fn install_observer(&self, observer: ResizeObserver) {
        for entry in self.0.entries.borrow().values() {
            observer.observe(&entry.element);
        }
        assert!(self.0.observer.set(observer).is_ok(), "the DOM observer is installed once");
    }

    pub fn resize_nodes(&self, nodes: &[NodeId]) {
        self.0.resized.borrow_mut().extend(nodes.iter().copied());
    }

    pub fn take_resized(&self) -> FxHashSet<NodeId> {
        std::mem::take(&mut *self.0.resized.borrow_mut())
    }

    pub fn request_full_measure(&self) {
        self.0.full_measure.set(true);
    }

    pub fn take_full_measure(&self) -> bool {
        self.0.full_measure.take()
    }

    pub fn set_measure_mode(&self, mode: MeasureMode) {
        self.0.mode.set(mode);
    }

    pub fn measure_mode(&self) -> MeasureMode {
        self.0.mode.get()
    }

    pub fn set_composing(&self, node: Option<NodeId>) {
        self.0.composing.set(node);
    }

    pub fn composing(&self) -> Option<NodeId> {
        self.0.composing.get()
    }

    pub fn is_projecting(&self) -> bool {
        self.0.projecting.get()
    }

    pub fn project_guard(&self) -> impl Drop + use<> {
        self.0.projecting.set(true);
        struct Guard(DomHandle);
        impl Drop for Guard {
            fn drop(&mut self) {
                self.0.0.projecting.set(false);
            }
        }
        Guard(self.clone())
    }

    pub fn register(&self, node: NodeId, element: HtmlElement) {
        self.map_node(node, &element);
        self.0.entries.borrow_mut().insert(node, Entry { element, action: None });
    }

    pub fn replace(&self, node: NodeId, element: HtmlElement) -> Option<HtmlElement> {
        let mut entries = self.0.entries.borrow_mut();
        let entry = entries.get_mut(&node)?;
        self.map_node(node, &element);
        let previous = std::mem::replace(&mut entry.element, element);
        self.0.ids.delete(previous.as_ref());
        if let Some(observer) = self.0.observer.get() {
            observer.unobserve(&previous);
            observer.observe(&entry.element);
        }
        Some(previous)
    }

    pub fn map_node(&self, node: NodeId, element: &Element) {
        self.0.ids.set(element.as_ref(), &JsValue::from(node.bits()));
    }

    pub fn remove(&self, node: NodeId) {
        if let Some(entry) = self.0.entries.borrow_mut().remove(&node) {
            self.0.ids.delete(entry.element.as_ref());
            if let Some(observer) = self.0.observer.get() {
                observer.unobserve(&entry.element);
            }
        }
    }

    pub fn observe(&self, node: NodeId) {
        if let (Some(element), Some(observer)) = (self.element(node), self.0.observer.get()) {
            observer.observe(&element);
        }
    }

    pub fn set_action(&self, node: NodeId, action: Option<NodeId>) -> Option<Option<NodeId>> {
        let mut entries = self.0.entries.borrow_mut();
        let entry = entries.get_mut(&node)?;
        (entry.action != action).then(|| std::mem::replace(&mut entry.action, action))
    }
}

pub(crate) fn attribute(element: &Element, name: &str, value: Option<&str>) -> Result<(), JsValue> {
    match value {
        Some(value) => element.set_attribute(name, value),
        None => element.remove_attribute(name),
    }
}

pub(crate) fn create_element(doc: &Document, tree: &Tree, node: NodeId) -> Result<HtmlElement, JsValue> {
    let core = tree.node(node).expect("create a retained node");
    let checkbox = core.kind == NodeKind::Box && core.flags.contains(NodeFlags::NATIVE_CHECKBOX);
    let tag = match core.kind {
        NodeKind::TextInput => editor_tag(tree.editor(node).expect("mounted editor")),
        NodeKind::Image => "canvas",
        NodeKind::Link => "a",
        NodeKind::Box if checkbox => "input",
        NodeKind::Box if tree.semantics(node).and_then(|slot| slot.role) == Some(Role::Button) || tree.has_activation_handler(node) => {
            "button"
        }
        _ => "div",
    };
    let element = html(doc, tag)?;
    element.set_attribute("id", &address(tree.id(), node))?;
    if core.kind == NodeKind::TextInput {
        element.set_attribute("data-octara-editor", "")?;
    }
    if tree.native(node).is_some_and(|slot| slot.props.is_some()) {
        element.set_attribute("data-octara-native-view", "")?;
    }
    if checkbox {
        element.set_attribute("type", "checkbox")?;
    } else if tag == "button" {
        element.set_attribute("type", "button")?;
    }
    Ok(element)
}

pub(crate) fn native_view_host(element: &Element) -> Option<Element> {
    element.closest("[data-octara-native-view]").ok().flatten()
}

pub(crate) fn html(doc: &Document, tag: &str) -> Result<HtmlElement, JsValue> {
    Ok(doc.create_element(tag)?.dyn_into()?)
}

fn address(tree: TreeId, node: NodeId) -> String {
    let [high, low] = tree.namespace;
    format!("octara-{high:x}-{low:x}-{:x}-{:x}-{:x}", tree.window, tree.generation, node.bits())
}

pub(crate) fn action(tree: &Tree, node: NodeId, modal: Option<NodeId>) -> Option<NodeId> {
    std::iter::successors(Some(node), |&node| tree.logical_parent(node)).find(|&node| {
        tree.node(node).is_some_and(|core| {
            matches!(core.kind, NodeKind::Link | NodeKind::TextInput)
                || core.flags.contains(NodeFlags::FOCUSABLE)
                || tree.has_activation_handler(node)
        }) && modal.is_none_or(|modal| tree.is_in_modal_scope(node, modal))
    })
}

pub(crate) fn update_semantics(
    undo: &mut DomUndoLog,
    element: &HtmlElement,
    tree: &Tree,
    node: NodeId,
    modal: Option<NodeId>,
    modal_ancestors: &FxHashSet<NodeId>,
) -> Result<(), JsValue> {
    let core = tree.node(node).expect("semantics for a retained node");
    let semantics = tree.semantics(node);
    let in_modal = modal.is_none_or(|modal| tree.is_in_modal_scope(node, modal));
    let inert = tree.is_inert(node) || (!in_modal && !modal_ancestors.contains(&node));
    let expose = in_modal && !inert && !core.flags.contains(NodeFlags::HIDDEN);
    let disabled = tree.is_disabled(node);
    let role = semantics.and_then(|slot| slot.role).or(match core.kind {
        NodeKind::Image | NodeKind::Media => Some(Role::Image),
        NodeKind::Link => Some(Role::Link),
        _ if tree.has_activation_handler(node) => Some(Role::Button),
        _ => None,
    });
    macro_rules! set {
        ($name:expr, $value:expr) => {
            undo.attr(element, $name, $value)
        };
    }
    set!("draggable", (expose && !disabled && tree.handler(node, octara::HandlerKind::DragStart).is_some()).then_some("true"))?;
    set!(
        "role",
        if expose {
            role.and_then(aria_role)
        } else if in_modal || inert {
            None
        } else {
            Some("presentation")
        }
    )?;
    set!("aria-label", semantics.filter(|_| expose).and_then(|slot| slot.label.as_deref()))?;
    set!("aria-description", semantics.filter(|_| expose).and_then(|slot| slot.description.as_deref().or(slot.tooltip.as_deref())))?;
    set!("aria-valuetext", semantics.filter(|_| expose).and_then(|slot| slot.a11y_value.as_deref()))?;
    set!("data-octara-id", tree.provenance(node).and_then(|source| source.test_id.as_deref()))?;
    set!("data-octara-action", tree.has_activation_handler(node).then_some(""))?;
    set!("data-octara-preserve-focus", core.flags.contains(NodeFlags::PRESERVE_FOCUS).then_some(""))?;
    set!("aria-hidden", (inert || core.flags.contains(NodeFlags::HIDDEN)).then_some("true"))?;
    set!("aria-disabled", (expose && disabled).then_some("true"))?;
    set!("aria-modal", (modal == Some(node)).then_some("true"))?;
    if matches!(element.local_name().as_str(), "button" | "input" | "textarea") {
        set!("disabled", disabled.then_some(""))?;
    } else if core.kind == NodeKind::TextInput {
        set!("contenteditable", Some(if disabled || inert { "false" } else { "true" }))?;
        set!("aria-readonly", (disabled || inert).then_some("true"))?;
    }
    let index = if expose && !disabled && core.flags.contains(NodeFlags::FOCUSABLE) {
        let index = semantics.map_or(0, |slot| slot.tab_index);
        let roving = tree
            .focus_group_of(node)
            .and_then(|group| tree.semantics(group))
            .and_then(|slot| slot.group_current)
            .is_some_and(|current| current != node);
        Some(if roving { -1 } else { index })
    } else if (expose && !disabled && tree.is_layer_focus_container(node))
        || matches!(element.local_name().as_str(), "button" | "input" | "textarea" | "a")
    {
        Some(-1)
    } else {
        None
    };
    set!("tabindex", index.map(|index| index.to_string()).as_deref())?;
    let visible_semantics = semantics.filter(|_| expose);
    let orientation = visible_semantics.and_then(|slot| {
        slot.orientation.or_else(|| {
            let group = slot.focus_group.filter(|_| role == Some(Role::TabList))?;
            Some(if group.is_vertical() { Orientation::Vertical } else { Orientation::Horizontal })
        })
    });
    let orientation = orientation.map(|orientation| match orientation {
        Orientation::Horizontal => "horizontal",
        Orientation::Vertical => "vertical",
    });
    set!("aria-orientation", orientation)?;
    let sort = visible_semantics.and_then(|slot| slot.sort_direction).map(|direction| match direction {
        SortDirection::Ascending => "ascending",
        SortDirection::Descending => "descending",
    });
    set!("aria-sort", sort)?;
    let level = match role {
        Some(Role::Heading) if expose => Some(visible_semantics.and_then(|slot| slot.level).unwrap_or(2)),
        Some(Role::TreeItem) => visible_semantics.and_then(|slot| slot.level),
        _ => None,
    }
    .map(|level| level.max(1).to_string());
    set!("aria-level", level.as_deref())?;
    let live = semantics.filter(|_| expose).and_then(|slot| slot.live).map(|live| match live {
        Live::Off => "off",
        Live::Polite => "polite",
        Live::Assertive => "assertive",
    });
    set!("aria-live", live)?;
    let selected = match role {
        Some(Role::Tab | Role::ListBoxOption) if expose => Some(core.state.contains(State::SELECTED)),
        Some(Role::TreeItem | Role::Row) => visible_semantics.and_then(|slot| slot.selected),
        _ => None,
    };
    let checked = visible_semantics.and_then(|slot| slot.checked);
    let checked_string = checked.map(|checked| match checked {
        Checked::Unchecked => "false",
        Checked::Checked => "true",
        Checked::Mixed => "mixed",
    });
    set!("aria-checked", checked_string.filter(|_| role != Some(Role::Button)))?;
    set!("aria-pressed", checked_string.filter(|_| role == Some(Role::Button)))?;
    if let Some(input) = element.dyn_ref::<web_sys::HtmlInputElement>().filter(|input| input.type_() == "checkbox") {
        undo.check(input, checked == Some(Checked::Checked), checked == Some(Checked::Mixed));
    }
    for (name, state) in [
        ("aria-expanded", visible_semantics.and_then(|slot| slot.expanded)),
        ("aria-multiselectable", visible_semantics.and_then(|slot| slot.multiselectable)),
        ("aria-required", visible_semantics.and_then(|slot| slot.required)),
        ("aria-invalid", visible_semantics.and_then(|slot| slot.invalid)),
        ("aria-selected", selected),
    ] {
        set!(name, state.map(|value| if value { "true" } else { "false" }))?;
    }
    let range = visible_semantics.and_then(|slot| slot.numeric_range);
    for (name, value) in [
        ("aria-valuemin", range.map(|range| range.min)),
        ("aria-valuemax", range.map(|range| range.max)),
        ("aria-valuenow", range.and_then(|range| range.value)),
    ] {
        set!(name, value.map(|value| value.to_string()).as_deref())?;
    }
    if let Some(link) = tree.link(node) {
        set!("href", link.navigation_href())?;
    }
    update_relations(undo, element, tree, node, modal)
}

pub(crate) fn update_relations(
    undo: &mut DomUndoLog,
    element: &HtmlElement,
    tree: &Tree,
    node: NodeId,
    modal: Option<NodeId>,
) -> Result<(), JsValue> {
    let exposed = |node| tree.is_accessible_without_modal(node) && modal.is_none_or(|modal| tree.is_in_modal_scope(node, modal));
    let relations = tree.semantics(node).filter(|_| exposed(node)).map(|slot| &slot.relations);
    for (name, target) in [
        ("aria-labelledby", relations.and_then(|r| r.labelled_by.as_deref())),
        ("aria-describedby", relations.and_then(|r| r.described_by.as_deref())),
        ("aria-controls", relations.and_then(|r| r.controls.as_deref())),
        ("aria-activedescendant", relations.and_then(|r| r.active_descendant.as_deref())),
    ] {
        let target = target.and_then(|name| {
            let [id] = tree.named_nodes(name) else { return None };
            exposed(*id).then_some(*id)
        });
        undo.attr(element, name, target.map(|id| address(tree.id(), id)).as_deref())?;
    }
    Ok(())
}

fn aria_role(role: Role) -> Option<&'static str> {
    Some(match role {
        Role::Window => "application",
        Role::GenericContainer | Role::Label | Role::PasswordInput => return None,
        Role::Heading => "heading",
        Role::Paragraph => "paragraph",
        Role::Blockquote => "blockquote",
        Role::Code => "code",
        Role::Button => "button",
        Role::CheckBox => "checkbox",
        Role::RadioButton => "radio",
        Role::RadioGroup => "radiogroup",
        Role::Switch => "switch",
        Role::TextInput | Role::MultilineTextInput => "textbox",
        Role::ComboBox | Role::EditableComboBox => "combobox",
        Role::List => "list",
        Role::ListItem => "listitem",
        Role::ListBox => "listbox",
        Role::ListBoxOption => "option",
        Role::Table => "table",
        Role::Grid => "grid",
        Role::Row => "row",
        Role::Cell => "cell",
        Role::GridCell => "gridcell",
        Role::ColumnHeader => "columnheader",
        Role::Tree => "tree",
        Role::TreeItem => "treeitem",
        Role::Navigation => "navigation",
        Role::Separator => "separator",
        Role::Tooltip => "tooltip",
        Role::MenuItemCheckbox => "menuitemcheckbox",
        Role::MenuItemRadio => "menuitemradio",
        Role::Toolbar => "toolbar",
        Role::Menu => "menu",
        Role::MenuItem => "menuitem",
        Role::Tab => "tab",
        Role::TabList => "tablist",
        Role::TabPanel => "tabpanel",
        Role::Dialog => "dialog",
        Role::AlertDialog => "alertdialog",
        Role::Status => "status",
        Role::Alert => "alert",
        Role::Form => "form",
        Role::Main => "main",
        Role::Group | Role::ScrollView => "group",
        Role::Document | Role::WebView => "document",
        Role::Link => "link",
        Role::Image => "img",
        Role::Slider => "slider",
        Role::SpinButton => "spinbutton",
        Role::ProgressIndicator => "progressbar",
        Role::Splitter => "separator",
    })
}

pub(crate) fn icon(doc: &Document, icon: &octara_core::model::paint::NodeIcon) -> Result<Element, JsValue> {
    use octara_core::model::paint::{FillRule, PathStyle};

    const SVG: &str = "http://www.w3.org/2000/svg";
    let svg = doc.create_element_ns(Some(SVG), "svg")?;
    let view = icon.view_box;
    svg.set_attribute("viewBox", &format!("{} {} {} {}", view.x, view.y, view.w, view.h))?;
    svg.set_attribute("width", &view.w.to_string())?;
    svg.set_attribute("height", &view.h.to_string())?;
    svg.set_attribute("aria-hidden", "true")?;
    svg.set_attribute("focusable", "false")?;
    svg.set_attribute("style", "display:block;width:100%;height:100%;pointer-events:none;")?;
    for shape in &icon.shapes {
        let element = doc.create_element_ns(Some(SVG), "path")?;
        element.set_attribute("d", &svg_path(&shape.path))?;
        match &shape.style {
            PathStyle::Fill(rule) => {
                element.set_attribute("fill", "currentColor")?;
                if *rule == FillRule::EvenOdd {
                    element.set_attribute("fill-rule", "evenodd")?;
                }
            }
            PathStyle::Stroke(stroke) => {
                svg_stroke(&element, stroke, "currentColor")?;
            }
        }
        svg.append_child(&element)?;
    }
    Ok(svg)
}

pub(crate) fn svg_stroke(element: &Element, stroke: &octara_core::model::paint::Stroke, color: &str) -> Result<(), JsValue> {
    use octara_core::model::paint::{LineCap, LineJoin};

    element.set_attribute("fill", "none")?;
    element.set_attribute("stroke", color)?;
    element.set_attribute("stroke-width", &stroke.width.to_string())?;
    element.set_attribute("stroke-miterlimit", &stroke.miter_limit.to_string())?;
    element.set_attribute(
        "stroke-linecap",
        match stroke.cap {
            LineCap::Butt => "butt",
            LineCap::Round => "round",
            LineCap::Square => "square",
        },
    )?;
    element.set_attribute(
        "stroke-linejoin",
        match stroke.join {
            LineJoin::Miter => "miter",
            LineJoin::Round => "round",
            LineJoin::Bevel => "bevel",
        },
    )?;
    if !stroke.dash.is_empty() {
        let dash = stroke.dash.iter().map(f32::to_string).collect::<Vec<_>>().join(" ");
        element.set_attribute("stroke-dasharray", &dash)?;
        element.set_attribute("stroke-dashoffset", &stroke.dash_offset.to_string())?;
    }
    Ok(())
}

pub(crate) fn svg_path(path: &octara_core::model::paint::Path) -> String {
    use octara_core::model::paint::PathCmd;

    let mut data = String::new();
    for command in path.commands() {
        let _ = match command {
            PathCmd::MoveTo(point) => write!(data, "M{} {}", point.x, point.y),
            PathCmd::LineTo(point) => write!(data, "L{} {}", point.x, point.y),
            PathCmd::QuadTo(a, b) => write!(data, "Q{} {} {} {}", a.x, a.y, b.x, b.y),
            PathCmd::CurveTo(a, b, c) => write!(data, "C{} {} {} {} {} {}", a.x, a.y, b.x, b.y, c.x, c.y),
            PathCmd::Close => write!(data, "Z"),
        };
    }
    data
}
