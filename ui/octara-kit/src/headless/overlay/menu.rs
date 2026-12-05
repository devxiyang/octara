//! Command menus, submenus, and pointer- or keyboard-invoked context menus.

use std::{collections::BTreeMap, fmt::Display, hash::Hash};

#[cfg(all(test, not(target_arch = "wasm32")))]
use crate::headless::{SelectionModel, input::checkbox::CheckValue};
use octara::prelude::*;

use crate::headless::{
    core::control::Control,
    core::{
        collection::{Choice, Collection, Navigation, RovingFocus},
        id::Id,
        overlay::{AnchorPosition, DismissableLayer, FocusScope, close_scope},
    },
};

/// Connects a menu section with its accessible heading.
#[cfg(all(test, not(target_arch = "wasm32")))]
#[derive(Clone, Copy)]
pub struct MenuSection(Id);

#[cfg(all(test, not(target_arch = "wasm32")))]
impl MenuSection {
    pub fn new() -> Self {
        Self::default()
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
impl Default for MenuSection {
    fn default() -> Self {
        Self(Id::new())
    }
}

#[derive(Clone)]
struct Submenu {
    open: Binding<bool>,
    blocked: bool,
    items: String,
}

#[derive(Clone, Copy)]
struct MenuRoot {
    open: Binding<bool>,
    scope: ScopeId,
    flash: Signal<Option<String>>,
    flash_gen: Signal<u64>,
    hover: Signal<Option<Vec<String>>>,
    // An opener's business-key path survives retirement of the popup that built it.
    submenus: Signal<BTreeMap<Vec<String>, Submenu>>,
}

impl MenuRoot {
    fn authorize(self, write: &mut WriteCx<'_>, path: &[String]) {
        write
            .mutate(self.submenus, |submenus| submenus.get(path).is_some_and(|submenu| submenu.blocked) && submenus.remove(path).is_some());
    }

    fn moving_toward_child(self, write: &mut WriteCx<'_>, parent: &[String]) -> bool {
        let Some((from, to)) = write.pointer_motion().filter(|(from, to)| from != to) else { return false };
        let items = write.with(self.submenus, |submenus| {
            submenus
                .iter()
                .rev()
                .find(|(path, child)| path.len() == parent.len() + 1 && path.starts_with(parent) && !child.blocked)
                .map(|(_, child)| child.items.clone())
        });
        items.and_then(|items| write.named_bounds(&items)).is_some_and(|bounds| super::corridor::toward(from, to, bounds))
    }

    fn close_descendants(self, write: &mut WriteCx<'_>, path: &[String]) {
        self.close_branch(write, path, true);
    }

    fn close_branch(self, write: &mut WriteCx<'_>, path: &[String], remove_owner: bool) {
        let descendants = write.with(self.submenus, |submenus| {
            submenus
                .iter()
                .rev()
                .filter(|(key, _)| key.starts_with(path) && (remove_owner || key.len() > path.len()))
                .map(|(key, submenu)| (key.clone(), submenu.clone()))
                .collect::<Vec<_>>()
        });
        for (key, submenu) in descendants {
            if key.len() > path.len() && write.is_binding_alive(submenu.open) && !submenu.blocked && write.get(submenu.open) {
                write.set(submenu.open, false);
            }
            // A controlled submenu can decline the reset. It still needs a fresh open request.
            let blocked = key.len() > path.len() && write.is_binding_alive(submenu.open) && write.get(submenu.open);
            write.update(self.submenus, |submenus| {
                if blocked {
                    submenus.insert(key, Submenu { blocked: true, ..submenu });
                } else {
                    submenus.remove(&key);
                }
            });
        }
    }
}

#[derive(Clone)]
struct Attachment {
    root: MenuRoot,
    path: Vec<String>,
}

/// Controls a menu whose interactive items are keyed by a reactive collection.
/// Keys must have distinct display forms within the collection.
pub struct MenuState<K, T = Choice> {
    open: Binding<bool>,
    root: MenuRoot,
    path: Option<Signal<Vec<String>>>,
    attachment: Signal<Option<Attachment>>,
    entry: Signal<Option<Navigation>>,
    collection: Collection<K, T>,
    id: Id,
}

impl<K, T> Copy for MenuState<K, T> {}

impl<K, T> Clone for MenuState<K, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<K: Clone + Eq + Hash + Display + 'static> MenuState<K> {
    pub fn new(build: &mut BuildCx<'_>, open: impl Into<Control<bool>>, items: impl IntoReadList<K, Choice>) -> Self {
        let collection = Collection::choices(build, items);
        Self::with_collection(build, open, collection)
    }
}

impl<K: Clone + Eq + Hash + Display + 'static, T: 'static> MenuState<K, T> {
    pub fn with_collection(build: &mut BuildCx<'_>, open: impl Into<Control<bool>>, collection: Collection<K, T>) -> Self {
        let open = open.into().bind(build);
        let root = MenuRoot {
            open,
            scope: build.scope(),
            flash: build.signal(None),
            flash_gen: build.signal(0),
            hover: build.signal(None),
            submenus: build.signal(BTreeMap::new()),
        };
        let attachment = build.signal(None::<Attachment>);
        let entry = build.signal(None);
        build.watch(
            move |read| read.get(open),
            move |write, open, _| {
                if !open {
                    collection.set_active(write, None);
                    collection.reset_typeahead(write);
                    write.set_if_changed(entry, None);
                    if let Some(attachment) = write.get(attachment) {
                        if write.is_scope_alive(attachment.root.scope) {
                            attachment.root.close_descendants(write, &attachment.path);
                        }
                    } else {
                        write.set_if_changed(root.flash, None);
                        write.set_if_changed(root.hover, None);
                        root.close_descendants(write, &[]);
                    }
                }
            },
        );
        Self { open, root, path: None, attachment, entry, collection, id: Id::new() }
    }

