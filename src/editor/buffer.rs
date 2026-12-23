use std::cell::OnceCell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use ropey::Rope;

/// One caret motion. The editor matches on this instead of a pile of booleans.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    BufferStart,
    BufferEnd,
}

#[derive(Clone, Debug)]
struct Change {
    at: usize,
    removed: String,
    inserted: String,
    cursor_before: usize,
    anchor_before: Option<usize>,
    cursor_after: usize,
}

/// An open document: text, one caret, a selection anchor, and undo.
///
/// `path` is `Option` because a buffer may exist before it has a file.
/// `anchor` is `Option` for the same reason: `None` means no selection.
///
/// The text is a [`Rope`]: edits and line lookups cost O(log n) instead of
/// a scan of the whole file. `flat` caches the contiguous `String` that the
/// window and the find bar read every frame; every edit clears it, so it is
/// rebuilt at most once per edit instead of several times per frame.
pub struct Buffer {
    rope: Rope,
    flat: OnceCell<String>,
    /// Length of the longest line in characters, for the editor's scroll width.
    /// Cleared with `flat` on every edit.
    longest: OnceCell<usize>,
    path: Option<PathBuf>,
    pub(super) cursor: usize,
    pub(super) anchor: Option<usize>,
    /// When true, typed characters replace the one under the caret.
    overwrite: bool,
    pub(super) goal_col: Option<usize>,
    undo_stack: Vec<Change>,
    redo_stack: Vec<Change>,
    dirty: bool,
    generation: u64,
    /// More carets besides the main one (Alt+click, Alt+J). Any single-caret
    /// action (a click, a jump, undo) drops them.
    pub(super) extra: Vec<super::multi::Caret>,
    /// Lines with a breakpoint. Edits move them with their code.
    breakpoints: BTreeSet<usize>,
    /// Conditions of some breakpoints (PyCharm's right-click on the dot).
    conditions: std::collections::BTreeMap<usize, String>,
}

impl Buffer {
    /// Empty untitled buffer.
    pub fn new() -> Self {
        Self {
            rope: Rope::new(),
            flat: OnceCell::new(),
            longest: OnceCell::new(),
            path: None,
            cursor: 0,
            anchor: None,
            overwrite: false,
            goal_col: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            dirty: false,
            generation: 0,
            extra: Vec::new(),
            breakpoints: BTreeSet::new(),
            conditions: std::collections::BTreeMap::new(),
        }
    }

    /// Takes ownership of `path` and of a copy of `text`.
    /// The caller cannot use that `PathBuf` after this returns.
    pub fn open(path: PathBuf, text: String) -> Self {
        Self {
            rope: Rope::from_str(&text),
            flat: OnceCell::from(text),
            path: Some(path),
            ..Self::new()
        }
    }

    /// Points the buffer at a new file after a rename. Text and undo stay.
    pub fn set_path(&mut self, path: PathBuf) {
        self.path = Some(path);
    }

