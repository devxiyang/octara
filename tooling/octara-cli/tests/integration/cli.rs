//! `octara vocab` and `octara explain`: the catalog answers from the API read from the source and
//! the model's tables, and the binary prints it as text and JSON.

use octara_cli::api;
use octara_cli::catalog::Catalog;

use octara_core::model::theme::{Color, ColorToken, Theme};
use std::process::Command;

fn catalog() -> Catalog {
    Catalog::build(api::load())
}

fn run(args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_octara")).args(args).output().unwrap();
    (out.status.success(), String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap())
}

#[test]
fn lookups_take_paths_suffixes_and_prelude_names() {
    let cat = catalog();
    let found = cat.lookup("hstack");
    assert_eq!(found.matches[0].path, "octara::hstack", "the prelude lists the constructor");
    assert!(found.matches[0].prelude);
    assert_eq!(cat.lookup("Styled::padding").matches[0].path, "octara::Styled::padding");
    assert_eq!(cat.lookup("octara::prelude::Spring").matches[0].path, "octara_core::model::motion::Spring");
    assert_eq!(cat.lookup("octara::prelude::Animation::interactive").matches[0].path, "octara_core::model::motion::Animation::interactive");
    assert!(cat.lookup(".on_tap()").matches.iter().any(|item| item.path == "octara::El::on_tap"), "a written call is found too");
    assert!(cat.lookup("El::background").matches[0].prelude, "members of prelude types are in reach");
    assert!(!cat.lookup("style").similar.is_empty());
}

#[test]
fn model_tables_are_merged_in() {
    let cat = catalog();
    let accent = cat.get("octara_core::model::theme::ColorToken::Accent").unwrap();
    let hex = |c: Color| {
        let c = c.to_rgba8();
        format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)
    };
    assert_eq!(accent.facts["light"], hex(Theme::system(octara::ColorScheme::Light).get(ColorToken::Accent)));
    assert_eq!(accent.facts["dark"], hex(Theme::system(octara::ColorScheme::Dark).get(ColorToken::Accent)));
    for t in ColorToken::BUILTIN {
        assert!(cat.get(&format!("octara_core::model::theme::ColorToken::{t:?}")).unwrap().facts.contains_key("light"), "{t:?}");
    }
    let stale = cat.lookup("stale_target");
    assert_eq!(stale.matches[0].kind, "diagnostic");
}

#[test]
fn animation_catalog_includes_spring_presets() {
    let catalog = catalog();
    let bouncy = catalog.get("octara_core::model::motion::Animation::bouncy").unwrap();
    assert_eq!(bouncy.facts["bounce"], "0.16");
    assert_eq!(bouncy.facts["duration"], "0.3 s");
}

#[test]
fn diagnostics_are_found_in_messages_and_reference_known_entries() {
    let cat = catalog();
    let e = cat.code_in("thread 'main' panicked at '[READ_DISPOSED] at src/app.rs:3:9'").unwrap();
    assert_eq!(e.path, "READ_DISPOSED");
    for e in cat.entries.iter().filter(|e| e.kind == "diagnostic") {
        for r in &e.related {
            assert!(cat.get(r).is_some(), "{}: related {r} is an entry", e.path);
        }
    }
}

#[test]
fn a_type_lists_its_members() {
    let styled = catalog().get("octara::Styled").cloned().unwrap();
    for name in ["padding", "spacing", "font", "text_overflow", "clip_shape", "shadow"] {
        assert!(styled.members.iter().any(|member| member == name), "missing style method {name}");
    }
}

#[test]
fn the_binary_prints_text_and_json() {
    let (ok, text) = run(&["vocab", "Animation::interactive"]);
    assert!(ok && text.contains("duration: 0.15 s"), "{text}");
    let (ok, json) = run(&["vocab", "AgentRequest", "--json"]);
    assert!(ok);
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["matches"][0]["path"], "octara_inspect::AgentRequest");
    let (ok, text) = run(&["explain", "[STALE_TARGET]"]);
    assert!(ok && text.contains("tree incarnation"), "{text}");
    let (ok, _) = run(&["explain", "not_a_code"]);
    assert!(!ok, "an unknown code fails");
    let (ok, _) = run(&["vocab", "no_such_name_anywhere"]);
    assert!(!ok, "nothing found fails");
    let (ok, text) = run(&["vocab"]);
    assert!(ok && text.lines().any(|l| l.contains(" BuildCx ")), "the prelude listing names `BuildCx`");
}

#[test]
fn help_lists_every_command() {
    let (ok, help) = run(&["--help"]);
    assert!(ok);
    for c in ["vocab", "explain", "check", "inspect", "audit", "run", "launch", "modules", "release", "web", "skill"] {
        assert!(help.lines().any(|l| l.trim_start().starts_with(c)), "--help lists `{c}`:\n{help}");
    }
}

#[test]
fn inspector_frontends_are_explicit_and_exclusive() {
    let (ok, help) = run(&["inspect", "--help"]);
    assert!(ok && help.contains("--tui") && help.contains("--gui"), "{help}");
    for incompatible in ["--gui", "--json"] {
        let (ok, output) = run(&["inspect", "--tui", incompatible]);
        assert!(!ok && output.contains("cannot be used with"), "{output}");
    }
}

#[test]
fn a_standalone_cli_has_the_public_api_and_skill() {
    let temp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_octara"))
            .current_dir(temp.path())
            .env("CARGO", temp.path().join("unavailable-cargo"))
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        output.stdout
    };
    let found: serde_json::Value = serde_json::from_slice(&run(&["vocab", "octara::prelude::BuildCx::signal", "--json"])).unwrap();
    let item = &found["matches"][0];
    assert!(item["sig"].as_str().unwrap().contains("Signal<T>"));
    assert!(item["file"].as_str().unwrap().starts_with("core/octara-core/src/runtime/"));
    assert!(String::from_utf8(run(&["explain", "STALE_TARGET"])).unwrap().contains("tree incarnation"));
    run(&["skill", "export", "."]);
    let guide = std::fs::read_to_string(temp.path().join("octara/references/start-here.md")).unwrap();
    assert!(guide.contains("BuildCx"));
    assert!(guide.contains("octara.inspect/1"));
    run(&["skill", "install", "--agent", "agents", "--no-pointer"]);
    let index = std::fs::read_to_string(temp.path().join(".agents/skills/octara/references/api/index.md")).unwrap();
    assert!(index.contains("Source: `core/octara-core`"));
}
