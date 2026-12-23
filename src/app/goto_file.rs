//! Go to File (Ctrl+Shift+N) and Recent Files (Ctrl+E): type part of a
//! file name, press Enter.

use super::picker::{show_picker, PickerResult, PickerRow, PickerState, MAX_ROWS};
use crate::fs::IndexedFile;
use crate::fuzzy::fuzzy_score;

pub enum GotoAction {
    None,
    /// Path relative to the project root, with `/`.
    Open(String),
    Close,
}

/// Indexes into `files` of the best matches for `query`, best first.
///
/// A plain query is matched against the file name, as PhpStorm does; the
/// folder only counts when the name alone does not match. A query with
/// `/` (or `\`) is matched against the whole path, so `views/home` finds
/// `resources/views/home.blade.php`. Ties go to the shorter name, then
/// the shorter path.
pub fn rank(files: &[IndexedFile], query: &str) -> Vec<usize> {
    let query = query.trim().replace('\\', "/");
    let by_path = query.contains('/');
    let mut scored: Vec<(i32, usize)> = files
        .iter()
        .enumerate()
        .filter_map(|(index, file)| {
            let score = if by_path {
                fuzzy_score(&file.relative, &query)?
            } else if let Some(score) = fuzzy_score(file.name(), &query) {
                // Name hits outrank path hits; a name that starts with the
                // query outranks one that only contains it.
                let prefix = file
                    .name()
                    .to_lowercase()
                    .starts_with(&query.to_lowercase());
                score * 4 + if prefix { 50 } else { 0 }
            } else {
                fuzzy_score(&file.relative, &query)?
            };
            Some((score, index))
        })
        .collect();
    scored.sort_by(|a, b| {
        let (fa, fb) = (&files[a.1], &files[b.1]);
        b.0.cmp(&a.0)
            .then(fa.name().len().cmp(&fb.name().len()))
            .then(fa.relative.len().cmp(&fb.relative.len()))
            .then(fa.relative.cmp(&fb.relative))
    });
    scored.truncate(MAX_ROWS);
    scored.into_iter().map(|(_, index)| index).collect()
}

/// Draws Go to File. `files` is `None` while the index is still being built.
/// With an empty query the open tabs (`open`, relative paths) are listed.
pub fn show_goto_file(
    ctx: &egui::Context,
    state: &mut PickerState,
    files: Option<&[IndexedFile]>,
    open: &[IndexedFile],
) -> GotoAction {
    let empty_query = state.query.trim().is_empty();
    let (list, hits): (&[IndexedFile], Vec<usize>) = match files {
        _ if empty_query => (open, (0..open.len()).collect()),
        Some(files) => (files, rank(files, &state.query)),
        None => (&[], Vec::new()),
    };
    let rows: Vec<PickerRow<'_>> = hits
        .iter()
        .map(|&index| {
            let file = &list[index];
            PickerRow {
                title: file.name(),
                detail: file.folder(),
                right: None,
                icon: Some(file.name()),
            }
        })
        .collect();
    let empty = match files {
        None => "Индексирую файлы проекта…",
        Some(_) if empty_query => "Нет открытых файлов. Начните вводить имя.",
        Some(_) => "Ничего не найдено",
    };
    let result = show_picker(
        ctx,
        "goto-file",
        "Перейти к файлу",
        "Имя файла, например «usercon» или «views/home»",
        empty,
        state,
        &rows,
    );
    match result {
        PickerResult::None => GotoAction::None,
        PickerResult::Close => GotoAction::Close,
        PickerResult::Pick(row) => GotoAction::Open(list[hits[row]].relative.clone()),
    }
}

