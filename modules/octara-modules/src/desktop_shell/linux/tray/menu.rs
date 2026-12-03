use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use octara::module::{ModuleDispatcher, ModuleError};
use octara::{Chord, Menu, MenuItem};
use zbus::fdo;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedValue, Str, Structure, Value};

use crate::desktop_shell::TrayMenuSelected;
use crate::desktop_shell::linux::shortcuts::menu_shortcut;

type Properties = HashMap<String, OwnedValue>;
type ItemProperties = Vec<(i32, Properties)>;
type Layout = (i32, Properties, Vec<OwnedValue>);
type Event = (i32, String, OwnedValue, u32);

#[derive(Clone)]
pub(super) struct DbusMenu {
    tray_id: String,
    dispatcher: ModuleDispatcher,
    state: Arc<Mutex<MenuTree>>,
}

impl DbusMenu {
    pub(super) fn new(dispatcher: ModuleDispatcher, tray_id: String) -> Self {
        Self { tray_id, dispatcher, state: Arc::default() }
    }

    pub(super) fn update(&self, menu: Option<&Menu>) -> Result<u32, ModuleError> {
        let mut current = self.state.lock().expect("desktop tray menu");
        let mut next = MenuTree { revision: current.revision.wrapping_add(1), next_id: current.next_id, ..Default::default() };
        if let Some(menu) = menu {
            next.add_children(0, &menu.items, true)?;
        }
        *current = next;
        Ok(current.revision)
    }

    fn dispatch(&self, id: i32, event: &str) -> fdo::Result<()> {
        let item_id = {
            let state = self.state.lock().expect("desktop tray menu");
            let node = state.nodes.get(&id).ok_or_else(|| fdo::Error::InvalidArgs("unknown menu item".into()))?;
            node.action.as_ref().filter(|_| event == "clicked").cloned()
        };
        if let Some(item_id) = item_id {
            self.dispatcher
                .emit(TrayMenuSelected { tray_id: self.tray_id.clone(), item_id })
                .map_err(|error| fdo::Error::Failed(error.to_string()))?;
        }
        Ok(())
    }
}

struct MenuTree {
    revision: u32,
    next_id: i32,
    nodes: BTreeMap<i32, Node>,
}

#[derive(Default)]
struct Node {
    children: Vec<i32>,
    properties: Properties,
    action: Option<String>,
}

impl Default for MenuTree {
    fn default() -> Self {
        Self { revision: 0, next_id: 1, nodes: BTreeMap::from([(0, Node::default())]) }
    }
}

impl MenuTree {
    fn add_children(&mut self, parent: i32, items: &[MenuItem], enabled: bool) -> Result<(), ModuleError> {
        let mut children = Vec::with_capacity(items.len());
        for item in items {
            // Never reuse an item ID after replacing a layout. A delayed click
            // from an open desktop menu must not select a different action.
            let id = self.next_id;
            self.next_id = id.checked_add(1).ok_or_else(|| ModuleError::Failed("desktop menu item ID space exhausted".into()))?;
            let node = match item {
                MenuItem::Separator => Node { properties: Properties::from([("type".into(), string("separator"))]), ..Default::default() },
                MenuItem::Action { id, label, enabled: action_enabled, checked, shortcut } => {
                    let enabled = enabled && *action_enabled;
                    let mut properties = item_properties(label, enabled);
                    if let Some(checked) = checked {
                        properties.insert("toggle-type".into(), string("checkmark"));
                        properties.insert("toggle-state".into(), i32::from(*checked).into());
                    }
                    if let Some(keys) = shortcut.as_deref().and_then(|s| s.parse::<Chord>().ok()).and_then(menu_shortcut)
                        && let Ok(value) = OwnedValue::try_from(Value::new(vec![keys]))
                    {
                        properties.insert("shortcut".into(), value);
                    }
                    Node { properties, action: enabled.then(|| id.clone()), ..Default::default() }
                }
                MenuItem::Submenu { menu, enabled: submenu_enabled } => {
                    let enabled = enabled && *submenu_enabled;
                    let properties = item_properties(&menu.name, enabled);
                    self.nodes.insert(id, Node { properties, ..Default::default() });
                    self.add_children(id, &menu.items, enabled)?;
                    children.push(id);
                    continue;
                }
            };
            self.nodes.insert(id, node);
            children.push(id);
        }
        let node = self.nodes.get_mut(&parent).expect("menu parent must exist");
        node.children = children;
        node.properties.insert("children-display".into(), string("submenu"));
        Ok(())
    }

    fn layout(&self, id: i32, depth: i32, names: &[String]) -> fdo::Result<Layout> {
        let node = self.nodes.get(&id).ok_or_else(|| fdo::Error::InvalidArgs("unknown menu item".into()))?;
        let mut children = Vec::new();
        if depth != 0 {
            let depth = if depth > 0 { depth - 1 } else { -1 };
            for child in &node.children {
                let layout = self.layout(*child, depth, names)?;
                let value = OwnedValue::try_from(Structure::from(layout)).map_err(|error| fdo::Error::Failed(error.to_string()))?;
                children.push(value);
            }
        }
        Ok((id, select_properties(node, names), children))
    }
}

