//! Opt-in incremental Tree-sitter parsers for terminal code views.

use octara_markdown::{CodeHighlighter, HighlightClass, HighlightSpan};
use std::{
    collections::{BTreeSet, HashMap},
    ops::Range,
    sync::Mutex,
};
use tree_sitter::{InputEdit, Language, Parser, Point, Query, QueryCursor, StreamingIterator, Tree};

const MAX_SOURCE_BYTES: usize = 256 * 1024;

#[derive(Default)]
pub struct TreeSitterHighlighter {
    grammars: Mutex<HashMap<&'static str, Grammar>>,
}

struct Grammar {
    parser: Parser,
    query: Query,
    previous: Option<Parsed>,
}

struct Parsed {
    text: String,
    tree: Tree,
    spans: Vec<HighlightSpan>,
}

impl CodeHighlighter for TreeSitterHighlighter {
    fn highlight_spans(&self, language: &str, code: &str) -> Option<Vec<HighlightSpan>> {
        if code.len() > MAX_SOURCE_BYTES {
            return None;
        }
        let (key, language, query) = grammar(language)?;
        let mut grammars = self.grammars.lock().unwrap_or_else(|error| error.into_inner());
        let grammar = match grammars.entry(key) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => entry.insert(Grammar::new(language, query)?),
        };
        grammar.highlight(code)
    }
}

impl Grammar {
    fn new(language: Language, query: &str) -> Option<Self> {
        let mut parser = Parser::new();
        parser.set_language(&language).ok()?;
        let query = Query::new(&language, query).ok()?;
        Some(Self { parser, query, previous: None })
    }

    fn highlight(&mut self, code: &str) -> Option<Vec<HighlightSpan>> {
        if let Some(previous) = &self.previous
            && previous.text == code
        {
            return Some(previous.spans.clone());
        }
        let old_tree = self.previous.as_mut().map(|previous| {
            previous.tree.edit(&source_edit(&previous.text, code));
            &previous.tree
        });
        let Some(tree) = self.parser.parse(code, old_tree) else {
            self.previous = None;
            return None;
        };
        let mut query = QueryCursor::new();
        let mut matches = query.matches(&self.query, tree.root_node(), code.as_bytes());
        let mut captures = Vec::new();
        while let Some(found) = matches.next() {
            for capture in found.captures() {
                let name = self.query.capture_names()[capture.index as usize];
                let bytes = capture.node.byte_range();
                if !bytes.is_empty()
                    && let Some(class) = classify(name)
                {
                    captures.push(HighlightSpan { bytes, class });
                }
            }
        }
        let spans = flatten(captures);
        self.previous = Some(Parsed { text: code.to_owned(), tree, spans: spans.clone() });
        Some(spans)
    }
}

fn grammar(language: &str) -> Option<(&'static str, Language, &'static str)> {
    let grammar = match language.to_ascii_lowercase().as_str() {
        "rust" | "rs" => ("rust", tree_sitter_rust::LANGUAGE, tree_sitter_rust::HIGHLIGHTS_QUERY),
        "typescript" | "ts" => ("typescript", tree_sitter_typescript::LANGUAGE_TYPESCRIPT, tree_sitter_typescript::HIGHLIGHTS_QUERY),
        "tsx" => ("tsx", tree_sitter_typescript::LANGUAGE_TSX, tree_sitter_typescript::HIGHLIGHTS_QUERY),
        "javascript" | "js" | "jsx" => ("javascript", tree_sitter_javascript::LANGUAGE, tree_sitter_javascript::HIGHLIGHT_QUERY),
        "python" | "py" => ("python", tree_sitter_python::LANGUAGE, tree_sitter_python::HIGHLIGHTS_QUERY),
        "json" => ("json", tree_sitter_json::LANGUAGE, tree_sitter_json::HIGHLIGHTS_QUERY),
        "bash" | "shell" | "sh" => ("bash", tree_sitter_bash::LANGUAGE, tree_sitter_bash::HIGHLIGHT_QUERY),
        "toml" => ("toml", tree_sitter_toml_ng::LANGUAGE, tree_sitter_toml_ng::HIGHLIGHTS_QUERY),
        "markdown" | "md" => ("markdown", tree_sitter_md::LANGUAGE, tree_sitter_md::HIGHLIGHT_QUERY_BLOCK),
        "diff" | "patch" => ("diff", tree_sitter_diff::LANGUAGE, tree_sitter_diff::HIGHLIGHTS_QUERY),
        _ => return None,
    };
    Some((grammar.0, grammar.1.into(), grammar.2))
}

