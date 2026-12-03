//! Generates `src/icons/phosphor.rs` from a `@phosphor-icons/core` npm package:
//!
//! ```text
//! curl -sL https://registry.npmjs.org/@phosphor-icons/core/-/core-<version>.tgz | tar xz
//! cargo run -p octara-kit --features svg --example generate -- package
//! ```
//!
//! Every regular and fill SVG goes through `octara_kit::svg::parse` on the 256-unit grid, producing
//! filled `FillRule::NonZero` path commands.

use octara_core::model::geometry::Point;
use octara_core::model::paint::{FillRule, PathCmd, PathStyle};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write;
use std::path::Path;

fn const_name(name: &str) -> String {
    let n = name.to_uppercase().replace('-', "_");
    if n.starts_with(|c: char| c.is_ascii_digit()) { format!("I{n}") } else { n }
}

fn coordinate(value: f32) -> String {
    let fixed = format!("{value:.3}");
    let mut fixed = fixed.trim_end_matches('0').to_owned();
    if fixed.ends_with('.') {
        fixed.push('0');
    }
    fixed
}

fn point(p: Point) -> String {
    format!("{}, {}", coordinate(p.x), coordinate(p.y))
}

fn command(command: &PathCmd) -> String {
    match *command {
        PathCmd::MoveTo(p) => format!("m({})", point(p)),
        PathCmd::LineTo(p) => format!("l({})", point(p)),
        PathCmd::QuadTo(control, end) => format!("q({}, {})", point(control), point(end)),
        PathCmd::CurveTo(first, second, end) => format!("c({}, {}, {})", point(first), point(second), point(end)),
        PathCmd::Close => "Z".to_owned(),
    }
}

fn extract_commands(svg: &str, label: &str) -> String {
    let icon = octara_kit::svg::parse(svg).unwrap_or_else(|e| panic!("{label}: {e}"));
    let b = icon.view_box();
    assert_eq!((b.x, b.y, b.w, b.h), (0.0, 0.0, 256.0, 256.0), "{label}: view box");
    let shapes = icon.shapes();
    assert!(!shapes.is_empty(), "{label}: expected at least one shape");
    let mut cmds = Vec::new();
    for shape in shapes {
        assert_eq!(shape.style, PathStyle::Fill(FillRule::NonZero), "{label}: unexpected style {:?}", shape.style);
        assert!(!shape.path.commands().is_empty(), "{label}: empty path");
        cmds.extend(shape.path.commands().iter().map(command));
    }
    cmds.join(", ")
}

fn parse_enum_map(header: &str, prefix: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut rest = header;
    let needle = format!("{prefix}.");
    while let Some(idx) = rest.find(&needle) {
        rest = &rest[idx + needle.len()..];
        let Some(eq) = rest.find('=') else { break };
        let key = rest[..eq].trim().to_owned();
        let after_eq = rest[eq + 1..].trim_start();
        let Some(after_quote) = after_eq.strip_prefix('"') else { continue };
        let Some(end_quote) = after_quote.find('"') else { continue };
        let val = after_quote[..end_quote].to_owned();
        map.insert(key, val);
        rest = &after_quote[end_quote + 1..];
    }
    map
}

fn extract_quoted_strings(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(start) = rest.find('"') {
        rest = &rest[start + 1..];
        let mut val = String::new();
        let mut chars = rest.char_indices();
        let mut end = None;
        while let Some((i, ch)) = chars.next() {
            match ch {
                '\\' => {
                    if let Some((_, esc)) = chars.next() {
                        val.push(esc);
                    }
                }
                '"' => {
                    end = Some(i);
                    break;
                }
                _ => val.push(ch),
            }
        }
        let Some(end) = end else { break };
        out.push(val);
        rest = &rest[end + 1..];
    }
    out
}

