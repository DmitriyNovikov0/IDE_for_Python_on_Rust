//! Git status of the open folder, read from the `git` program.
//!
//! `git status` runs on a background thread, so a big repository never
//! stalls a frame. The window asks for a refresh when files change on disk,
//! after a save, when it gets the focus back, and on the Refresh button.
//! Without `git`, or outside a repository, the status says why.

pub mod diff;
pub mod log;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};

use crate::Waker;

/// What happened to a file since the last commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Modified,
    /// Added to the index (`git add`), new in the next commit.
    Added,
    Deleted,
    Renamed,
    /// Not known to Git yet.
    Untracked,
    /// A merge left both sides in the file.
    Conflict,
    /// Matched by `.gitignore`.
    Ignored,
}

impl Change {
    /// Name color in the tree and the Git panel, as PhpStorm's dark theme.
    pub fn color(self) -> egui::Color32 {
        use egui::Color32;
        match self {
            Change::Modified | Change::Renamed => Color32::from_rgb(108, 153, 224),
            Change::Added => Color32::from_rgb(98, 177, 103),
            Change::Untracked => Color32::from_rgb(210, 110, 95),
            Change::Deleted => Color32::from_rgb(130, 130, 136),
            Change::Conflict => Color32::from_rgb(235, 80, 80),
            Change::Ignored => Color32::from_rgb(150, 150, 90),
        }
    }

