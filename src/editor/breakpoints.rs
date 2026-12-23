//! Breakpoint lines of a buffer, kept on their code while lines are added
//! and removed above them, as in PhpStorm. The buffer calls these from its
//! two primitive edits, so typing, paste, undo and multi-caret edits all
//! move the breakpoints the same way.

use std::collections::BTreeSet;

/// `count` line breaks were inserted at `line`, column `col`.
///
/// A breakpoint below the line moves down. One on the line itself moves
/// too when the insertion was at its very start: its code went down.
pub fn after_insert(lines: &mut BTreeSet<usize>, line: usize, col: usize, count: usize) {
    if count == 0 || lines.is_empty() {
        return;
    }
    let first_moved = if col == 0 { line } else { line + 1 };
    *lines = lines
        .iter()
        .map(|&at| if at >= first_moved { at + count } else { at })
        .collect();
}

/// The text from (`start_line`, `start_col`) to (`end_line`, `end_col`)
/// was removed.
///
/// Whole removed lines lose their breakpoints. When the removal starts at
/// a line's start and ends at another's start, the lines in between went
/// away and the end line's code moved up to `start_line`, with its
/// breakpoint. Otherwise the lines were joined: the start line keeps its
/// breakpoint and the joined ones lose theirs.
pub fn after_remove(
    lines: &mut BTreeSet<usize>,
    (start_line, start_col): (usize, usize),
    (end_line, end_col): (usize, usize),
) {
    let count = end_line.saturating_sub(start_line);
    if count == 0 || lines.is_empty() {
        return;
    }
    let whole_lines = start_col == 0 && end_col == 0;
    *lines = lines
        .iter()
        .filter_map(|&at| {
            if at < start_line || at > end_line {
                Some(if at > end_line { at - count } else { at })
            } else if whole_lines {
                // Lines start..end were deleted; the end line moved up.
                (at == end_line).then_some(start_line)
            } else {
                // Joined into the start line: only its own breakpoint stays.
                (at == start_line).then_some(at)
            }
        })
        .collect();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(lines: &[usize]) -> BTreeSet<usize> {
        lines.iter().copied().collect()
    }

    #[test]
    fn inserted_lines_push_breakpoints_down() {
        let mut lines = set(&[2, 5]);
        after_insert(&mut lines, 3, 4, 2);
        assert_eq!(lines, set(&[2, 7]));
        // Enter in the middle of the breakpoint's line: it stays.
        after_insert(&mut lines, 2, 3, 1);
        assert_eq!(lines, set(&[2, 8]));
        // Enter at the start of its line: the code, and the point, go down.
        after_insert(&mut lines, 2, 0, 1);
        assert_eq!(lines, set(&[3, 9]));
        after_insert(&mut lines, 0, 5, 0);
        assert_eq!(lines, set(&[3, 9]));
    }

    #[test]
    fn removed_lines_pull_breakpoints_up() {
        // Backspace at the start of line 4 joins it into line 3.
        let mut lines = set(&[3, 4, 8]);
        after_remove(&mut lines, (3, 10), (4, 0));
        assert_eq!(lines, set(&[3, 7]));

        // Lines 2..4 deleted whole: 2 and 3 go, 4's code is now line 2.
        let mut lines = set(&[1, 2, 3, 4, 6]);
        after_remove(&mut lines, (2, 0), (4, 0));
        assert_eq!(lines, set(&[1, 2, 4]));

        // A selection from inside line 1 to inside line 3.
        let mut lines = set(&[1, 2, 3, 5]);
        after_remove(&mut lines, (1, 2), (3, 1));
        assert_eq!(lines, set(&[1, 3]));
    }
}