    /// Borrow of the path stored in the buffer.
    /// The `&Path` cannot outlive `&self`, because the `PathBuf` stays inside.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// File name for a tab label. Allocates a `String` the caller owns.
    pub fn file_name(&self) -> String {
        self.path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "untitled".to_string())
    }

    /// True after an edit that has not been saved.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Clears the dirty flag. Called after a successful save.
    pub fn mark_saved(&mut self) {
        self.dirty = false;
    }

    /// Replaces the whole document and drops undo.
    ///
    /// `text` is copied into the rope. The caller's `String` stays theirs.
    /// The buffer is marked saved: this is the text now on disk.
    pub fn set_text(&mut self, text: &str) {
        self.extra.clear();
        self.rope = Rope::from_str(text);
        self.flat = OnceCell::from(text.to_string());
        self.longest = OnceCell::new();
        self.cursor = self.cursor.min(self.len());
        self.anchor = None;
        self.goal_col = None;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.dirty = false;
        self.generation += 1;
        self.clamp_breakpoints();
    }

    /// Lines with a breakpoint, first to last.
    pub fn breakpoints(&self) -> &BTreeSet<usize> {
        &self.breakpoints
    }

    /// Sets the breakpoints, e.g. from the saved session. Lines past the
    /// end are dropped.
    pub fn set_breakpoints(&mut self, lines: impl IntoIterator<Item = usize>) {
        self.breakpoints = lines.into_iter().collect();
        self.clamp_breakpoints();
    }

    /// Adds or removes the breakpoint on `line`; `true` when it is set now.
    pub fn toggle_breakpoint(&mut self, line: usize) -> bool {
        if line >= self.line_count() {
            return false;
        }
        if self.breakpoints.remove(&line) {
            self.conditions.remove(&line);
            false
        } else {
            self.breakpoints.insert(line);
            true
        }
    }

    fn clamp_breakpoints(&mut self) {
        let count = self.line_count();
        self.breakpoints.retain(|&line| line < count);
        let breakpoints = &self.breakpoints;
        self.conditions.retain(|line, _| breakpoints.contains(line));
    }

    /// The condition of the breakpoint on `line`, if it has one.
    pub fn condition(&self, line: usize) -> Option<&str> {
        self.conditions.get(&line).map(String::as_str)
    }

    /// Sets (or, empty, removes) the condition on `line`, setting the
    /// breakpoint there if there was none.
    pub fn set_condition(&mut self, line: usize, condition: &str) {
        if line >= self.line_count() {
            return;
        }
        self.breakpoints.insert(line);
        let condition = condition.trim();
        if condition.is_empty() {
            self.conditions.remove(&line);
        } else {
            self.conditions.insert(line, condition.to_string());
        }
    }

    /// Bumps on every edit, undo, and redo. Highlighting compares this.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Caret, as a character index (not a byte index).
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Owned copy of the whole document.
    pub fn text(&self) -> String {
        self.text_ref().to_string()
    }

    /// Borrow of the whole document. Built once per edit, then reused.
    pub fn text_ref(&self) -> &str {
        self.flat.get_or_init(|| self.rope.to_string())
    }

    /// Length in characters.
    pub fn len(&self) -> usize {
        self.rope.len_chars()
    }

    /// Length in UTF-8 bytes, without building the flat string.
    pub fn len_bytes(&self) -> usize {
        self.rope.len_bytes()
    }

    /// Line that holds character index `index` (clamped to the end).
    pub fn line_of(&self, index: usize) -> usize {
        self.rope.char_to_line(index.min(self.len()))
    }

    /// Character index where `line` starts. Past the last line: the end.
    pub fn line_start(&self, line: usize) -> usize {
        if line >= self.line_count() {
            self.len()
        } else {
            self.rope.line_to_char(line)
        }
    }

    /// Byte range of `line` in [`Self::text_ref`], without its `\n`.
    pub fn line_bytes(&self, line: usize) -> (usize, usize) {
        let start = self.rope.line_to_byte(line);
        let mut end = self.rope.line_to_byte(line + 1);
        if end > start && self.rope.byte(end - 1) == b'\n' {
            end -= 1;
        }
        (start, end)
    }

    /// Byte offset of a character index. O(log n), no flat string needed.
    pub fn char_to_byte(&self, index: usize) -> usize {
        self.rope.char_to_byte(index.min(self.len()))
    }

    /// Character index of a byte offset. A byte inside a character rounds
    /// down to that character, so plugin offsets never panic.
    pub fn byte_to_char(&self, byte: usize) -> usize {
        self.rope.byte_to_char(byte.min(self.len_bytes()))
    }

    /// Characters in the longest line. Computed once per edit, then cached.
    pub fn longest_line(&self) -> usize {
        *self.longest.get_or_init(|| {
            (0..self.line_count())
                .map(|line| self.line_len(line))
                .max()
                .unwrap_or(0)
        })
    }

    /// Number of lines. An empty buffer and a trailing `\n` both count a last, empty line.
    pub fn line_count(&self) -> usize {
        self.rope.len_lines()
    }

    /// 1-based line and column of the caret, for the status bar.
    pub fn line_col(&self) -> (usize, usize) {
        let line = self.rope.char_to_line(self.cursor);
        (line + 1, self.cursor - self.rope.line_to_char(line) + 1)
    }

    /// Selection as `(start, end)` character indexes. Equal ends means a caret only.
    pub fn selection(&self) -> (usize, usize) {
        match self.anchor {
            Some(anchor) => (anchor.min(self.cursor), anchor.max(self.cursor)),
            None => (self.cursor, self.cursor),
        }
    }

    /// Selected characters, or `None` when the selection is empty.
    /// `Option` is the empty case; the `String` is owned by the caller.
    pub fn selected_text(&self) -> Option<String> {
        let (start, end) = self.selection();
        if start == end {
            None
        } else {
            Some(self.rope.slice(start..end).to_string())
        }
    }

    /// `true` after Insert: typed characters replace the one under the caret.
    pub fn overwrite(&self) -> bool {
        self.overwrite
    }

    /// Flips insert and overwrite. A selection still replaces the whole range.
    pub fn toggle_overwrite(&mut self) {
        self.overwrite = !self.overwrite;
    }

    /// Inserts `text` at the caret, replacing a selection if there is one.
    /// In overwrite mode, characters cover the ones under the caret and stop at a newline.
    /// The undo stack stores its own copy of `text`.
    pub fn insert(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let (start, end) = self.selection();
        if start != end || !self.overwrite || text.contains('\n') {
            self.edit(start, end, text);
            return;
        }
        let mut replace = 0;
        let typed = text.chars().count();
        for ch in self.rope.chars_at(start) {
            if ch == '\n' || replace == typed {
                break;
            }
            replace += 1;
        }
        self.edit(start, start + replace, text);
    }

    /// Replaces the selection with `text` as one undo step. Unlike
    /// [`Self::insert`], an empty `text` deletes the selection.
    pub fn replace_selection(&mut self, text: &str) {
        let (start, end) = self.selection();
        if start == end && text.is_empty() {
            return;
        }
        self.edit(start, end, text);
    }

    /// Replaces every byte range of [`Self::text_ref`] in `ranges` with
    /// `with`, as one undo step. The caret keeps its place in the text
    /// around it. Returns how many ranges were replaced.
    ///
    /// `ranges` must be sorted and must not overlap (`match_ranges` output).
    pub fn replace_byte_ranges(&mut self, ranges: &[(usize, usize)], with: &str) -> usize {
        if ranges.is_empty() {
            return 0;
        }
        let caret = crate::text::shift_offset(self.char_to_byte(self.cursor), ranges, with);
        let new_text = crate::text::replace_ranges(self.text_ref(), ranges, with);
        let cursor = crate::text::byte_to_char(&new_text, caret);
        self.replace_document(new_text, cursor, None);
        ranges.len()
    }

    /// Applies several edits at once, as one undo step: `(start, end, text)`
    /// byte ranges of [`Self::text_ref`], not overlapping. The caret goes to
    /// the end of edit `caret_after` (an index into `edits`).
    ///
    /// Used by completion: the word itself and, say, a `use` line the
    /// server adds at the top of the file.
    /// Replaces bytes `from..to` with `text` as one undo step. Nothing is
    /// selected before or after, so undo leaves no selection either.
    pub fn replace_bytes(&mut self, from: usize, to: usize, text: &str) {
        self.extra.clear();
        self.anchor = None;
        let (start, end) = (self.byte_to_char(from), self.byte_to_char(to));
        self.edit(start, end, text);
    }

    pub fn apply_edits(&mut self, edits: &[(usize, usize, String)], caret_after: usize) {
        let Some(main) = edits.get(caret_after) else {
            return;
        };
        if edits.len() == 1 {
            let (start, end) = (self.byte_to_char(main.0), self.byte_to_char(main.1));
            self.select_range(start, end);
            self.replace_selection(&main.2);
            return;
        }
        let mut sorted: Vec<&(usize, usize, String)> = edits.iter().collect();
        sorted.sort_by_key(|edit| edit.0);
        let old = self.text_ref();
        let mut new_text = String::with_capacity(old.len() + 64);
        let mut at = 0;
        let mut caret = 0;
        for edit in sorted {
            let (start, end) = (edit.0.clamp(at, old.len()), edit.1.clamp(at, old.len()));
            new_text.push_str(&old[at..start]);
            new_text.push_str(&edit.2);
            if std::ptr::eq(edit, main) {
                caret = new_text.len();
            }
            at = end.max(start);
        }
        new_text.push_str(&old[at..]);
        let cursor = crate::text::byte_to_char(&new_text, caret);
        self.replace_document(new_text, cursor, None);
    }

    /// Deletes the selection, or one character before the caret.
    pub fn backspace(&mut self) {
        let (start, end) = self.selection();
        if start != end {
            self.edit(start, end, "");
        } else if self.cursor > 0 {
            self.edit(self.cursor - 1, self.cursor, "");
        }
    }

    /// Deletes the selection, or one character after the caret.
    pub fn delete_forward(&mut self) {
        let (start, end) = self.selection();
        if start != end {
            self.edit(start, end, "");
        } else if self.cursor < self.len() {
            self.edit(self.cursor, self.cursor + 1, "");
        }
    }

    /// Undoes one recorded edit. `true` when a change was applied.
    pub fn undo(&mut self) -> bool {
        let Some(change) = self.undo_stack.pop() else {
            return false;
        };
        self.extra.clear();
        self.apply_inverse(&change);
        self.redo_stack.push(change);
        self.generation += 1;
        self.dirty = true;
        true
    }

    /// Replays an undone edit. `true` when a change was applied.
    pub fn redo(&mut self) -> bool {
        let Some(change) = self.redo_stack.pop() else {
            return false;
        };
        self.extra.clear();
        self.apply_forward(&change);
        self.undo_stack.push(change);
        self.generation += 1;
        self.dirty = true;
        true
    }

    /// Moves the caret. `extend` keeps the anchor so Shift+arrow can select.
    pub fn move_caret(&mut self, motion: Motion, extend: bool) {
        let len = self.len();
        let line = self.rope.char_to_line(self.cursor);
        let line_start = self.rope.line_to_char(line);
        let vertical = matches!(motion, Motion::Up | Motion::Down);
        if vertical && self.goal_col.is_none() {
            self.goal_col = Some(self.cursor - line_start);
        }
        let goal = self.goal_col.unwrap_or(0);
        let target = match motion {
            Motion::Left => self.cursor.saturating_sub(1),
            Motion::Right => (self.cursor + 1).min(len),
            Motion::Home => line_start,
            Motion::End => line_start + self.line_len(line),
            Motion::BufferStart => 0,
            Motion::BufferEnd => len,
            Motion::Up => self.index_at(line.saturating_sub(1), goal),
            // Down from the last line lands at the end of the buffer.
            Motion::Down => self.index_at(line + 1, goal),
        };
        if !vertical {
            self.goal_col = None;
        }
        self.place(target, extend);
    }

    /// Puts the caret at `index`. `extend` selects from the current anchor.
    pub fn set_cursor(&mut self, index: usize, extend: bool) {
        self.extra.clear();
        self.goal_col = None;
        self.place(index, extend);
    }

    /// Starts a drag selection: anchor and caret both land on `index`.
    pub fn begin_selection(&mut self, index: usize) {
        self.extra.clear();
        let index = index.min(self.len());
        self.goal_col = None;
        self.anchor = Some(index);
        self.cursor = index;
    }

    /// Selects the whole buffer.
    pub fn select_all(&mut self) {
        self.extra.clear();
        let len = self.len();
        self.goal_col = None;
        self.anchor = Some(0);
        self.cursor = len;
    }

    /// Toggles a line comment on the caret line, or on each selected line.
    ///
    /// `prefix` is borrowed: the buffer copies only the characters it inserts.
    /// An empty `suffix` is a `//` comment. HTML passes `-->` as the suffix.
    /// A line that already starts with the token is uncommented. One call is
    /// one undo step, so Ctrl+Z restores every toggled line together.
    pub fn toggle_line_comments(&mut self, prefix: &str, suffix: &str) {
        if prefix.is_empty() {
            return;
        }
        let text = self.text_ref();
        let lines = split_lines(text);
        if lines.is_empty() {
            return;
        }
        let (sel_start, sel_end) = self.selection();
        let range = selected_line_range(&lines, sel_start, sel_end);
        let mut new_lines = lines.clone();
        let mut deltas = vec![(0isize, 0isize); lines.len()];
        for index in range {
            let (new_line, prefix_delta, suffix_delta) = toggle_one(&lines[index], prefix, suffix);
            new_lines[index] = new_line;
            deltas[index] = (prefix_delta, suffix_delta);
        }
        let new_text = new_lines.join("\n");
        if new_text.as_str() == text {
            return;
        }
        let new_cursor = map_index(self.cursor, &lines, &deltas);
        let new_anchor = self
            .anchor
            .map(|anchor| map_index(anchor, &lines, &deltas))
            .filter(|anchor| *anchor != new_cursor);
        self.replace_document(new_text, new_cursor, new_anchor);
    }

    /// Tab over a selection, as PhpStorm: every selected line moves one
    /// level right (blank lines stay empty), the selection moves with them.
    /// A tab-indented block gets a tab, any other four spaces.
    pub fn indent_lines(&mut self) {
        self.shift_lines(true);
    }

    /// Shift+Tab: the selected lines, or the caret's line, move one level
    /// left — a tab, or up to four spaces.
    pub fn outdent_lines(&mut self) {
        self.shift_lines(false);
    }

    fn shift_lines(&mut self, right: bool) {
        let text = self.text_ref();
        let lines = split_lines(text);
        let (sel_start, sel_end) = self.selection();
        let range = selected_line_range(&lines, sel_start, sel_end);
        let lead = |line: &str| {
            line.chars()
                .take_while(|ch| *ch == ' ' || *ch == '\t')
                .collect::<String>()
        };
        let tabs = lines[range.clone()]
            .iter()
            .any(|line| lead(line).starts_with('\t'));
        let unit = if tabs { "\t" } else { "    " };
        let mut new_lines = lines.clone();
        // Characters added (+) or taken (-) at the start of each line.
        let mut deltas = vec![0isize; lines.len()];
        for index in range {
            let line = &lines[index];
            if right {
                if !line.trim().is_empty() {
                    new_lines[index] = format!("{unit}{line}");
                    deltas[index] = unit.chars().count() as isize;
                }
            } else {
                let indent = lead(line);
                let take = if indent.starts_with('\t') {
                    1
                } else {
                    indent.chars().take_while(|ch| *ch == ' ').count().min(4)
                };
                new_lines[index] = line.chars().skip(take).collect();
                deltas[index] = -(take as isize);
            }
        }
        let new_text = new_lines.join("\n");
        if new_text.as_str() == text {
            return;
        }
        // A position at a line's very start stays there when text is added
        // in front, so a whole-line selection keeps covering whole lines.
        let map = |index: usize| {
            let starts = line_starts(&lines);
            let line = line_at(&starts, &lines, index);
            let col = (index - starts[line]) as isize;
            let delta = deltas[line];
            let col = if delta > 0 && col == 0 {
                0
            } else {
                (col + delta).max(0)
            } as usize;
            let new_start: usize = new_lines[..line]
                .iter()
                .map(|line| line.chars().count() + 1)
                .sum();
            new_start + col.min(new_lines[line].chars().count())
        };
        let new_cursor = map(self.cursor);
        let new_anchor = self.anchor.map(map).filter(|anchor| *anchor != new_cursor);
        self.replace_document(new_text, new_cursor, new_anchor);
    }

    /// Selects the character range `[start, end)` and parks the caret at `end`.
    ///
    /// Indexes count characters, not bytes. The caret is at the end so the
    /// editor can scroll that match into view.
    pub fn select_range(&mut self, start: usize, end: usize) {
        self.extra.clear();
        let len = self.len();
        let start = start.min(len);
        let end = end.min(len).max(start);
        self.goal_col = None;
        self.anchor = if start == end { None } else { Some(start) };
        self.cursor = end;
    }

    /// Replaces the whole document and records one undo step.
    ///
    /// `new_text` becomes the flat cache, so the next frame does not rebuild it.
    pub(super) fn replace_document(
        &mut self,
        new_text: String,
        cursor: usize,
        anchor: Option<usize>,
    ) {
        let cursor_before = self.cursor;
        let anchor_before = self.anchor;
        let removed = self.text();
        self.rope = Rope::from_str(&new_text);
        self.invalidate();
        self.cursor = cursor.min(self.len());
        self.anchor = anchor.map(|index| index.min(self.len()));
        self.goal_col = None;
        self.clamp_breakpoints();
        self.push_change(Change {
            at: 0,
            removed,
            inserted: new_text,
            cursor_before,
            anchor_before,
            cursor_after: self.cursor,
        });
        self.generation += 1;
        self.dirty = true;
    }

    /// Inserts at a character index (clamped) and drops the flat cache.
    fn insert_at(&mut self, index: usize, text: &str) {
        let index = index.min(self.len());
        // Filling an empty document (undo of a whole-text change) keeps the
        // breakpoints where they were.
        if !self.breakpoints.is_empty() && self.len() > 0 {
            let line = self.rope.char_to_line(index);
            let col = index - self.rope.line_to_char(line);
            let count = text.matches('\n').count();
            super::breakpoints::after_insert(&mut self.breakpoints, line, col, count);
        }
        self.invalidate();
        self.rope.insert(index, text);
    }

    /// Removes `[start, end)` (clamped) and returns what was there.
    fn remove(&mut self, start: usize, end: usize) -> String {
        let len = self.len();
        let start = start.min(len);
        let end = end.min(len).max(start);
        let removed = self.rope.slice(start..end).to_string();
        // Clearing the whole document (the first half of a whole-text
        // change) keeps the breakpoints for the text that comes back.
        if !self.breakpoints.is_empty() && !(start == 0 && end == len) {
            let place = |index: usize| {
                let line = self.rope.char_to_line(index);
                (line, index - self.rope.line_to_char(line))
            };
            let (from, to) = (place(start), place(end));
            super::breakpoints::after_remove(&mut self.breakpoints, from, to);
        }
        self.invalidate();
        self.rope.remove(start..end);
        removed
    }

    /// Drops the caches derived from the text. Every edit calls this.
    fn invalidate(&mut self) {
        self.flat = OnceCell::new();
        self.longest = OnceCell::new();
    }

    /// Characters on `line`, not counting its `\n`.
    pub fn line_len(&self, line: usize) -> usize {
        let slice = self.rope.line(line);
        let len = slice.len_chars();
        if len > 0 && slice.char(len - 1) == '\n' {
            len - 1
        } else {
            len
        }
    }

    /// Index of column `col` on `line`, clamped to the line's end.
    /// A line past the last one is the end of the buffer.
    fn index_at(&self, line: usize, col: usize) -> usize {
        if line >= self.line_count() {
            return self.len();
        }
        self.rope.line_to_char(line) + col.min(self.line_len(line))
    }

    fn place(&mut self, index: usize, extend: bool) {
        let index = index.min(self.len());
        if extend {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
        } else {
            self.anchor = None;
        }
        self.cursor = index;
    }

    fn edit(&mut self, start: usize, end: usize, inserted: &str) {
        let cursor_before = self.cursor;
        let anchor_before = self.anchor;
        let removed = if start == end {
            String::new()
        } else {
            self.remove(start, end)
        };
        self.insert_at(start, inserted);
        self.clamp_breakpoints();
        let cursor_after = start + inserted.chars().count();
        self.cursor = cursor_after;
        self.anchor = None;
        self.goal_col = None;
        self.push_change(Change {
            at: start,
            removed,
            inserted: inserted.to_string(),
            cursor_before,
            anchor_before,
            cursor_after,
        });
        self.generation += 1;
        self.dirty = true;
    }

    fn push_change(&mut self, change: Change) {
        self.redo_stack.clear();
        let single_char = change.removed.is_empty()
            && !change.inserted.contains('\n')
            && change.inserted.chars().count() == 1;
        if single_char {
            if let Some(last) = self.undo_stack.last_mut() {
                let adjacent = last.removed.is_empty()
                    && !last.inserted.contains('\n')
                    && last.at + last.inserted.chars().count() == change.at
                    && last.cursor_after == change.cursor_before;
                if adjacent {
                    last.inserted.push_str(&change.inserted);
                    last.cursor_after = change.cursor_after;
                    return;
                }
            }
        }
        self.undo_stack.push(change);
    }

    fn apply_inverse(&mut self, change: &Change) {
        let inserted_len = change.inserted.chars().count();
        if inserted_len > 0 {
            self.remove(change.at, change.at + inserted_len);
        }
        if !change.removed.is_empty() {
            self.insert_at(change.at, &change.removed);
        }
        self.clamp_breakpoints();
        self.cursor = change.cursor_before.min(self.len());
        self.anchor = change.anchor_before;
        self.goal_col = None;
    }

    fn apply_forward(&mut self, change: &Change) {
        let removed_len = change.removed.chars().count();
        if removed_len > 0 {
            self.remove(change.at, change.at + removed_len);
        }
        if !change.inserted.is_empty() {
            self.insert_at(change.at, &change.inserted);
        }
        self.clamp_breakpoints();
        self.cursor = change.cursor_after.min(self.len());
        self.anchor = None;
        self.goal_col = None;
    }
}