    /// One word for the Git panel.
    pub fn label(self) -> &'static str {
        match self {
            Change::Modified => "изменён",
            Change::Added => "добавлен",
            Change::Deleted => "удалён",
            Change::Renamed => "переименован",
            Change::Untracked => "новый",
            Change::Conflict => "конфликт",
            Change::Ignored => "игнорируется",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    /// Absolute path.
    pub path: PathBuf,
    pub change: Change,
    /// The old name of a renamed file.
    pub from: Option<PathBuf>,
}

/// The status of a repository at one moment.
#[derive(Clone, Debug, Default)]
pub struct GitStatus {
    /// Current branch, or a description such as «HEAD отсоединён».
    pub branch: String,
    /// Changed and new files, in Git's order.
    pub files: Vec<FileChange>,
    /// A merge (or a cherry-pick) stopped on conflicts and waits to be
    /// finished or aborted.
    pub merging: bool,
    /// The waiting operation is a cherry-pick, not a merge.
    pub picking: bool,
    /// Ignored files and folders (folders end the prefix match).
    ignored: Vec<String>,
    /// File key → change, for the tree's colors.
    by_key: HashMap<String, Change>,
}

impl GitStatus {
    /// The color class of `path` in the tree: its own change, or Ignored
    /// when it is inside an ignored folder.
    pub fn change_of(&self, path: &Path) -> Option<Change> {
        let key = key(path);
        if let Some(change) = self.by_key.get(&key) {
            return Some(*change);
        }
        self.ignored
            .iter()
            .any(|ignored| key == *ignored || key.starts_with(&format!("{ignored}{SEP}")))
            .then_some(Change::Ignored)
    }
}

const SEP: char = if cfg!(windows) { '\\' } else { '/' };

/// A path as one string for comparing: no `\\?\` prefix, and on Windows one
/// slash direction and one letter case.
fn key(path: &Path) -> String {
    let plain = crate::fs::pretty_path(path);
    let plain = plain.trim_end_matches(['/', '\\']);
    if cfg!(windows) {
        plain.replace('/', "\\").to_lowercase()
    } else {
        plain.to_string()
    }
}

/// Reads `git status --porcelain -z --branch` output. `top` is the
/// repository's top folder: Git's paths are relative to it.
pub fn parse_status(top: &Path, output: &[u8]) -> GitStatus {
    let text = String::from_utf8_lossy(output);
    let mut fields = text.split('\0').filter(|field| !field.is_empty());
    let mut status = GitStatus::default();
    while let Some(field) = fields.next() {
        if let Some(branch) = field.strip_prefix("## ") {
            status.branch = branch_name(branch);
            continue;
        }
        if field.len() < 4 {
            continue;
        }
        let (code, rel) = field.split_at(3);
        let mut codes = code.chars();
        let (x, y) = (codes.next().unwrap_or(' '), codes.next().unwrap_or(' '));
        // A rename's old name follows as its own field.
        let from = if x == 'R' || x == 'C' {
            fields.next().map(|old| top.join(old))
        } else {
            None
        };
        let path = top.join(rel.trim_end_matches('/'));
        let change = match (x, y) {
            ('!', '!') => {
                status.ignored.push(key(&path));
                continue;
            }
            ('?', '?') => Change::Untracked,
            ('U', _) | (_, 'U') | ('A', 'A') | ('D', 'D') => Change::Conflict,
            ('D', _) | (_, 'D') => Change::Deleted,
            ('R', _) | (_, 'R') => Change::Renamed,
            ('A', _) => Change::Added,
            _ => Change::Modified,
        };
        status.by_key.insert(key(&path), change);
        status.files.push(FileChange { path, change, from });
    }
    status
}

/// `master...origin/master [ahead 1]` → `master`.
fn branch_name(line: &str) -> String {
    if let Some(name) = line.strip_prefix("No commits yet on ") {
        return name.to_string();
    }
    if line.starts_with("HEAD (no branch)") {
        return "HEAD отсоединён".to_string();
    }
    line.split("...")
        .next()
        .unwrap_or(line)
        .split(' ')
        .next()
        .unwrap_or(line)
        .to_string()
}

/// Runs `git` with `args` in `dir` and returns its standard output.
/// Adds `folder` to Git's trusted folders (`safe.directory`, global).
pub fn trust_folder(folder: &str) -> Result<(), String> {
    let mut command = Command::new("git");
    command.args(["config", "--global", "--add", "safe.directory", folder]);
    hide_console(&mut command);
    let output = command
        .output()
        .map_err(|_| "Git не найден: установите git и добавьте его в PATH.".to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "git config safe.directory: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut command = Command::new("git");
    command
        .args(args)
        .current_dir(dir)
        // Never wait for a password typed in a terminal nobody sees: fail
        // with a message instead. A credential helper window still works.
        .env("GIT_TERMINAL_PROMPT", "0")
        // `status` must not rewrite .git/index by itself: the folder
        // watcher would take that for a new Git state and ask again, in
        // a loop (seen on Windows).
        .env("GIT_OPTIONAL_LOCKS", "0");
    hide_console(&mut command);
    let output = command
        .output()
        .map_err(|_| "Git не найден: установите git и добавьте его в PATH.".to_string())?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        if err.contains("not a git repository") {
            return Err(NOT_A_REPO.to_string());
        }
        return Err(format!("git {}: {}", args.join(" "), err.trim()));
    }
    Ok(output.stdout)
}

/// The error of a folder without a repository; the Git tab offers
/// `git init` on it.
pub const NOT_A_REPO: &str = "Папка не под Git: нет репозитория.";

/// `.gitignore` lines for what the folder holds: dependencies, builds,
/// secrets (`.env`) and editor files.
pub fn gitignore_for(dir: &Path) -> String {
    let has = |name: &str| dir.join(name).exists();
    let mut lines: Vec<&str> = Vec::new();
    if has("package.json") {
        lines.extend([
            "# Node",
            "/node_modules/",
            "npm-debug.log*",
            "yarn-error.log",
            "/dist/",
            "",
        ]);
    }
    if has("Cargo.toml") {
        lines.extend(["# Rust", "/target/", ""]);
    }
    // A Python project: its packaging files, or any script or notebook on top.
    let python_files = std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            name.ends_with(".py") || name.ends_with(".ipynb")
        })
    });
    if python_files
        || has("pyproject.toml")
        || has("requirements.txt")
        || has("setup.py")
        || has("setup.cfg")
    {
        lines.extend([
            "# Python",
            "__pycache__/",
            "*.py[cod]",
            ".venv/",
            "venv/",
            "env/",
            ".env",
            "*.egg-info/",
            "/build/",
            "/dist/",
            ".pytest_cache/",
            ".mypy_cache/",
            ".ruff_cache/",
            ".ipynb_checkpoints/",
            "",
        ]);
    }
    if has("go.mod") {
        lines.extend(["# Go", "/bin/", ""]);
    }
    lines.extend([
        "# Editors and systems",
        ".idea/",
        ".vscode/",
        ".DS_Store",
        "Thumbs.db",
        "*.log",
    ]);
    let mut text = String::new();
    let mut seen = std::collections::HashSet::new();
    for line in lines {
        // A line two sections share (`/dist/`): once.
        if line.is_empty() || line.starts_with('#') || seen.insert(line) {
            text.push_str(line);
            text.push('\n');
        }
    }
    text
}

/// `git init`; with `gitignore` writes one when the folder has none, and
/// with `commit` commits every file the ignore rules let through.
pub fn init(dir: &Path, gitignore: bool, commit: bool) -> Result<String, String> {
    git(dir, &["init"])?;
    let mut done = vec!["Репозиторий создан.".to_string()];
    let ignore = dir.join(".gitignore");
    if gitignore && !ignore.exists() {
        std::fs::write(&ignore, gitignore_for(dir))
            .map_err(|err| format!("Не записать .gitignore: {err}"))?;
        done.push("Добавлен .gitignore.".to_string());
    }
    if commit {
        git(dir, &["add", "-A"])?;
        match git(dir, &["commit", "-m", "Первый коммит"]) {
            Ok(_) => {
                let count = git(dir, &["ls-files"])
                    .map(|out| String::from_utf8_lossy(&out).lines().count())
                    .unwrap_or(0);
                done.push(format!("Первый коммит: файлов {count}."));
            }
            Err(err)
                if err.contains("user.email") || err.contains("Please tell me who you are") =>
            {
                return Err(format!(
                    "{} Коммит не сделан: Git не знает ваше имя и почту. Выполните в терминале:\n\
                     git config --global user.name \"Имя\"\n\
                     git config --global user.email \"почта@example.com\"\n\
                     и нажмите «Закоммитить»: файлы уже отмечены.",
                    done.join(" ")
                ));
            }
            Err(err) if err.contains("nothing to commit") => {
                done.push("Коммитить нечего: папка пуста.".to_string());
            }
            Err(err) => return Err(format!("{} {err}", done.join(" "))),
        }
    }
    Ok(done.join(" "))
}

