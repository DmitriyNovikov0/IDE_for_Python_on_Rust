//! Several carets at once, as in PhpStorm: Alt+click adds a caret, Alt+J
//! selects the next match of the selection, Ctrl+Alt+Shift+J every match,
//! Esc goes back to one caret.
//!
//! The main caret stays in `Buffer::cursor`/`anchor`; the others live in
//! `Buffer::extra`. Typing, Backspace, Delete, Enter and the arrows act on
//! every caret; an edit by all carets is one undo step.

use super::{Buffer, Motion};

/// One extra caret: like the main one, a position and an optional anchor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caret {
    pub cursor: usize,
    pub anchor: Option<usize>,
    pub goal: Option<usize>,
}

impl Caret {
    fn range(&self) -> (usize, usize) {
        let anchor = self.anchor.unwrap_or(self.cursor);
        (anchor.min(self.cursor), anchor.max(self.cursor))
    }
}

fn is_word(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || ch == '$'
}

impl Buffer {
    pub fn has_extra_carets(&self) -> bool {
        !self.extra.is_empty()
    }

    /// Back to the main caret alone.
    pub fn clear_extra_carets(&mut self) {
        self.extra.clear();
    }

    /// Every caret position, the main one first.
    pub fn carets(&self) -> Vec<usize> {
        std::iter::once(self.cursor)
            .chain(self.extra.iter().map(|caret| caret.cursor))
            .collect()
    }

    /// Every selection as a character range, the main one first; empty
    /// ranges for carets without a selection.
    pub fn selections(&self) -> Vec<(usize, usize)> {
        self.all_carets().iter().map(Caret::range).collect()
    }

    fn main_caret(&self) -> Caret {
        Caret {
            cursor: self.cursor,
            anchor: self.anchor,
            goal: self.goal_col,
        }
    }

    fn all_carets(&self) -> Vec<Caret> {
        std::iter::once(self.main_caret())
            .chain(self.extra.iter().copied())
            .collect()
    }

    /// Stores `carets` (the main one first), merging any that touch.
    fn set_carets(&mut self, carets: Vec<Caret>) {
        let Some(&main) = carets.first() else {
            return;
        };
        let mut sorted: Vec<(usize, Caret)> = carets.into_iter().enumerate().collect();
        sorted.sort_by_key(|(_, caret)| caret.range());
        let mut merged: Vec<(usize, Caret)> = Vec::new();
        for (index, caret) in sorted {
            match merged.last_mut() {
                Some((kept, last))
                    if caret.range().0 < last.range().1
                        || caret.cursor == last.cursor
                        || (caret.range() == last.range()) =>
                {
                    // One caret over both: the union, and the main one wins.
                    let (from, to) = (last.range().0, caret.range().1.max(last.range().1));
                    let forward = last.anchor.is_none_or(|anchor| anchor <= last.cursor);
                    *last = Caret {
                        cursor: if forward { to } else { from },
                        anchor: (from != to).then_some(if forward { from } else { to }),
                        goal: last.goal,
                    };
                    *kept = (*kept).min(index);
                }
                _ => merged.push((index, caret)),
            }
        }
        let main_at = merged
            .iter()
            .position(|(index, _)| *index == 0)
            .unwrap_or_else(|| {
                merged
                    .iter()
                    .position(|(_, caret)| {
                        caret.range().0 <= main.cursor && main.cursor <= caret.range().1
                    })
                    .unwrap_or(0)
            });
        let (_, main) = merged.remove(main_at);
        self.cursor = main.cursor.min(self.len());
        self.anchor = main.anchor.filter(|anchor| *anchor != main.cursor);
        self.goal_col = main.goal;
        self.extra = merged.into_iter().map(|(_, caret)| caret).collect();
    }

