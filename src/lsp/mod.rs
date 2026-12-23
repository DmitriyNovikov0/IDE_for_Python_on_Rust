//! Language Server Protocol client: code intelligence from a separate
//! server process. Python uses Pyright; any LSP server works the same way.

mod client;
mod position;
mod uri;

use std::path::{Path, PathBuf};

pub use client::{
    LspClient, LspCompletion, LspDiagnostic, LspEdit, LspLocation, LspUpdate, NavKind, ServerState,
};
pub use position::{byte_to_character, character_to_byte, Encoding};

/// `true` when two paths name the same file as far as the IDE and a server
/// are concerned: `\\?\` prefixes ignored, and on Windows also letter case
/// and slash direction (`d:/site/x.php` is `\\?\D:\site\x.php`).
pub fn same_file(a: &Path, b: &Path) -> bool {
    key(a) == key(b)
}

fn key(path: &Path) -> String {
    let plain = crate::fs::pretty_path(path);
    if cfg!(windows) {
        plain.replace('/', "\\").to_lowercase()
    } else {
        plain
    }
}

/// Finds a server program by command name.
///
/// Looks in a `servers` folder next to the exe or above the working
/// directory (as plugins are found), then in `extra` (a language package's
/// own folder), then on `PATH`. On Windows `.exe`, `.cmd` and `.bat` are
/// tried, so servers installed with npm (`pyright-langserver.cmd`) are found.
/// A command with a folder in it is used as given.
pub fn find_program(command: &str, extra: &[PathBuf]) -> Option<PathBuf> {
    let as_given = Path::new(command);
    if as_given.components().count() > 1 {
        return as_given.is_file().then(|| as_given.to_path_buf());
    }
    let names: Vec<String> = if cfg!(windows) {
        if as_given.extension().is_some() {
            vec![command.to_string()]
        } else {
            ["exe", "cmd", "bat"]
                .iter()
                .map(|ext| format!("{command}.{ext}"))
                .collect()
        }
    } else {
        vec![command.to_string()]
    };
    names.iter().find_map(|name| bundled(name)).or_else(|| {
        // The chosen interpreter's PATH first: a server installed into the
        // venv (`pip install pyright`) is found.
        let path_dirs = crate::tools::path()
            .or_else(|| std::env::var_os("PATH"))
            .map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
            .unwrap_or_default();
        extra
            .iter()
            .chain(path_dirs.iter())
            .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
            .find(|candidate| candidate.is_file())
    })
}

fn bundled(file: &str) -> Option<PathBuf> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let cwd = std::env::current_dir().ok();
    exe_dir
        .into_iter()
        .chain(cwd)
        .flat_map(|start| start.ancestors().map(Path::to_path_buf).collect::<Vec<_>>())
        .map(|dir| dir.join("servers").join(file))
        .find(|candidate| candidate.is_file())
}

#[cfg(test)]
mod tests {
    use super::{find_program, LspClient, LspUpdate, ServerState};

    #[test]
    fn programs_are_found_in_extra_folders_and_missing_ones_are_none() {
        let dir = std::env::temp_dir().join(format!("rust-ide-find-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let name = if cfg!(windows) {
            "fake-ls.cmd"
        } else {
            "fake-ls"
        };
        std::fs::write(dir.join(name), "").unwrap();
        assert_eq!(
            find_program("fake-ls", std::slice::from_ref(&dir)),
            Some(dir.join(name))
        );
        assert_eq!(find_program("no-such-server-xyz", &[]), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
    use std::time::{Duration, Instant};

    /// Talks to a real server when `RUST_IDE_TEST_LSP` names one, with its
    /// arguments (`pyright-langserver --stdio`); skipped otherwise, so
    /// `cargo test` needs no server installed.
    #[test]
    fn real_server_reports_undefined_variables() {
        let Ok(command) = std::env::var("RUST_IDE_TEST_LSP") else {
            return;
        };
        let mut words = command.split_whitespace().map(String::from);
        let program = words.next().expect("a program");
        let args: Vec<String> = words.collect();
        let root = std::env::temp_dir().join(format!("rust-ide-lsp-{}", std::process::id()));
        std::fs::create_dir_all(root.join("app")).unwrap();
        let file = root.join("app/demo.py");
        let text = "def f() -> int:\n    return missing\n";
        std::fs::write(&file, text).unwrap();

        let mut client =
            LspClient::start(program.as_ref(), &args, &root, std::sync::Arc::new(|| {})).unwrap();
        client.open(&file, "python", 1, text);
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut found = Vec::new();
        while Instant::now() < deadline && found.is_empty() {
            for update in client.poll() {
                if let LspUpdate::Diagnostics { path, items } = update {
                    if path == file {
                        found = items;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(client.state(), &ServerState::Ready);
        let undefined = found
            .iter()
            .find(|d| d.message.contains("missing"))
            .expect("diagnostic");
        assert_eq!(undefined.start, (1, 11));
        drop(client);
        let _ = std::fs::remove_dir_all(root);
    }
}
