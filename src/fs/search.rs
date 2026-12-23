//! Find text under one folder. The window draws the hits; this module only reads.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::is_skipped_dir;
use crate::text::{char_to_byte, normalize_newlines};

const MAX_FILE_BYTES: u64 = 1_048_576;
const MAX_HITS: usize = 300;
const MAX_SCANNED: usize = 8_000;

/// How many lines to keep above and below the matching line.
pub const CONTEXT_LINES: usize = 4;

/// One file whose contents contain the query.
#[derive(Clone, Debug)]
pub struct FileHit {
    pub path: PathBuf,
    /// Character index of the first match, not a byte index.
    pub first: usize,
    pub count: usize,
}

/// What a search pass found, plus why it might have stopped short.
#[derive(Clone, Debug, Default)]
pub struct SearchReport {
    pub hits: Vec<FileHit>,
    pub skipped_large: usize,
    pub stopped_early: bool,
    /// Files opened so far. Only the walk needs it, for the [`MAX_SCANNED`] cap.
    scanned: usize,
}

impl SearchReport {
    fn is_full(&self) -> bool {
        self.hits.len() >= MAX_HITS || self.scanned >= MAX_SCANNED
    }
}

/// Walks `root` and returns files that contain `query`.
///
/// `query` is a literal substring. Empty `query` yields no hits.
/// `Result` is only a missing or unreadable `root`; a bad child is skipped.
pub fn search_folder(root: &Path, query: &str) -> io::Result<SearchReport> {
    let mut report = SearchReport::default();
    if query.is_empty() {
        return Ok(report);
    }
    if !root.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "search folder is missing",
        ));
    }
    walk(root, query, &mut report);
    report
        .hits
        .sort_by(|left, right| left.path.cmp(&right.path));
    Ok(report)
}

/// Every non-overlapping literal hit of `query`, as byte ranges.
///
/// `str::find` counts bytes. Each end stays on a character boundary so the
/// editor can paint it. An empty `query` matches nothing.
pub fn match_ranges(text: &str, query: &str) -> Vec<(usize, usize)> {
    if query.is_empty() {
        return Vec::new();
    }
    let mut ranges = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let Some(rel) = text[start..].find(query) else {
            break;
        };
        let at = start + rel;
        let end = at + query.len();
        if end > text.len() || !text.is_char_boundary(end) {
            break;
        }
        ranges.push((at, end));
        start = end;
    }
    ranges
}

/// Character index of the first literal `query`, if it is in `text`.
pub fn first_match(text: &str, query: &str) -> Option<usize> {
    if query.is_empty() {
        return None;
    }
    let byte = text.find(query)?;
    Some(text[..byte].chars().count())
}

/// 1-based line number of character index `at`.
pub fn line_of(text: &str, at: usize) -> usize {
    text.chars().take(at).filter(|ch| *ch == '\n').count() + 1
}

/// A window of lines around character index `at`.
///
/// `radius` is lines above and below the matching line. The two `usize`
/// values are character indexes of that window inside `text` (`start`, `end`).
/// The `String` is owned by the caller; `text` is only borrowed.
pub fn context_around(text: &str, at: usize, radius: usize) -> (String, usize, usize) {
    let total = text.chars().count();
    let at = at.min(total);
    let mut line_starts = vec![0usize];
    for (index, ch) in text.chars().enumerate() {
        if ch == '\n' {
            line_starts.push(index + 1);
        }
    }
    let line = line_starts
        .partition_point(|start| *start <= at)
        .saturating_sub(1);
    let from_line = line.saturating_sub(radius);
    let to_line = (line + radius + 1).min(line_starts.len());
    let start = line_starts[from_line];
    let end = if to_line < line_starts.len() {
        line_starts[to_line]
    } else {
        total
    };
    let snippet: String = text.chars().skip(start).take(end - start).collect();
    (snippet, start, end)
}