    /// One edit per caret, as one undo step. `edit` gives the character
    /// range a caret replaces and the new text; the caret ends after it.
    fn edit_each(&mut self, edit: impl Fn(&Buffer, &Caret) -> (usize, usize, String)) {
        let carets = self.all_carets();
        let mut edits: Vec<(usize, (usize, usize, String))> = carets
            .iter()
            .map(|caret| edit(self, caret))
            .enumerate()
            .collect();
        edits.sort_by_key(|(_, (start, _, _))| *start);
        // Overlapping edits (carets next to each other) keep the first.
        let mut kept: Vec<(usize, (usize, usize, String))> = Vec::new();
        for item in edits {
            if kept.last().is_none_or(|(_, last)| item.1 .0 >= last.1) {
                kept.push(item);
            }
        }
        let text = self.text_ref();
        let mut new_text = String::with_capacity(text.len() + 16 * kept.len());
        let mut at_byte = 0;
        let mut shift: isize = 0;
        let mut placed: Vec<(usize, usize)> = Vec::new();
        for (index, (start, end, insert)) in &kept {
            let (from, to) = (self.char_to_byte(*start), self.char_to_byte(*end));
            new_text.push_str(&text[at_byte..from]);
            new_text.push_str(insert);
            at_byte = to;
            let after = (*start as isize + shift) as usize + insert.chars().count();
            shift += insert.chars().count() as isize - (*end - *start) as isize;
            placed.push((*index, after));
        }
        new_text.push_str(&text[at_byte..]);
        let main = placed
            .iter()
            .find(|(index, _)| *index == 0)
            .map_or(self.cursor, |(_, at)| *at);
        let others: Vec<Caret> = placed
            .iter()
            .filter(|(index, _)| *index != 0)
            .map(|(_, at)| Caret {
                cursor: *at,
                anchor: None,
                goal: None,
            })
            .collect();
        self.replace_document(new_text, main, None);
        let mut carets = vec![Caret {
            cursor: main,
            anchor: None,
            goal: None,
        }];
        carets.extend(others);
        self.set_carets(carets);
    }

    /// Types `text` at every caret, replacing each selection.
    pub fn insert_each(&mut self, text: &str) {
        let text = text.to_string();
        self.edit_each(|_, caret| {
            let (start, end) = caret.range();
            (start, end, text.clone())
        });
    }

    /// Enter at every caret, each line keeping its own indent.
    pub fn enter_each(&mut self) {
        self.edit_each(|buffer, caret| {
            let (start, end) = caret.range();
            let line = buffer.line_of(start);
            let (from, to) = buffer.line_bytes(line);
            let indent: String = buffer.text_ref()[from..to]
                .chars()
                .take_while(|ch| *ch == ' ' || *ch == '\t')
                .collect();
            (start, end, format!("\n{indent}"))
        });
    }

    /// Backspace at every caret.
    pub fn backspace_each(&mut self) {
        self.edit_each(|_, caret| match caret.range() {
            (start, end) if start != end => (start, end, String::new()),
            (at, _) => (at.saturating_sub(1), at, String::new()),
        });
    }

    /// Delete at every caret.
    pub fn delete_each(&mut self) {
        let len = self.len();
        self.edit_each(|_, caret| match caret.range() {
            (start, end) if start != end => (start, end, String::new()),
            (at, _) => (at, (at + 1).min(len), String::new()),
        });
    }

    /// Moves every caret.
    pub fn move_each(&mut self, motion: Motion, extend: bool) {
        let mut moved = Vec::new();
        for caret in self.all_carets() {
            self.cursor = caret.cursor;
            self.anchor = caret.anchor;
            self.goal_col = caret.goal;
            self.move_caret(motion, extend);
            moved.push(self.main_caret());
        }
        self.set_carets(moved);
    }

