//! Re-export of the shared highlighter. Plugins link the same crate.

pub use highlight::{Highlighter, Issue, Kind, Language, QueryHighlighter, Span};
