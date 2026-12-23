//! What was open when the editor closed: the project, its tabs, caret
//! positions, and expanded folders. Restored on the next start.
//!
//! Like PyCharm's `.idea/workspace.xml`: `.rust-ide/workspace.ini` in the
//! project, with paths relative to it, so the folder can move. The project's
//! other settings live beside it (see [`project_file`]); `.rust-ide/.gitignore`
//! keeps the personal ones out of git. `last-project.txt` for the start-up
//! stays in the editor's own config folder.
//!
//! Earlier versions kept these files under `<config>/<kind>/<hash>.ini`;
//! they are still read when the project has none of its own yet.

use std::path::{Path, PathBuf};

use crate::settings::config_dir;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Session {
    /// Open files in tab order, each with its caret as a character index.
    pub tabs: Vec<(PathBuf, usize)>,
    /// Index into `tabs` of the focused tab.
    pub active: usize,
    /// Expanded folders in the tree, parents first.
    pub open_dirs: Vec<PathBuf>,
    /// Recently active files, newest first, including closed ones (Ctrl+E).
    pub recent: Vec<PathBuf>,
    /// Breakpoints, open files or not: file and zero-based line.
    pub breakpoints: Vec<(PathBuf, usize)>,
}

impl Session {
    /// The saved session for `root`, if there is one and it is readable.
    pub fn load(root: &Path) -> Option<Self> {
        if let Ok(text) = std::fs::read_to_string(project_file(root, WORKSPACE)) {
            return Some(Self::parse_in(&text, root));
        }
        let text = std::fs::read_to_string(legacy_file(root, "sessions")?).ok()?;
        Self::parse(&text, root)
    }

    /// Writes this session for `root` and marks `root` as the last project.
    pub fn save(&self, root: &Path) -> Result<(), String> {
        let path = writable_project_file(root, WORKSPACE)?;
        std::fs::write(&path, self.to_text(root))
            .map_err(|err| format!("{}: {err}", path.display()))?;
        let dir = config_dir()
            .ok_or("no folder for settings (APPDATA/HOME not set)")?
            .join("sessions");
        std::fs::create_dir_all(&dir).map_err(|err| format!("{}: {err}", dir.display()))?;
        let last = dir.join(LAST_PROJECT);
        std::fs::write(&last, root.to_string_lossy().as_bytes())
            .map_err(|err| format!("{}: {err}", last.display()))
    }

    /// A session from the project's own folder: whatever `root` line it has,
    /// it is this project's (the folder may have been moved or copied).
    fn parse_in(text: &str, root: &Path) -> Self {
        let mut text = text.to_string();
        text.push_str(&format!("\nroot = {}\n", root.display()));
        Self::parse(&text, root).unwrap_or_default()
    }

    /// `None` when the file belongs to another project (a hash collision
    /// in the old shared folder) or has no `root` line at all.
    fn parse(text: &str, root: &Path) -> Option<Self> {
        let mut session = Self::default();
        let mut owner = None;
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "root" => owner = Some(PathBuf::from(value)),
                "active" => session.active = value.parse().unwrap_or(0),
                "dir" => session.open_dirs.push(resolve(root, value)),
                "recent" => session.recent.push(resolve(root, value)),
                // `breakpoint = <line> <path>`, the line counted from 1 as shown.
                "breakpoint" => {
                    if let Some((line, path)) = value.split_once(' ') {
                        if let Ok(line @ 1..) = line.parse::<usize>() {
                            session
                                .breakpoints
                                .push((resolve(root, path.trim_start()), line - 1));
                        }
                    }
                }
                // `tab = <caret> <path>`: the path may contain spaces, the number cannot.
                "tab" => {
                    if let Some((caret, path)) = value.split_once(' ') {
                        let caret = caret.parse().unwrap_or(0);
                        session.tabs.push((resolve(root, path.trim_start()), caret));
                    }
                }
                _ => {}
            }
        }
        (owner.as_deref() == Some(root)).then_some(session)
    }

    fn to_text(&self, root: &Path) -> String {
        let mut text = format!(
            "# Rust-IDE: открытые вкладки, папки и точки останова\nroot = {}\nactive = {}\n",
            root.display(),
            self.active
        );
        let rel = |path: &Path| relative(root, path);
        for (path, caret) in &self.tabs {
            text.push_str(&format!("tab = {caret} {}\n", rel(path)));
        }
        for dir in &self.open_dirs {
            text.push_str(&format!("dir = {}\n", rel(dir)));
        }
        for file in &self.recent {
            text.push_str(&format!("recent = {}\n", rel(file)));
        }
        for (file, line) in &self.breakpoints {
            text.push_str(&format!("breakpoint = {} {}\n", line + 1, rel(file)));
        }
        text
    }
}

const LAST_PROJECT: &str = "last-project.txt";

/// The project that was open when the editor last saved a session, if that
/// folder still exists.
pub fn last_project() -> Option<PathBuf> {
    let file = config_dir()?.join("sessions").join(LAST_PROJECT);
    let path = PathBuf::from(std::fs::read_to_string(file).ok()?.trim());
    path.is_dir().then_some(path)
}

/// The project's settings folder, as PyCharm's `.idea`.
pub const PROJECT_DIR: &str = ".rust-ide";

/// Open tabs, folders, breakpoints: [`Session`].
const WORKSPACE: &str = "workspace";

/// What stays out of git: the session is personal, and the database file
/// holds a password. The interpreter choice (`python.ini`) can be shared.
const GITIGNORE: &str = "# Личные настройки Rust-IDE: не для git\nworkspace.ini\ndatabases.ini\n";