    /// The selected text of every caret, top to bottom, one per line: what
    /// Copy puts on the clipboard.
    pub fn selected_texts(&self) -> String {
        let mut ranges = self.selections();
        ranges.sort();
        ranges
            .iter()
            .filter(|(start, end)| start < end)
            .map(|&(start, end)| {
                let (from, to) = (self.char_to_byte(start), self.char_to_byte(end));
                self.text_ref()[from..to].to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Alt+click: a caret at `index`, or none there if one already is.
    pub fn toggle_caret(&mut self, index: usize) {
        let index = index.min(self.len());
        let mut carets = self.all_carets();
        if let Some(at) = carets.iter().position(|caret| caret.cursor == index) {
            if carets.len() > 1 {
                carets.remove(at);
                self.set_carets(carets);
            }
            return;
        }
        carets.insert(
            0,
            Caret {
                cursor: index,
                anchor: None,
                goal: None,
            },
        );
        self.set_carets(carets);
    }

    /// The word around the main caret, as a character range.
    fn word_around(&self, index: usize) -> Option<(usize, usize)> {
        let text = self.text_ref();
        let byte = self.char_to_byte(index);
        let before = text[..byte]
            .chars()
            .rev()
            .take_while(|ch| is_word(*ch))
            .count();
        let after = text[byte..].chars().take_while(|ch| is_word(*ch)).count();
        (before + after > 0).then(|| (index - before, index + after))
    }

    /// The text to look for: the main selection. Without one, the word at
    /// the caret is selected first and `None` is returned.
    fn needle(&mut self) -> Option<String> {
        if let Some(text) = self.selected_text().filter(|text| !text.is_empty()) {
            return Some(text);
        }
        let (start, end) = self.word_around(self.cursor)?;
        self.anchor = Some(start);
        self.cursor = end;
        self.goal_col = None;
        None
    }

    /// Alt+J: selects the word at the caret, then each next match of it.
    pub fn select_next_match(&mut self) {
        let Some(needle) = self.needle() else {
            return;
        };
        let selected = self.selections();
        let last_end = selected.iter().map(|range| range.1).max().unwrap_or(0);
        let text = self.text_ref();
        let from = self.char_to_byte(last_end);
        let found = text[from..]
            .find(&needle)
            .map(|at| from + at)
            .or_else(|| text.find(&needle));
        let Some(byte) = found else {
            return;
        };
        let start = self.byte_to_char(byte);
        let end = start + needle.chars().count();
        if selected.contains(&(start, end)) {
            return;
        }
        let mut carets = self.all_carets();
        carets.insert(
            0,
            Caret {
                cursor: end,
                anchor: Some(start),
                goal: None,
            },
        );
        self.set_carets(carets);
    }

    /// Shift+Alt+J: drops the match added last.
    pub fn unselect_last_match(&mut self) {
        let Some(previous) = self.extra.first().copied() else {
            return;
        };
        self.extra.remove(0);
        self.cursor = previous.cursor;
        self.anchor = previous.anchor;
        self.goal_col = previous.goal;
    }

    /// Ctrl+Alt+Shift+J: every match of the selection (or of the word).
    pub fn select_all_matches(&mut self) {
        if self.needle().is_none() && self.selected_text().is_none() {
            return;
        }
        let Some(needle) = self.selected_text() else {
            return;
        };
        let main = self.main_caret();
        let width = needle.chars().count();
        let mut carets = vec![main];
        for (byte, _) in self.text_ref().match_indices(&needle) {
            let start = self.byte_to_char(byte);
            if (start, start + width) != main.range() {
                carets.push(Caret {
                    cursor: start + width,
                    anchor: Some(start),
                    goal: None,
                });
            }
        }
        self.set_carets(carets);
    }
}

#[cfg(test)]
mod tests {
    use crate::editor::{Buffer, Motion};

    #[test]
    fn typing_goes_to_every_caret_as_one_undo_step() {
        let mut buffer = Buffer::open("a.txt".into(), "a\nb\nc".into());
        buffer.set_cursor(1, false);
        buffer.toggle_caret(3);
        buffer.toggle_caret(5);
        assert_eq!(buffer.carets().len(), 3);
        buffer.insert_each(";");
        assert_eq!(buffer.text(), "a;\nb;\nc;");
        buffer.backspace_each();
        assert_eq!(buffer.text(), "a\nb\nc");
        buffer.insert_each("!");
        buffer.undo();
        assert_eq!(buffer.text(), "a\nb\nc");
        assert!(!buffer.has_extra_carets());
    }

    #[test]
    fn alt_j_selects_the_word_then_each_next_match() {
        let mut buffer = Buffer::open("a.php".into(), "$x = 1; $x++; echo $x;".into());
        buffer.set_cursor(1, false);
        buffer.select_next_match();
        assert_eq!(buffer.selected_text().as_deref(), Some("$x"));
        buffer.select_next_match();
        buffer.select_next_match();
        assert_eq!(buffer.selections().len(), 3);
        buffer.insert_each("$y");
        assert_eq!(buffer.text(), "$y = 1; $y++; echo $y;");
    }

    #[test]
    fn shift_alt_j_drops_the_last_match() {
        let mut buffer = Buffer::open("a.txt".into(), "ab ab ab".into());
        buffer.select_range(0, 2);
        buffer.select_next_match();
        assert_eq!(buffer.selections().len(), 2);
        buffer.unselect_last_match();
        assert_eq!(buffer.selections(), [(0, 2)]);
    }

    #[test]
    fn all_matches_and_arrows() {
        let mut buffer = Buffer::open("a.txt".into(), "foo bar foo\nfoo".into());
        buffer.select_range(0, 3);
        buffer.select_all_matches();
        assert_eq!(buffer.selections().len(), 3);
        buffer.move_each(Motion::End, false);
        let mut carets = buffer.carets();
        carets.sort();
        // Two carets on line 1 merged at its end, one on line 2.
        assert_eq!(carets, [11, 15]);
        assert_eq!(buffer.selected_texts(), "");
    }

    #[test]
    fn a_plain_click_leaves_one_caret() {
        let mut buffer = Buffer::open("a.txt".into(), "abc".into());
        buffer.toggle_caret(1);
        assert!(buffer.has_extra_carets());
        buffer.set_cursor(2, false);
        assert!(!buffer.has_extra_carets());
    }
}
