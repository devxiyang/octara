//! An entity's platform semantic entry and its projected geometry and text runs.

use super::{Scope, TEXT_RUN_TAG, node_identity};
use crate::{layout::LayoutKernel, text::TextEngine};
use accesskit as ak;
use octara_core::model::geometry::{Rect, Vec2};
use octara_core::model::semantics::{Checked, Live, Orientation, Relations, Role, SortDirection};
use octara_core::model::style::{State, UserSelect};
use octara_core::model::text::TextGeometry;
use octara_core::runtime::engine::ScrollRange;
use octara_core::tree::selection::DocSelection;
use octara_core::tree::tables::HandlerKind;
use octara_core::tree::{NodeFlags, NodeId, NodeKind, Tree};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Run {
    pub(super) id: ak::NodeId,
    pub(super) node: ak::Node,
    pub(super) bytes: Arc<[usize]>,
    pub(super) settled_bounds: ak::Rect,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Entry {
    pub(super) node: ak::Node,
    pub(super) runs: Vec<Run>,
    pub(super) parent: Option<NodeId>,
    pub(super) geometry: Geometry,
    pub(super) exposed: bool,
    pub(super) relations: Relations<Arc<str>>,
    pub(super) selection: Option<DocSelection>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Geometry {
    rect: Rect,
    pub(super) projected: Option<Rect>,
    offset: Vec2,
    pub(super) visual_offset: Vec2,
    range: Option<ScrollRange>,
    scale: f32,
}

impl Geometry {
    pub(super) fn read(layout: &LayoutKernel, node: NodeId, scale: f32) -> Self {
        Self {
            rect: layout.placed_geometry(node).map_or_else(Rect::default, |geometry| geometry.rect),
            projected: None,
            offset: layout.scroll_offset(node),
            visual_offset: layout.visual_scroll_offset(node),
            range: layout.scroll_range(node),
            scale,
        }
    }

    pub(super) fn logical_size(self) -> [f32; 2] {
        [self.rect.w, self.rect.h]
    }

    pub(super) fn apply(self, node: &mut ak::Node) {
        // AccessKit composes node transforms through ancestors. Counter-offset the
        // scroller's own bounds so its viewport stays fixed while its children move.
        let offset = (f64::from(self.visual_offset.x), f64::from(self.visual_offset.y));
        let transform = ak::Affine::translate((f64::from(self.rect.x) - offset.0, f64::from(self.rect.y) - offset.1));
        node.set_transform(ak::Affine::scale(f64::from(self.scale)) * transform);
        let bounds = self.projected.map_or_else(
            || ak::Rect::new(offset.0, offset.1, offset.0 + f64::from(self.rect.w), offset.1 + f64::from(self.rect.h)),
            ak_rect,
        );
        node.set_bounds(bounds);
        if let Some(range) = self.range {
            node.set_scroll_x(f64::from(self.offset.x));
            node.set_scroll_y(f64::from(self.offset.y));
            node.set_scroll_x_min(0.0);
            node.set_scroll_y_min(0.0);
            node.set_scroll_x_max(f64::from(range.max.x));
            node.set_scroll_y_max(f64::from(range.max.y));
        } else {
            node.clear_scroll_x();
            node.clear_scroll_y();
            node.clear_scroll_x_min();
            node.clear_scroll_y_min();
            node.clear_scroll_x_max();
            node.clear_scroll_y_max();
        }
    }
}

pub(super) fn text_selection<'a>([anchor, focus]: DocSelection, entry: impl Fn(NodeId) -> Option<&'a Entry>) -> Option<ak::TextSelection> {
    Some(ak::TextSelection { anchor: position(entry(anchor.0)?, anchor.1)?, focus: position(entry(focus.0)?, focus.1)? })
}

#[cold]
#[inline(never)]
pub(super) fn build_entry(tree: &Tree, scope: Scope<'_>, id: NodeId, layout: &LayoutKernel, text: &TextEngine, scale: f32) -> Entry {
    let core = tree.node(id).expect("scope contains allocated node");
    let semantics = tree.semantics(id);
    let exposed = scope.exposes(id);
    let selected_role = if id == tree.root() {
        Role::Window
    } else if !exposed {
        Role::GenericContainer
    } else {
        semantics.and_then(|slot| slot.role).unwrap_or_else(|| match core.kind {
            NodeKind::Text => Role::Label,
            NodeKind::TextInput => match tree.editor(id) {
                Some(editor) if editor.is_secure() => Role::PasswordInput,
                Some(editor) if editor.multiline => Role::MultilineTextInput,
                _ => Role::TextInput,
            },
            NodeKind::Image | NodeKind::Media | NodeKind::Icon => Role::Image,
            NodeKind::Native => Role::WebView,
            NodeKind::Link => Role::Link,
            _ if tree.handler(id, HandlerKind::Press).is_some() => Role::Button,
            _ if tree.scroll(id).is_some() => Role::ScrollView,
            _ => Role::GenericContainer,
        })
    };
    let mut node = ak::Node::new(role(selected_role));
    let parent = tree.physical_parent(id);
    let geometry = Geometry::read(layout, id, if id == tree.root() { scale } else { 1.0 });
    geometry.apply(&mut node);
    let mut children: Vec<_> = tree.children(id).iter().copied().filter(|&child| scope.includes(child)).map(node_identity).collect();
    if !exposed {
        node.set_children(children);
        return Entry { node, runs: Vec::new(), parent, geometry, exposed, relations: Relations::default(), selection: None };
    }

    let label = semantics.and_then(|slot| slot.label.as_deref());
    if let Some(label) = label {
        node.set_label(label);
    } else if let Some(label) = tree.text(id).map(|text| text.text.as_ref()) {
        if selected_role == Role::Label {
            node.set_value(label);
        } else {
            node.set_label(label);
        }
    } else if selected_role == Role::Button
        && !semantics.is_some_and(|slot| slot.relations.labelled_by.is_some())
        && let [caption] = tree.children(id)
        && scope.exposes(*caption)
        && tree.text(*caption).is_some()
    {
        node.push_labelled_by(node_identity(*caption));
    } else if let Some(link) = tree.link(id)
        && let Some(label) =
            tree.physical_parent(id).and_then(|parent| tree.text(parent)).and_then(|text| text.text.get(link.range.clone()))
    {
        node.set_label(label);
    }
    if let Some(editor) = tree.editor(id) {
        node.set_placeholder(editor.placeholder.as_ref());
        if editor.is_secure() {
            node.set_value("•".repeat(unicode_segmentation::UnicodeSegmentation::graphemes(editor.value(), true).count()));
        } else if let Some(composition) = editor.composition() {
            node.set_value(composition.text());
        } else {
            node.set_value(editor.value());
        }
        if tree.handler(id, HandlerKind::Input).is_some() {
            node.add_action(ak::Action::SetValue);
        } else {
            node.set_read_only();
        }
        if !editor.is_secure() {
            node.add_action(ak::Action::SetTextSelection);
        }
    }
    if let Some(slot) = semantics {
        if let Some(orientation) = slot.orientation {
            node.set_orientation(match orientation {
                Orientation::Horizontal => ak::Orientation::Horizontal,
                Orientation::Vertical => ak::Orientation::Vertical,
            });
        } else if selected_role == Role::TabList
            && let Some(group) = slot.focus_group
        {
            node.set_orientation(if group.is_vertical() { ak::Orientation::Vertical } else { ak::Orientation::Horizontal });
        }
        if let Some(direction) = slot.sort_direction {
            node.set_sort_direction(match direction {
                SortDirection::Ascending => ak::SortDirection::Ascending,
                SortDirection::Descending => ak::SortDirection::Descending,
            });
        }
        let target = |name: &str| {
            let [id] = tree.named_nodes(name) else { return None };
            scope.exposes(*id).then(|| node_identity(*id))
        };
        if let Some(value) = &slot.a11y_value
            && !tree.editor(id).is_some_and(|editor| editor.is_secure())
        {
            node.set_value(value.as_ref());
        }
        if let Some(description) = &slot.description {
            node.set_description(description.as_ref());
        }
        if let Some(description) = &slot.tooltip {
            node.set_tooltip(description.as_ref());
        }
        if let Some(level) = slot.level {
            node.set_level(usize::from(level));
        }
        if let Some(live) = slot.live {
            node.set_live(match live {
                Live::Off => ak::Live::Off,
                Live::Polite => ak::Live::Polite,
                Live::Assertive => ak::Live::Assertive,
            });
        }
        if let Some(checked) = slot.checked {
            node.set_toggled(match checked {
                Checked::Unchecked => ak::Toggled::False,
                Checked::Checked => ak::Toggled::True,
                Checked::Mixed => ak::Toggled::Mixed,
            });
        }
        if slot.multiselectable == Some(true) {
            node.set_multiselectable();
        }
        if let Some(selected) = slot.selected {
            node.set_selected(selected);
        }
        if slot.required == Some(true) {
            node.set_required();
        }
        if slot.invalid == Some(true) {
            node.set_invalid(ak::Invalid::True);
        }
        if let Some(expanded) = slot.expanded {
            node.set_expanded(expanded);
        }
        if let Some(range) = slot.numeric_range {
            node.set_min_numeric_value(range.min);
            node.set_max_numeric_value(range.max);
            if let Some(value) = range.value {
                node.set_numeric_value(value);
            }
            if let Some(step) = range.step {
                node.set_numeric_value_step(step);
            }
            if tree.handler(id, HandlerKind::Accessibility).is_some() {
                node.add_action(ak::Action::SetValue);
                if range.step.is_some() {
                    node.add_action(ak::Action::Increment);
                    node.add_action(ak::Action::Decrement);
                }
            }
        }
        if let Some(target) = slot.relations.labelled_by.as_deref().and_then(target) {
            node.push_labelled_by(target);
        }
        if let Some(target) = slot.relations.described_by.as_deref().and_then(target) {
            node.set_described_by(vec![target]);
        }
        if let Some(target) = slot.relations.controls.as_deref().and_then(target) {
            node.push_controlled(target);
        }
        if let Some(target) = slot.relations.active_descendant.as_deref().and_then(target) {
            node.set_active_descendant(target);
        }
    }
    if tree.is_disabled(id) {
        node.set_disabled();
    }
    if core.state.contains(State::SELECTED) {
        node.set_selected(true);
    }
    if core.flags.contains(NodeFlags::FOCUSABLE) {
        node.add_action(ak::Action::Focus);
    }
    let selectable = tree.user_select(id) == Some(UserSelect::Text) && core.kind != NodeKind::TextInput;
    if selectable {
        node.add_action(ak::Action::SetTextSelection);
    }
    if tree.overlay(id).and_then(|overlay| overlay.layer).is_some_and(|layer| layer.inert_outside) {
        node.set_modal();
    }
    if let Some(test_id) = tree.provenance(id).and_then(|source| source.test_id.as_deref()) {
        node.set_author_id(test_id);
    }
    if tree.handler(id, HandlerKind::Press).is_some() || tree.handler(id, HandlerKind::Toggle).is_some() || core.kind == NodeKind::Link {
        node.add_action(ak::Action::Click);
    }
    if tree.handler(id, HandlerKind::SecondaryPress).is_some()
        || std::iter::successors(Some(id), |&node| tree.logical_parent(node))
            .any(|node| tree.handler(node, HandlerKind::ContextMenu).is_some())
    {
        node.add_action(ak::Action::ShowContextMenu);
    }

    let runs = text
        .local_geometry(id)
        .and_then(|local| {
            // Scrollable editor text is already in the scroller's content coordinates.
            let offset = if tree.editor(id).is_some() && geometry.range.is_some() { Vec2::default() } else { geometry.visual_offset };
            let value = tree
                .editor(id)
                .and_then(|editor| {
                    editor.reportable_value().map(|value| editor.composition().map_or(value, |composition| composition.text()))
                })
                .or_else(|| tree.text(id).map(|slot| slot.text.as_ref()))?;
            Some(text_runs(id, value, offset, &local))
        })
        .unwrap_or_default();
    children.splice(0..0, runs.iter().map(|run| run.id));
    node.set_children(children);
    let relations = semantics.map_or_else(Relations::default, |slot| slot.relations.clone());
    let selection = selectable.then(|| tree.doc_selection(id)).flatten();
    let mut entry = Entry { node, runs, parent, geometry, exposed, relations, selection };
    if !selectable && let Some(editor) = tree.editor(id) {
        let selected = editor.composition().map_or(Some(editor.selection()), |composition| composition.selection());
        if let Some((anchor, focus)) = selected
            && let Some((anchor, focus)) = position(&entry, anchor).zip(position(&entry, focus))
        {
            entry.node.set_text_selection(ak::TextSelection { anchor, focus });
        }
    }
    entry
}

fn text_runs(id: NodeId, value: &str, offset: Vec2, geometry: &TextGeometry) -> Vec<Run> {
    // Keep the protocol's one-byte character lengths representable, even for long graphemes.
    let mut runs = Vec::new();
    if value.len() > 64 * 1024 {
        return runs;
    }
    for line in geometry.lines.iter() {
        let mut fragments = Vec::new();
        for part in line.fragments.iter().filter(|part| !part.range.is_empty() && value.get(part.range.clone()).is_some()) {
            let mut start = part.range.start;
            while start < part.range.end {
                let end = value.floor_char_boundary((start + usize::from(u8::MAX)).min(part.range.end));
                fragments.push(octara_core::model::text::TextFragment { range: start..end, rect: part.rect, rtl: part.rtl });
                start = end;
            }
        }
        fragments.sort_by_key(|part| part.range.start);
        if fragments.is_empty() {
            continue;
        }
        let mut cursor = 0;
        while cursor < fragments.len() && runs.len() < 4096 {
            let first = cursor;
            let rtl = fragments[first].rtl;
            cursor += 1;
            while cursor < fragments.len()
                && cursor - first < 255
                && fragments[cursor].rtl == rtl
                && fragments[cursor - 1].range.end == fragments[cursor].range.start
            {
                cursor += 1;
            }
            let spans = &fragments[first..cursor];
            let start = spans[0].range.start;
            let end = spans[spans.len() - 1].range.end;
            let left = spans.iter().map(|part| part.rect.x).fold(f32::INFINITY, f32::min);
            let right = spans.iter().map(|part| part.rect.right()).fold(f32::NEG_INFINITY, f32::max);
            let mut run = ak::Node::new(ak::Role::TextRun);
            run.set_value(&value[start..end]);
            run.set_character_lengths(spans.iter().map(|part| part.range.len() as u8).collect::<Vec<_>>());
            run.set_character_positions(
                spans.iter().map(|part| if rtl { right - part.rect.right() } else { part.rect.x - left }).collect::<Vec<_>>(),
            );
            run.set_character_widths(spans.iter().map(|part| part.rect.w).collect::<Vec<_>>());
            run.set_text_direction(if rtl { ak::TextDirection::RightToLeft } else { ak::TextDirection::LeftToRight });
            let settled_bounds = ak_rect(Rect::new(0.0, 0.0, right - left, line.rect.h));
            run.set_bounds(settled_bounds);
            run.set_transform(ak::Affine::translate((
                f64::from(left) + f64::from(geometry.origin.x) + f64::from(offset.x),
                f64::from(line.rect.y) + f64::from(geometry.origin.y) + f64::from(offset.y),
            )));
            let synthetic = TEXT_RUN_TAG | ((runs.len() as u64) << u32::BITS) | u64::from(id.bits());
            let bytes = spans.iter().map(|part| part.range.start).chain(std::iter::once(end)).collect();
            runs.push(Run { id: ak::NodeId(synthetic), node: run, bytes, settled_bounds });
        }
    }
    runs
}

fn position(entry: &Entry, byte: usize) -> Option<ak::TextPosition> {
    let run = entry.runs.iter().find(|run| run.bytes.last().is_some_and(|&last| byte <= last)).or_else(|| entry.runs.last())?;
    let index = run.bytes.partition_point(|&offset| offset <= byte).saturating_sub(1);
    Some(ak::TextPosition { node: run.id, character_index: index })
}

pub(super) fn ak_rect(bounds: Rect) -> ak::Rect {
    ak::Rect::new(f64::from(bounds.x), f64::from(bounds.y), f64::from(bounds.right()), f64::from(bounds.bottom()))
}

fn role(role: Role) -> ak::Role {
    match role {
        Role::Window => ak::Role::Window,
        Role::GenericContainer => ak::Role::GenericContainer,
        Role::Label => ak::Role::Label,
        Role::Heading => ak::Role::Heading,
        Role::Paragraph => ak::Role::Paragraph,
        Role::Blockquote => ak::Role::Blockquote,
        Role::Code => ak::Role::Code,
        Role::Button => ak::Role::Button,
        Role::CheckBox => ak::Role::CheckBox,
        Role::RadioButton => ak::Role::RadioButton,
        Role::RadioGroup => ak::Role::RadioGroup,
        Role::Switch => ak::Role::Switch,
        Role::TextInput => ak::Role::TextInput,
        Role::MultilineTextInput => ak::Role::MultilineTextInput,
        Role::PasswordInput => ak::Role::PasswordInput,
        Role::ComboBox => ak::Role::ComboBox,
        Role::EditableComboBox => ak::Role::EditableComboBox,
        Role::List => ak::Role::List,
        Role::ListItem => ak::Role::ListItem,
        Role::ListBox => ak::Role::ListBox,
        Role::ListBoxOption => ak::Role::ListBoxOption,
        Role::Table => ak::Role::Table,
        Role::Grid => ak::Role::Grid,
        Role::Row => ak::Role::Row,
        Role::Cell => ak::Role::Cell,
        Role::GridCell => ak::Role::Cell,
        Role::ColumnHeader => ak::Role::ColumnHeader,
        Role::Tree => ak::Role::Tree,
        Role::TreeItem => ak::Role::TreeItem,
        Role::Navigation => ak::Role::Navigation,
        Role::Tooltip => ak::Role::Tooltip,
        Role::MenuItemCheckbox => ak::Role::MenuItemCheckBox,
        Role::MenuItemRadio => ak::Role::MenuItemRadio,
        Role::Toolbar => ak::Role::Toolbar,
        Role::Menu => ak::Role::Menu,
        Role::MenuItem => ak::Role::MenuItem,
        Role::Tab => ak::Role::Tab,
        Role::TabList => ak::Role::TabList,
        Role::TabPanel => ak::Role::TabPanel,
        Role::Dialog => ak::Role::Dialog,
        Role::AlertDialog => ak::Role::AlertDialog,
        Role::Status => ak::Role::Status,
        Role::Alert => ak::Role::Alert,
        Role::Form => ak::Role::Form,
        Role::Main => ak::Role::Main,
        Role::Group => ak::Role::Group,
        Role::Document => ak::Role::Document,
        Role::Link => ak::Role::Link,
        Role::Image => ak::Role::Image,
        Role::Slider => ak::Role::Slider,
        Role::SpinButton => ak::Role::SpinButton,
        Role::ProgressIndicator => ak::Role::ProgressIndicator,
        Role::WebView => ak::Role::WebView,
        Role::ScrollView => ak::Role::ScrollView,
        Role::Splitter | Role::Separator => ak::Role::Splitter,
    }
}