    pub fn is_open(self, read: &mut ReadCx<'_>) -> bool {
        read.get(self.open)
    }

    pub fn set_open(self, write: &mut WriteCx<'_>, open: bool) {
        if open
            && let Some(attachment) = write.get(self.attachment)
            && write.is_scope_alive(attachment.root.scope)
        {
            attachment.root.authorize(write, &attachment.path);
        }
        write.set(self.open, open);
        if !open && !write.read(|read| self.is_open(read)) {
            let path = write.read(|read| self.path(read));
            self.root.close_descendants(write, &path);
        }
    }

    pub fn button<C>(self, element: El<C>) -> El<C> {
        self.trigger(element.semantic_role(SemanticRole::Button)).behavior_first(|behavior| {
            behavior
                .on_tap(move |write| {
                    let open = write.read(|read| self.is_open(read));
                    self.set_open(write, !open);
                })
                .on_key(move |write, event| {
                    if !event.modifiers.is_empty() {
                        return false;
                    }
                    let movement = match event.key {
                        Key::Down => Navigation::First,
                        Key::Up => Navigation::Last,
                        _ => return false,
                    };
                    self.open_from(write, movement);
                    true
                })
        })
    }

    /// Opens the caller's menu surface beside its owner.
    pub fn overlay<C>(
        self,
        owner: El<C>,
        placement: Placement,
        target: Option<AnchorTarget>,
        content: impl FnMut(&mut BuildCx<'_>) -> El + 'static,
    ) -> El<C> {
        AnchorPosition::new(placement).with_target(target).attach(
            owner,
            move |read| self.is_open(read),
            close_scope(move |write| self.set_open(write, false), content),
        )
    }

    pub fn items<C>(self, element: El<C>) -> El<C> {
        let items = RovingFocus::vertical()
            .wrap()
            .group(element.id(self.id.part("items")).semantic_role(SemanticRole::Menu).labelled_by(self.id.part("trigger")));
        let focus = FocusScope::new(FocusTrapFeatures::INITIAL_FOCUS | FocusTrapFeatures::RESTORE_FOCUS | FocusTrapFeatures::AUTO_FOCUS);
        DismissableLayer::non_modal().focus_scope(focus).bind(items, move |write| self.set_open(write, false)).behavior_first(|behavior| {
            behavior.on(HandlerKind::Focus, move |write, _| self.apply_entry(write)).on_key(move |write, event| self.key(write, event))
        })
    }

    /// Attaches an action item. Press handlers authored on the element run after dismissal is requested.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub fn item<C>(self, element: El<C>, key: &K) -> El<C> {
        self.row(element.semantic_role(SemanticRole::Item), key)
            .behavior_first(|behavior| behavior.on_tap(move |write| self.close_root(write)))
    }