/// Commits `paths` (and only them) with `message`; new and deleted files
/// included. Returns «short hash: subject» of the new commit.
pub fn commit(dir: &Path, paths: &[PathBuf], message: &str, amend: bool) -> Result<String, String> {
    let paths: Vec<String> = paths
        .iter()
        .map(|path| crate::fs::pretty_path(path))
        .collect();
    let mut add = vec!["add", "-A", "--"];
    add.extend(paths.iter().map(String::as_str));
    git(dir, &add)?;
    let mut commit = vec!["commit", "-m", message];
    if amend {
        commit.push("--amend");
    }
    commit.push("--only");
    commit.push("--");
    commit.extend(paths.iter().map(String::as_str));
    git(dir, &commit)?;
    let head = git(dir, &["log", "-1", "--format=%h: %s"])?;
    Ok(String::from_utf8_lossy(&head).trim().to_string())
}

/// `git push`; the first push of a branch sets its upstream on `origin`.
pub fn push(dir: &Path) -> Result<String, String> {
    match git(dir, &["push"]) {
        Ok(_) => Ok("Отправлено.".to_string()),
        Err(err) if err.contains("has no upstream branch") => {
            git(dir, &["push", "--set-upstream", "origin", "HEAD"])?;
            Ok("Отправлено, ветка связана с origin.".to_string())
        }
        Err(err) => Err(err),
    }
}

/// Local and remote branch names (`origin/HEAD` left out).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Branches {
    pub local: Vec<String>,
    pub remote: Vec<String>,
}

pub fn branches(dir: &Path) -> Result<Branches, String> {
    let list = |args: &[&str]| -> Result<Vec<String>, String> {
        let out = git(dir, args)?;
        Ok(String::from_utf8_lossy(&out)
            .lines()
            .map(str::trim)
            .filter(|name| !name.is_empty() && !name.ends_with("/HEAD") && !name.contains(" -> "))
            .map(str::to_string)
            .collect())
    };
    Ok(Branches {
        local: list(&["branch", "--format=%(refname:short)"])?,
        remote: list(&["branch", "-r", "--format=%(refname:short)"])?,
    })
}

/// Switches to a local branch, or to a remote one through a new local
/// branch that tracks it (`origin/feature` → `feature`).
pub fn checkout(dir: &Path, name: &str) -> Result<String, String> {
    let local = match name.split_once('/') {
        Some((remote, branch)) if is_remote(dir, remote) => branch,
        _ => name,
    };
    git(dir, &["switch", local]).map_err(friendly_checkout_error)?;
    Ok(format!("Ветка {local}."))
}

fn is_remote(dir: &Path, name: &str) -> bool {
    git(dir, &["remote"]).is_ok_and(|out| {
        String::from_utf8_lossy(&out)
            .lines()
            .any(|remote| remote.trim() == name)
    })
}

fn friendly_checkout_error(err: String) -> String {
    if err.contains("would be overwritten") {
        "Нельзя переключиться: незакоммиченные изменения будут потеряны. Закоммитьте их или спрячьте (git stash).".to_string()
    } else {
        err
    }
}

/// Creates a branch from the current commit and switches to it.
pub fn create_branch(dir: &Path, name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() || name.contains(char::is_whitespace) {
        return Err("Имя ветки без пробелов, например feature/login.".to_string());
    }
    git(dir, &["switch", "-c", name])?;
    Ok(format!("Создана ветка {name}."))
}

/// `git pull` for the current branch; a merge gets Git's default message.
pub fn pull(dir: &Path) -> Result<String, String> {
    let out = git(dir, &["pull", "--no-edit"])?;
    let text = String::from_utf8_lossy(&out);
    Ok(
        if text.contains("Already up to date") || text.contains("Уже актуально") {
            "Уже актуально.".to_string()
        } else {
            "Проект обновлён.".to_string()
        },
    )
}

/// The status of the repository that holds `dir`.
pub fn status(dir: &Path) -> Result<GitStatus, String> {
    let top = git(dir, &["rev-parse", "--show-toplevel"])?;
    let top = PathBuf::from(String::from_utf8_lossy(&top).trim());
    let output = git(
        dir,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--branch",
            "--untracked-files=all",
            "--ignored=matching",
        ],
    )?;
    let mut status = parse_status(&top, &output);
    status.picking = picking(dir);
    status.merging = status.picking || merging(dir);
    Ok(status)
}

