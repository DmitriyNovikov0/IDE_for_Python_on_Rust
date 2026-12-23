//! Typing help, as in PhpStorm:
//! - Enter keeps the line's indent and adds a level after `{`, `[`, `(`, `:`;
//!   between `{` and `}` the closing bracket goes to its own line;
//! - `(`, `[`, `{` and quotes get their closing pair; typing the closer
//!   steps over it; a selection is wrapped instead;
//! - `}` on an empty line moves back one level;
//! - Backspace between a pair deletes both, and in leading spaces it
//!   goes back to the previous indent stop.
//!
//! In overwrite mode (Insert) none of this happens: keys type as they are.

use super::Buffer;

/// Spaces in one indent level when the file uses spaces.
const INDENT: usize = 4;

/// The closer of an opening bracket.
fn closer(open: char) -> Option<char> {
    match open {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        _ => None,
    }
}

fn is_quote(ch: char) -> bool {
    matches!(ch, '"' | '\'' | '`')
}

impl Buffer {
    /// The character at `index`, if any.
    pub fn char_at(&self, index: usize) -> Option<char> {
        if index >= self.len() {
            return None;
        }
        let byte = self.char_to_byte(index);
        self.text_ref()[byte..].chars().next()
    }

    /// Text of the caret's line before the caret.
    fn line_before_caret(&self) -> &str {
        let cursor = self.cursor();
        let start = self.line_start(self.line_of(cursor));
        let (from, to) = (self.char_to_byte(start), self.char_to_byte(cursor));
        &self.text_ref()[from..to]
    }

    /// One indent level as this line writes it: a tab or spaces.
    fn indent_unit(indent: &str) -> String {
        if indent.contains('\t') {
            "\t".to_string()
        } else {
            " ".repeat(INDENT)
        }
    }

    /// Enter: a new line with the right indent.
    pub fn smart_enter(&mut self) {
        if self.overwrite() {
            self.insert("\n");
            return;
        }
        let (start, end) = self.selection();
        let before = {
            let line_start = self.line_start(self.line_of(start));
            let (from, to) = (self.char_to_byte(line_start), self.char_to_byte(start));
            self.text_ref()[from..to].to_string()
        };
        let indent: String = before
            .chars()
            .take_while(|ch| *ch == ' ' || *ch == '\t')
            .collect();
        let unit = Self::indent_unit(&indent);
        let last = before.trim_end().chars().last();
        let opens = last.is_some_and(|ch| closer(ch).is_some() || ch == ':');
        let inner = if opens {
            format!("{indent}{unit}")
        } else {
            indent.clone()
        };
        let next = self.char_at(end);
        let split = last
            .and_then(closer)
            .is_some_and(|close| next == Some(close));
        if split {
            // `{|}` → the caret on its own indented line, `}` below.
            let text = format!("\n{inner}\n{indent}");
            self.insert(&text);
            let caret = start + 1 + inner.chars().count();
            self.set_cursor(caret, false);
        } else {
            self.insert(&format!("\n{inner}"));
        }
    }