/// `<root>/.rust-ide/<name>.ini`.
pub fn project_file(root: &Path, name: &str) -> PathBuf {
    root.join(PROJECT_DIR).join(format!("{name}.ini"))
}

/// [`project_file`], with `.rust-ide` and its `.gitignore` made first.
pub fn writable_project_file(root: &Path, name: &str) -> Result<PathBuf, String> {
    let dir = root.join(PROJECT_DIR);
    std::fs::create_dir_all(&dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    let ignore = dir.join(".gitignore");
    if !ignore.exists() {
        std::fs::write(&ignore, GITIGNORE).map_err(|err| format!("{}: {err}", ignore.display()))?;
    }
    Ok(project_file(root, name))
}

/// The text of a project's settings file: from `.rust-ide`, else from
/// where earlier versions kept it (`<config>/<legacy>/<hash>.ini`).
pub fn read_project_file(root: &Path, name: &str, legacy: &str) -> Option<String> {
    std::fs::read_to_string(project_file(root, name))
        .ok()
        .or_else(|| std::fs::read_to_string(legacy_file(root, legacy)?).ok())
}

/// Removes a project's settings file, and the old copy with it.
pub fn remove_project_file(root: &Path, name: &str, legacy: &str) {
    let _ = std::fs::remove_file(project_file(root, name));
    if let Some(old) = legacy_file(root, legacy) {
        let _ = std::fs::remove_file(old);
    }
}

/// `path` relative to `root` when it is inside it (`app/main.py`), else as is.
pub fn relative(root: &Path, path: &Path) -> String {
    match path.strip_prefix(root) {
        Ok(inside) if !inside.as_os_str().is_empty() => inside.display().to_string(),
        _ => path.display().to_string(),
    }
}

/// The inverse of [`relative`]: a relative path is inside `root`.
pub fn resolve(root: &Path, text: &str) -> PathBuf {
    let path = PathBuf::from(text);
    if path.is_relative() {
        root.join(path)
    } else {
        path
    }
}

/// Where earlier versions kept a project's file: outside the project, in
/// the folder shared with the PHP edition, named by a hash of its path.
fn legacy_file(root: &Path, folder: &str) -> Option<PathBuf> {
    let name = format!("{:016x}.ini", fnv1a(&root.to_string_lossy()));
    Some(
        crate::settings::shared_config_dir()?
            .join(folder)
            .join(name),
    )
}

/// FNV-1a: a fixed, tiny hash. `DefaultHasher` may change between Rust
/// releases, which would orphan every saved session after an update.
fn fnv1a(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::{fnv1a, project_file, relative, resolve, writable_project_file, Session};
    use std::path::{Path, PathBuf};

    #[test]
    fn round_trip_keeps_order_and_spaces() {
        let root = Path::new("/work/my site");
        let session = Session {
            tabs: vec![
                (PathBuf::from("/work/my site/app/User.php"), 42),
                (PathBuf::from("/work/my site/routes/web.php"), 0),
            ],
            active: 1,
            open_dirs: vec![PathBuf::from("/work/my site/app")],
            recent: vec![
                PathBuf::from("/work/my site/routes/web.php"),
                PathBuf::from("/work/my site/old file.php"),
            ],
            breakpoints: vec![
                (PathBuf::from("/work/my site/app/User.php"), 0),
                (PathBuf::from("/work/my site/app/User.php"), 41),
            ],
        };
        assert_eq!(Session::parse(&session.to_text(root), root), Some(session));
    }

    #[test]
    fn paths_inside_the_project_are_kept_relative() {
        let root = Path::new("/work/bot");
        let session = Session {
            tabs: vec![(PathBuf::from("/work/bot/app/main.py"), 3)],
            open_dirs: vec![PathBuf::from("/work/bot/app")],
            recent: vec![PathBuf::from("/elsewhere/notes.txt")],
            ..Session::default()
        };
        let text = session.to_text(root);
        assert!(text.contains(&format!("tab = 3 {}", Path::new("app/main.py").display())));
        assert!(text.contains("recent = /elsewhere/notes.txt"));
        // The project moved: its own file still opens the same tabs.
        let moved = Path::new("/new/bot");
        let back = Session::parse_in(&text, moved);
        assert_eq!(back.tabs, [(moved.join("app/main.py"), 3)]);
        assert_eq!(back.recent, [PathBuf::from("/elsewhere/notes.txt")]);
        assert_eq!(relative(root, root), "/work/bot");
        assert_eq!(resolve(root, "/abs/x.py"), PathBuf::from("/abs/x.py"));
    }

    #[test]
    fn the_settings_folder_keeps_personal_files_out_of_git() {
        let root = std::env::temp_dir().join(format!("ide-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let file = writable_project_file(&root, "workspace").unwrap();
        assert_eq!(file, root.join(".rust-ide/workspace.ini"));
        assert_eq!(
            project_file(&root, "python"),
            root.join(".rust-ide/python.ini")
        );
        let ignore = std::fs::read_to_string(root.join(".rust-ide/.gitignore")).unwrap();
        assert!(ignore.contains("workspace.ini") && ignore.contains("databases.ini"));
        assert!(!ignore.contains("python.ini"));
        Session::default().save(&root).ok();
        assert!(file.is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn another_projects_file_is_rejected() {
        let text = Session::default().to_text(Path::new("/a"));
        assert_eq!(Session::parse(&text, Path::new("/b")), None);
        assert_eq!(Session::parse("tab = 1 /x\n", Path::new("/a")), None);
    }

    #[test]
    fn hash_is_stable() {
        // Pinned: a change here would lose every user's saved sessions.
        assert_eq!(fnv1a(""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a("a"), 0xaf63_dc4c_8601_ec8c);
    }
}
