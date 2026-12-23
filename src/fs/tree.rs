use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::is_skipped_dir;

/// One row in the file tree. The `PathBuf` is owned here.
#[derive(Clone, Debug)]
pub struct Node {
    name: String,
    path: PathBuf,
    kind: NodeKind,
}

#[derive(Clone, Debug)]
enum NodeKind {
    File,
    Dir {
        open: bool,
        loaded: bool,
        skipped: bool,
        children: Vec<Node>,
        error: Option<String>,
    },
}

impl Node {
    /// Borrowed file or folder name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Borrowed full path. It lives as long as `&self`.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// `true` for directories, including ones we refuse to expand.
    pub fn is_dir(&self) -> bool {
        matches!(self.kind, NodeKind::Dir { .. })
    }

    /// `true` when the folder is listed but its children are not read.
    pub fn is_skipped(&self) -> bool {
        matches!(self.kind, NodeKind::Dir { skipped: true, .. })
    }

    /// `true` when a directory's children are visible.
    pub fn is_open(&self) -> bool {
        matches!(self.kind, NodeKind::Dir { open: true, .. })
    }

    /// Children, or an empty slice for files and closed folders.
    pub fn children(&self) -> &[Node] {
        match &self.kind {
            NodeKind::Dir { children, open, .. } if *open => children,
            _ => &[],
        }
    }

    /// Mutable children of an open directory, for drawing the tree.
    pub fn children_mut(&mut self) -> &mut [Node] {
        match &mut self.kind {
            NodeKind::Dir {
                children,
                open: true,
                ..
            } => children,
            _ => &mut [],
        }
    }

    /// Read error for a folder, if the last reload failed.
    pub fn error(&self) -> Option<&str> {
        match &self.kind {
            NodeKind::Dir { error, .. } => error.as_deref(),
            NodeKind::File => None,
        }
    }
}

/// The folder the user opened, plus the directories they have expanded.
pub struct FileTree {
    root: PathBuf,
    children: Vec<Node>,
}

impl FileTree {
    /// Reads the top level of `root`. Deeper folders load when opened.
    /// `Result` carries a directory we could not read.
    pub fn load(root: &Path) -> io::Result<Self> {
        let children = read_children(root)?;
        Ok(Self {
            root: root.to_path_buf(),
            children,
        })
    }

    /// A tree with no entries, for a window with loose files and no folder.
    pub fn empty(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            children: Vec::new(),
        }
    }

    /// Borrowed workspace root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Top-level entries.
    pub fn children(&self) -> &[Node] {
        &self.children
    }

    /// Top-level entries, mutable so the window can expand a folder.
    pub fn children_mut(&mut self) -> &mut [Node] {
        &mut self.children
    }

    /// Opens or closes the directory at `path`.
    /// The first open reads that directory and owns the child list.
    pub fn toggle(&mut self, path: &Path) -> io::Result<()> {
        let _ = toggle_at(&mut self.children, path)?;
        Ok(())
    }

    /// Every expanded folder, parents before their children.
    ///
    /// That order lets [`Self::expand`] replay the list: a child folder is
    /// only known once its parent has been read.
    pub fn open_dirs(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        collect_open(&self.children, &mut out);
        out
    }

    /// Opens the folder at `path` if it is loaded and closed. An unknown
    /// path (deleted since, or under a closed parent) is ignored.
    pub fn expand(&mut self, path: &Path) -> io::Result<()> {
        if !self.open_dirs().iter().any(|open| open == path) {
            self.toggle(path)?;
        }
        Ok(())
    }

    /// Re-reads folders that are already open. Expanded state is kept.
    pub fn reload_open_dirs(&mut self) -> io::Result<()> {
        let fresh = read_children(&self.root)?;
        self.children = merge(self.children.clone(), fresh);
        for child in &mut self.children {
            reload_open(child)?;
        }
        Ok(())
    }
}

fn toggle_node(node: &mut Node) -> io::Result<()> {
    let NodeKind::Dir {
        open,
        loaded,
        skipped,
        children,
        error,
    } = &mut node.kind
    else {
        return Ok(());
    };
    if *skipped {
        *open = !*open;
        return Ok(());
    }
    if !*loaded {
        match read_children(&node.path) {
            Ok(next) => {
                *children = next;
                *loaded = true;
                *error = None;
            }
            Err(err) => {
                *error = Some(err.to_string());
                *loaded = true;
            }
        }
    }
    *open = !*open;
    Ok(())
}

fn reload_open(node: &mut Node) -> io::Result<()> {
    let NodeKind::Dir {
        loaded,
        skipped,
        open,
        ..
    } = &node.kind
    else {
        return Ok(());
    };
    if *skipped || !*loaded || !*open {
        return Ok(());
    }
    let fresh = match read_children(&node.path) {
        Ok(next) => next,
        Err(err) => {
            if let NodeKind::Dir { error, .. } = &mut node.kind {
                *error = Some(err.to_string());
            }
            return Ok(());
        }
    };
    let old = match &mut node.kind {
        NodeKind::Dir {
            children, error, ..
        } => {
            *error = None;
            std::mem::take(children)
        }
        NodeKind::File => return Ok(()),
    };
    let mut merged = merge(old, fresh);
    for child in &mut merged {
        reload_open(child)?;
    }
    if let NodeKind::Dir { children, .. } = &mut node.kind {
        *children = merged;
    }
    Ok(())
}