    pub(crate) fn command_item<C>(self, element: El<C>, key: &K, command: String) -> El<C> {
        let item = self.row(element.semantic_role(SemanticRole::Item), key);
        let id = self.item_id(key);
        let flash_id = id.clone();
        item.style_with(move |read, style| {
            if read.with(self.root.flash, |active| active.as_deref() == Some(&flash_id)) {
                style.style(StyleProp::InteractionFill(Box::new(ColorToken::FillPressed)))
            } else {
                style
            }
        })
        .behavior_first(|behavior| {
            behavior.on_tap(move |write| {
                if write.get(self.root.flash).is_some() {
                    return;
                }
                let generation = write.update(self.root.flash_gen, |generation| {
                    *generation = generation.checked_add(1).expect("menu flash generation exhausted");
                    *generation
                });
                write.set(self.root.flash, Some(id.clone()));
                write.request_command_after_commit(&command);
                let id = id.clone();
                write.spawn_in(self.root.scope, "menu selection", move |task| async move {
                    task.sleep(std::time::Duration::from_millis(60)).await;
                    task.write(|write| {
                        if write.get(self.root.flash_gen) == generation
                            && write.with(self.root.flash, |active| active.as_ref() == Some(&id))
                        {
                            write.set(self.root.flash, None);
                            self.close_root(write);
                        }
                    });
                });
            })
        })
    }

    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub fn checkbox_item<C, V: CheckValue>(self, element: El<C>, key: &K, checked: impl Into<Binding<V>>) -> El<C> {
        let checked = checked.into();
        self.row(element.semantic_role(SemanticRole::Toggle), key).checked(bind(move |read| read.get(checked).checked())).behavior_first(
            |behavior| {
                behavior.on_tap(move |write| {
                    let next = write.get(checked).toggle();
                    self.close_root(write);
                    write.set(checked, next);
                })
            },
        )
    }

    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub fn radio_item<C>(self, element: El<C>, key: &K, selected: impl Into<Binding<Option<K>>>) -> El<C> {
        let selected = SelectionModel::Single(selected.into());
        let checked_key = key.clone();
        let key = key.clone();
        self.row(element.semantic_role(SemanticRole::Toggle), &key)
            .checked(move |read: &mut ReadCx<'_>| selected.contains(read, &checked_key))
            .behavior_first(|behavior| {
                behavior.on_tap(move |write| {
                    self.close_root(write);
                    selected.select(write, key.clone());
                })
            })
    }

    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub fn section<C>(self, element: El<C>, section: MenuSection) -> El<C> {
        element.semantic_role(SemanticRole::Container).labelled_by(section.0.part("heading"))
    }

    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub fn heading<C>(self, element: El<C>, section: MenuSection) -> El<C> {
        element.id(section.0.part("heading")).semantic_role(SemanticRole::Heading)
    }

    pub fn separator<C>(self, element: El<C>) -> El<C> {
        element.semantic_role(SemanticRole::Container)
    }

    /// Opens a nested menu from one item. Build its surface with the child state supplied to `content`.
    pub fn submenu<C, L, U>(
        self,
        element: El<C>,
        key: &K,
        child: MenuState<L, U>,
        mut content: impl FnMut(&mut BuildCx<'_>, MenuState<L, U>) -> El + 'static,
    ) -> El<C>
    where
        L: Clone + Eq + Hash + Display + 'static,
        U: 'static,
    {
        let label = self.item_id(key);
        let submenu_key = key.to_string();
        let activation_key = submenu_key.clone();
        let open_child = move |write: &mut WriteCx<'_>| {
            if write.read(|read| self.submenu_open(read, &activation_key, child.open)) {
                return;
            }
            let parent = write.read(|read| self.path(read));
            self.root.close_branch(write, &parent, false);
            let path = write.read(|read| self.submenu_path(read, &activation_key));
            self.root.authorize(write, &path);
            child.open_from(write, Navigation::First);
        };
        let key_open_child = open_child.clone();
        let hover_open_child = open_child.clone();
        let hover_key = submenu_key.clone();
        let expanded_key = submenu_key.clone();
        let row = self
            .row(element.semantic_role(SemanticRole::Item), key)
            .expanded(bind(move |read| self.submenu_open(read, &expanded_key, child.open)))
            .controls(child.id.part("items"))
            .on_hover(move |write, hovering| {
                let path = write.read(|read| self.submenu_path(read, &hover_key));
                if !hovering {
                    if write.with(self.root.hover, |candidate| candidate.as_ref() == Some(&path)) {
                        write.set(self.root.hover, None);
                    }
                    return;
                }
                if !self.root.moving_toward_child(write, &path[..path.len() - 1]) {
                    hover_open_child(write);
                    return;
                }
                write.set(self.root.hover, Some(path.clone()));
                let open = hover_open_child.clone();
                write.spawn_in(self.root.scope, "submenu hover", move |task| async move {
                    task.sleep(std::time::Duration::from_millis(240)).await;
                    task.write(|write| {
                        if write.with(self.root.hover, |candidate| candidate.as_ref() == Some(&path)) {
                            open(write);
                        }
                    });
                });
            })
            .behavior_first(|behavior| {
                behavior.on_tap(open_child).on_key(move |write, event| {
                    if event.modifiers.is_empty() && event.key == Key::Right {
                        key_open_child(write);
                        return true;
                    }
                    false
                })
            });
        let gate_key = submenu_key.clone();
        AnchorPosition::new(Placement::RIGHT).attach(
            row,
            move |read| self.submenu_open(read, &gate_key, child.open),
            move |build| {
                let path = build.read(|read| self.submenu_path(read, &submenu_key));
                let attachment = Attachment { root: self.root, path: path.clone() };
                build.watch(
                    |_| (),
                    move |write, _, _| {
                        write.set(child.attachment, Some(attachment.clone()));
                        write.update(self.root.submenus, |submenus| {
                            submenus.insert(
                                attachment.path.clone(),
                                Submenu { open: child.open, blocked: false, items: child.id.part("items") },
                            );
                        });
                    },
                );
                let child = MenuState { root: self.root, path: Some(build.signal(path)), ..child };
                build.provide_close(move |write| child.set_open(write, false));
                content(build, child).labelled_by(label.clone())
            },
        )
    }

    fn trigger<C>(self, element: El<C>) -> El<C> {
        element.id(self.id.part("trigger")).focusable().expanded(self.open).controls(self.id.part("items"))
    }

    fn row<C>(self, element: El<C>, key: &K) -> El<C> {
        let label = key.clone();
        let disabled = key.clone();
        let active = key.clone();
        let focused = key.clone();
        element
            .id(self.item_id(key))
            .focusable()
            .label(move |read: &mut ReadCx<'_>| self.collection.label(read, &label).unwrap_or_default())
            .disabled_when(bind(move |read| !self.collection.is_enabled(read, &disabled)))
            .focus_preferred(move |read: &mut ReadCx<'_>| self.collection.active(read).as_ref() == Some(&active))
            .behavior_first(|behavior| {
                behavior
                    .on(HandlerKind::Focus, move |write, _| {
                        self.collection.set_active(write, Some(focused.clone()));
                        self.apply_entry(write);
                    })
                    .on_key(move |write, event| self.key(write, event))
            })
    }

    fn item_id(self, key: &K) -> String {
        self.id.part(&format!("item-{key}"))
    }

    fn path(self, read: &mut ReadCx<'_>) -> Vec<String> {
        self.path.map_or_else(Vec::new, |path| read.get(path))
    }

    fn submenu_path(self, read: &mut ReadCx<'_>, key: &str) -> Vec<String> {
        let mut path = self.path(read);
        path.push(key.to_owned());
        path
    }

    fn submenu_open(self, read: &mut ReadCx<'_>, key: &str, open: Binding<bool>) -> bool {
        let path = self.submenu_path(read, key);
        read.get(open) && read.with(self.root.submenus, |submenus| !submenus.get(&path).is_some_and(|submenu| submenu.blocked))
    }

    fn close_root(self, write: &mut WriteCx<'_>) {
        self.root.close_descendants(write, &[]);
        write.set(self.root.open, false);
    }

    fn navigate(self, write: &mut WriteCx<'_>, movement: Navigation) {
        if let Some(key) = self.collection.navigate_when(write, movement, |write, key| self.item_available(write, key)) {
            write.focus(&self.item_id(&key));
        }
    }

    fn open_from(self, write: &mut WriteCx<'_>, movement: Navigation) {
        self.set_open(write, true);
        if write.named_interactive(&self.id.part("items")).is_some() {
            self.navigate(write, movement);
        } else if write.read(|read| self.is_open(read)) {
            write.set_if_changed(self.entry, Some(movement));
        }
    }

    fn apply_entry(self, write: &mut WriteCx<'_>) {
        if let Some(movement) = write.get(self.entry) {
            write.set(self.entry, None);
            self.navigate(write, movement);
        }
    }

    fn key(self, write: &mut WriteCx<'_>, event: &KeyEvent) -> bool {
        if let Key::Char(character) = event.key
            && (event.modifiers - Modifiers::SHIFT).is_empty()
        {
            if let Some(key) = self.collection.typeahead_when(write, character, |write, key| self.item_available(write, key)) {
                write.focus(&self.item_id(&key));
            }
            return !character.is_control();
        }
        if event.modifiers.is_empty() && event.key == Key::Left && self.path.is_some() {
            self.set_open(write, false);
            return true;
        }
        if let Some(movement) = RovingFocus::vertical().movement(event) {
            self.navigate(write, movement);
            return true;
        }
        false
    }

    fn item_available(self, write: &WriteCx<'_>, key: &K) -> bool {
        write.named_interactive(&self.item_id(key)) == Some(true)
    }
}

/// Adds context-menu invocation and positioning to a [`MenuState`].
pub struct ContextMenuState<K, T = Choice> {
    menu: MenuState<K, T>,
    point: Signal<Option<Point>>,
}

impl<K, T> Copy for ContextMenuState<K, T> {}

impl<K, T> Clone for ContextMenuState<K, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<K: Clone + Eq + Hash + Display + 'static, T: 'static> ContextMenuState<K, T> {
    pub fn new(build: &mut BuildCx<'_>, menu: MenuState<K, T>) -> Self {
        let point = build.signal(None);
        build.watch(
            move |read| menu.is_open(read),
            move |write, open, _| {
                if !open {
                    write.set_if_changed(point, None);
                }
            },
        );
        Self { menu, point }
    }

    /// Adds right-click, Context Menu key, Shift+F10, and assistive-technology invocation.
    pub fn trigger<C>(
        self,
        element: El<C>,
        placement: Placement,
        target: Option<AnchorTarget>,
        content: impl FnMut(&mut BuildCx<'_>) -> El + 'static,
    ) -> El<C> {
        let trigger = self.menu.trigger(element).on_context_menu(move |write, event| {
            self.open_at(write, event.position);
            true
        });
        AnchorPosition::new(placement)
            .with_target(move |read: &mut ReadCx<'_>| read.get(self.point).map(AnchorTarget::Point).or(target))
            .attach(trigger, move |read| self.menu.is_open(read), close_scope(move |write| self.menu.set_open(write, false), content))
    }

    fn open_at(self, write: &mut WriteCx<'_>, point: Option<Point>) {
        write.set_if_changed(self.point, point);
        self.menu.set_open(write, true);
    }
}
