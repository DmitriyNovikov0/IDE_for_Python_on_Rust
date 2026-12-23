//! List of every project file, for Go to File. Built on a background
//! thread, so opening a big project never freezes the window.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::is_skipped_dir;
use crate::Waker;

/// Stop walking after this many files. A project that big is better served
/// by narrowing the folder than by a longer list.
const MAX_FILES: usize = 200_000;

/// One file, with its path relative to the project root using `/`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexedFile {
    pub relative: String,
    /// Byte offset in `relative` where the file name starts.
    name_at: usize,
}

impl IndexedFile {
    /// `relative` uses `/` between folders, as the index stores it.
    pub fn new(relative: String) -> Self {
        let name_at = relative.rfind('/').map_or(0, |slash| slash + 1);
        Self { relative, name_at }
    }

    pub fn name(&self) -> &str {
        &self.relative[self.name_at..]
    }

    /// Folder part, without the trailing `/`; empty for files in the root.
    pub fn folder(&self) -> &str {
        self.relative[..self.name_at].trim_end_matches('/')
    }
}

/// Snapshot of the project's files. `None` until the first walk finishes.
type Shared = Arc<Mutex<Option<Arc<Vec<IndexedFile>>>>>;

pub struct FileIndex {
    root: PathBuf,
    files: Shared,
    /// Each walk takes a number; only the newest one may publish, so a slow
    /// old walk can never overwrite a newer list.
    latest: Arc<AtomicU64>,
    wake: Waker,
    /// `false` for loose files: there is no folder to walk.
    walks: bool,
}

impl FileIndex {
    /// Starts the first walk of `root`. `wake` repaints when it is done.
    pub fn build(root: PathBuf, wake: Waker) -> Self {
        let index = Self {
            root,
            files: Arc::default(),
            latest: Arc::default(),
            wake,
            walks: true,
        };
        index.rebuild();
        index
    }

    /// An index that stays empty: no folder is open.
    pub fn empty(root: PathBuf, wake: Waker) -> Self {
        Self {
            root,
            files: Arc::new(Mutex::new(Some(Arc::new(Vec::new())))),
            latest: Arc::default(),
            wake,
            walks: false,
        }
    }

    /// Walks the folder again. The previous list stays usable meanwhile.
    pub fn rebuild(&self) {
        if !self.walks {
            return;
        }
        let ticket = self.latest.fetch_add(1, Ordering::SeqCst) + 1;
        let (root, files, latest, wake) = (
            self.root.clone(),
            Arc::clone(&self.files),
            Arc::clone(&self.latest),
            self.wake.clone(),
        );
        let spawned = std::thread::Builder::new()
            .name("file-index".to_string())
            .spawn(move || {
                let list = Arc::new(walk(&root));
                if latest.load(Ordering::SeqCst) == ticket {
                    *files.lock().unwrap_or_else(|err| err.into_inner()) = Some(list);
                    wake();
                }
            });
        if spawned.is_err() {
            eprintln!("file index: could not start a thread");
        }
    }

    /// The newest finished list, or `None` while the first walk runs.
    pub fn files(&self) -> Option<Arc<Vec<IndexedFile>>> {
        self.files
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .clone()
    }
}

/// Every file under `root`, sorted, skipping `vendor`, `node_modules`,
/// `target`, and `.git` like the tree does. Unreadable folders are skipped.
fn walk(root: &Path) -> Vec<IndexedFile> {
    let mut out = Vec::new();
    let mut stack = vec![PathBuf::new()];
    while let Some(relative_dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(root.join(&relative_dir)) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative = relative_dir.join(&name);
            if kind.is_dir() {
                if !is_skipped_dir(&name) {
                    stack.push(relative);
                }
            } else if kind.is_file() {
                out.push(IndexedFile::new(to_slashes(&relative)));
                if out.len() >= MAX_FILES {
                    out.sort_by(|a, b| a.relative.cmp(&b.relative));
                    return out;
                }
            }
        }
    }
    out.sort_by(|a, b| a.relative.cmp(&b.relative));
    out
}

fn to_slashes(path: &Path) -> String {
    path.components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::{walk, IndexedFile};
    use std::fs;

    #[test]
    fn walk_lists_project_files_but_not_the_venv() {
        let root = std::env::temp_dir().join(format!("rust-ide-index-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("app/api")).unwrap();
        fs::create_dir_all(root.join(".venv/lib")).unwrap();
        fs::create_dir_all(root.join("app/__pycache__")).unwrap();
        fs::write(root.join("app/api/users.py"), "").unwrap();
        fs::write(root.join(".venv/lib/big.py"), "").unwrap();
        fs::write(root.join("app/__pycache__/users.cpython-312.pyc"), "").unwrap();
        fs::write(root.join("Makefile"), "").unwrap();
        let files: Vec<String> = walk(&root).into_iter().map(|f| f.relative).collect();
        assert_eq!(files, ["Makefile", "app/api/users.py"]);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn name_and_folder_split_at_the_last_slash() {
        let file = IndexedFile::new("app/models/user.py".to_string());
        assert_eq!((file.name(), file.folder()), ("user.py", "app/models"));
        let top = IndexedFile::new("Makefile".to_string());
        assert_eq!((top.name(), top.folder()), ("Makefile", ""));
    }
}