/// Draws Recent Files. `recent` is newest first; the open file is at the top.
///
/// With an empty query the list keeps that order. As in PhpStorm, the
/// caller opens it with the second row selected, so Ctrl+E then Enter
/// goes back to the previous file.
pub fn show_recent_files(
    ctx: &egui::Context,
    state: &mut PickerState,
    recent: &[IndexedFile],
) -> GotoAction {
    let hits: Vec<usize> = if state.query.trim().is_empty() {
        (0..recent.len()).collect()
    } else {
        rank(recent, &state.query)
    };
    let rows: Vec<PickerRow<'_>> = hits
        .iter()
        .map(|&index| {
            let file = &recent[index];
            PickerRow {
                title: file.name(),
                detail: file.folder(),
                right: None,
                icon: Some(file.name()),
            }
        })
        .collect();
    let result = show_picker(
        ctx,
        "recent-files",
        "Последние файлы",
        "Начните вводить имя, чтобы отфильтровать",
        "Пока нет недавних файлов",
        state,
        &rows,
    );
    match result {
        PickerResult::None => GotoAction::None,
        PickerResult::Close => GotoAction::Close,
        PickerResult::Pick(row) => GotoAction::Open(recent[hits[row]].relative.clone()),
    }
}

/// Moves `path` to the front of `recent`, dropping its older entry and
/// anything past [`RECENT_LIMIT`].
pub fn touch_recent(recent: &mut Vec<std::path::PathBuf>, path: &std::path::Path) {
    if recent.first().map(|first| first.as_path()) == Some(path) {
        return;
    }
    recent.retain(|old| old != path);
    recent.insert(0, path.to_path_buf());
    recent.truncate(RECENT_LIMIT);
}

/// How many recent files a project remembers, as PhpStorm's default.
pub const RECENT_LIMIT: usize = 50;

#[cfg(test)]
mod tests {
    use super::rank;
    use crate::fs::IndexedFile;

    fn files(paths: &[&str]) -> Vec<IndexedFile> {
        paths
            .iter()
            .map(|path| IndexedFile::new(path.to_string()))
            .collect()
    }

    fn names(files: &[IndexedFile], hits: Vec<usize>) -> Vec<String> {
        hits.into_iter()
            .map(|index| files[index].relative.clone())
            .collect()
    }

    #[test]
    fn camel_humps_and_prefixes_win() {
        let list = files(&[
            "app/Models/Musician.php",
            "app/Http/Controllers/UserController.php",
            "app/Models/User.php",
            "resources/views/user/card.blade.php",
        ]);
        assert_eq!(
            names(&list, rank(&list, "uc"))[0],
            "app/Http/Controllers/UserController.php"
        );
        assert_eq!(
            names(&list, rank(&list, "usercon"))[0],
            "app/Http/Controllers/UserController.php"
        );
        // Both names start with "user"; the shorter one is first.
        assert_eq!(
            names(&list, rank(&list, "user"))[..2],
            [
                "app/Models/User.php",
                "app/Http/Controllers/UserController.php"
            ]
        );
    }

    #[test]
    fn touching_moves_a_file_to_the_front_once() {
        use super::{touch_recent, RECENT_LIMIT};
        use std::path::{Path, PathBuf};
        let mut recent = vec![PathBuf::from("a"), PathBuf::from("b"), PathBuf::from("c")];
        touch_recent(&mut recent, Path::new("c"));
        assert_eq!(
            recent,
            [PathBuf::from("c"), PathBuf::from("a"), PathBuf::from("b")]
        );
        touch_recent(&mut recent, Path::new("c"));
        assert_eq!(recent.len(), 3);
        for index in 0..RECENT_LIMIT + 10 {
            touch_recent(&mut recent, Path::new(&format!("f{index}")));
        }
        assert_eq!(recent.len(), RECENT_LIMIT);
    }

    #[test]
    fn slash_matches_the_path() {
        let list = files(&[
            "resources/views/home.blade.php",
            "app/Http/Controllers/HomeController.php",
        ]);
        assert_eq!(
            names(&list, rank(&list, "views/home")),
            ["resources/views/home.blade.php"]
        );
        assert_eq!(
            names(&list, rank(&list, "views\\home")),
            ["resources/views/home.blade.php"]
        );
        assert!(rank(&list, "zzz").is_empty());
    }
}