fn item_properties(label: &str, enabled: bool) -> Properties {
    // A literal underscore is doubled so the desktop host displays it rather
    // than interpreting it as a mnemonic marker.
    let label = label.replace('\0', "").replace('_', "__");
    Properties::from([("label".into(), string(&label)), ("enabled".into(), enabled.into())])
}

fn string(value: &str) -> OwnedValue {
    Str::from(value).into()
}

fn select_properties(node: &Node, names: &[String]) -> Properties {
    node.properties
        .iter()
        .filter(|(name, _)| names.is_empty() || names.contains(name))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}

#[zbus::interface(name = "com.canonical.dbusmenu", spawn = false)]
impl DbusMenu {
    #[zbus(property)]
    fn version(&self) -> u32 {
        4
    }

    #[zbus(property)]
    fn text_direction(&self) -> &'static str {
        "ltr"
    }

    #[zbus(property)]
    fn status(&self) -> &'static str {
        "normal"
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        Vec::new()
    }

    #[zbus(out_args("revision", "layout"))]
    fn get_layout(&self, parent: i32, depth: i32, properties: Vec<String>) -> fdo::Result<(u32, Layout)> {
        let state = self.state.lock().expect("desktop tray menu");
        Ok((state.revision, state.layout(parent, depth, &properties)?))
    }

    fn get_group_properties(&self, ids: Vec<i32>, properties: Vec<String>) -> ItemProperties {
        let state = self.state.lock().expect("desktop tray menu");
        if ids.is_empty() {
            state.nodes.iter().map(|(&id, node)| (id, select_properties(node, &properties))).collect()
        } else {
            ids.into_iter().filter_map(|id| state.nodes.get(&id).map(|node| (id, select_properties(node, &properties)))).collect()
        }
    }

    fn get_property(&self, id: i32, name: &str) -> fdo::Result<OwnedValue> {
        let state = self.state.lock().expect("desktop tray menu");
        let node = state.nodes.get(&id).ok_or_else(|| fdo::Error::InvalidArgs("unknown menu item".into()))?;
        if let Some(property) = node.properties.get(name) {
            return Ok(property.clone());
        }
        match name {
            "type" => Ok(string("standard")),
            "visible" | "enabled" => Ok(true.into()),
            "label" | "toggle-type" | "children-display" | "icon-name" => Ok(string("")),
            "toggle-state" => Ok((-1i32).into()),
            _ => Err(fdo::Error::InvalidArgs("unknown menu property".into())),
        }
    }

    fn event(&self, id: i32, event: &str, _data: OwnedValue, _timestamp: u32) -> fdo::Result<()> {
        self.dispatch(id, event)
    }

    fn event_group(&self, events: Vec<Event>) -> Vec<i32> {
        events.into_iter().filter_map(|(id, event, _, _)| self.dispatch(id, &event).is_err().then_some(id)).collect()
    }

    fn about_to_show(&self, _id: i32) -> bool {
        false
    }

    #[zbus(out_args("updates_needed", "id_errors"))]
    fn about_to_show_group(&self, ids: Vec<i32>) -> (Vec<i32>, Vec<i32>) {
        let state = self.state.lock().expect("desktop tray menu");
        (Vec::new(), ids.into_iter().filter(|id| !state.nodes.contains_key(id)).collect())
    }

    #[zbus(signal)]
    pub(super) async fn layout_updated(emitter: &SignalEmitter<'_>, revision: u32, parent: i32) -> zbus::Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_menu(label: &str) -> Menu {
        Menu {
            name: "Tray".into(),
            items: vec![MenuItem::Action { id: "example".into(), label: label.into(), enabled: true, checked: Some(true), shortcut: None }],
        }
    }

    #[test]
    fn layout_revisions_retire_previous_action_ids() {
        let menu = DbusMenu::new(ModuleDispatcher::default(), "example".into());
        assert_eq!(menu.update(Some(&sample_menu("Show_app"))).unwrap(), 1);
        let (revision, layout) = menu.get_layout(0, -1, vec![]).unwrap();
        assert_eq!(revision, 1);
        assert_eq!(layout.2.len(), 1);
        assert_eq!(String::try_from(menu.get_property(1, "label").unwrap()).unwrap(), "Show__app");
        assert_eq!(i32::try_from(menu.get_property(1, "toggle-state").unwrap()).unwrap(), 1);
        assert_eq!(menu.update(Some(&sample_menu("Hide app"))).unwrap(), 2);
        assert!(menu.event(1, "clicked", 0u32.into(), 0).is_err());
        assert!(menu.event(2, "clicked", 0u32.into(), 0).is_ok());
    }
}
