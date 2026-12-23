//! Highlighting for any tree-sitter grammar: the language and its
//! `highlights.scm` come from a language package at run time.
//! An optional `injections.scm` marks pieces written in another language
//! (JavaScript in `<script>`, a fenced block in Markdown); the caller
//! colors those with that language's highlighter.

use streaming_iterator::StreamingIterator;
use tree_sitter::{Language, Parser, Query, QueryCursor};

use std::collections::HashMap;

use super::{kind_from_capture, priority, resolve, HighlightError, Highlighter, Kind, Span};

/// One grammar plus its highlight query, ready to color text.
pub struct QueryHighlighter {
    parser: Parser,
    query: Query,
    /// Color class and specificity (dot-separated parts of the name) for
    /// each capture index; `None` captures are ignored.
    kinds: Vec<Option<(Kind, usize)>>,
    injections: Option<Query>,
}

/// A piece of the text in another language. Offsets are UTF-8 bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Injection {
    /// Package id or file extension as the query names it (`javascript`, `py`).
    pub language: String,
    pub start: usize,
    pub end: usize,
}

impl QueryHighlighter {
    /// `Err` when the grammar's ABI is not supported by this tree-sitter, or
    /// the query names nodes the grammar does not have.
    pub fn new(language: &Language, highlights: &str) -> Result<Self, HighlightError> {
        let abi = language.abi_version();
        if !(tree_sitter::MIN_COMPATIBLE_LANGUAGE_VERSION..=tree_sitter::LANGUAGE_VERSION)
            .contains(&abi)
        {
            return Err(HighlightError::Message(format!(
                "грамматика ABI {abi}, поддерживаются {}–{}",
                tree_sitter::MIN_COMPATIBLE_LANGUAGE_VERSION,
                tree_sitter::LANGUAGE_VERSION
            )));
        }
        let mut parser = Parser::new();
        parser
            .set_language(language)
            .map_err(|err| HighlightError::Message(err.to_string()))?;
        let query = Query::new(language, highlights)
            .map_err(|err| HighlightError::Message(format!("highlights.scm: {err}")))?;
        let kinds = query
            .capture_names()
            .iter()
            .map(|name| kind_from_capture(name).map(|kind| (kind, name.split('.').count())))
            .collect();
        Ok(Self {
            parser,
            query,
            kinds,
            injections: None,
        })
    }

    /// Adds an `injections.scm` query. Patterns capture the code with
    /// `@injection.content`; its language comes from `@injection.language`
    /// (the node's text) or `(#set! injection.language "css")`.
    pub fn set_injections(&mut self, injections: &str) -> Result<(), HighlightError> {
        if injections.trim().is_empty() {
            self.injections = None;
            return Ok(());
        }
        let language = self.parser.language().ok_or(HighlightError::Parse)?;
        let query = Query::new(&language, injections)
            .map_err(|err| HighlightError::Message(format!("injections.scm: {err}")))?;
        self.injections = Some(query);
        Ok(())
    }

    /// Colors `source` and lists the pieces in other languages.
    pub fn highlight_injections(
        &mut self,
        source: &str,
    ) -> Result<(Vec<Span>, Vec<Injection>), HighlightError> {
        let tree = self
            .parser
            .parse(source, None)
            .ok_or(HighlightError::Parse)?;
        let spans = self.spans(&tree, source);
        let injections = match &self.injections {
            Some(query) => find_injections(query, &tree, source),
            None => Vec::new(),
        };
        Ok((spans, injections))
    }

    fn spans(&self, tree: &tree_sitter::Tree, source: &str) -> Vec<Span> {
        let mut cursor = QueryCursor::new();
        let mut matches = cursor.matches(&self.query, tree.root_node(), source.as_bytes());
        // One color per node. When two patterns capture the same node, the
        // more specific name wins (`string.special.key` over `string`), then
        // the usual color priority.
        let mut best: HashMap<(usize, usize), (usize, Kind)> = HashMap::new();
        while let Some(query_match) = matches.next() {
            for capture in query_match.captures() {
                let Some(Some((kind, depth))) = self.kinds.get(capture.index as usize) else {
                    continue;
                };
                let range = (capture.node.start_byte(), capture.node.end_byte());
                let candidate = (*depth, *kind);
                best.entry(range)
                    .and_modify(|held| {
                        if (candidate.0, priority(candidate.1)) > (held.0, priority(held.1)) {
                            *held = candidate;
                        }
                    })
                    .or_insert(candidate);
            }
        }
        let spans = best
            .into_iter()
            .map(|((start, end), (_, kind))| Span { start, end, kind })
            .collect();
        resolve(spans)
    }
}

