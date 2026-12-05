//! DOM projection for editable fields, inline text, and editor traits.

use super::{DomHandle, html};
use crate::undo::{DomUndoLog, InputState};
use crate::{css, rich};
use octara::tree::{NodeId, Tree};
use octara_core::model::text::{AutoCapitalize, Autocorrect, InputTraits, KeyboardType, ReturnKeyType, RichSpan, TextContentType};
use std::fmt::Write;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{Document, Element, HtmlElement};

pub(crate) fn editor_tag(editor: &octara::tree::editor::EditorSlot) -> &'static str {
    if editor.is_rich() {
        "div"
    } else if editor.multiline {
        "textarea"
    } else {
        "input"
    }
}

pub(crate) fn update_input_traits(undo: &mut DomUndoLog, element: &HtmlElement, traits: InputTraits) -> Result<(), JsValue> {
    let inputmode = match traits.keyboard_type {
        KeyboardType::Default => None,
        KeyboardType::Email => Some("email"),
        KeyboardType::Number => Some("numeric"),
        KeyboardType::Decimal => Some("decimal"),
        KeyboardType::Phone => Some("tel"),
        KeyboardType::Url => Some("url"),
        KeyboardType::Search => Some("search"),
    };
    let enterkeyhint = match traits.return_key {
        ReturnKeyType::Default => None,
        ReturnKeyType::Done => Some("done"),
        ReturnKeyType::Go => Some("go"),
        ReturnKeyType::Next => Some("next"),
        ReturnKeyType::Search => Some("search"),
        ReturnKeyType::Send => Some("send"),
    };
    let autocapitalize = traits.autocapitalize.map(|hint| match hint {
        AutoCapitalize::Sentences => "sentences",
        AutoCapitalize::Words => "words",
        AutoCapitalize::Characters => "characters",
        AutoCapitalize::None => "none",
    });
    let autocorrect = match traits.autocorrect {
        Autocorrect::Default => None,
        Autocorrect::On => Some("on"),
        Autocorrect::Off => Some("off"),
    };
    let autocomplete = match traits.content_type {
        TextContentType::None => None,
        TextContentType::Username => Some("username"),
        TextContentType::Password => Some("current-password"),
        TextContentType::NewPassword => Some("new-password"),
        TextContentType::OneTimeCode => Some("one-time-code"),
        TextContentType::Email => Some("email"),
        TextContentType::Url => Some("url"),
        TextContentType::Telephone => Some("tel"),
    };
    for (name, value) in [
        ("inputmode", inputmode),
        ("enterkeyhint", enterkeyhint),
        ("autocapitalize", autocapitalize),
        ("autocorrect", autocorrect),
        ("autocomplete", autocomplete),
    ] {
        undo.attr(element, name, value)?;
    }
    Ok(())
}

pub(crate) fn editor_placeholder(tree: &Tree, node: NodeId) -> Option<&str> {
    let editor = tree.editor(node)?;
    (!editor.placeholder.is_empty() && !tree.is_semantically_sensitive(node)).then_some(&editor.placeholder)
}

pub(crate) fn update_editor(
    undo: &mut DomUndoLog,
    element: &HtmlElement,
    tree: &Tree,
    node: NodeId,
    composing: bool,
) -> Result<(), JsValue> {
    let Some(editor) = tree.editor(node) else { return Ok(()) };
    let Some(before) = InputState::read(element) else { return Ok(()) };
    let masked = editor.is_secure() && !editor.revealed;
    let field_type = (!editor.multiline).then_some(if masked { "password" } else { "text" });
    let type_change = element.get_attribute("type").as_deref() != field_type;
    if type_change {
        undo.save_input(element, before.clone());
        undo.attr(element, "type", field_type)?;
    }
    undo.attr(element, "placeholder", editor_placeholder(tree, node))?;
    undo.attr(element, "aria-multiline", editor.multiline.then_some("true"))?;
    let rows = editor.multiline.then(|| editor.rows.0.max(1).to_string());
    undo.attr(element, "rows", rows.as_deref())?;
    if composing && !type_change {
        return Ok(());
    }
    let (value, selection) = editor
        .composition()
        .map_or_else(|| (editor.value(), Some(editor.selection())), |composition| (composition.text(), composition.selection()));
    let selection = selection.map(|(anchor, caret)| {
        let offset = |byte| editor.displayed_rope().byte_to_utf16(byte).unwrap_or_default() as u32;
        (offset(anchor.min(caret)), offset(anchor.max(caret)), if anchor > caret { "backward" } else { "forward" }.to_owned())
    });
    let desired = InputState { value: value.to_owned(), selection };
    if desired.value != before.value
        || desired.selection.as_ref().is_some_and(|(start, end, _)| {
            before.selection.as_ref().is_none_or(|(a, b, direction)| {
                (start, end) != (a, b) || (start != end && desired.selection.as_ref().is_some_and(|(_, _, next)| direction != next))
            })
        })
    {
        if !type_change {
            undo.save_input(element, before);
        }
        desired.restore(element)?;
    } else if type_change {
        desired.restore(element)?;
    }
    Ok(())
}