/// Where Git keeps `name` (inside .git, also in a worktree).
fn git_path(dir: &Path, name: &str) -> Option<PathBuf> {
    let out = git(
        dir,
        &["rev-parse", "--path-format=absolute", "--git-path", name],
    )
    .ok()?;
    Some(PathBuf::from(String::from_utf8_lossy(&out).trim()))
}

fn merging(dir: &Path) -> bool {
    git_path(dir, "MERGE_HEAD").is_some_and(|head| head.exists())
}

fn picking(dir: &Path) -> bool {
    git_path(dir, "CHERRY_PICK_HEAD").is_some_and(|head| head.exists())
}

/// «Конфликт при …: a.php, b.php.»
fn conflict_message(what: &str, dir: &Path) -> String {
    let files = conflicted(dir);
    format!(
        "Конфликт при {what}: {}.",
        if files.is_empty() {
            "есть конфликты".to_string()
        } else {
            files.join(", ")
        }
    )
}

/// Files with unresolved conflicts, relative to the repository top.
fn conflicted(dir: &Path) -> Vec<String> {
    git(dir, &["diff", "--name-only", "--diff-filter=U"])
        .map(|out| {
            String::from_utf8_lossy(&out)
                .lines()
                .filter(|line| !line.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Merges `what` (a branch, a remote branch or a commit) into the current
/// branch. Conflicts leave the merge open: the error lists the files, and
/// [`finish_merge`] or [`abort_merge`] ends it.
pub fn merge(dir: &Path, what: &str) -> Result<String, String> {
    let current = current_branch(dir);
    match git(dir, &["merge", "--no-edit", what]) {
        Ok(out) => {
            let text = String::from_utf8_lossy(&out);
            Ok(if text.contains("Already up to date") || text.contains("Уже актуально") {
                format!("{what} уже слита в {current}.")
            } else if text.contains("Fast-forward") || text.contains("Перемотка") {
                format!("{current} перемотана до {what}.")
            } else {
                format!("{what} слита в {current}.")
            })
        }
        Err(_) if merging(dir) => Err(conflict_message(
            &format!("слиянии {what} в {current}"),
            dir,
        )),
        Err(err) if err.contains("would be overwritten") || err.contains("uncommitted changes") => Err(
            "Нельзя слить: незакоммиченные изменения в тех же файлах. Закоммитьте их или спрячьте (git stash).".to_string(),
        ),
        Err(err) => Err(err),
    }
}

/// Returns the merge (or cherry-pick) to where it started.
pub fn abort_merge(dir: &Path) -> Result<String, String> {
    if picking(dir) {
        git(dir, &["cherry-pick", "--abort"])?;
        return Ok("Перенос коммита прерван, всё как было до него.".to_string());
    }
    git(dir, &["merge", "--abort"])?;
    Ok("Слияние прервано, всё как было до него.".to_string())
}

/// Marks the conflicted files resolved and commits the merge; refuses
/// while a file still holds conflict markers.
pub fn finish_merge(dir: &Path) -> Result<String, String> {
    let top = git(dir, &["rev-parse", "--show-toplevel"])?;
    let top = PathBuf::from(String::from_utf8_lossy(&top).trim());
    let files = conflicted(dir);
    let marked: Vec<&String> = files
        .iter()
        .filter(|file| std::fs::read_to_string(top.join(file)).is_ok_and(|text| has_markers(&text)))
        .collect();
    if !marked.is_empty() {
        let names: Vec<&str> = marked.iter().map(|name| name.as_str()).collect();
        return Err(format!(
            "В файлах ещё есть метки конфликта: {}.",
            names.join(", ")
        ));
    }
    if !files.is_empty() {
        let mut add = vec!["add", "-A", "--"];
        add.extend(files.iter().map(String::as_str));
        git(dir, &add)?;
    }
    let what = if picking(dir) {
        // The message comes from the picked commit; no editor opens.
        git(
            dir,
            &["-c", "core.editor=true", "cherry-pick", "--continue"],
        )?;
        "Перенос коммита завершён"
    } else {
        git(dir, &["commit", "--no-edit"])?;
        "Слияние завершено"
    };
    let head = git(dir, &["log", "-1", "--format=%h: %s"])?;
    Ok(format!(
        "{what} — {}",
        String::from_utf8_lossy(&head).trim()
    ))
}

/// Copies one commit onto the current branch (`git cherry-pick`).
/// Conflicts leave it open like a merge.
pub fn cherry_pick(dir: &Path, hash: &str) -> Result<String, String> {
    let short = &hash[..hash.len().min(7)];
    let current = current_branch(dir);
    match git(dir, &["cherry-pick", hash]) {
        Ok(_) => Ok(format!("Коммит {short} перенесён в {current}.")),
        Err(_) if picking(dir) => Err(conflict_message(
            &format!("переносе {short} в {current}"),
            dir,
        )),
        Err(err) if err.contains("is a merge") => Err(
            "Это коммит слияния: его нельзя перенести целиком. Слейте ветку вместо этого.".to_string(),
        ),
        Err(err) if err.contains("would be overwritten") => Err(
            "Нельзя перенести: незакоммиченные изменения в тех же файлах. Закоммитьте их или спрячьте (stash).".to_string(),
        ),
        Err(err) if err.contains("empty") => {
            let _ = git(dir, &["cherry-pick", "--skip"]);
            Err(format!("Изменения коммита {short} уже есть в {current}."))
        }
        Err(err) => Err(err),
    }
}

/// Removes a branch on the server: `origin/feature` → `git push origin
/// --delete feature`.
pub fn delete_remote_branch(dir: &Path, name: &str) -> Result<String, String> {
    let Some((remote, branch)) = name.split_once('/') else {
        return Err(format!("{name}: не ветка сервера."));
    };
    git(dir, &["push", remote, "--delete", branch])?;
    Ok(format!("Ветка {branch} удалена на {remote}."))
}

/// One `git stash` entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stash {
    /// `stash@{0}`
    pub id: String,
    /// «On main: message» as Git writes it.
    pub message: String,
}

pub fn stashes(dir: &Path) -> Result<Vec<Stash>, String> {
    let out = git(dir, &["stash", "list", "--format=%gd%x1f%gs"])?;
    Ok(String::from_utf8_lossy(&out)
        .lines()
        .filter_map(|line| line.split_once('\u{1f}'))
        .map(|(id, message)| Stash {
            id: id.to_string(),
            message: message.to_string(),
        })
        .collect())
}

/// Puts every change away, new files too, and leaves the folder as the
/// last commit has it.
pub fn stash_save(dir: &Path, message: &str) -> Result<String, String> {
    let mut args = vec!["stash", "push", "--include-untracked"];
    if !message.trim().is_empty() {
        args.extend(["-m", message.trim()]);
    }
    let out = git(dir, &args)?;
    if String::from_utf8_lossy(&out).contains("No local changes") {
        return Err("Прятать нечего: изменений нет.".to_string());
    }
    Ok("Изменения спрятаны (stash).".to_string())
}

/// Brings a stash back; `keep` leaves it in the list (`apply`), else it
/// goes (`pop`). On conflicts the stash stays.
pub fn stash_apply(dir: &Path, id: &str, keep: bool) -> Result<String, String> {
    match git(dir, &["stash", if keep { "apply" } else { "pop" }, id]) {
        Ok(_) => Ok(if keep {
            format!("{id} применён, остался в списке.")
        } else {
            format!("{id} возвращён и удалён из списка.")
        }),
        Err(err) if err.contains("would be overwritten") || err.contains("already exists") => Err(
            "Нельзя вернуть: те же файлы изменены сейчас. Закоммитьте или спрячьте их.".to_string(),
        ),
        Err(_) if !conflicted(dir).is_empty() => Err(format!(
            "{} Исправьте файлы; спрятанное осталось в списке.",
            conflict_message("возврате спрятанного", dir)
        )),
        Err(err) => Err(err),
    }
}

pub fn stash_drop(dir: &Path, id: &str) -> Result<String, String> {
    git(dir, &["stash", "drop", id])?;
    Ok(format!("{id} удалён."))
}

/// A line that starts a conflict block, or ends one.
fn has_markers(text: &str) -> bool {
    text.lines()
        .any(|line| line.starts_with("<<<<<<< ") || line.starts_with(">>>>>>> "))
}

/// Deletes a local branch; `force` deletes it even when not merged.
pub fn delete_branch(dir: &Path, name: &str, force: bool) -> Result<String, String> {
    match git(dir, &["branch", if force { "-D" } else { "-d" }, name]) {
        Ok(_) => Ok(format!("Ветка {name} удалена.")),
        Err(err) if err.contains("not fully merged") => Err(format!(
            "Ветка {name} не слита: её коммиты пропадут. Чтобы удалить всё равно, отметьте «даже если не слита»."
        )),
        Err(err) if err.contains("checked out") || err.contains("Cannot delete") => {
            Err(format!("Нельзя удалить ветку {name}: вы сейчас на ней."))
        }
        Err(err) => Err(err),
    }
}

/// `git fetch --all --prune`: new remote commits and branches, without
/// touching the working files.
pub fn fetch(dir: &Path) -> Result<String, String> {
    git(dir, &["fetch", "--all", "--prune"])?;
    Ok("Изменения с сервера получены (fetch).".to_string())
}

fn current_branch(dir: &Path) -> String {
    git(dir, &["branch", "--show-current"])
        .map(|out| String::from_utf8_lossy(&out).trim().to_string())
        .ok()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "HEAD".to_string())
}

/// The file as the last commit has it, with `\n` line ends; `None` when
/// it is not in the last commit (new, untracked, outside a repository).
pub fn head_text(file: &Path) -> Option<String> {
    let plain = PathBuf::from(crate::fs::pretty_path(file));
    let dir = plain.parent()?;
    let name = plain.file_name()?.to_string_lossy();
    let bytes = git(dir, &["show", &format!("HEAD:./{name}")]).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    Some(crate::text::normalize_newlines(text.into_owned()))
}

/// Loads [`head_text`] for files on background threads.
pub struct BaseLoader {
    wake: Waker,
    sender: Sender<(PathBuf, Option<String>)>,
    receiver: Receiver<(PathBuf, Option<String>)>,
}

impl BaseLoader {
    pub fn new(wake: Waker) -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            wake,
            sender,
            receiver,
        }
    }

    pub fn request(&self, file: PathBuf) {
        let sender = self.sender.clone();
        let wake = self.wake.clone();
        std::thread::spawn(move || {
            let text = head_text(&file);
            let _ = sender.send((file, text));
            wake();
        });
    }

    /// Answers that arrived: file and its committed text.
    pub fn poll(&self) -> Vec<(PathBuf, Option<String>)> {
        self.receiver.try_iter().collect()
    }
}