fn find_injections(query: &Query, tree: &tree_sitter::Tree, source: &str) -> Vec<Injection> {
    let content = query.capture_index_for_name("injection.content");
    let named = query.capture_index_for_name("injection.language");
    let mut found = Vec::new();
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(query, tree.root_node(), source.as_bytes());
    while let Some(query_match) = matches.next() {
        let mut language = query
            .property_settings(query_match.pattern_index)
            .iter()
            .find(|property| &*property.key == "injection.language")
            .and_then(|property| property.value.as_deref().map(str::to_string));
        for capture in query_match.captures() {
            if Some(capture.index) == named {
                language = source
                    .get(capture.node.byte_range())
                    .map(|text| text.trim().to_ascii_lowercase());
            }
        }
        let Some(language) = language.filter(|language| !language.is_empty()) else {
            continue;
        };
        for capture in query_match.captures() {
            if Some(capture.index) == content && capture.node.start_byte() < capture.node.end_byte()
            {
                found.push(Injection {
                    language: language.clone(),
                    start: capture.node.start_byte(),
                    end: capture.node.end_byte(),
                });
            }
        }
    }
    found
}

impl Highlighter for QueryHighlighter {
    fn highlight(&mut self, source: &str) -> Result<Vec<Span>, HighlightError> {
        let tree = self
            .parser
            .parse(source, None)
            .ok_or(HighlightError::Parse)?;
        Ok(self.spans(&tree, source))
    }
}

#[cfg(test)]
mod tests {
    use super::QueryHighlighter;
    use crate::{Highlighter, Kind};

    /// The Python grammar stands in for a package grammar: same code path.
    #[test]
    fn any_grammar_and_query_color_text() {
        let language = tree_sitter_python::LANGUAGE.into();
        let mut engine =
            QueryHighlighter::new(&language, "(comment) @comment (string) @string").unwrap();
        let spans = engine.highlight("# hi\na = 'x'").unwrap();
        let kinds: Vec<Kind> = spans.iter().map(|span| span.kind).collect();
        assert_eq!(kinds, [Kind::Comment, Kind::String]);
    }

    #[test]
    fn the_more_specific_capture_of_a_node_wins() {
        let language = tree_sitter_python::LANGUAGE.into();
        let query = "(string) @string (string) @string.special.key";
        let mut engine = QueryHighlighter::new(&language, query).unwrap();
        let spans = engine.highlight("a = 'x'").unwrap();
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].kind, Kind::Property);
    }

    #[test]
    fn a_query_for_another_grammar_is_an_error() {
        let language = tree_sitter_python::LANGUAGE.into();
        let err = QueryHighlighter::new(&language, "(no_such_node) @keyword")
            .err()
            .unwrap();
        assert!(err.to_string().contains("highlights.scm"), "{err}");
    }

    #[test]
    fn injections_name_the_language_by_setting_or_by_text() {
        let language = tree_sitter_python::LANGUAGE.into();
        let mut engine = QueryHighlighter::new(&language, "(comment) @comment").unwrap();
        engine
            .set_injections(
                "((string_content) @injection.content (#set! injection.language \"html\"))\n\
                 ((comment) @injection.language @injection.content)",
            )
            .unwrap();
        let source = "x = '<b>hi</b>' #Py\n";
        let (_, found) = engine.highlight_injections(source).unwrap();
        let got: Vec<(&str, &str)> = found
            .iter()
            .map(|injection| {
                (
                    injection.language.as_str(),
                    &source[injection.start..injection.end],
                )
            })
            .collect();
        assert!(got.contains(&("html", "<b>hi</b>")), "{got:?}");
        assert!(got.contains(&("#py", "#Py")), "{got:?}");
        assert!(engine
            .set_injections("(no_such_node) @injection.content")
            .is_err());
    }
}