pub(crate) fn update_rich_editor(
    undo: &mut DomUndoLog,
    element: &HtmlElement,
    tree: &Tree,
    node: NodeId,
    rebuild: bool,
) -> Result<(), JsValue> {
    let editor = tree.editor(node).expect("mounted editor");
    undo.attr(element, "aria-placeholder", editor_placeholder(tree, node))?;
    undo.attr(element, "aria-multiline", editor.multiline.then_some("true"))?;
    let (value, selection) = editor
        .composition()
        .map_or_else(|| (editor.value(), Some(editor.selection())), |composition| (composition.text(), composition.selection()));
    let active = element.owner_document().and_then(|doc| doc.active_element()).as_ref() == Some(element.as_ref());
    if rebuild || rich::logical_text(element) != value {
        if active {
            undo.save_rich_selection(element);
        }
        while let Some(child) = element.first_child() {
            undo.place(&child, None, None)?;
        }
        let doc = element.owner_document().expect("editor document");
        let theme = tree.theme_at(node);
        let (text_style, text_color) = (tree.text_style(node), tree.visual(node).text);
        let decorations = editor.decorations();
        let atoms = editor.atoms();
        let attachments = editor.attachments();
        let sensitive = !attachments.is_empty() && tree.is_semantically_sensitive(node);
        let ranges = decorations.iter().map(|(range, _)| range).chain(atoms.iter().map(|atom| &atom.range));
        let mut atom_element = None;
        for (range, attachment) in rich::pieces(value, ranges, attachments) {
            let atom = atoms.iter().position(|atom| atom.range.contains(&range.start));
            if atom != atom_element.as_ref().map(|(index, _)| *index) {
                atom_element = match atom {
                    Some(index) => {
                        let atom = html(&doc, "span")?;
                        atom.set_attribute("contenteditable", "false")?;
                        undo.place(&atom, Some(element), None)?;
                        Some((index, atom))
                    }
                    None => None,
                };
            }
            let parent = atom_element.as_ref().map_or(element, |(_, atom)| atom);
            let mut declarations = String::new();
            for (_, span) in decorations.iter().filter(|(style, _)| style.contains(&range.start)) {
                rich_style(&mut declarations, *span, theme);
            }
            let value = &value[range];
            let child: web_sys::Node = if let Some((index, attachment)) = attachment {
                rich::attachment(&doc, index, attachment, value, (text_style, text_color), theme, sensitive)?.into()
            } else {
                doc.create_text_node(value).into()
            };
            if declarations.is_empty() {
                undo.place(&child, Some(parent), None)?;
            } else {
                let span = html(&doc, "span")?;
                span.set_attribute("style", &declarations)?;
                span.append_child(&child)?;
                undo.place(&span, Some(parent), None)?;
            }
        }
        if value.is_empty() && attachments.is_empty() && !editor.placeholder.is_empty() {
            let placeholder = rich::placeholder(&doc, &editor.placeholder, theme)?;
            undo.place(&placeholder, Some(element), None)?;
        }
    }
    if active
        && let Some(selection) = selection
        && rich::selection(element) != Some(selection)
    {
        undo.save_rich_selection(element);
        rich::select(element, selection)?;
    }
    Ok(())
}

