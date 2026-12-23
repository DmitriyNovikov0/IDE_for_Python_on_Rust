//! Line diff for the change marks next to the line numbers.
//!
//! Patience diff: lines that occur once in both texts anchor the match,
//! the parts between anchors are diffed again, and small leftovers get an
//! exact LCS. Common heads and tails are cut first. This keeps a 10 000-line
//! file with two edits far apart as cheap as one with a single edit.

use std::collections::HashMap;

/// What a line of the new text is, compared with the old one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineMark {
    Added,
    Modified,
}

/// One changed place: new lines `new` stand where old lines `old` were.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    pub old: std::ops::Range<usize>,
    pub new: std::ops::Range<usize>,
    /// The old lines, joined with `\n`; empty for an addition.
    pub old_text: String,
}

/// Marks for the new text: per line, and the lines above which old lines
/// were deleted (a line count past the end means «at the end»).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Marks {
    pub lines: Vec<Option<LineMark>>,
    pub deleted_before: Vec<usize>,
    pub hunks: Vec<Hunk>,
}

impl Marks {
    /// The change on `line`: its added or changed lines, or a deletion
    /// marked at the top of `line`.
    pub fn hunk_at(&self, line: usize) -> Option<&Hunk> {
        self.hunks
            .iter()
            .find(|hunk| hunk.new.contains(&line))
            .or_else(|| {
                self.hunks
                    .iter()
                    .find(|hunk| hunk.new.is_empty() && hunk.new.start == line)
            })
    }
}

/// `text` with the lines of `hunk` put back as the last commit had them.
pub fn revert(text: &str, hunk: &Hunk) -> String {
    let mut lines: Vec<&str> = text.split('\n').collect();
    let end = hunk.new.end.min(lines.len());
    let start = hunk.new.start.min(end);
    let old: Vec<&str> = if hunk.old.is_empty() {
        Vec::new()
    } else {
        hunk.old_text.split('\n').collect()
    };
    lines.splice(start..end, old);
    lines.join("\n")
}

impl Marks {
    pub fn is_empty(&self) -> bool {
        self.hunks.is_empty() && self.is_unmarked()
    }

    fn is_unmarked(&self) -> bool {
        self.deleted_before.is_empty() && self.lines.iter().all(Option::is_none)
    }
}

/// Above this many line pairs, a part with no anchors is marked changed as
/// a whole instead of an exact LCS.
const LCS_LIMIT: usize = 1_000_000;

pub fn line_marks(old: &str, new: &str) -> Marks {
    let old: Vec<&str> = old.split('\n').collect();
    let new: Vec<&str> = new.split('\n').collect();
    let mut matched = Vec::new();
    diff(&old, &new, 0, old.len(), 0, new.len(), &mut matched);
    matched.sort_unstable();

    let mut marks = Marks {
        lines: vec![None; new.len()],
        deleted_before: Vec::new(),
        hunks: Vec::new(),
    };
    // Walk the gaps between matched pairs: each gap is one hunk.
    let (mut old_at, mut new_at) = (0, 0);
    let ends = matched.iter().copied().chain([(old.len(), new.len())]);
    for (old_match, new_match) in ends {
        let removed = old_match - old_at;
        let added = new_match - new_at;
        if removed + added > 0 {
            marks.hunks.push(Hunk {
                old: old_at..old_match,
                new: new_at..new_match,
                old_text: old[old_at..old_match].join("\n"),
            });
        }
        match (removed, added) {
            (0, 0) => {}
            (_, 0) => marks.deleted_before.push(new_at),
            (0, _) => marks.lines[new_at..new_match].fill(Some(LineMark::Added)),
            _ => marks.lines[new_at..new_match].fill(Some(LineMark::Modified)),
        }
        old_at = old_match + 1;
        new_at = new_match + 1;
    }
    marks
}

/// Adds the matching `(old, new)` line pairs of `old[a0..a1]` and
/// `new[b0..b1]` to `out`.
fn diff(
    old: &[&str],
    new: &[&str],
    mut a0: usize,
    mut a1: usize,
    mut b0: usize,
    mut b1: usize,
    out: &mut Vec<(usize, usize)>,
) {
    while a0 < a1 && b0 < b1 && old[a0] == new[b0] {
        out.push((a0, b0));
        a0 += 1;
        b0 += 1;
    }
    while a0 < a1 && b0 < b1 && old[a1 - 1] == new[b1 - 1] {
        out.push((a1 - 1, b1 - 1));
        a1 -= 1;
        b1 -= 1;
    }
    if a0 == a1 || b0 == b1 {
        return;
    }
    let anchors = unique_anchors(old, new, a0, a1, b0, b1);
    if anchors.is_empty() {
        lcs(old, new, a0, a1, b0, b1, out);
        return;
    }
    let (mut a, mut b) = (a0, b0);
    for (ai, bi) in anchors {
        diff(old, new, a, ai, b, bi, out);
        out.push((ai, bi));
        a = ai + 1;
        b = bi + 1;
    }
    diff(old, new, a, a1, b, b1, out);
}

