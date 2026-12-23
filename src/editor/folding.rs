//! Code folding: which blocks can be collapsed, which are, and how the
//! remaining lines map to rows on screen.
//!
//! A block is found two ways, so it works for any language without a
//! grammar query:
//! - brackets `{ }`, `[ ]`, `( )` that open on one line and close on a
//!   later one (strings and `//`, `#`, `/* */` comments skipped). The lines
//!   between them fold; the closing line stays, as in VS Code;
//! - a line ending in `:` followed by deeper-indented lines (Python, YAML).
//!   The indented lines fold.

use super::Buffer;

/// One foldable block. Lines are 0-based; `start` stays visible, and
/// `from..=to` is what a fold hides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub start: usize,
    pub from: usize,
    pub to: usize,
}

/// Foldable blocks of one file and the ones that are folded.
#[derive(Default)]
pub struct Folding {
    regions: Vec<Region>,
    /// Edit count of the buffer the regions were found in.
    generation: Option<u64>,
    line_count: usize,
    /// Folded blocks by start line, with that line's text, so a fold can
    /// follow its block when lines above it are added or removed.
    folded: Vec<(usize, String)>,
    /// Hidden line ranges, merged and sorted: what the screen skips.
    hidden: Vec<(usize, usize)>,
}

impl Folding {
    /// Finds the blocks again after an edit and moves folds with them.
    pub fn refresh(&mut self, buffer: &Buffer) {
        if self.generation == Some(buffer.generation()) {
            return;
        }
        self.generation = Some(buffer.generation());
        self.regions = find_regions(buffer.text_ref());
        let shift = buffer.line_count() as isize - self.line_count as isize;
        self.line_count = buffer.line_count();
        if self.folded.is_empty() {
            return;
        }
        let lines: Vec<&str> = buffer.text_ref().split('\n').collect();
        let old = std::mem::take(&mut self.folded);
        for (line, text) in old {
            // Same line, or moved by the number of lines added above.
            let moved = (line as isize + shift).max(0) as usize;
            let found = [line, moved].into_iter().find(|&at| {
                lines.get(at).is_some_and(|now| *now == text)
                    && self.regions.iter().any(|region| region.start == at)
            });
            if let Some(at) = found {
                if !self.folded.iter().any(|(folded, _)| *folded == at) {
                    self.folded.push((at, text));
                }
            }
        }
        self.rebuild_hidden();
    }

    pub fn regions(&self) -> &[Region] {
        &self.regions
    }

    pub fn is_folded(&self, start: usize) -> bool {
        self.folded.iter().any(|(line, _)| *line == start)
    }

    /// Folds or unfolds the block that starts on `start`.
    pub fn toggle(&mut self, buffer: &Buffer, start: usize) {
        if self.is_folded(start) {
            self.folded.retain(|(line, _)| *line != start);
        } else if self.regions.iter().any(|region| region.start == start) {
            self.folded.push((start, line_text(buffer, start)));
        }
        self.rebuild_hidden();
    }

    /// The innermost block around `line` (its start line included).
    pub fn region_at(&self, line: usize) -> Option<Region> {
        self.regions
            .iter()
            .filter(|region| region.start <= line && line <= region.to)
            .min_by_key(|region| region.to - region.start)
            .copied()
    }

    /// Ctrl+−: folds the innermost open block around `line`.
    pub fn fold_at(&mut self, buffer: &Buffer, line: usize) {
        let open = self
            .regions
            .iter()
            .filter(|region| region.start <= line && line <= region.to)
            .filter(|region| !self.is_folded(region.start))
            .min_by_key(|region| region.to - region.start)
            .copied();
        if let Some(region) = open {
            self.folded
                .push((region.start, line_text(buffer, region.start)));
            self.rebuild_hidden();
        }
    }

    /// Ctrl+=: unfolds the block on `line`, or around it.
    pub fn unfold_at(&mut self, line: usize) {
        let folded = self
            .regions
            .iter()
            .filter(|region| region.start <= line && line <= region.to)
            .filter(|region| self.is_folded(region.start))
            .max_by_key(|region| region.start)
            .copied();
        if let Some(region) = folded {
            self.folded.retain(|(start, _)| *start != region.start);
            self.rebuild_hidden();
        }
    }