/// Replaces the character range `[start, end)` and returns a new `String`.
///
/// Indexes count characters, because a Rust `str` is UTF-8. `text` stays
/// with the caller; the result is a separate allocation.
pub fn splice_chars(text: &str, start: usize, end: usize, replacement: &str) -> String {
    let total = text.chars().count();
    let start = start.min(total);
    let end = end.min(total).max(start);
    let start_byte = char_to_byte(text, start);
    let end_byte = char_to_byte(text, end);
    let mut out = String::with_capacity(text.len() - (end_byte - start_byte) + replacement.len());
    out.push_str(&text[..start_byte]);
    out.push_str(replacement);
    out.push_str(&text[end_byte..]);
    out
}

fn walk(dir: &Path, query: &str, report: &mut SearchReport) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.filter_map(|entry| entry.ok()).collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        if report.is_full() {
            report.stopped_early = true;
            return;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if !is_skipped_dir(&entry.file_name().to_string_lossy()) {
                walk(&entry.path(), query, report);
            }
        } else if kind.is_file() {
            report.scanned += 1;
            match scan_file(&entry.path(), query) {
                Scan::Hit(hit) => report.hits.push(hit),
                Scan::TooLarge => report.skipped_large += 1,
                Scan::Miss => {}
            }
        }
    }
}

enum Scan {
    Hit(FileHit),
    TooLarge,
    Miss,
}

fn scan_file(path: &Path, query: &str) -> Scan {
    match fs::metadata(path) {
        Ok(meta) if meta.len() > MAX_FILE_BYTES => return Scan::TooLarge,
        Ok(_) => {}
        Err(_) => return Scan::Miss,
    }
    let Ok(bytes) = fs::read(path) else {
        return Scan::Miss;
    };
    if bytes.contains(&0) {
        return Scan::Miss;
    }
    let Ok(text) = String::from_utf8(bytes) else {
        return Scan::Miss;
    };
    let text = normalize_newlines(text);
    let ranges = match_ranges(&text, query);
    let Some(&(first_byte, _)) = ranges.first() else {
        return Scan::Miss;
    };
    Scan::Hit(FileHit {
        path: path.to_path_buf(),
        first: text[..first_byte].chars().count(),
        count: ranges.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::{context_around, match_ranges, search_folder, splice_chars};
    use std::fs;
    use std::path::Path;

    #[test]
    fn search_skips_the_venv_and_reports_the_file() {
        let root = std::env::temp_dir().join(format!("rust-ide-search-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join(".venv")).unwrap();
        fs::write(
            root.join("src").join("a.py"),
            "import os\nprint(needle_x)\n",
        )
        .unwrap();
        fs::write(root.join(".venv").join("b.py"), "print(needle_x)\n").unwrap();
        fs::write(root.join("src").join("no.txt"), "other\n").unwrap();
        let report = search_folder(&root, "needle_x").unwrap();
        assert_eq!(report.hits.len(), 1);
        assert!(report.hits[0].path.ends_with(Path::new("src").join("a.py")));
        assert_eq!(report.hits[0].count, 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn context_edit_splices_back_into_the_file() {
        let text = "a\nb\nc needle d\ne\nf\n";
        let at = text.find("needle").unwrap();
        let at_chars = text[..at].chars().count();
        let (snippet, start, end) = context_around(text, at_chars, 1);
        assert_eq!(snippet, "b\nc needle d\ne\n");
        let edited = snippet.replace("needle", "found");
        let full = splice_chars(text, start, end, &edited);
        assert_eq!(full, "a\nb\nc found d\ne\nf\n");
    }

    #[test]
    fn match_ranges_lists_every_hit() {
        let text = "aa needle bb needle";
        let ranges = match_ranges(text, "needle");
        assert_eq!(ranges.len(), 2);
        assert_eq!(&text[ranges[0].0..ranges[0].1], "needle");
        assert_eq!(&text[ranges[1].0..ranges[1].1], "needle");
        assert!(match_ranges(text, "").is_empty());
        assert!(match_ranges("Needle", "needle").is_empty());
    }
}