impl Default for Buffer {
    fn default() -> Self {
        Self::new()
    }
}

fn split_lines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for ch in text.chars() {
        if ch == '\n' {
            lines.push(std::mem::take(&mut current));
        } else {
            current.push(ch);
        }
    }
    lines.push(current);
    lines
}

fn line_starts(lines: &[String]) -> Vec<usize> {
    let mut starts = Vec::with_capacity(lines.len());
    let mut at = 0;
    for line in lines {
        starts.push(at);
        at += line.chars().count() + 1;
    }
    starts
}

fn line_at(starts: &[usize], lines: &[String], index: usize) -> usize {
    let mut found = 0;
    for (i, start) in starts.iter().enumerate() {
        let end = start + lines[i].chars().count();
        if index < *start {
            break;
        }
        if index <= end {
            found = i;
        }
    }
    found
}

/// Lines touched by the caret or the selection.
///
/// A selection that ends at column 0 does not include that next line.
/// Character indexes, same unit as the rope.
fn selected_line_range(
    lines: &[String],
    start: usize,
    end: usize,
) -> std::ops::RangeInclusive<usize> {
    let starts = line_starts(lines);
    let first = line_at(&starts, lines, start);
    let mut last = line_at(&starts, lines, end);
    if end > start && last > first && end == starts[last] {
        last -= 1;
    }
    first..=last
}

