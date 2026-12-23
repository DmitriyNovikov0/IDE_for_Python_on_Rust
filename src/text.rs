//! Small text helpers shared by the editor, the find bar, and folder search.
//!
//! The gap buffer counts characters; tree-sitter, `str::find`, and egui
//! slices count UTF-8 bytes. Every conversion between the two lives here so
//! there is exactly one implementation of each.

/// Byte offset of character index `char_index`. Past the end clamps to `text.len()`.
pub fn char_to_byte(text: &str, char_index: usize) -> usize {
    text.char_indices()
        .nth(char_index)
        .map_or(text.len(), |(byte, _)| byte)
}

/// Character index of byte offset `byte`.
///
/// A byte inside a multi-byte character rounds down to that character's start,
/// so a stale or foreign offset (from a plugin, say) never panics.
pub fn byte_to_char(text: &str, byte: usize) -> usize {
    let mut byte = byte.min(text.len());
    while !text.is_char_boundary(byte) {
        byte -= 1;
    }
    text[..byte].chars().count()
}

/// How a file ended its lines on disk. The editor always works on `\n`;
/// this is remembered on load and put back on save.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LineEnding {
    #[default]
    Lf,
    CrLf,
}

impl LineEnding {
    /// `CrLf` when most line breaks in `text` are `\r\n`.
    ///
    /// A mixed file keeps its majority style. A file with no line breaks is `Lf`.
    pub fn detect(text: &str) -> Self {
        let crlf = text.matches("\r\n").count();
        let lf = text.matches('\n').count();
        if crlf > 0 && crlf * 2 >= lf {
            Self::CrLf
        } else {
            Self::Lf
        }
    }

    /// `text` (with `\n` breaks) as it should be written to disk.
    pub fn apply<'a>(self, text: &'a str) -> std::borrow::Cow<'a, str> {
        match self {
            Self::Lf => std::borrow::Cow::Borrowed(text),
            Self::CrLf => std::borrow::Cow::Owned(text.replace('\n', "\r\n")),
        }
    }

    /// Short label for the status bar.
    pub fn label(self) -> &'static str {
        match self {
            Self::Lf => "LF",
            Self::CrLf => "CRLF",
        }
    }
}

/// `text` with each byte range in `ranges` replaced by `with`.
///
/// `ranges` must be sorted and must not overlap, as `match_ranges` returns them.
pub fn replace_ranges(text: &str, ranges: &[(usize, usize)], with: &str) -> String {
    let mut out = String::with_capacity(text.len() + ranges.len() * with.len());
    let mut at = 0;
    for &(start, end) in ranges {
        out.push_str(&text[at..start]);
        out.push_str(with);
        at = end;
    }
    out.push_str(&text[at..]);
    out
}

/// Where byte `offset` of `text` ends up after [`replace_ranges`]. An offset
/// inside a replaced range moves to the end of its replacement.
pub fn shift_offset(offset: usize, ranges: &[(usize, usize)], with: &str) -> usize {
    let mut shifted = offset;
    for &(start, end) in ranges {
        if end <= offset {
            shifted = shifted + with.len() - (end - start);
        } else if start < offset {
            return shifted - (offset - start) + with.len();
        } else {
            break;
        }
    }
    shifted
}

/// Turns `\r\n` and lone `\r` into `\n`. The editor works on `\n` only.
pub fn normalize_newlines(text: String) -> String {
    if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::{
        byte_to_char, char_to_byte, normalize_newlines, replace_ranges, shift_offset, LineEnding,
    };

    #[test]
    fn ranges_are_replaced_and_offsets_follow() {
        let text = "$a = $a + 1; // $a";
        let ranges = [(0, 2), (5, 7), (16, 18)];
        assert_eq!(
            replace_ranges(text, &ranges, "$total"),
            "$total = $total + 1; // $total"
        );
        assert_eq!(replace_ranges(text, &ranges, ""), " =  + 1; // ");
        // Offset 9 ("+") sits after two replacements that each grew by 4.
        assert_eq!(shift_offset(9, &ranges, "$total"), 17);
        // Inside the first range: moves to the end of its replacement.
        assert_eq!(shift_offset(1, &ranges, "$total"), 6);
        assert_eq!(shift_offset(0, &ranges, "$total"), 0);
    }

    #[test]
    fn char_index_is_not_a_byte_index() {
        assert_eq!(char_to_byte("a你", 1), 1);
        assert_eq!(char_to_byte("a你", 2), 1 + "你".len());
        assert_eq!(char_to_byte("a你", 99), "a你".len());
    }

    #[test]
    fn byte_inside_a_char_rounds_down() {
        let text = "a你b";
        assert_eq!(byte_to_char(text, 0), 0);
        assert_eq!(byte_to_char(text, 1), 1);
        assert_eq!(byte_to_char(text, 2), 1);
        assert_eq!(byte_to_char(text, 4), 2);
        assert_eq!(byte_to_char(text, 99), 3);
    }

    #[test]
    fn newlines_are_unix() {
        assert_eq!(normalize_newlines("a\r\nb\rc\n".into()), "a\nb\nc\n");
    }

    #[test]
    fn line_endings_round_trip() {
        let disk = "a\r\nb\r\n";
        let ending = LineEnding::detect(disk);
        assert_eq!(ending, LineEnding::CrLf);
        let text = normalize_newlines(disk.to_string());
        assert_eq!(ending.apply(&text), disk);
        assert_eq!(LineEnding::detect("a\nb\n"), LineEnding::Lf);
        assert_eq!(LineEnding::detect("one line"), LineEnding::Lf);
        assert_eq!(LineEnding::detect("a\r\nb\r\nc\n"), LineEnding::CrLf);
        assert_eq!(LineEnding::Lf.apply("a\n"), "a\n");
    }
}