fn merge(mut old: Vec<Node>, fresh: Vec<Node>) -> Vec<Node> {
    let mut merged = Vec::with_capacity(fresh.len());
    for mut child in fresh {
        if let Some(prev) = take_path(&mut old, &child.path) {
            if let NodeKind::Dir {
                open,
                loaded,
                children,
                error,
                skipped: _,
            } = prev.kind
            {
                if let NodeKind::Dir {
                    open: next_open,
                    loaded: next_loaded,
                    children: next_children,
                    error: next_error,
                    skipped: next_skipped,
                } = &mut child.kind
                {
                    if !*next_skipped {
                        *next_open = open;
                        *next_loaded = loaded;
                        *next_children = children;
                        *next_error = error;
                    }
                }
            }
        }
        merged.push(child);
    }
    merged
}

fn collect_open(nodes: &[Node], out: &mut Vec<PathBuf>) {
    for node in nodes {
        if node.is_dir() && node.is_open() && !node.is_skipped() {
            out.push(node.path.clone());
            collect_open(node.children(), out);
        }
    }
}

fn take_path(nodes: &mut Vec<Node>, path: &Path) -> Option<Node> {
    let index = nodes.iter().position(|node| node.path == path)?;
    Some(nodes.swap_remove(index))
}

fn toggle_at(nodes: &mut [Node], path: &Path) -> io::Result<bool> {
    for node in nodes {
        if node.path == path {
            toggle_node(node)?;
            return Ok(true);
        }
        if let NodeKind::Dir { children, .. } = &mut node.kind {
            if toggle_at(children, path)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Lists one directory. Child directories start closed.
/// `Result` is a permission or IO failure for this directory.
pub fn read_children(dir: &Path) -> io::Result<Vec<Node>> {
    let mut nodes = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "." || name == ".." {
            continue;
        }
        let path = entry.path();
        let file_type = entry.file_type()?;
        // Symlinks are leaves. Following them could loop.
        let kind = if file_type.is_symlink() || !file_type.is_dir() {
            NodeKind::File
        } else {
            let skipped = is_skipped_dir(&name);
            NodeKind::Dir {
                open: false,
                loaded: skipped,
                skipped,
                children: Vec::new(),
                error: None,
            }
        };
        nodes.push(Node { name, path, kind });
    }
    nodes.sort_by(|a, b| {
        let rank = |node: &Node| if node.is_dir() { 0 } else { 1 };
        rank(a)
            .cmp(&rank(b))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(nodes)
}

#[cfg(test)]
mod tests {
    use super::FileTree;
    use std::fs;
    use std::path::PathBuf;

    fn scratch() -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "rust-ide-tree-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(path.join("app")).unwrap();
        fs::create_dir_all(path.join(".venv/lib")).unwrap();
        fs::write(path.join("app/user.py"), "import os\n").unwrap();
        fs::write(path.join("pyproject.toml"), "[project]\n").unwrap();
        path
    }

    #[test]
    fn lists_the_top_level_and_skips_venv_children() {
        let root = scratch();
        let mut tree = FileTree::load(&root).unwrap();
        let names: Vec<_> = tree.children().iter().map(|node| node.name()).collect();
        assert_eq!(names, vec![".venv", "app", "pyproject.toml"]);
        let venv = tree
            .children()
            .iter()
            .find(|node| node.name() == ".venv")
            .unwrap();
        assert!(venv.is_skipped());
        let app = tree
            .children()
            .iter()
            .find(|node| node.name() == "app")
            .unwrap()
            .path()
            .to_path_buf();
        tree.toggle(&app).unwrap();
        let files: Vec<_> = tree
            .children()
            .iter()
            .find(|node| node.name() == "app")
            .unwrap()
            .children()
            .iter()
            .map(|node| node.name())
            .collect();
        assert_eq!(files, vec!["user.py"]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn open_dirs_replay_in_parent_first_order() {
        let root = scratch();
        fs::create_dir_all(root.join("app/Models")).unwrap();
        let mut tree = FileTree::load(&root).unwrap();
        tree.expand(&root.join("app")).unwrap();
        tree.expand(&root.join("app/Models")).unwrap();
        // Expanding an open folder again must not close it.
        tree.expand(&root.join("app")).unwrap();
        let open = tree.open_dirs();
        assert_eq!(open, vec![root.join("app"), root.join("app/Models")]);

        let mut fresh = FileTree::load(&root).unwrap();
        for dir in &open {
            fresh.expand(dir).unwrap();
        }
        fresh.expand(&root.join("gone")).unwrap();
        assert_eq!(fresh.open_dirs(), open);
        let _ = fs::remove_dir_all(root);
    }
}