fn toggle_one(line: &str, prefix: &str, suffix: &str) -> (String, isize, isize) {
    let indent_n = line
        .chars()
        .take_while(|ch| *ch == ' ' || *ch == '\t')
        .count();
    let indent: String = line.chars().take(indent_n).collect();
    let rest: String = line.chars().skip(indent_n).collect();
    if let Some((body, prefix_removed, suffix_removed)) = uncomment_rest(&rest, prefix, suffix) {
        (
            format!("{indent}{body}"),
            -(prefix_removed as isize),
            -(suffix_removed as isize),
        )
    } else {
        let (body, prefix_added, suffix_added) = comment_rest(&rest, prefix, suffix);
        (
            format!("{indent}{body}"),
            prefix_added as isize,
            suffix_added as isize,
        )
    }
}

fn comment_rest(rest: &str, prefix: &str, suffix: &str) -> (String, usize, usize) {
    if suffix.is_empty() {
        if rest.is_empty() {
            (prefix.to_string(), prefix.chars().count(), 0)
        } else {
            let added = format!("{prefix} ");
            let count = added.chars().count();
            (format!("{added}{rest}"), count, 0)
        }
    } else if rest.is_empty() {
        let added = format!("{prefix} ");
        (
            format!("{added}{suffix}"),
            added.chars().count(),
            suffix.chars().count(),
        )
    } else {
        let added = format!("{prefix} ");
        let tail = format!(" {suffix}");
        (
            format!("{added}{rest}{tail}"),
            added.chars().count(),
            tail.chars().count(),
        )
    }
}

