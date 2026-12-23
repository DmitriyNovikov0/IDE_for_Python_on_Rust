//! Create, rename, and delete files for the project tree.
//!
//! Every function returns `Err(message)` ready for the banner or a dialog.
//! Delete moves to the Recycle Bin (Windows) or the desktop Trash (Linux),
//! never removes for good: a slip in the tree must be undoable.

use std::path::{Component, Path, PathBuf};

/// Characters Windows refuses in a file name. Checked on every OS, so a
/// project made on Linux still opens on Windows.
const BAD_CHARS: &[char] = &['<', '>', ':', '"', '|', '?', '*'];

/// Device names Windows reserves in any folder, with or without extension.
const RESERVED: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Checks a name typed in a dialog. With `nested`, `/` and `\` separate
/// folders (New File accepts `Http/Controllers/UserController.php`).
pub fn validate_name(name: &str, nested: bool) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Введите имя.".to_string());
    }
    let parts: Vec<&str> = if nested {
        name.split(['/', '\\']).collect()
    } else {
        if name.contains(['/', '\\']) {
            return Err("Имя не может содержать / или \\.".to_string());
        }
        vec![name]
    };
    for part in parts {
        if part.is_empty() {
            return Err("Пустая часть пути между разделителями.".to_string());
        }
        if part == "." || part == ".." {
            return Err("Нельзя использовать . или .. в имени.".to_string());
        }
        if let Some(bad) = part
            .chars()
            .find(|ch| BAD_CHARS.contains(ch) || ch.is_control())
        {
            return Err(format!("Недопустимый символ «{bad}»."));
        }
        if part.ends_with(['.', ' ']) {
            return Err("Имя не может заканчиваться точкой или пробелом.".to_string());
        }
        let stem = part.split('.').next().unwrap_or(part).to_ascii_lowercase();
        if RESERVED.contains(&stem.as_str()) {
            return Err(format!("«{part}» — зарезервированное имя Windows."));
        }
    }
    Ok(())
}

/// Joins a validated, possibly nested name onto `dir`.
fn target(dir: &Path, name: &str) -> PathBuf {
    name.trim()
        .split(['/', '\\'])
        .fold(dir.to_path_buf(), |path, part| path.join(part))
}

/// Creates an empty file at `dir/name`, making missing folders on the way.
pub fn create_file(dir: &Path, name: &str) -> Result<PathBuf, String> {
    validate_name(name, true)?;
    let path = target(dir, name);
    if path.exists() {
        return Err(format!("«{}» уже существует.", name.trim()));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| format!("{}: {err}", parent.display()))?;
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|err| format!("{}: {err}", pretty_path(&path)))?;
    let template = template_for(&path);
    if !template.is_empty() {
        use std::io::Write;
        file.write_all(template.as_bytes())
            .map_err(|err| format!("{}: {err}", pretty_path(&path)))?;
    }
    Ok(path)
}

/// What a new file starts with: a notebook is an empty but valid
/// `.ipynb` (one code cell, Python 3 kernel), so Jupyter and the IDE open
/// it; other files start empty.
pub fn template_for(path: &Path) -> &'static str {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_lowercase();
    if name.ends_with(".ipynb") {
        EMPTY_NOTEBOOK
    } else {
        ""
    }
}

/// nbformat 4.5 with one empty code cell.
const EMPTY_NOTEBOOK: &str = r#"{
 "cells": [
  {
   "cell_type": "code",
   "execution_count": null,
   "id": "c0ffee00",
   "metadata": {},
   "outputs": [],
   "source": []
  }
 ],
 "metadata": {
  "kernelspec": {
   "display_name": "Python 3",
   "language": "python",
   "name": "python3"
  },
  "language_info": {
   "name": "python"
  }
 },
 "nbformat": 4,
 "nbformat_minor": 5
}
"#;

/// Creates the folder `dir/name` and any missing parents.
pub fn create_dir(dir: &Path, name: &str) -> Result<PathBuf, String> {
    validate_name(name, true)?;
    let path = target(dir, name);
    if path.exists() {
        return Err(format!("«{}» уже существует.", name.trim()));
    }
    std::fs::create_dir_all(&path).map_err(|err| format!("{}: {err}", pretty_path(&path)))?;
    Ok(path)
}

/// Renames `path` within its folder. Returns the new path.
///
/// A change of letter case only (`user.php` → `User.php`) is allowed even
/// on Windows, where the two names are the same file.
pub fn rename(path: &Path, new_name: &str) -> Result<PathBuf, String> {
    validate_name(new_name, false)?;
    let parent = path.parent().ok_or("У корня проекта нет папки выше.")?;
    let new_path = parent.join(new_name.trim());
    if new_path == path {
        return Ok(new_path);
    }
    let same_file_other_case = path
        .file_name()
        .is_some_and(|old| old.to_string_lossy().eq_ignore_ascii_case(new_name.trim()));
    if new_path.exists() && !same_file_other_case {
        return Err(format!("«{}» уже существует.", new_name.trim()));
    }
    std::fs::rename(path, &new_path).map_err(|err| format!("{}: {err}", pretty_path(path)))?;
    Ok(new_path)
}

/// Moves a file or folder to the Recycle Bin / Trash.
pub fn move_to_trash(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err(format!("{} уже нет на диске.", pretty_path(path)));
    }
    trash::move_to_trash(path)
}

/// `path` for people: Windows' `\\?\` prefix from `canonicalize` removed.
///
/// `\\?\D:\site` becomes `D:\site` and `\\?\UNC\srv\share` becomes
/// `\\srv\share`. Other paths are shown as they are.
pub fn pretty_path(path: &Path) -> String {
    let text = path.display().to_string();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        text
    }
}

/// `path` relative to `root`, with `/`, for "Copy Relative Path".
pub fn relative_path(root: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(root).ok()?;
    Some(
        relative
            .components()
            .filter_map(|part| match part {
                Component::Normal(name) => Some(name.to_string_lossy()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("/"),
    )
}

/// Opens the system file manager with `path` selected.
pub fn reveal(path: &Path) -> Result<(), String> {
    let shown = pretty_path(path);
    let spawned = if cfg!(windows) {
        // explorer wants `/select,` and the path as one argument.
        std::process::Command::new("explorer")
            .arg(format!("/select,{shown}"))
            .spawn()
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open")
            .arg("-R")
            .arg(&shown)
            .spawn()
    } else {
        let folder = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        std::process::Command::new("xdg-open").arg(folder).spawn()
    };
    spawned
        .map(|_| ())
        .map_err(|err| format!("Не удалось открыть проводник: {err}"))
}

#[cfg(windows)]
mod trash {
    //! The Recycle Bin through `SHFileOperationW` with `FOF_ALLOWUNDO`,
    //! the same call Explorer uses, so items restore from the bin as usual.

    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    const FO_DELETE: u32 = 3;
    const FOF_SILENT: u16 = 0x0004;
    const FOF_NOCONFIRMATION: u16 = 0x0010;
    const FOF_ALLOWUNDO: u16 = 0x0040;
    const FOF_NOERRORUI: u16 = 0x0400;

    /// `SHFILEOPSTRUCTW`. Natural alignment on 64-bit Windows; the header
    /// packs it to 1 byte only for 32-bit builds. Windows reads the fields,
    /// so Rust sees most of them as never read.
    #[repr(C)]
    #[allow(dead_code)]
    struct FileOp {
        hwnd: *mut c_void,
        func: u32,
        from: *const u16,
        to: *const u16,
        flags: u16,
        any_aborted: i32,
        name_mappings: *mut c_void,
        progress_title: *const u16,
    }

    #[link(name = "shell32")]
    extern "system" {
        fn SHFileOperationW(op: *mut FileOp) -> i32;
    }

    pub fn move_to_trash(path: &Path) -> Result<(), String> {
        // The shell does not understand `\\?\` paths.
        let plain = super::pretty_path(path);
        // `pFrom` is a list of NUL-terminated names ending in an extra NUL.
        let mut from: Vec<u16> = std::ffi::OsStr::new(&plain).encode_wide().collect();
        from.extend([0, 0]);
        let mut op = FileOp {
            hwnd: std::ptr::null_mut(),
            func: FO_DELETE,
            from: from.as_ptr(),
            to: std::ptr::null(),
            flags: FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI,
            any_aborted: 0,
            name_mappings: std::ptr::null_mut(),
            progress_title: std::ptr::null(),
        };
        // SAFETY: `op` and the `from` buffer live until the call returns.
        let code = unsafe { SHFileOperationW(&mut op) };
        if code != 0 {
            return Err(format!("{plain}: корзина вернула ошибку 0x{code:x}"));
        }
        if op.any_aborted != 0 {
            return Err(format!("{plain}: удаление отменено"));
        }
        Ok(())
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod trash {
    //! The freedesktop.org Trash: the item moves to `Trash/files` and a
    //! `.trashinfo` file next door records where it came from, so desktop
    //! file managers can restore it.

    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    pub fn move_to_trash(path: &Path) -> Result<(), String> {
        let home = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"))
            })
            .ok_or("HOME не задан, корзина недоступна")?;
        let trash = home.join("Trash");
        let (files, info) = (trash.join("files"), trash.join("info"));
        for dir in [&files, &info] {
            std::fs::create_dir_all(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
        }
        let name = path
            .file_name()
            .ok_or("нечего удалять")?
            .to_string_lossy()
            .into_owned();
        let mut slot = name.clone();
        let mut n = 1;
        while files.join(&slot).exists() || info.join(format!("{slot}.trashinfo")).exists() {
            n += 1;
            slot = format!("{name}.{n}");
        }
        let absolute = path
            .canonicalize()
            .map_err(|err| format!("{}: {err}", path.display()))?;
        let record = format!(
            "[Trash Info]\nPath={}\nDeletionDate={}\n",
            encode(&absolute.to_string_lossy()),
            timestamp()
        );
        let info_file = info.join(format!("{slot}.trashinfo"));
        std::fs::write(&info_file, record)
            .map_err(|err| format!("{}: {err}", info_file.display()))?;
        if let Err(err) = std::fs::rename(&absolute, files.join(&slot)) {
            let _ = std::fs::remove_file(&info_file);
            return Err(format!(
                "{}: {err} (корзина на другом диске?)",
                path.display()
            ));
        }
        Ok(())
    }

    /// Percent-encodes everything but unreserved characters and `/`.
    fn encode(path: &str) -> String {
        path.bytes()
            .map(|byte| match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                    (byte as char).to_string()
                }
                _ => format!("%{byte:02X}"),
            })
            .collect()
    }

    /// `YYYY-MM-DDThh:mm:ss` in UTC; the spec asks for local time, but no
    /// file manager rejects UTC, and it needs no time-zone database.
    fn timestamp() -> String {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        let (days, rest) = (secs / 86_400, secs % 86_400);
        let (year, month, day) = civil_from_days(days as i64);
        format!(
            "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}",
            rest / 3600,
            rest % 3600 / 60,
            rest % 60
        )
    }

    /// Days since 1970-01-01 to a calendar date (Howard Hinnant's algorithm).
    fn civil_from_days(days: i64) -> (i64, u32, u32) {
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
        let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
        let year = yoe + era * 400 + i64::from(month <= 2);
        (year, month, day)
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn dates_and_encoding() {
            assert_eq!(super::civil_from_days(0), (1970, 1, 1));
            assert_eq!(super::civil_from_days(20_436), (2025, 12, 14));
            assert_eq!(super::encode("/a b/ф.php"), "/a%20b/%D1%84.php");
        }
    }
}

#[cfg(target_os = "macos")]
mod trash {
    pub fn move_to_trash(_path: &std::path::Path) -> Result<(), String> {
        Err("Корзина на macOS пока не поддерживается.".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::{create_dir, create_file, pretty_path, relative_path, rename, validate_name};
    use std::fs;

    #[test]
    fn a_new_notebook_is_valid_json_and_scripts_start_empty() {
        let dir = std::env::temp_dir().join(format!("ide-template-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let read = |name: &str| fs::read_to_string(create_file(&dir, name).unwrap()).unwrap();
        assert_eq!(read("app/models/user.py"), "");
        let notebook: serde_json::Value = serde_json::from_str(&read("Analysis.IPYNB")).unwrap();
        assert_eq!(notebook["nbformat"], 4);
        assert_eq!(notebook["cells"][0]["cell_type"], "code");
        assert_eq!(read("notes.md"), "");
        let _ = fs::remove_dir_all(&dir);
    }
    use std::path::Path;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("rust-ide-ops-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn names_are_checked_like_windows_does() {
        assert!(validate_name("User.php", false).is_ok());
        assert!(validate_name("Http/Controllers/A.php", true).is_ok());
        assert!(validate_name("Http/A.php", false).is_err());
        assert!(validate_name("  ", false).is_err());
        assert!(validate_name("a?.php", false).is_err());
        assert!(validate_name("CON.txt", false).is_err());
        assert!(validate_name("dot.", false).is_err());
        assert!(validate_name("../up.php", true).is_err());
        assert!(validate_name("a//b", true).is_err());
    }

    #[test]
    fn create_nested_then_rename_and_refuse_duplicates() {
        let root = scratch("create");
        let file = create_file(&root, "Http/Controllers/UserController.php").unwrap();
        assert!(file.is_file());
        assert!(create_file(&root, "Http/Controllers/UserController.php").is_err());
        let dir = create_dir(&root, "resources/views").unwrap();
        assert!(dir.is_dir());

        let renamed = rename(&file, "AdminController.php").unwrap();
        assert_eq!(renamed, root.join("Http/Controllers/AdminController.php"));
        assert!(renamed.is_file() && !file.exists());
        fs::write(root.join("Http/Controllers/Other.php"), "").unwrap();
        assert!(rename(&renamed, "Other.php").is_err());
        // Letter case only: allowed everywhere.
        let cased = rename(&renamed, "admincontroller.php").unwrap();
        assert!(cased.is_file());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn pretty_and_relative_paths() {
        assert_eq!(pretty_path(Path::new(r"\\?\D:\site\app")), r"D:\site\app");
        assert_eq!(pretty_path(Path::new(r"\\?\UNC\srv\share")), r"\\srv\share");
        assert_eq!(pretty_path(Path::new("/tmp/x")), "/tmp/x");
        assert_eq!(
            relative_path(Path::new("/p"), Path::new("/p/app/User.php")).as_deref(),
            Some("app/User.php")
        );
        assert_eq!(relative_path(Path::new("/p"), Path::new("/q/x")), None);
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn trash_moves_the_file_out_of_the_project() {
        let root = scratch("trash");
        let data = root.join("data");
        std::env::set_var("XDG_DATA_HOME", &data);
        let file = root.join("old.php");
        fs::write(&file, "<?php").unwrap();
        super::move_to_trash(&file).unwrap();
        assert!(!file.exists());
        assert!(data.join("Trash/files/old.php").is_file());
        let info = fs::read_to_string(data.join("Trash/info/old.php.trashinfo")).unwrap();
        assert!(info.contains("Path=") && info.contains("old.php"));
        let _ = fs::remove_dir_all(root);
    }
}