pub(crate) fn update_text(
    dom: &DomHandle,
    undo: &mut DomUndoLog,
    doc: &Document,
    element: &HtmlElement,
    tree: &Tree,
    node: NodeId,
) -> Result<(), JsValue> {
    let text = tree.text(node).expect("text node");
    let mut child = element.first_child();
    while let Some(current) = child {
        child = current.next_sibling();
        if !current.dyn_ref::<Element>().is_some_and(|element| element.has_attribute("data-octara-gpu-layer")) {
            undo.place(&current, None, None)?;
        }
    }
    for &link in &text.links {
        if let Some(element) = dom.element(link) {
            while let Some(child) = element.first_child() {
                undo.place(&child, None, None)?;
            }
        }
    }
    let ranges = text.runs.iter().map(|(range, _)| range).chain(text.links.iter().filter_map(|&id| tree.link(id).map(|link| &link.range)));
    let theme = tree.theme_at(node);
    let (text_style, text_color) = (tree.text_style(node), tree.visual(node).text);
    let sensitive = !text.attachments.is_empty() && tree.is_semantically_sensitive(node);
    for (range, attachment) in rich::pieces(&text.text, ranges, &text.attachments) {
        let start = range.start;
        let value = &text.text[range.clone()];
        let link = text.links.iter().copied().find(|&link| tree.link(link).is_some_and(|link| link.range.contains(&start)));
        let link_element = link.and_then(|link| dom.element(link));
        let parent = link_element.as_ref().unwrap_or(element);
        if let Some(link) = &link_element
            && link.parent_element().as_ref() != Some(element.as_ref())
        {
            undo.place(link, Some(element), None)?;
        }
        let mut declarations = String::new();
        for (_, span) in text.runs.iter().filter(|(style_range, _)| style_range.contains(&start)) {
            rich_style(&mut declarations, *span, theme);
        }
        let text_node: web_sys::Node = if let Some((index, attachment)) = attachment {
            rich::attachment(doc, index, attachment, value, (text_style, text_color), theme, sensitive)?.into()
        } else {
            doc.create_text_node(value).into()
        };
        if declarations.is_empty() {
            undo.place(&text_node, Some(parent), None)?;
        } else {
            let span = html(doc, "span")?;
            span.set_attribute("style", &declarations)?;
            dom.map_node(link.unwrap_or(node), &span);
            span.append_child(&text_node)?;
            undo.place(&span, Some(parent), None)?;
        }
    }
    Ok(())
}

fn rich_style(style: &mut String, span: RichSpan, theme: &octara_core::model::theme::Theme) {
    if let Some(weight) = span.weight {
        let _ = write!(style, "font-weight:{weight};");
    }
    if span.italic {
        style.push_str("font-style:italic;");
    }
    if span.mono {
        let _ = write!(style, "font-family:{};", css::font_family(theme.typography.mono));
    }
    if let Some(size) = span.size {
        let _ = write!(style, "font-size:calc({size}px * var(--octara-text-scale, 1));");
    }
    if let Some(color) = span.color {
        let _ = write!(style, "color:{};", css::color(color.resolve(theme).0));
    }
    if let Some(color) = span.background {
        let _ = write!(style, "background-color:{};", css::color(color.resolve(theme).0));
    }
    if let Some(radius) = span.radius.filter(|radius| radius.is_finite() && *radius >= 0.0) {
        let _ = write!(style, "border-radius:{radius}px;");
    }
    if let Some(padding) = span.padding_x.filter(|padding| padding.is_finite() && *padding >= 0.0) {
        let _ = write!(style, "padding-inline:{padding}px;");
    }
    if let Some(padding) = span.padding_y.filter(|padding| padding.is_finite() && *padding >= 0.0) {
        let _ = write!(style, "padding-block:{padding}px;");
    }
    if let Some(border) = span.border_color {
        let _ = write!(style, "border:1px solid {};", css::color(border.resolve(theme).0));
    }
    if span.background.is_some() || span.border_color.is_some() || span.padding_x.is_some() || span.padding_y.is_some() {
        style.push_str("-webkit-box-decoration-break:clone;box-decoration-break:clone;");
    }
    css::text_decoration(style, span.underline, span.strike);
}