fn uncomment_rest(rest: &str, prefix: &str, suffix: &str) -> Option<(String, usize, usize)> {
    let mut body = rest.strip_prefix(prefix)?.to_string();
    if !suffix.is_empty() {
        body = body.strip_suffix(suffix)?.to_string();
    }
    let mut prefix_removed = prefix.chars().count();
    let mut suffix_removed = suffix.chars().count();
    if body.starts_with(' ') {
        body.remove(0);
        prefix_removed += 1;
    }
    if !suffix.is_empty() && body.ends_with(' ') {
        body.pop();
        suffix_removed += 1;
    }
    Some((body, prefix_removed, suffix_removed))
}

fn map_index(index: usize, lines: &[String], deltas: &[(isize, isize)]) -> usize {
    let mut at = 0;
    for (i, line) in lines.iter().enumerate() {
        let len = line.chars().count();
        let line_end = at + len;
        if index <= line_end || i + 1 == lines.len() {
            let col = index.saturating_sub(at).min(len);
            let (prefix_delta, suffix_delta) = deltas[i];
            return new_line_start(i, lines, deltas)
                + shift_col(col, line, prefix_delta, suffix_delta);
        }
        at = line_end + 1;
    }
    at
}

fn new_line_start(index: usize, lines: &[String], deltas: &[(isize, isize)]) -> usize {
    let mut at = 0;
    for (i, line) in lines.iter().enumerate().take(index) {
        let (prefix_delta, suffix_delta) = deltas[i];
        let new_len = line.chars().count() as isize + prefix_delta + suffix_delta;
        at += new_len.max(0) as usize + 1;
    }
    at
}