/// Keeps a console window from flashing up for a child process on Windows.
#[cfg(windows)]
pub(crate) fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
pub(crate) fn hide_console(_command: &mut Command) {}

/// Refreshes the status on a background thread, one run at a time. A
/// request during a run is remembered and served when the run ends.
pub struct GitWatch {
    root: PathBuf,
    wake: Waker,
    sender: Sender<Result<GitStatus, String>>,
    receiver: Receiver<Result<GitStatus, String>>,
    running: bool,
    again: bool,
    /// The last result.
    pub status: Option<Result<GitStatus, String>>,
}

impl GitWatch {
    pub fn new(root: PathBuf, wake: Waker) -> Self {
        let (sender, receiver) = mpsc::channel();
        let mut watch = Self {
            root,
            wake,
            sender,
            receiver,
            running: false,
            again: false,
            status: None,
        };
        watch.refresh();
        watch
    }

    pub fn refresh(&mut self) {
        if self.running {
            self.again = true;
            return;
        }
        self.running = true;
        let root = self.root.clone();
        let sender = self.sender.clone();
        let wake = self.wake.clone();
        std::thread::spawn(move || {
            let _ = sender.send(status(&root));
            wake();
        });
    }

    /// Takes a finished run. `true` when the status changed.
    pub fn poll(&mut self) -> bool {
        let Ok(result) = self.receiver.try_recv() else {
            return false;
        };
        self.running = false;
        self.status = Some(result);
        if std::mem::take(&mut self.again) {
            self.refresh();
        }
        true
    }