    pub fn fold_all(&mut self, buffer: &Buffer) {
        self.folded = self
            .regions
            .iter()
            .map(|region| (region.start, line_text(buffer, region.start)))
            .collect();
        self.rebuild_hidden();
    }

    pub fn unfold_all(&mut self) {
        self.folded.clear();
        self.hidden.clear();
    }

    /// Opens every fold that hides `line`: the caret never sits in a
    /// hidden line (a search hit, Go to Line, a problem).
    pub fn reveal(&mut self, line: usize) {
        if !self.is_hidden(line) {
            return;
        }
        let regions = &self.regions;
        self.folded.retain(|(start, _)| {
            !regions
                .iter()
                .any(|region| region.start == *start && region.from <= line && line <= region.to)
        });
        self.rebuild_hidden();
    }

    pub fn is_hidden(&self, line: usize) -> bool {
        self.hidden
            .iter()
            .any(|&(from, to)| from <= line && line <= to)
    }

    /// The screen row of a visible `line` (a hidden one gets its fold's row).
    pub fn row_of(&self, line: usize) -> usize {
        let mut row = line;
        for &(from, to) in &self.hidden {
            if to < line {
                row -= to - from + 1;
            } else if from <= line {
                row -= line - from + 1;
            }
        }
        row
    }

    /// The line shown on screen row `row`.
    pub fn line_at(&self, row: usize) -> usize {
        let mut line = row;
        for &(from, to) in &self.hidden {
            if from <= line {
                line += to - from + 1;
            } else {
                break;
            }
        }
        line
    }

    /// Rows on screen for a file of `line_count` lines.
    pub fn row_count(&self, line_count: usize) -> usize {
        let hidden: usize = self
            .hidden
            .iter()
            .filter(|&&(from, _)| from < line_count)
            .map(|&(from, to)| to.min(line_count - 1) - from + 1)
            .sum();
        line_count - hidden
    }

    /// The next visible line after `line`, down or up.
    #[cfg(test)]
    pub fn step(&self, line: usize, down: bool) -> usize {
        let mut next = line;
        loop {
            next = if down {
                next + 1
            } else {
                next.saturating_sub(1)
            };
            if !self.is_hidden(next) || next == 0 {
                return next;
            }
        }
    }

    fn rebuild_hidden(&mut self) {
        let mut ranges: Vec<(usize, usize)> = self
            .folded
            .iter()
            .filter_map(|(start, _)| self.regions.iter().find(|r| r.start == *start))
            .map(|region| (region.from, region.to))
            .collect();
        ranges.sort();
        let mut merged: Vec<(usize, usize)> = Vec::new();
        for (from, to) in ranges {
            match merged.last_mut() {
                Some(last) if from <= last.1 + 1 => last.1 = last.1.max(to),
                _ => merged.push((from, to)),
            }
        }
        self.hidden = merged;
    }
}

fn line_text(buffer: &Buffer, line: usize) -> String {
    let (from, to) = buffer.line_bytes(line);
    buffer.text_ref()[from..to].to_string()
}

/// Every foldable block in `text`, ordered by start line; one per start
/// line (the outermost).
pub fn find_regions(text: &str) -> Vec<Region> {
    let mut regions = bracket_regions(text);
    regions.extend(indent_regions(text));
    regions.sort_by_key(|region| (region.start, std::cmp::Reverse(region.to)));
    regions.dedup_by_key(|region| region.start);
    regions
}