/// Lines that occur exactly once in each side, in an order both sides
/// agree on (the longest increasing run, by patience sorting).
fn unique_anchors(
    old: &[&str],
    new: &[&str],
    a0: usize,
    a1: usize,
    b0: usize,
    b1: usize,
) -> Vec<(usize, usize)> {
    let mut counts: HashMap<&str, (usize, usize, usize)> = HashMap::new();
    for (index, line) in old.iter().enumerate().take(a1).skip(a0) {
        let entry = counts.entry(line).or_insert((0, 0, 0));
        entry.0 += 1;
        entry.2 = index;
    }
    let mut pairs = Vec::new();
    let mut seen_new: HashMap<&str, usize> = HashMap::new();
    for line in new.iter().take(b1).skip(b0) {
        *seen_new.entry(line).or_insert(0) += 1;
    }
    for (index, line) in new.iter().enumerate().take(b1).skip(b0) {
        if let Some(&(1, _, old_index)) = counts.get(line) {
            if seen_new.get(line) == Some(&1) && !line.trim().is_empty() {
                pairs.push((old_index, index));
            }
        }
    }
    // `pairs` is ordered by the new side; keep the longest run that is
    // increasing on the old side too.
    let mut piles: Vec<usize> = Vec::new();
    let mut back: Vec<Option<usize>> = vec![None; pairs.len()];
    for (index, &(old_index, _)) in pairs.iter().enumerate() {
        let pile = piles.partition_point(|&top| pairs[top].0 < old_index);
        back[index] = pile.checked_sub(1).map(|previous| piles[previous]);
        if pile == piles.len() {
            piles.push(index);
        } else {
            piles[pile] = index;
        }
    }
    let mut run = Vec::new();
    let mut at = piles.last().copied();
    while let Some(index) = at {
        run.push(pairs[index]);
        at = back[index];
    }
    run.reverse();
    run
}

/// Exact longest common subsequence for a small part; a big one with no
/// anchors is left unmatched (marked changed as a whole).
fn lcs(
    old: &[&str],
    new: &[&str],
    a0: usize,
    a1: usize,
    b0: usize,
    b1: usize,
    out: &mut Vec<(usize, usize)>,
) {
    let (n, m) = (a1 - a0, b1 - b0);
    if n * m > LCS_LIMIT {
        return;
    }
    let width = m + 1;
    let mut table = vec![0u32; (n + 1) * width];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            table[i * width + j] = if old[a0 + i] == new[b0 + j] {
                table[(i + 1) * width + j + 1] + 1
            } else {
                table[(i + 1) * width + j].max(table[i * width + j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if old[a0 + i] == new[b0 + j] {
            out.push((a0 + i, b0 + j));
            i += 1;
            j += 1;
        } else if table[(i + 1) * width + j] >= table[i * width + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{line_marks, LineMark};

    fn summary(old: &str, new: &str) -> (Vec<char>, Vec<usize>) {
        let marks = line_marks(old, new);
        let lines = marks
            .lines
            .iter()
            .map(|mark| match mark {
                None => '.',
                Some(LineMark::Added) => '+',
                Some(LineMark::Modified) => '~',
            })
            .collect();
        (lines, marks.deleted_before)
    }

    #[test]
    fn each_change_reverts_on_its_own() {
        let old = "a\nb\nc\nd\ne";
        let new = "a\nB\nc\nnew\nd";
        let marks = line_marks(old, new);
        assert_eq!(marks.hunks.len(), 3);
        let changed = marks.hunk_at(1).unwrap();
        assert_eq!(changed.old_text, "b");
        assert_eq!(super::revert(new, changed), "a\nb\nc\nnew\nd");
        let added = marks.hunk_at(3).unwrap();
        assert_eq!(super::revert(new, added), "a\nB\nc\nd");
        let deleted = marks.hunk_at(5).unwrap();
        assert_eq!(super::revert(new, deleted), "a\nB\nc\nnew\nd\ne");
    }

    #[test]
    fn same_text_has_no_marks() {
        assert!(line_marks("a\nb", "a\nb").is_empty());
    }

    #[test]
    fn added_changed_and_deleted_lines() {
        let old = "a\nb\nc\nd\ne";
        let new = "a\nB\nc\nnew\nd";
        // b→B changed, «new» added before d, e deleted at the end.
        assert_eq!(summary(old, new), (".~.+.".chars().collect(), vec![5]));
    }

    #[test]
    fn edits_far_apart_stay_small() {
        let old: Vec<String> = (0..5000).map(|i| format!("line {i}")).collect();
        let mut new = old.clone();
        new[10] = "changed".into();
        new[4000] = "changed too".into();
        let marks = line_marks(&old.join("\n"), &new.join("\n"));
        let changed: Vec<usize> = marks
            .lines
            .iter()
            .enumerate()
            .filter(|(_, mark)| mark.is_some())
            .map(|(line, _)| line)
            .collect();
        assert_eq!(changed, [10, 4000]);
    }

    #[test]
    fn repeated_lines_still_diff_exactly() {
        // No unique lines: the LCS handles it.
        assert_eq!(
            summary("}\n}\n}", "}\n}\n}\n}"),
            ("...+".chars().collect(), vec![])
        );
    }
}