fn shift_col(col: usize, line: &str, prefix_delta: isize, suffix_delta: isize) -> usize {
    let old_len = line.chars().count();
    let col = col.min(old_len);
    let indent = line
        .chars()
        .take_while(|ch| *ch == ' ' || *ch == '\t')
        .count();
    let shifted = if col < indent {
        col as isize
    } else {
        col as isize + prefix_delta
    };
    let new_len = old_len as isize + prefix_delta + suffix_delta;
    shifted.max(0).min(new_len.max(0)) as usize
}

#[cfg(test)]
mod edit_tests {
    use super::Buffer;

    #[test]
    fn tab_moves_selected_lines_and_shift_tab_back() {
        let mut buffer = Buffer::open("a.php".into(), "if (x) {\na();\n\nb();\n}\n".into());
        // Lines 1..=3 selected from their start, as a mouse drag makes it.
        let start = buffer.line_start(1);
        let end = buffer.line_start(4);
        buffer.select_range(start, end);
        buffer.indent_lines();
        assert_eq!(buffer.text(), "if (x) {\n    a();\n\n    b();\n}\n");
        assert_eq!(
            buffer.selection(),
            (buffer.line_start(1), buffer.line_start(4))
        );
        assert_eq!(buffer.selected_text().unwrap(), "    a();\n\n    b();\n");
        buffer.indent_lines();
        assert_eq!(buffer.text(), "if (x) {\n        a();\n\n        b();\n}\n");
        buffer.outdent_lines();
        buffer.outdent_lines();
        buffer.outdent_lines(); // nothing left to take
        assert_eq!(buffer.text(), "if (x) {\na();\n\nb();\n}\n");
        assert!(buffer.undo());
        assert_eq!(
            buffer.text(),
            "if (x) {\n    a();\n\n    b();\n}\n",
            "one undo step each"
        );
    }

    #[test]
    fn shift_tab_without_selection_and_tab_files() {
        let mut buffer = Buffer::open("a.go".into(), "func f() {\n\t\tx()\n}".into());
        let line = buffer.line_start(1);
        buffer.set_cursor(line + 3, false); // on the x
        buffer.outdent_lines();
        assert_eq!(buffer.text(), "func f() {\n\tx()\n}");
        assert_eq!(buffer.cursor(), line + 2, "the caret stays on the x");
        buffer.select_range(line, line + 4);
        buffer.indent_lines();
        assert_eq!(
            buffer.text(),
            "func f() {\n\t\tx()\n}",
            "a tab file gets a tab"
        );
        // Two spaces come off whole; a partial selection inside one line
        // moves its line too.
        let mut buffer = Buffer::open("a.js".into(), "  a\nb".into());
        buffer.select_range(1, 2);
        buffer.outdent_lines();
        assert_eq!(buffer.text(), "a\nb");
    }