    /// A typed character, with pairs and step-over. Returns `false` for
    /// text this does not handle (several characters, IME input).
    pub fn smart_type(&mut self, text: &str) -> bool {
        let mut chars = text.chars();
        let (Some(ch), None) = (chars.next(), chars.next()) else {
            return false;
        };
        if self.overwrite() {
            return false;
        }
        let (start, end) = self.selection();
        let previous = start.checked_sub(1).and_then(|at| self.char_at(at));
        let next = self.char_at(end);

        // A selection gets wrapped: `(selected)`, `"selected"`.
        if start != end {
            if let Some(close) = closer(ch).or(is_quote(ch).then_some(ch)) {
                let selected = self.selected_text().unwrap_or_default();
                self.replace_selection(&format!("{ch}{selected}{close}"));
                self.select_range(start + 1, end + 1);
                return true;
            }
            return false;
        }

        // The closer that is already there: step over it.
        let is_closer = matches!(ch, ')' | ']' | '}') || is_quote(ch);
        if is_closer && next == Some(ch) {
            self.set_cursor(start + 1, false);
            return true;
        }

        // `}` on a line of spaces: one level back, then the bracket.
        if matches!(ch, '}' | ']' | ')') {
            let before = self.line_before_caret().to_string();
            if !before.is_empty() && before.chars().all(|c| c == ' ' || c == '\t') {
                let unit = Self::indent_unit(&before);
                let keep = before.chars().count().saturating_sub(unit.chars().count());
                let line_start = start - before.chars().count();
                self.select_range(line_start + keep, start);
                self.replace_selection(&ch.to_string());
                return true;
            }
            return false;
        }

        // The pair goes in only where code usually continues: at the end
        // of the line, or before a closer, a comma, a semicolon.
        let free =
            next.is_none_or(|c| c.is_whitespace() || matches!(c, ')' | ']' | '}' | ',' | ';'));
        if let Some(close) = closer(ch) {
            if free {
                self.insert(&format!("{ch}{close}"));
                self.set_cursor(start + 1, false);
                return true;
            }
            return false;
        }
        if is_quote(ch) {
            // Not after a letter (`don't`) and not for a Rust lifetime
            // (`&'a`, `<'a>`): only where a string can start.
            let opens_string = previous.is_none_or(|c| {
                c.is_whitespace()
                    || matches!(c, '(' | '[' | '{' | ',' | '=' | ':' | '.' | '!' | '?')
            });
            if free && opens_string {
                self.insert(&format!("{ch}{ch}"));
                self.set_cursor(start + 1, false);
                return true;
            }
        }
        false
    }

    /// Backspace: a pair `(|)` goes as one; in leading spaces, back to the
    /// previous indent stop.
    pub fn smart_backspace(&mut self) {
        let (start, end) = self.selection();
        if start != end || start == 0 || self.overwrite() {
            self.backspace();
            return;
        }
        let previous = self.char_at(start - 1);
        let next = self.char_at(start);
        let pair = previous.is_some_and(|open| {
            closer(open).or(is_quote(open).then_some(open)) == next && next.is_some()
        });
        if pair {
            self.select_range(start - 1, start + 1);
            self.replace_selection("");
            return;
        }
        let before = self.line_before_caret();
        let spaces = before.chars().count();
        if spaces > 1 && before.chars().all(|c| c == ' ') {
            let stop = (spaces - 1) / INDENT * INDENT;
            self.select_range(start - (spaces - stop), start);
            self.replace_selection("");
            return;
        }
        self.backspace();
    }