    /// The status when Git answered; `None` while the first run goes or
    /// when there is no repository.
    pub fn current(&self) -> Option<&GitStatus> {
        self.status.as_ref()?.as_ref().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_status, Change};
    use std::path::Path;

    #[test]
    fn porcelain_output_parses_into_changes() {
        let top = Path::new("/repo");
        let output = b"## master...origin/master [ahead 1]\0 M app/user.py\0A  app/new.py\0\
R  app/moved.py\0app/old.py\0?? notes.txt\0D  gone.py\0UU merge.py\0!! .venv/\0";
        let status = parse_status(top, output);
        assert_eq!(status.branch, "master");
        let changes: Vec<(String, Change)> = status
            .files
            .iter()
            .map(|file| {
                let rel = file.path.strip_prefix(top).unwrap();
                (rel.to_string_lossy().replace('\\', "/"), file.change)
            })
            .collect();
        assert_eq!(
            changes,
            [
                ("app/user.py".to_string(), Change::Modified),
                ("app/new.py".to_string(), Change::Added),
                ("app/moved.py".to_string(), Change::Renamed),
                ("notes.txt".to_string(), Change::Untracked),
                ("gone.py".to_string(), Change::Deleted),
                ("merge.py".to_string(), Change::Conflict),
            ]
        );
        assert_eq!(
            status.change_of(&top.join("app/user.py")),
            Some(Change::Modified)
        );
        assert_eq!(
            status.change_of(&top.join(".venv/lib/x.py")),
            Some(Change::Ignored)
        );
        assert_eq!(status.change_of(&top.join(".venvx.py")), None);
        assert_eq!(status.change_of(&top.join("app/clean.py")), None);
    }

    #[test]
    fn a_new_repository_names_its_branch() {
        let status = parse_status(Path::new("/r"), b"## No commits yet on main\0");
        assert_eq!(status.branch, "main");
        assert!(status.files.is_empty());
    }

    /// Runs the real `git` in a temporary repository, when git is there.
    #[test]
    fn real_git_status_when_available() {
        let dir = std::env::temp_dir().join(format!("ide-git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ok = std::process::Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(&dir)
            .status()
            .is_ok_and(|status| status.success());
        if !ok {
            return;
        }
        std::fs::write(dir.join("a.txt"), "x").unwrap();
        let status = super::status(&dir).unwrap();
        assert_eq!(status.branch, "main");
        assert_eq!(status.files.len(), 1);
        assert_eq!(status.files[0].change, Change::Untracked);
        assert_eq!(super::head_text(&dir.join("a.txt")), None);
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&dir)
                .status()
                .unwrap()
        };
        git(&["add", "a.txt"]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "x",
        ]);
        std::fs::write(dir.join("a.txt"), "y").unwrap();
        assert_eq!(super::head_text(&dir.join("a.txt")).as_deref(), Some("x"));