    #[test]
    fn breakpoints_follow_edits_undo_and_reloads() {
        let mut buffer = Buffer::open("a.php".into(), "a\nb\nc\nd\ne\n".into());
        assert!(buffer.toggle_breakpoint(3));
        let points = |buffer: &Buffer| buffer.breakpoints().iter().copied().collect::<Vec<_>>();
        // Enter at the end of line 0: the point moves down with "d".
        buffer.set_cursor(1, false);
        buffer.insert("\n");
        assert_eq!(points(&buffer), [4]);
        buffer.undo();
        assert_eq!(points(&buffer), [3]);
        // Undo of a whole-text change keeps the point: the text comes back.
        buffer.select_all();
        buffer.insert("1\n2\n3\n4\n5\n");
        buffer.undo();
        assert_eq!(points(&buffer), [3]);
        // A replace with fewer lines drops the points past the end.
        buffer.select_all();
        buffer.insert("x\n");
        assert!(points(&buffer).is_empty());
        // Toggling, and lines past the end are refused.
        buffer.undo();
        assert!(buffer.toggle_breakpoint(3));
        assert!(!buffer.toggle_breakpoint(3));
        assert!(!buffer.toggle_breakpoint(99));
        buffer.set_breakpoints([1, 50]);
        assert_eq!(points(&buffer), [1]);
        buffer.set_text("only\n");
        assert!(points(&buffer).iter().all(|&line| line < 2));
    }

    #[test]
    fn several_edits_apply_at_once_and_undo_together() {
        let mut buffer = Buffer::open("a.php".into(), "<?php\n$u = new Us".into());
        let end = buffer.len_bytes();
        let edits = vec![
            (end - 2, end, "User()".to_string()),
            (6, 6, "use App\\User;\n".to_string()),
        ];
        buffer.apply_edits(&edits, 0);
        assert_eq!(buffer.text(), "<?php\nuse App\\User;\n$u = new User()");
        assert_eq!(buffer.cursor(), buffer.len());
        buffer.undo();
        assert_eq!(buffer.text(), "<?php\n$u = new Us");
    }

    #[test]
    fn one_edit_replaces_the_word() {
        let mut buffer = Buffer::open("a.py".into(), "pri".into());
        buffer.set_cursor(3, false);
        buffer.apply_edits(&[(0, 3, "print".to_string())], 0);
        assert_eq!((buffer.text().as_str(), buffer.cursor()), ("print", 5));
    }
}

#[cfg(test)]
mod tests {
    use super::{Buffer, Motion};

    #[test]
    fn typed_characters_undo_as_one_group() {
        let mut buffer = Buffer::new();
        buffer.insert("a");
        buffer.insert("b");
        buffer.insert("c");
        assert!(buffer.undo());
        assert_eq!(buffer.text(), "");
        assert!(!buffer.undo());
    }

    #[test]
    fn newline_breaks_the_undo_group() {
        let mut buffer = Buffer::new();
        buffer.insert("a");
        buffer.insert("\n");
        buffer.insert("b");
        assert!(buffer.undo());
        assert_eq!(buffer.text(), "a\n");
        assert!(buffer.undo());
        assert_eq!(buffer.text(), "a");
        assert!(buffer.undo());
        assert_eq!(buffer.text(), "");
    }

    #[test]
    fn redo_restores_text_and_a_second_edit_drops_redo() {
        let mut buffer = Buffer::new();
        buffer.insert("hi");
        assert!(buffer.undo());
        assert_eq!(buffer.text(), "");
        assert!(buffer.redo());
        assert_eq!(buffer.text(), "hi");
        buffer.insert("!");
        assert!(!buffer.redo());
        assert_eq!(buffer.text(), "hi!");
    }

    #[test]
    fn selection_replace_undoes_to_the_old_text() {
        let mut buffer = Buffer::new();
        buffer.insert("abcd");
        buffer.set_cursor(1, false);
        buffer.set_cursor(3, true);
        assert_eq!(buffer.selected_text().as_deref(), Some("bc"));
        buffer.insert("X");
        assert_eq!(buffer.text(), "aXd");
        assert!(buffer.undo());
        assert_eq!(buffer.text(), "abcd");
        assert_eq!(buffer.cursor(), 3);
    }

    #[test]
    fn arrows_and_home_end_stay_on_the_line() {
        let mut buffer = Buffer::new();
        buffer.insert("ab\ncd");
        buffer.move_caret(Motion::BufferStart, false);
        buffer.move_caret(Motion::Right, false);
        buffer.move_caret(Motion::End, false);
        assert_eq!(buffer.cursor(), 2);
        buffer.move_caret(Motion::Down, false);
        buffer.move_caret(Motion::BufferEnd, false);
        assert_eq!(buffer.text().chars().count(), buffer.cursor());
    }

    #[test]
    fn overwrite_replaces_the_character_under_the_caret() {
        let mut buffer = Buffer::new();
        buffer.insert("ab\nc");
        buffer.set_cursor(0, false);
        buffer.toggle_overwrite();
        assert!(buffer.overwrite());
        buffer.insert("X");
        assert_eq!(buffer.text(), "Xb\nc");
        buffer.set_cursor(1, false);
        buffer.insert("YZ");
        assert_eq!(buffer.text(), "XYZ\nc");
        buffer.insert("\n");
        assert_eq!(buffer.text(), "XYZ\n\nc");
    }

    #[test]
    fn slash_comment_toggles_the_caret_line() {
        let mut buffer = Buffer::new();
        buffer.insert("    echo 1;");
        buffer.toggle_line_comments("//", "");
        assert_eq!(buffer.text(), "    // echo 1;");
        buffer.toggle_line_comments("//", "");
        assert_eq!(buffer.text(), "    echo 1;");
    }

    #[test]
    fn blade_comment_wraps_each_selected_line() {
        let mut buffer = Buffer::new();
        buffer.insert("    <p>\nkeep");
        buffer.set_cursor(0, false);
        buffer.set_cursor(buffer.text().chars().count() - 4, true);
        buffer.toggle_line_comments("{{--", "--}}");
        assert_eq!(buffer.text(), "    {{-- <p> --}}\nkeep");
        buffer.set_cursor(0, false);
        buffer.toggle_line_comments("{{--", "--}}");
        assert_eq!(buffer.text(), "    <p>\nkeep");
    }