    /// The bracket at or just before the caret and its partner, as
    /// character indices. Brackets inside strings are not told apart.
    pub fn matching_brackets(&self) -> Option<(usize, usize)> {
        /// How far to look for the partner, so a huge file stays fast.
        const REACH: usize = 20_000;
        let cursor = self.cursor();
        let candidates = [Some(cursor), cursor.checked_sub(1)];
        for at in candidates.into_iter().flatten() {
            let Some(ch) = self.char_at(at) else {
                continue;
            };
            let (open, close, forward) = match ch {
                '(' | '[' | '{' => (ch, closer(ch)?, true),
                ')' => ('(', ')', false),
                ']' => ('[', ']', false),
                '}' => ('{', '}', false),
                _ => continue,
            };
            let text = self.text_ref();
            let byte = self.char_to_byte(at);
            let mut depth = 0usize;
            if forward {
                for (offset, c) in text[byte..].char_indices().take(REACH) {
                    if c == open {
                        depth += 1;
                    } else if c == close {
                        depth -= 1;
                        if depth == 0 {
                            return Some((at, self.byte_to_char(byte + offset)));
                        }
                    }
                }
            } else {
                let mut position = byte + ch.len_utf8();
                for c in text[..position].chars().rev().take(REACH) {
                    position -= c.len_utf8();
                    if c == close {
                        depth += 1;
                    } else if c == open {
                        depth -= 1;
                        if depth == 0 {
                            return Some((self.byte_to_char(position), at));
                        }
                    }
                }
            }
            return None;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::Buffer;

    /// A buffer with the caret where `|` is.
    fn at(text: &str) -> Buffer {
        let caret = text.chars().position(|c| c == '|').unwrap();
        let mut buffer = Buffer::open("a.php".into(), text.replace('|', ""));
        buffer.set_cursor(caret, false);
        buffer
    }

    /// The text with `|` at the caret.
    fn show(buffer: &Buffer) -> String {
        let mut text: Vec<char> = buffer.text().chars().collect();
        text.insert(buffer.cursor(), '|');
        text.into_iter().collect()
    }

    #[test]
    fn enter_keeps_and_adds_indent() {
        let mut buffer = at("    if ($a) {|}");
        buffer.smart_enter();
        assert_eq!(show(&buffer), "    if ($a) {\n        |\n    }");
        let mut buffer = at("    $a = 1;|");
        buffer.smart_enter();
        assert_eq!(show(&buffer), "    $a = 1;\n    |");
        let mut buffer = at("def f():|");
        buffer.smart_enter();
        assert_eq!(show(&buffer), "def f():\n    |");
        let mut buffer = at("\tfoo(|");
        buffer.smart_enter();
        assert_eq!(show(&buffer), "\tfoo(\n\t\t|");
    }

    #[test]
    fn brackets_and_quotes_pair_and_step_over() {
        let mut buffer = at("f|");
        assert!(buffer.smart_type("("));
        assert_eq!(show(&buffer), "f(|)");
        assert!(buffer.smart_type("'"));
        assert_eq!(show(&buffer), "f('|')");
        assert!(buffer.smart_type("'"));
        assert_eq!(show(&buffer), "f(''|)");
        assert!(buffer.smart_type(")"));
        assert_eq!(show(&buffer), "f('')|");
    }

    #[test]
    fn no_pair_where_it_would_get_in_the_way() {
        // Before a word, after a letter, in a Rust lifetime.
        let mut buffer = at("|foo");
        assert!(!buffer.smart_type("("));
        let mut buffer = at("don|");
        assert!(!buffer.smart_type("'"));
        let mut buffer = at("&|");
        assert!(!buffer.smart_type("'"));
    }

    #[test]
    fn a_selection_is_wrapped() {
        let mut buffer = Buffer::open("a.js".into(), "x = name;".into());
        buffer.select_range(4, 8);
        assert!(buffer.smart_type("\""));
        assert_eq!(buffer.text(), "x = \"name\";");
        assert_eq!(buffer.selected_text().as_deref(), Some("name"));
    }

    #[test]
    fn closing_brace_on_an_empty_line_steps_back() {
        let mut buffer = at("{\n        |");
        assert!(buffer.smart_type("}"));
        assert_eq!(show(&buffer), "{\n    }|");
    }

    #[test]
    fn backspace_removes_pairs_and_indent_levels() {
        let mut buffer = at("f(|)");
        buffer.smart_backspace();
        assert_eq!(show(&buffer), "f|");
        let mut buffer = at("        |");
        buffer.smart_backspace();
        assert_eq!(show(&buffer), "    |");
        let mut buffer = at("      |");
        buffer.smart_backspace();
        assert_eq!(show(&buffer), "    |");
        let mut buffer = at("ab|");
        buffer.smart_backspace();
        assert_eq!(show(&buffer), "a|");
    }

    #[test]
    fn brackets_find_their_partner_both_ways() {
        let buffer = at("f(a[1], {b})|");
        assert_eq!(buffer.matching_brackets(), Some((1, 11)));
        let buffer = at("f|(a[1], {b})");
        assert_eq!(buffer.matching_brackets(), Some((1, 11)));
        let buffer = at("f(|");
        assert_eq!(buffer.matching_brackets(), None);
        let buffer = at("abc|");
        assert_eq!(buffer.matching_brackets(), None);
    }
}