fn classify(capture: &str) -> Option<HighlightClass> {
    use HighlightClass::*;
    Some(match capture.split('.').next()? {
        "keyword" | "conditional" | "repeat" | "include" | "boolean" => Keyword,
        "string" | "character" | "escape" => String,
        "type" | "constructor" | "tag" | "namespace" => TypeName,
        "function" | "method" | "attribute" | "property" => Function,
        "comment" => Comment,
        "number" | "float" | "constant" => Number,
        "operator" => Operator,
        "punctuation" | "label" => Punctuation,
        "markup" if capture.contains("heading") => Keyword,
        "markup" if capture.contains("raw") => String,
        "diff" => Operator,
        _ => return None,
    })
}

fn source_edit(before: &str, after: &str) -> InputEdit {
    let mut start = before.bytes().zip(after.bytes()).take_while(|(a, b)| a == b).count();
    while !before.is_char_boundary(start) || !after.is_char_boundary(start) {
        start -= 1;
    }
    let mut suffix = before[start..].bytes().rev().zip(after[start..].bytes().rev()).take_while(|(a, b)| a == b).count();
    while !before.is_char_boundary(before.len() - suffix) || !after.is_char_boundary(after.len() - suffix) {
        suffix -= 1;
    }
    let old_end_byte = before.len() - suffix;
    let new_end_byte = after.len() - suffix;
    let point = |text: &str, byte| {
        let before = &text[..byte];
        Point::new(before.bytes().filter(|&b| b == b'\n').count(), before.rsplit('\n').next().map_or(0, str::len))
    };
    InputEdit {
        start_byte: start,
        old_end_byte,
        new_end_byte,
        start_position: point(before, start),
        old_end_position: point(before, old_end_byte),
        new_end_position: point(after, new_end_byte),
    }
}

fn flatten(captures: Vec<HighlightSpan>) -> Vec<HighlightSpan> {
    let mut edges = Vec::with_capacity(captures.len() * 2);
    for (index, span) in captures.iter().enumerate() {
        edges.push((span.bytes.start, true, index));
        edges.push((span.bytes.end, false, index));
    }
    edges.sort_unstable();
    let mut active = BTreeSet::<(usize, usize)>::new();
    let mut spans: Vec<HighlightSpan> = Vec::new();
    let mut previous = 0;
    let measure = |range: &Range<usize>| range.end - range.start;
    for (offset, start, index) in edges {
        if offset > previous
            && let Some(&(_, top)) = active.first()
        {
            let class = captures[top].class;
            if let Some(last) = spans.last_mut().filter(|span| span.bytes.end == previous && span.class == class) {
                last.bytes.end = offset;
            } else {
                spans.push(HighlightSpan { bytes: previous..offset, class });
            }
        }
        let key = (measure(&captures[index].bytes), index);
        if start {
            active.insert(key);
        } else {
            active.remove(&key);
        }
        previous = offset;
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_grammars_load_and_return_source_preserving_captures() {
        let highlighter = TreeSitterHighlighter::default();
        for (language, input) in [
            ("rust", "fn greet() { let title = \"短\"; }"),
            ("typescript", "const enabled: boolean = true;"),
            ("tsx", "const node = <Card>Hello</Card>;"),
            ("javascript", "let count = 42;"),
            ("python", "def greet():\n    print(\"短\")"),
            ("json", "{\"count\": 42}"),
            ("bash", "for file in *; do echo \"$file\"; done"),
            ("toml", "count = 42"),
            ("markdown", "# Release notes"),
            ("diff", "@@ -1 +1 @@\n-old\n+new\n"),
        ] {
            let spans = highlighter.highlight_spans(language, input).unwrap_or_else(|| panic!("{language} parser unavailable"));
            assert!(!spans.is_empty(), "{language}");
            assert!(spans.iter().all(|span| input.get(span.bytes.clone()).is_some()));
            assert!(spans.windows(2).all(|pair| pair[0].bytes.end <= pair[1].bytes.start));
            assert!(highlighter.highlight(language, input).unwrap().iter().map(octara::Rich::as_str).eq(input.split('\n')));
        }
    }

    #[test]
    fn incremental_edit_matches_a_cold_tree_after_utf8_replacement() {
        let highlighter = TreeSitterHighlighter::default();
        highlighter.highlight_spans("rust", "let label = \"東京\";").unwrap();
        let source = "let label = \"京都\";\nlet count = 2;";
        assert_eq!(highlighter.highlight_spans("rust", source), TreeSitterHighlighter::default().highlight_spans("rust", source),);
    }
}