        // Only the chosen files go into a commit.
        std::fs::write(dir.join("b.txt"), "b").unwrap();
        std::fs::write(dir.join("c.txt"), "c").unwrap();
        git(&["config", "user.name", "t"]);
        git(&["config", "user.email", "t@t"]);
        let done = super::commit(
            &dir,
            &[dir.join("a.txt"), dir.join("b.txt")],
            "Два файла",
            false,
        )
        .unwrap();
        assert!(done.ends_with(": Два файла"), "{done}");
        let left = super::status(&dir).unwrap();
        let names: Vec<_> = left
            .files
            .iter()
            .map(|file| {
                file.path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, ["c.txt"]);

        // Branches: create, list, switch back.
        super::create_branch(&dir, "feature/x").unwrap();
        assert_eq!(super::status(&dir).unwrap().branch, "feature/x");
        let list = super::branches(&dir).unwrap();
        assert_eq!(list.local, ["feature/x", "main"]);
        super::checkout(&dir, "main").unwrap();
        assert_eq!(super::status(&dir).unwrap().branch, "main");
        assert!(super::create_branch(&dir, "bad name").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Merge with a conflict, refusal while markers remain, finish; then
    /// abort and branch deletion — with the real `git`, when it is there.
    #[test]
    fn merge_conflicts_finish_abort_and_delete() {
        let dir = std::env::temp_dir().join(format!("ide-merge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&dir)
                .env("GIT_AUTHOR_NAME", "T")
                .env("GIT_AUTHOR_EMAIL", "t@t")
                .env("GIT_COMMITTER_NAME", "T")
                .env("GIT_COMMITTER_EMAIL", "t@t")
                .output()
                .is_ok_and(|out| out.status.success())
        };
        if !git(&["init", "-q", "-b", "main"]) {
            return;
        }
        let write = |text: &str| std::fs::write(dir.join("a.txt"), text).unwrap();
        write("one\n");
        git(&["add", "."]);
        git(&["commit", "-qm", "start"]);
        git(&["switch", "-qc", "side"]);
        write("side\n");
        git(&["commit", "-qam", "side"]);
        git(&["switch", "-q", "main"]);
        write("main\n");
        git(&["commit", "-qam", "main"]);
        // The test's committer identity is not seen by `merge`; set it.
        git(&["config", "user.name", "T"]);
        git(&["config", "user.email", "t@t"]);

        let err = super::merge(&dir, "side").unwrap_err();
        assert!(err.contains("Конфликт") && err.contains("a.txt"), "{err}");
        let status = super::status(&dir).unwrap();
        assert!(status.merging);
        assert_eq!(status.files[0].change, Change::Conflict);
        assert!(super::finish_merge(&dir).unwrap_err().contains("метки"));
        write("both\n");
        let done = super::finish_merge(&dir).unwrap();
        assert!(done.starts_with("Слияние завершено"), "{done}");
        assert!(!super::status(&dir).unwrap().merging);
        assert!(super::merge(&dir, "side").unwrap().contains("уже слита"));

        git(&["switch", "-qc", "other", "HEAD~1"]);
        write("other\n");
        git(&["commit", "-qam", "other"]);
        git(&["switch", "-q", "main"]);
        assert!(super::merge(&dir, "other").is_err());
        super::abort_merge(&dir).unwrap();
        assert!(!super::status(&dir).unwrap().merging);
        assert_eq!(
            std::fs::read_to_string(dir.join("a.txt")).unwrap(),
            "both\n"
        );

        assert!(super::delete_branch(&dir, "other", false)
            .unwrap_err()
            .contains("не слита"));
        super::delete_branch(&dir, "other", true).unwrap();
        super::delete_branch(&dir, "side", false).unwrap();
        assert!(super::delete_branch(&dir, "main", false).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Stash, cherry-pick with a conflict, and a branch deleted on the
    /// server — with the real `git`, when it is there.
    #[test]
    fn stash_cherry_pick_and_remote_delete() {
        let base = std::env::temp_dir().join(format!("ide-pick-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dir = base.join("work");
        let server = base.join("server.git");
        std::fs::create_dir_all(&dir).unwrap();
        let run = |at: &Path, args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(at)
                .output()
                .is_ok_and(|out| out.status.success())
        };
        let git = |args: &[&str]| run(&dir, args);
        if !git(&["init", "-q", "-b", "main"]) {
            return;
        }
        git(&["config", "user.name", "T"]);
        git(&["config", "user.email", "t@t"]);
        let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
        write("a.txt", "one\n");
        git(&["add", "."]);
        git(&["commit", "-qm", "start"]);

        // Stash: nothing, then a change and a new file; pop brings both.
        assert!(super::stash_save(&dir, "").unwrap_err().contains("нечего"));
        write("a.txt", "two\n");
        write("new.txt", "new\n");
        super::stash_save(&dir, "wip").unwrap();
        assert!(!dir.join("new.txt").exists());
        let list = super::stashes(&dir).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "stash@{0}");
        assert!(list[0].message.contains("wip"), "{:?}", list);
        super::stash_apply(&dir, "stash@{0}", true).unwrap();
        assert_eq!(super::stashes(&dir).unwrap().len(), 1);
        git(&["checkout", "--", "a.txt"]);
        std::fs::remove_file(dir.join("new.txt")).unwrap();
        super::stash_apply(&dir, "stash@{0}", false).unwrap();
        assert!(dir.join("new.txt").exists());
        assert!(super::stashes(&dir).unwrap().is_empty());
        super::stash_save(&dir, "again").unwrap();
        super::stash_drop(&dir, "stash@{0}").unwrap();
        assert!(super::stashes(&dir).unwrap().is_empty());

        // Cherry-pick: clean, then with a conflict finished by hand.
        git(&["switch", "-qc", "side"]);
        write("b.txt", "b\n");
        git(&["add", "."]);
        git(&["commit", "-qm", "add b"]);
        write("a.txt", "side\n");
        git(&["commit", "-qam", "side a"]);
        let hash = |rev: &str| {
            let out = std::process::Command::new("git")
                .args(["rev-parse", rev])
                .current_dir(&dir)
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        let (add_b, side_a) = (hash("side~1"), hash("side"));
        git(&["switch", "-q", "main"]);
        write("a.txt", "main\n");
        git(&["commit", "-qam", "main a"]);
        assert!(super::cherry_pick(&dir, &add_b)
            .unwrap()
            .contains("перенесён"));
        assert!(dir.join("b.txt").exists());
        let err = super::cherry_pick(&dir, &side_a).unwrap_err();
        assert!(err.contains("Конфликт") && err.contains("a.txt"), "{err}");
        let status = super::status(&dir).unwrap();
        assert!(status.merging && status.picking);
        write("a.txt", "both\n");
        let done = super::finish_merge(&dir).unwrap();
        assert!(done.contains("side a"), "{done}");
        assert!(!super::status(&dir).unwrap().merging);

        // A branch on the server goes away.
        if run(&base, &["init", "-q", "--bare", "server.git"]) {
            git(&["remote", "add", "origin", server.to_str().unwrap()]);
            git(&["push", "-q", "origin", "main", "side"]);
            super::delete_remote_branch(&dir, "origin/side").unwrap();
            assert!(!run(&server, &["rev-parse", "--verify", "-q", "side"]));
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// init with a .gitignore that keeps the venv and .env out of the first
    /// commit — with the real `git`, when it is there.
    #[test]
    fn init_ignores_dependencies_and_secrets() {
        let dir = std::env::temp_dir().join(format!("ide-init-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".venv/lib")).unwrap();
        std::fs::create_dir_all(dir.join("app")).unwrap();
        std::fs::write(dir.join("main.py"), "print('hi')\n").unwrap();
        std::fs::write(dir.join(".env"), "DB_PASSWORD=secret").unwrap();
        std::fs::write(dir.join(".venv/lib/x.py"), "").unwrap();
        std::fs::write(dir.join("app/user.py"), "").unwrap();
        let ignore = super::gitignore_for(&dir);
        assert!(ignore.contains(".venv/") && ignore.contains("\n.env\n"));
        assert!(ignore.contains("__pycache__/") && ignore.contains(".ipynb_checkpoints/"));
        assert!(!ignore.contains("/target/"));
        if std::process::Command::new("git")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        assert_eq!(super::status(&dir).unwrap_err(), super::NOT_A_REPO);
        let configured = std::process::Command::new("git")
            .args(["config", "--global", "user.email"])
            .output()
            .is_ok_and(|out| out.status.success());
        match super::init(&dir, true, true) {
            Ok(done) => {
                assert!(
                    done.contains(".gitignore") && done.contains("Первый коммит"),
                    "{done}"
                );
                let files = super::git(&dir, &["ls-files"]).unwrap();
                let files = String::from_utf8_lossy(&files);
                assert!(files.contains("app/user.py") && files.contains(".gitignore"));
                assert!(
                    !files.contains(".env\n") && !files.contains(".venv/"),
                    "{files}"
                );
            }
            Err(err) => assert!(!configured && err.contains("user.email"), "{err}"),
        }
        assert!(super::status(&dir).is_ok());
        // A second init keeps the repository and the user's .gitignore.
        std::fs::write(dir.join(".gitignore"), "mine\n").unwrap();
        super::init(&dir, true, false).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join(".gitignore")).unwrap(),
            "mine\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