    #[test]
    fn each_selected_line_toggles_on_its_own() {
        let mut buffer = Buffer::new();
        buffer.insert("// a\nb");
        buffer.select_all();
        buffer.toggle_line_comments("//", "");
        assert_eq!(buffer.text(), "a\n// b");
    }

    #[test]
    fn select_all_keeps_the_newline_after_the_last_line() {
        let mut buffer = Buffer::new();
        buffer.insert("a\nb\n");
        buffer.select_all();
        buffer.toggle_line_comments("//", "");
        assert_eq!(buffer.text(), "// a\n// b\n");
        assert!(buffer.undo());
        assert_eq!(buffer.text(), "a\nb\n");
    }

    #[test]
    fn block_markers_wrap_and_unwrap() {
        let mut buffer = Buffer::new();
        buffer.insert("a");
        buffer.toggle_line_comments("/*", "*/");
        assert_eq!(buffer.text(), "/* a */");
        buffer.toggle_line_comments("/*", "*/");
        assert_eq!(buffer.text(), "a");
        buffer.toggle_line_comments("<!--", "-->");
        assert_eq!(buffer.text(), "<!-- a -->");
        buffer.toggle_line_comments("<!--", "-->");
        assert_eq!(buffer.text(), "a");
    }

    #[test]
    fn empty_prefix_leaves_the_line_alone() {
        let mut buffer = Buffer::new();
        buffer.insert("{}\n");
        let before = buffer.text();
        buffer.toggle_line_comments("", "");
        assert_eq!(buffer.text(), before);
    }

    #[test]
    fn uncomment_accepts_a_marker_without_a_space() {
        let mut buffer = Buffer::new();
        buffer.insert("//echo");
        buffer.toggle_line_comments("//", "");
        assert_eq!(buffer.text(), "echo");
    }
}

#[cfg(test)]
mod rope_tests {
    use super::{Buffer, Motion};

    #[test]
    fn vertical_moves_keep_the_goal_column() {
        let mut buffer = Buffer::new();
        buffer.insert("abcdef\nab\nabcdef");
        buffer.set_cursor(5, false);
        buffer.move_caret(Motion::Down, false);
        assert_eq!(buffer.line_col(), (2, 3));
        buffer.move_caret(Motion::Down, false);
        assert_eq!(buffer.line_col(), (3, 6));
        buffer.move_caret(Motion::Down, false);
        assert_eq!(buffer.cursor(), buffer.len());
        buffer.move_caret(Motion::BufferStart, false);
        buffer.move_caret(Motion::Up, false);
        assert_eq!(buffer.cursor(), 0);
    }

    #[test]
    fn home_and_end_ignore_the_newline() {
        let mut buffer = Buffer::new();
        buffer.insert("ab\ncd\n");
        buffer.set_cursor(4, false);
        buffer.move_caret(Motion::End, false);
        assert_eq!(buffer.cursor(), 5);
        buffer.move_caret(Motion::Home, false);
        assert_eq!(buffer.cursor(), 3);
    }

    #[test]
    fn cached_text_follows_every_edit() {
        let mut buffer = Buffer::new();
        buffer.insert("a你b");
        assert_eq!(buffer.text_ref(), "a你b");
        buffer.backspace();
        assert_eq!(buffer.text_ref(), "a你");
        buffer.undo();
        assert_eq!(buffer.text_ref(), "a你b");
        buffer.undo();
        assert_eq!(buffer.text_ref(), "");
        buffer.redo();
        assert_eq!(buffer.text_ref(), "a你b");
        assert_eq!(buffer.len_bytes(), "a你b".len());
        assert_eq!(buffer.line_count(), 1);
    }

    #[test]
    fn line_helpers_agree_with_the_text() {
        let mut buffer = Buffer::new();
        buffer.insert("ab\nв你x\n\nlong line");
        let text = buffer.text();
        assert_eq!(buffer.line_count(), 4);
        assert_eq!(buffer.line_bytes(1), (3, 3 + "в你x".len()));
        let (start, end) = buffer.line_bytes(3);
        assert_eq!(&text[start..end], "long line");
        assert_eq!(buffer.line_bytes(2).0, buffer.line_bytes(2).1);
        assert_eq!(buffer.line_start(1), 3);
        assert_eq!(buffer.line_of(4), 1);
        assert_eq!(buffer.line_start(99), buffer.len());
        assert_eq!(buffer.byte_to_char(buffer.char_to_byte(5)), 5);
        // Byte 4 is inside 'в' (bytes 3..5): rounds down to its char.
        assert_eq!(buffer.byte_to_char(4), 3);
        assert_eq!(buffer.longest_line(), 9);
        buffer.set_cursor(buffer.len(), false);
        buffer.insert(" and more");
        assert_eq!(buffer.longest_line(), 18);
    }

    #[test]
    fn replacing_ranges_is_one_undo_step_and_keeps_the_caret() {
        let mut buffer = Buffer::new();
        buffer.insert("$a = $a + 1;");
        buffer.set_cursor(8, false); // before "+"
        let count = buffer.replace_byte_ranges(&[(0, 2), (5, 7)], "$sum");
        assert_eq!(count, 2);
        assert_eq!(buffer.text(), "$sum = $sum + 1;");
        assert_eq!(buffer.cursor(), 12);
        buffer.undo();
        assert_eq!(buffer.text(), "$a = $a + 1;");
        assert_eq!(buffer.replace_byte_ranges(&[], "x"), 0);

        buffer.select_range(0, 2);
        buffer.replace_selection("");
        assert_eq!(buffer.text(), " = $a + 1;");
    }
}
