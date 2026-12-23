//! The open folder: a lazy file tree, a directory watch, and file reads.

mod index;
mod load;
mod ops;
mod search;
mod tree;
mod watch;

pub use index::{FileIndex, IndexedFile};
pub use load::{read_text, write_text, Loaded};
pub use ops::{create_dir, create_file, move_to_trash, pretty_path, relative_path, rename, reveal};
pub use search::{
    context_around, first_match, line_of, match_ranges, search_folder, splice_chars, FileHit,
    CONTEXT_LINES,
};
pub use tree::{FileTree, Node};
pub use watch::DirWatch;

/// Directories the tree lists but never expands, and search never walks.
/// `.venv`, `node_modules` and the like are large enough to stall a full walk.
const SKIP_DIRS: &[&str] = &[
    ".venv",
    "venv",
    "__pycache__",
    ".tox",
    ".mypy_cache",
    ".pytest_cache",
    ".ruff_cache",
    ".ipynb_checkpoints",
    "node_modules",
    "target",
    ".git",
];

/// `true` for a folder name in [`SKIP_DIRS`]. Case-insensitive, like NTFS.
fn is_skipped_dir(name: &str) -> bool {
    SKIP_DIRS.iter().any(|skip| name.eq_ignore_ascii_case(skip))
}
