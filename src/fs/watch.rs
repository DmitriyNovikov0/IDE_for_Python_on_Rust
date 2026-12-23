use std::path::Path;
use std::sync::mpsc::{self, Receiver};

use notify::{RecommendedWatcher, RecursiveMode, Watcher};

use super::is_skipped_dir;
use crate::Waker;

/// Watches a folder and wakes the UI when something changes.
///
/// `_watcher` is never read. It is stored so the watch stays alive:
/// dropping it would stop the events. The callback owns the sender.
pub struct DirWatch {
    _watcher: RecommendedWatcher,
    rx: Receiver<()>,
    /// A commit, checkout or `git add` touched `.git`: the Git status is
    /// read again, the tree is not.
    git_rx: Receiver<()>,
}

impl DirWatch {
    /// Starts a recursive watch. `Result` is a notify error (often the
    /// inotify limit on a huge tree). The folder is still usable without it.
    ///
    /// Events only inside `.venv`, `__pycache__`, `node_modules`, `target`, or `.git` are
    /// dropped: the tree never expands those, and a `cargo build` or
    /// `pip install` would otherwise reload the tree thousands of times.
    pub fn open(path: &Path, wake: Waker) -> notify::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let (git_tx, git_rx) = mpsc::channel();
        let root = path.to_path_buf();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                if let Ok(event) = &event {
                    if event
                        .paths
                        .iter()
                        .any(|changed| is_git_state(&root, changed))
                    {
                        let _ = git_tx.send(());
                        wake();
                    }
                    if !event.paths.is_empty()
                        && event
                            .paths
                            .iter()
                            .all(|changed| in_skipped_dir(&root, changed))
                    {
                        return;
                    }
                }
                let _ = tx.send(());
                wake();
            })?;
        watcher.watch(path, RecursiveMode::Recursive)?;
        Ok(Self {
            _watcher: watcher,
            rx,
            git_rx,
        })
    }

    /// `true` when at least one event arrived since the last poll.
    /// The messages carry no path; the tree re-reads open folders.
    pub fn poll(&self) -> bool {
        let mut dirty = false;
        while self.rx.try_recv().is_ok() {
            dirty = true;
        }
        dirty
    }
}

impl DirWatch {
    /// `true` when Git's state changed since the last poll.
    pub fn poll_git(&self) -> bool {
        let mut changed = false;
        while self.git_rx.try_recv().is_ok() {
            changed = true;
        }
        changed
    }
}

/// `true` for files whose change means a new Git status: the current
/// branch (`HEAD`), the index, and branch tips.
fn is_git_state(root: &Path, changed: &Path) -> bool {
    let Ok(relative) = changed.strip_prefix(root.join(".git")) else {
        return false;
    };
    let first = relative
        .components()
        .next()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .unwrap_or_default();
    matches!(
        first.as_str(),
        "HEAD" | "index" | "refs" | "ORIG_HEAD" | "MERGE_HEAD"
    )
}

/// `true` when `changed` sits below a skipped folder of `root`.
///
/// The skipped folder itself (created, renamed, deleted) still counts:
/// the tree shows it as a row.
fn in_skipped_dir(root: &Path, changed: &Path) -> bool {
    let Ok(relative) = changed.strip_prefix(root) else {
        return false;
    };
    let mut parts = relative.components().peekable();
    while let Some(part) = parts.next() {
        let name = part.as_os_str().to_string_lossy();
        // `.rust-ide` is shown and opens, but the IDE writes its session
        // there all the time: that is no news for the tree.
        let own = name == crate::session::PROJECT_DIR;
        if parts.peek().is_some() && (own || is_skipped_dir(&name)) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{in_skipped_dir, is_git_state};

    #[test]
    fn git_state_files_are_told_apart() {
        let root = Path::new("/p");
        assert!(is_git_state(root, Path::new("/p/.git/index")));
        assert!(is_git_state(root, Path::new("/p/.git/refs/heads/main")));
        assert!(!is_git_state(root, Path::new("/p/.git/objects/ab/cdef")));
        assert!(!is_git_state(root, Path::new("/p/app/index")));
    }
    use std::path::Path;

    #[test]
    fn events_under_the_venv_and_caches_are_ignored() {
        let root = Path::new("/p");
        assert!(in_skipped_dir(root, Path::new("/p/.venv/lib/x.py")));
        assert!(in_skipped_dir(root, Path::new("/p/app/__pycache__/x.pyc")));
        assert!(in_skipped_dir(root, Path::new("/p/target/debug/a.o")));
        assert!(in_skipped_dir(
            root,
            Path::new("/p/app/node_modules/x/y.js")
        ));
        assert!(!in_skipped_dir(root, Path::new("/p/.venv")));
        assert!(!in_skipped_dir(root, Path::new("/p/app/user.py")));
        assert!(!in_skipped_dir(root, Path::new("/elsewhere/.venv/x")));
        assert!(!in_skipped_dir(root, Path::new("/p/vendor/x.py")));
        assert!(in_skipped_dir(
            root,
            Path::new("/p/.rust-ide/workspace.ini")
        ));
        assert!(!in_skipped_dir(root, Path::new("/p/.rust-ide")));
    }
}