fn bracket_regions(text: &str) -> Vec<Region> {
    let mut regions = Vec::new();
    let mut stack: Vec<(char, usize)> = Vec::new();
    let mut line = 0;
    let mut chars = text.chars().peekable();
    let mut quote: Option<char> = None;
    let mut block_comment = false;
    while let Some(ch) = chars.next() {
        if ch == '\n' {
            line += 1;
            // A string or `//` comment does not go past the line end.
            quote = None;
            continue;
        }
        if block_comment {
            if ch == '*' && chars.peek() == Some(&'/') {
                chars.next();
                block_comment = false;
            }
            continue;
        }
        if let Some(open) = quote {
            if ch == '\\' {
                chars.next();
            } else if ch == open {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' | '`' => quote = Some(ch),
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                block_comment = true;
            }
            '/' if chars.peek() == Some(&'/') => skip_line(&mut chars),
            // `# note` and `#!` are comments; `#main {` in CSS and `#[attr]` are not.
            '#' if chars
                .peek()
                .is_none_or(|next| matches!(next, ' ' | '\t' | '!' | '\n')) =>
            {
                skip_line(&mut chars)
            }
            '{' | '[' | '(' => stack.push((ch, line)),
            '}' | ']' | ')' => {
                let open = match ch {
                    '}' => '{',
                    ']' => '[',
                    _ => '(',
                };
                if let Some(at) = stack.iter().rposition(|(c, _)| *c == open) {
                    let (_, start) = stack[at];
                    stack.truncate(at);
                    if line >= start + 2 {
                        regions.push(Region {
                            start,
                            from: start + 1,
                            to: line - 1,
                        });
                    }
                }
            }
            _ => {}
        }
    }
    regions
}

/// Skips to the end of the line, leaving the newline to be read.
fn skip_line(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    while chars.peek().is_some_and(|ch| *ch != '\n') {
        chars.next();
    }
}

fn indent_regions(text: &str) -> Vec<Region> {
    let lines: Vec<&str> = text.split('\n').collect();
    let indent = |line: &str| line.len() - line.trim_start().len();
    let mut regions = Vec::new();
    for (start, line) in lines.iter().enumerate() {
        let code = line.trim_end();
        if !code.ends_with(':') || code.trim().is_empty() {
            continue;
        }
        let base = indent(line);
        let mut last = start;
        for (at, next) in lines.iter().enumerate().skip(start + 1) {
            if next.trim().is_empty() {
                continue;
            }
            if indent(next) <= base {
                break;
            }
            last = at;
        }
        if last > start {
            regions.push(Region {
                start,
                from: start + 1,
                to: last,
            });
        }
    }
    regions
}

#[cfg(test)]
mod tests {
    use super::{find_regions, Folding, Region};
    use crate::editor::Buffer;

    fn region(start: usize, to: usize) -> Region {
        Region {
            start,
            from: start + 1,
            to,
        }
    }

    #[test]
    fn brace_blocks_fold_the_lines_inside() {
        let text = "class A {\n    function f() {\n        return 1;\n    }\n}\n";
        assert_eq!(find_regions(text), [region(0, 3), region(1, 2)]);
    }

    #[test]
    fn brackets_in_strings_and_comments_do_not_count() {
        let text = "$a = '{';\n// {\n/* {\n */ $b = [\n  1,\n];";
        assert_eq!(find_regions(text), [region(3, 4)]);
    }

    #[test]
    fn css_ids_are_not_comments() {
        let text = "#main {\n  color: red;\n  margin: 0;\n}\n# note {\n";
        assert_eq!(find_regions(text), [region(0, 2)]);
    }

    #[test]
    fn python_blocks_fold_by_indent() {
        let text = "def f():\n    x = 1\n\n    return x\nprint(f())";
        assert_eq!(find_regions(text), [region(0, 3)]);
    }

    #[test]
    fn rows_skip_folded_lines() {
        let text = "a {\n1\n2\n}\nb {\n3\n}\nc";
        let buffer = Buffer::open("a.js".into(), text.into());
        let mut folding = Folding::default();
        folding.refresh(&buffer);
        folding.toggle(&buffer, 0);
        folding.toggle(&buffer, 4);
        // Lines 1, 2 and 5 are hidden: 8 lines, 5 rows.
        assert_eq!(folding.row_count(8), 5);
        assert_eq!(
            (0..5).map(|row| folding.line_at(row)).collect::<Vec<_>>(),
            [0, 3, 4, 6, 7]
        );
        assert_eq!(folding.row_of(6), 3);
        assert_eq!(folding.step(0, true), 3);
        assert_eq!(folding.step(6, false), 4);
        folding.reveal(5);
        assert!(!folding.is_folded(4));
        assert!(folding.is_folded(0));
    }

    #[test]
    fn a_fold_follows_its_block_when_lines_are_added_above() {
        let mut buffer = Buffer::open("a.js".into(), "x\nf() {\n1\n2\n}".into());
        let mut folding = Folding::default();
        folding.refresh(&buffer);
        folding.toggle(&buffer, 1);
        buffer.set_cursor(0, false);
        buffer.insert("y\n");
        folding.refresh(&buffer);
        assert!(folding.is_folded(2));
        assert!(folding.is_hidden(3));
    }
}
