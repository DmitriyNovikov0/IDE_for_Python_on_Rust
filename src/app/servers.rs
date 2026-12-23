//! Language servers of the open project: one per language, started the
//! first time a file of that language is open in a tab.
//!
//! Each language uses the server its package names in `package.json`
//! (Pyright for Python), when it is installed on the computer.
//! A missing server is not an error: the file keeps its colors and the
//! status bar says how to install the server.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::languages::FileLanguage;
use crate::lsp::{find_program, LspClient, ServerState};
use crate::Waker;

/// What it takes to start the server for one language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerRequest {
    /// One server per key: the package id.
    pub key: String,
    /// "Python", shown in the status bar.
    pub language: String,
    /// "Pyright".
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    /// `languageId` for `textDocument/didOpen`.
    pub language_id: String,
    pub install: Option<String>,
    /// Folders searched before `PATH`: the package's own folder.
    pub extra_dirs: Vec<PathBuf>,
}

/// The server a file in `language` needs, if its language has one.
pub fn request_for(language: &FileLanguage) -> Option<ServerRequest> {
    match language {
        FileLanguage::Plain => None,
        FileLanguage::Package(package) => {
            let spec = package.server.as_ref()?;
            Some(ServerRequest {
                key: package.id.clone(),
                language: package.name.clone(),
                name: spec.name.clone(),
                command: spec.command.clone(),
                args: spec.args.clone(),
                language_id: spec.language_id.clone(),
                install: spec.install.clone(),
                extra_dirs: vec![package.dir.clone()],
            })
        }
    }
}

/// A line of «Настройки → Языки».
pub struct LanguageRow {
    pub name: String,
    /// ".py .pyi", or a note for plain text.
    pub files: String,
    /// `Err` when the grammar did not load: the file opens without colors.
    pub grammar: Result<(), String>,
    pub server: Option<ServerRow>,
}

pub struct ServerRow {
    pub name: String,
    /// Where the program was found; `None`: not installed.
    pub found: Option<PathBuf>,
    pub command: String,
    pub install: Option<String>,
}

/// Every language with what it has, for the Settings page. Looks for each
/// server program, so it is built once, when the window opens.
pub fn language_rows() -> Vec<LanguageRow> {
    FileLanguage::all()
        .into_iter()
        .map(|language| {
            let (files, grammar) = match &language {
                FileLanguage::Package(package) => (
                    package
                        .extensions()
                        .iter()
                        .map(|ext| format!(".{ext}"))
                        .collect::<Vec<_>>()
                        .join(" "),
                    match &package.grammar_error {
                        Some(err) => Err(err.clone()),
                        None => Ok(()),
                    },
                ),
                FileLanguage::Plain => ("остальные файлы".to_string(), Ok(())),
            };
            let server = request_for(&language).map(|request| ServerRow {
                found: find_program(&request.command, &request.extra_dirs),
                name: request.name,
                command: request.command,
                install: request.install,
            });
            LanguageRow {
                name: language.label().to_string(),
                files,
                grammar,
                server,
            }
        })
        .collect()
}

/// One language's server, or why there is none.
pub struct Server {
    pub request: ServerRequest,
    pub client: Result<LspClient, String>,
}

impl Server {
    /// "Python: Pyright — работает", for the status bar.
    pub fn status(&self) -> String {
        let ServerRequest { language, name, .. } = &self.request;
        match &self.client {
            Err(_) => format!("{language}: без сервера"),
            Ok(client) => match client.state() {
                ServerState::Starting => format!("{language}: {name} запускается…"),
                ServerState::Ready => format!("{language}: {name} — работает"),
                ServerState::Failed(why) => format!("{language}: {name} остановлен ({why})"),
            },
        }
    }

    /// Why there is no server and how to get one, for the status tooltip.
    pub fn note(&self) -> Option<&str> {
        self.client.as_ref().err().map(String::as_str)
    }
}

/// Every server of the project, by [`ServerRequest::key`].
#[derive(Default)]
pub struct Servers {
    pub by_key: HashMap<String, Server>,
}

impl Servers {
    /// Starts the server for `request` unless it was already tried. A
    /// server that is missing is tried again only when the project reopens.
    pub fn ensure(&mut self, request: &ServerRequest, root: &Path, wake: &Waker) {
        if self.by_key.contains_key(&request.key) {
            return;
        }
        let client = start(request, root, wake);
        self.by_key.insert(
            request.key.clone(),
            Server {
                request: request.clone(),
                client,
            },
        );
    }

    pub fn for_language(&self, language: &FileLanguage) -> Option<&Server> {
        self.by_key.get(&request_for(language)?.key)
    }

    pub fn client_for(&mut self, language: &FileLanguage) -> Option<&mut LspClient> {
        let key = request_for(language)?.key;
        self.by_key.get_mut(&key)?.client.as_mut().ok()
    }
}

fn start(request: &ServerRequest, root: &Path, wake: &Waker) -> Result<LspClient, String> {
    let Some(program) = find_program(&request.command, &request.extra_dirs) else {
        let mut note = format!(
            "Языковой сервер {} не найден: нет «{}» в servers\\ и в PATH.",
            request.name, request.command
        );
        if let Some(install) = &request.install {
            note.push_str(&format!("\nУстановка: {install}"));
        }
        note.push_str("\nПосле установки откройте проект заново.");
        return Err(note);
    };
    LspClient::start(&program, &request.args, root, wake.clone())
        .map_err(|err| format!("{}: {err}", request.name))
}

#[cfg(test)]
mod tests {
    use super::{request_for, ServerRequest, Servers};
    use crate::languages::FileLanguage;
    use std::sync::Arc;

    #[test]
    fn plain_text_has_no_server() {
        assert!(request_for(&FileLanguage::PLAIN).is_none());
    }

    #[test]
    fn a_missing_server_is_noted_once_with_the_install_hint() {
        let request = ServerRequest {
            key: "test".into(),
            language: "Python".into(),
            name: "Pyright".into(),
            command: "no-such-language-server-xyz".into(),
            args: Vec::new(),
            language_id: "python".into(),
            install: Some("npm install -g xyz".into()),
            extra_dirs: Vec::new(),
        };
        let mut servers = Servers::default();
        let wake: crate::Waker = Arc::new(|| {});
        servers.ensure(&request, &std::env::temp_dir(), &wake);
        let server = &servers.by_key["test"];
        let note = server.note().unwrap();
        assert!(note.contains("npm install -g xyz"), "{note}");
        assert_eq!(server.status(), "Python: без сервера");
    }
}
