//! Tree-sitter highlighting: grammars and queries come from language packages.

mod query;

pub use query::{Injection, QueryHighlighter};
/// The grammar type language packages hand to [`QueryHighlighter`].
pub use tree_sitter::Language;

/// A syntax problem. Offsets are UTF-8 bytes into the source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub start: usize,
    pub end: usize,
    pub message: String,
}

/// One colored range. Offsets are UTF-8 bytes into the source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub kind: Kind,
}

/// Color classes the editor knows how to paint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Keyword,
    String,
    Comment,
    Number,
    Function,
    Type,
    Variable,
    Constant,
    Directive,
    Operator,
    Punctuation,
    Property,
    Tag,
}

impl Kind {
    /// Color id on the plugin ABI. `0` means "no color".
    ///
    /// The number is explicit. Reordering this enum does not change the
    /// value a DLL already sends.
    pub fn code(self) -> u32 {
        match self {
            Self::Keyword => 1,
            Self::String => 2,
            Self::Comment => 3,
            Self::Number => 4,
            Self::Function => 5,
            Self::Type => 6,
            Self::Variable => 7,
            Self::Constant => 8,
            Self::Directive => 9,
            Self::Operator => 10,
            Self::Punctuation => 11,
            Self::Property => 12,
            Self::Tag => 13,
        }
    }

    /// Inverse of [`Self::code`]. Unknown numbers are not a color.
    pub fn from_code(code: u32) -> Option<Self> {
        Some(match code {
            1 => Self::Keyword,
            2 => Self::String,
            3 => Self::Comment,
            4 => Self::Number,
            5 => Self::Function,
            6 => Self::Type,
            7 => Self::Variable,
            8 => Self::Constant,
            9 => Self::Directive,
            10 => Self::Operator,
            11 => Self::Punctuation,
            12 => Self::Property,
            13 => Self::Tag,
            _ => return None,
        })
    }
}

/// Why a highlighter could not be built or run.
#[derive(Debug)]
pub enum HighlightError {
    Message(String),
    Parse,
}

impl std::fmt::Display for HighlightError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Message(message) => f.write_str(message),
            Self::Parse => f.write_str("parser returned no tree"),
        }
    }
}

impl std::error::Error for HighlightError {}

/// Shared shape of highlighters: the package engine and plugins.
///
/// `&mut self` because a tree-sitter `Parser` is mutated on each parse.
pub trait Highlighter {
    fn highlight(&mut self, source: &str) -> Result<Vec<Span>, HighlightError>;
}

/// Maps a tree-sitter capture name (`keyword`, `function.method`, …) to a color class.
pub fn kind_from_capture(name: &str) -> Option<Kind> {
    // JSON and YAML keys: `string.special.key` reads as a property, not a string.
    if name.starts_with("string.special.key") || name.starts_with("property") {
        return Some(Kind::Property);
    }
    // Markdown and other markup (`text.*` in older queries, `markup.*` in newer).
    if let Some(rest) = name
        .strip_prefix("text.")
        .or_else(|| name.strip_prefix("markup."))
    {
        return match rest.split('.').next().unwrap_or(rest) {
            "title" | "heading" => Some(Kind::Keyword),
            "literal" | "raw" => Some(Kind::String),
            "uri" | "reference" | "link" => Some(Kind::Property),
            "strong" | "emphasis" | "italic" | "bold" => Some(Kind::Constant),
            _ => None,
        };
    }
    let head = name.split('.').next().unwrap_or(name);
    Some(match head {
        "keyword" | "conditional" | "repeat" | "exception" | "include" | "storageclass"
        // CSS at-rules: @media, @import, ...
        | "import" | "media" | "keyframes" | "supports" | "charset" => Kind::Keyword,
        "string" | "character" | "escape" => Kind::String,
        "comment" => Kind::Comment,
        "number" | "float" | "boolean" => Kind::Number,
        "function" | "method" | "macro" => Kind::Function,
        "type" | "namespace" | "class" | "struct" | "interface" | "storage" | "constructor"
        | "module" => Kind::Type,
        "variable" | "parameter" | "field" => Kind::Variable,
        "constant" | "label" => Kind::Constant,
        "operator" => Kind::Operator,
        "punctuation" | "delimiter" | "bracket" => Kind::Punctuation,
        "property" | "attribute" => Kind::Property,
        "tag" => Kind::Tag,
        _ => return None,
    })
}

pub(crate) fn resolve(mut spans: Vec<Span>) -> Vec<Span> {
    spans.retain(|span| span.start < span.end);
    spans.sort_by(|a, b| {
        priority(b.kind)
            .cmp(&priority(a.kind))
            .then(a.start.cmp(&b.start))
            .then(b.end.cmp(&a.end))
    });
    let mut taken: Vec<Span> = Vec::new();
    for span in spans {
        let overlaps = taken
            .iter()
            .any(|earlier| span.start < earlier.end && earlier.start < span.end);
        if !overlaps {
            taken.push(span);
        }
    }
    taken.sort_by_key(|span| span.start);
    taken
}

fn priority(kind: Kind) -> u8 {
    match kind {
        Kind::Comment => 100,
        Kind::String => 90,
        Kind::Directive => 85,
        Kind::Keyword => 80,
        Kind::Function => 70,
        Kind::Type => 65,
        Kind::Constant => 60,
        Kind::Number => 55,
        Kind::Variable => 50,
        Kind::Property => 45,
        Kind::Tag => 40,
        Kind::Operator => 30,
        Kind::Punctuation => 20,
    }
}

#[cfg(test)]
mod capture_tests {
    use super::{kind_from_capture, Kind};

    #[test]
    fn markup_and_css_captures_have_colors() {
        assert_eq!(kind_from_capture("text.title"), Some(Kind::Keyword));
        assert_eq!(kind_from_capture("markup.raw.block"), Some(Kind::String));
        assert_eq!(kind_from_capture("media"), Some(Kind::Keyword));
        assert_eq!(
            kind_from_capture("string.special.key"),
            Some(Kind::Property)
        );
        assert_eq!(kind_from_capture("spell"), None);
        assert_eq!(kind_from_capture("embedded"), None);
    }
}