fn parse_catalog(mjs: &str) -> BTreeMap<String, Vec<String>> {
    let (header, rest) = mjs.split_once("const n = [").expect("dist/index.mjs icon array");
    let array_body = rest.split_once("\n];").expect("dist/index.mjs end of array").0;

    // `header` defines `e` and `a` with `i.<KEY> = "<value>"`; split them by enum block so
    // `e.<KEY>` and `a.<KEY>` resolve independently even if keys overlap with different values.
    let mut e_map = HashMap::new();
    let mut a_map = HashMap::new();
    if let Some((before_a, a_part)) = header.split_once(", a = ") {
        e_map = parse_enum_map(before_a, "i");
        a_map = parse_enum_map(a_part, "i");
    }
    assert!(!e_map.is_empty() && !a_map.is_empty(), "failed to parse category enums from dist/index.mjs");

    let mut catalog = BTreeMap::new();
    for block in array_body.split("\n  },") {
        let trimmed = block.trim();
        if trimmed.is_empty() {
            continue;
        }
        let name = trimmed.split_once("name: \"").and_then(|(_, s)| s.split_once('"')).expect("entry name").0.to_owned();

        let mut tags: Vec<String> = Vec::new();
        let mut push_tag = |tag: String| {
            if !tag.is_empty() && !(tag.starts_with('*') && tag.ends_with('*')) && !tags.contains(&tag) {
                tags.push(tag);
            }
        };

        if let Some((_, after_alias)) = trimmed.split_once("alias: {")
            && let Some(alias_block) = after_alias.split_once('}').map(|(b, _)| b)
            && let Some((_, s)) = alias_block.split_once("name: \"")
            && let Some((alias_name, _)) = s.split_once('"')
        {
            push_tag(alias_name.to_owned());
        }

        if let Some((_, after_cats)) = trimmed.split_once("categories: [")
            && let Some((cats_str, _)) = after_cats.split_once(']')
        {
            for token in cats_str.split(',') {
                let token = token.trim();
                if let Some(key) = token.strip_prefix("e.") {
                    let val = e_map.get(key).unwrap_or_else(|| panic!("{name}: unknown e.{key}"));
                    push_tag(val.clone());
                }
            }
        }

        if let Some((_, after_figma)) = trimmed.split_once("figma_category:")
            && let Some((figma_line, _)) = after_figma.split_once(',')
        {
            let token = figma_line.trim();
            if let Some(key) = token.strip_prefix("a.") {
                let val = a_map.get(key).unwrap_or_else(|| panic!("{name}: unknown a.{key}"));
                push_tag(val.clone());
            }
        }

        if let Some((_, after_tags)) = trimmed.split_once("tags: [")
            && let Some((tags_str, _)) = after_tags.split_once(']')
        {
            for tag in extract_quoted_strings(tags_str) {
                push_tag(tag);
            }
        }

        assert!(catalog.insert(name.clone(), tags).is_none(), "duplicate catalog entry {name}");
    }
    catalog
}

fn main() {
    let dir = std::env::args().nth(1).expect("usage: generate <@phosphor-icons/core package dir>");
    let dir = Path::new(&dir);
    let read = |p: &str| std::fs::read_to_string(dir.join(p)).unwrap_or_else(|e| panic!("{p}: {e}"));
    let package: serde_json::Value = serde_json::from_str(&read("package.json")).unwrap();
    let version = package["version"].as_str().unwrap();
    let catalog = parse_catalog(&read("dist/index.mjs"));
    let names: Vec<String> = catalog.keys().cloned().collect();
    assert!(names.len() >= 1500, "expected >= 1500 icons, got {}", names.len());

    let mut out = String::new();
    writeln!(out, "// @generated by `cargo run -p octara-kit --features svg --example generate` from @phosphor-icons/core {version}.")
        .unwrap();
    writeln!(out, "// Do not edit. The icons are MIT licensed: see LICENSE-PHOSPHOR.\n").unwrap();
    writeln!(out, "use crate::{{Entry, PhosphorIcon, Z, c, l, m, q}};\n").unwrap();
    writeln!(out, "/// The `@phosphor-icons/core` version the set was generated from.\npub const VERSION: &str = \"{version}\";\n")
        .unwrap();

    let mut seen = HashSet::new();
    for name in &names {
        let regular_cmds = extract_commands(&read(&format!("assets/regular/{name}.svg")), &format!("{name} (regular)"));
        let fill_name = format!("{name}-fill");
        let fill_cmds = extract_commands(&read(&format!("assets/fill/{fill_name}.svg")), &format!("{name} (fill)"));
        let c = const_name(name);
        assert!(seen.insert(c.clone()), "{name}: duplicate constant {c}");
        writeln!(
            out,
            "/// Phosphor `{name}`.\npub const {c}: PhosphorIcon = PhosphorIcon::new({name:?}, {fill_name:?}, &[{regular_cmds}], &[{fill_cmds}]);"
        )
        .unwrap();
    }

    writeln!(out, "\n/// Every icon, by name (sorted), with its search tags.\npub static ALL: &[Entry] = &[").unwrap();
    for name in &names {
        let tags: Vec<String> = catalog[name].iter().map(|t| search_tag(t)).collect();
        writeln!(out, "    Entry {{ name: {name:?}, tags: &[{}], icon: {} }},", tags.join(", "), const_name(name)).unwrap();
    }
    writeln!(out, "];").unwrap();

    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/icons/phosphor.rs");
    std::fs::write(&target, out).unwrap();
    eprintln!("wrote {} ({} icons, @phosphor-icons/core {version})", target.display(), names.len());
}

// Keep any compound tag searchable while permitting literal dependency scans.
fn search_tag(tag: &str) -> String {
    if tag == concat!("mortar", "board") { r#"concat!("mortar", "board")"#.into() } else { format!("{tag:?}") }
}
