//! Language packages: grammars and settings loaded at start, no rebuild.
//!
//! A package is a folder `languages/<id>/` with:
//! - `package.json`: name, file extensions, comment tokens, language server;
//! - the grammar library (`grammar.dll`, `grammar.so`, `grammar.dylib`);
//! - `highlights.scm`: the tree-sitter query that colors the text;
//! - `injections.scm` (optional): pieces in other languages, such as
//!   JavaScript in `<script>`, colored by those languages' packages.
//!
//! The grammar library exports one function that returns the tree-sitter
//! language. By default it is `ide_language`; a grammar built with the
//! `tree-sitter build` tool exports `tree_sitter_<name>`, and
//! `"grammar": { "symbol": "tree_sitter_python" }` names it.
//!
//! Packages are searched in `languages/` next to the program (or a parent of
//! the working folder), then in the user's settings folder. The first
//! package with a given id wins.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use crate::highlight::Language;
use libloading::Library;
use serde_json::Value;

/// A language server a package asks for. Started on demand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerSpec {
    /// Shown in the status bar ("Pyright"); the command when not given.
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    /// `languageId` sent in `textDocument/didOpen`.
    pub language_id: String,
    /// How to install the server, shown when it is not found.
    pub install: Option<String>,
}

/// One loaded package.
pub struct Package {
    pub id: String,
    pub name: String,
    pub dir: PathBuf,
    /// Lower-case, without the dot.
    extensions: Vec<String>,
    /// Exact file names such as `Dockerfile`, compared case-insensitively.
    filenames: Vec<String>,
    pub line_comment: Option<String>,
    pub block_comment: Option<(String, String)>,
    pub server: Option<ServerSpec>,
    /// `None` when the grammar did not load; `grammar_error` says why.
    pub language: Option<Language>,
    pub highlights: String,
    /// Empty when the package has no `injections.scm`.
    pub injections: String,
    pub grammar_error: Option<String>,
}

impl std::fmt::Debug for Package {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Package").field("id", &self.id).finish()
    }
}

impl Package {
    pub fn matches(&self, path: &Path) -> bool {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if self
            .filenames
            .iter()
            .any(|known| known.eq_ignore_ascii_case(name))
        {
            return true;
        }
        let ext = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        !ext.is_empty() && self.extensions.contains(&ext)
    }

    /// File extensions, lower-case, without the dot.
    pub fn extensions(&self) -> &[String] {
        &self.extensions
    }

    /// `(prefix, suffix)` for toggling a comment on a line.
    pub fn comment_tokens(&self) -> Option<(String, String)> {
        if let Some(line) = &self.line_comment {
            return Some((line.clone(), String::new()));
        }
        self.block_comment.clone()
    }
}

/// The packages of this run, scanned on first use.
pub fn registry() -> &'static Registry {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    REGISTRY.get_or_init(Registry::load)
}

/// What a file is written in: a language package, or plain text.
#[derive(Clone, Debug)]
pub enum FileLanguage {
    Plain,
    Package(Arc<Package>),
}

impl PartialEq for FileLanguage {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Plain, Self::Plain) => true,
            (Self::Package(a), Self::Package(b)) => a.id == b.id,
            _ => false,
        }
    }
}

impl FileLanguage {
    pub const PLAIN: Self = Self::Plain;

    /// The package that claims the file, or plain text.
    pub fn detect(path: &Path) -> Self {
        Self::detect_in(path, registry())
    }

    pub fn detect_in(path: &Path, registry: &Registry) -> Self {
        registry.for_path(path).map_or(Self::PLAIN, Self::Package)
    }

    /// Plain text, then every package by name: the list of the status
    /// bar's language picker.
    pub fn all() -> Vec<Self> {
        let mut packages: Vec<Self> = registry()
            .all()
            .iter()
            .cloned()
            .map(Self::Package)
            .collect();
        packages.sort_by_key(|language| language.label().to_lowercase());
        std::iter::once(Self::PLAIN).chain(packages).collect()
    }

    pub fn label(&self) -> &str {
        match self {
            Self::Plain => "Текст",
            Self::Package(package) => &package.name,
        }
    }

    /// The package's id (`python`), or `None` for plain text.
    pub fn id(&self) -> Option<&str> {
        match self {
            Self::Plain => None,
            Self::Package(package) => Some(&package.id),
        }
    }

    pub fn is_python(&self) -> bool {
        self.id() == Some("python")
    }
}

/// Every package found at start.
#[derive(Default)]
pub struct Registry {
    packages: Vec<Arc<Package>>,
    /// Folders that were not packages, with the reason. Shown in Settings.
    pub errors: Vec<String>,
    /// Folders searched for packages, in order. Shown in Settings.
    pub roots: Vec<PathBuf>,
}

impl Registry {
    /// Scans the standard folders. Never fails: a broken package is skipped
    /// and listed in `errors`.
    pub fn load() -> Self {
        let mut dirs: Vec<PathBuf> = bundled_dir().into_iter().collect();
        if let Some(config) = crate::settings::config_dir() {
            dirs.push(config.join("languages"));
        }
        Self::load_from(&dirs)
    }

    pub fn load_from(roots: &[PathBuf]) -> Self {
        let mut registry = Self {
            roots: roots.to_vec(),
            ..Self::default()
        };
        for root in roots {
            let Ok(entries) = std::fs::read_dir(root) else {
                continue;
            };
            let mut dirs: Vec<PathBuf> = entries
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.path())
                .filter(|path| path.join("package.json").is_file())
                .collect();
            dirs.sort();
            for dir in dirs {
                match read_package(&dir) {
                    Ok(package) => {
                        if registry.packages.iter().any(|known| known.id == package.id) {
                            continue;
                        }
                        if let Some(err) = &package.grammar_error {
                            registry.errors.push(format!("{}: {err}", dir.display()));
                        }
                        registry.packages.push(Arc::new(package));
                    }
                    Err(err) => registry.errors.push(format!("{}: {err}", dir.display())),
                }
            }
        }
        registry
    }

    pub fn for_path(&self, path: &Path) -> Option<Arc<Package>> {
        self.packages
            .iter()
            .find(|package| package.matches(path))
            .cloned()
    }

    #[allow(dead_code)] // language selector, next steps
    pub fn by_id(&self, id: &str) -> Option<Arc<Package>> {
        self.packages
            .iter()
            .find(|package| package.id == id)
            .cloned()
    }

    pub fn all(&self) -> &[Arc<Package>] {
        &self.packages
    }
}

/// First `languages` folder with a package, walking up from the working
/// folder and then from the program's folder. A folder outside `target/`
/// wins, like the plugin search.
fn bundled_dir() -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let mut under_target = None;
    for start in cwd.into_iter().chain(exe_dir) {
        for dir in start.ancestors() {
            let candidate = dir.join("languages");
            let has_package = std::fs::read_dir(&candidate).is_ok_and(|entries| {
                entries
                    .filter_map(|entry| entry.ok())
                    .any(|entry| entry.path().join("package.json").is_file())
            });
            if !has_package {
                continue;
            }
            let in_target = candidate
                .components()
                .any(|part| part.as_os_str() == "target");
            if !in_target {
                return Some(candidate);
            }
            under_target.get_or_insert(candidate);
        }
    }
    under_target
}

fn read_package(dir: &Path) -> Result<Package, String> {
    let text = std::fs::read_to_string(dir.join("package.json"))
        .map_err(|err| format!("package.json: {err}"))?;
    let json: Value = serde_json::from_str(&text).map_err(|err| format!("package.json: {err}"))?;
    let fallback_id = dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("language")
        .to_string();
    let id = str_field(&json, "id").unwrap_or(fallback_id);
    let name = str_field(&json, "name").unwrap_or_else(|| id.clone());
    let extensions = str_list(&json["extensions"])
        .into_iter()
        .map(|ext| ext.trim_start_matches('.').to_ascii_lowercase())
        .collect();
    let filenames = str_list(&json["filenames"]);
    let comments = &json["comments"];
    let line_comment = comments["line"].as_str().map(str::to_string);
    let block_comment = match str_list(&comments["block"]).as_slice() {
        [open, close] => Some((open.clone(), close.clone())),
        _ => None,
    };
    let server_json = &json["languageServer"];
    let server = server_json["command"].as_str().map(|command| ServerSpec {
        name: str_field(server_json, "name").unwrap_or_else(|| command.to_string()),
        command: command.to_string(),
        args: str_list(&server_json["args"]),
        language_id: server_json["languageId"]
            .as_str()
            .unwrap_or(&id)
            .to_string(),
        install: str_field(server_json, "install"),
    });

    let highlights_file = json["highlights"].as_str().unwrap_or("highlights.scm");
    let highlights = std::fs::read_to_string(dir.join(highlights_file)).unwrap_or_default();
    let injections_file = json["injections"].as_str().unwrap_or("injections.scm");
    let injections = std::fs::read_to_string(dir.join(injections_file)).unwrap_or_default();

    let grammar = &json["grammar"];
    let file = grammar["file"].as_str().unwrap_or("grammar");
    let symbol = grammar["symbol"].as_str().unwrap_or("ide_language");
    let library = dir.join(format!("{file}.{}", std::env::consts::DLL_EXTENSION));
    let (language, grammar_error) = match load_grammar(&library, symbol) {
        Ok(language) => (Some(language), None),
        Err(err) => (None, Some(err)),
    };

    Ok(Package {
        id,
        name,
        dir: dir.to_path_buf(),
        extensions,
        filenames,
        line_comment,
        block_comment,
        server,
        language,
        highlights,
        injections,
        grammar_error,
    })
}

/// Loads the grammar library and asks it for the language.
///
/// The library stays loaded for the life of the program: a `Language`
/// points into its code, and grammars are few and small.
fn load_grammar(path: &Path, symbol: &str) -> Result<Language, String> {
    if !path.is_file() {
        return Err(format!("нет файла грамматики {}", path.display()));
    }
    // SAFETY: loading a library runs its initializers. Packages are code the
    // user installed, the same trust as the plugins folder.
    let library = unsafe { Library::new(path) }.map_err(|err| err.to_string())?;
    let library: &'static Library = Box::leak(Box::new(library));
    let name = format!("{symbol}\0");
    // SAFETY: the grammar contract is `extern "C" fn() -> *const TSLanguage`,
    // the signature every tree-sitter grammar exports.
    let function = unsafe { library.get::<unsafe extern "C" fn() -> *const ()>(name.as_bytes()) }
        .map_err(|_| format!("в {} нет функции {symbol}", path.display()))?;
    let raw: unsafe extern "C" fn() -> *const () = *function;
    // SAFETY: as above; the library is never unloaded.
    let language = Language::new(unsafe { tree_sitter_language::LanguageFn::from_raw(raw) });
    let abi = language.abi_version();
    if !(tree_sitter::MIN_COMPATIBLE_LANGUAGE_VERSION..=tree_sitter::LANGUAGE_VERSION)
        .contains(&abi)
    {
        return Err(format!("грамматика ABI {abi} не поддерживается"));
    }
    Ok(language)
}

fn str_field(json: &Value, key: &str) -> Option<String> {
    json[key]
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn str_list(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{FileLanguage, Registry};
    use std::path::Path;

    fn write_package(root: &Path, id: &str, json: &str) {
        let dir = root.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("package.json"), json).unwrap();
    }

    #[test]
    fn reads_fields_and_matches_paths() {
        let root = std::env::temp_dir().join(format!("ide-lang-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        write_package(
            &root,
            "python",
            r##"{"id":"python","name":"Python","extensions":[".py","PYI"],
                "filenames":["SConstruct"],"comments":{"line":"#"},
                "languageServer":{"command":"pyright-langserver","args":["--stdio"]}}"##,
        );
        write_package(&root, "broken", "{ not json");
        let registry = Registry::load_from(std::slice::from_ref(&root));
        let python = registry.for_path(Path::new("a/b.PY")).unwrap();
        assert_eq!(python.name, "Python");
        assert!(registry.for_path(Path::new("x/sconstruct")).is_some());
        assert!(registry.for_path(Path::new("x.rs")).is_none());
        assert_eq!(python.comment_tokens(), Some(("#".into(), String::new())));
        let server = python.server.as_ref().unwrap();
        assert_eq!(server.args, ["--stdio"]);
        assert_eq!(server.language_id, "python");
        // No grammar file: the package loads, without colors, and says why.
        assert!(python.language.is_none());
        assert!(python.grammar_error.is_some());
        assert!(registry.errors.iter().any(|err| err.contains("broken")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn packages_decide_the_language() {
        let root = std::env::temp_dir().join(format!("ide-lang-pick-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        write_package(
            &root,
            "python",
            r#"{"id":"python","name":"Python","extensions":["py"]}"#,
        );
        let registry = Registry::load_from(std::slice::from_ref(&root));
        let python = FileLanguage::detect_in(Path::new("a.py"), &registry);
        assert!(python.is_python());
        assert_eq!(python.label(), "Python");
        assert_eq!(
            FileLanguage::detect_in(Path::new("a.php"), &registry),
            FileLanguage::PLAIN
        );
        assert_eq!(FileLanguage::PLAIN.id(), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Uses packages built by `build-languages`; skipped when there are none.
    #[test]
    fn built_packages_color_their_files() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("languages");
        let registry = Registry::load_from(&[root]);
        let Some(python) = registry.by_id("python") else {
            return;
        };
        assert!(python.grammar_error.is_none(), "{:?}", python.grammar_error);
        let grammar = python.language.as_ref().unwrap();
        let mut engine =
            crate::highlight::QueryHighlighter::new(grammar, &python.highlights).unwrap();
        use crate::highlight::{Highlighter, Kind};
        let spans = engine
            .highlight("def f(x):\n    return 'hi'  # note\n")
            .unwrap();
        let kinds: Vec<Kind> = spans.iter().map(|span| span.kind).collect();
        for kind in [Kind::Keyword, Kind::Function, Kind::String, Kind::Comment] {
            assert!(kinds.contains(&kind), "{kind:?} missing in {kinds:?}");
        }
    }

    /// Every built package: the grammar loads and its query compiles.
    #[test]
    fn every_built_package_compiles_its_query() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("languages");
        let registry = Registry::load_from(&[root]);
        let mut failures = Vec::new();
        for package in registry.all() {
            let Some(grammar) = &package.language else {
                failures.push(format!("{}: {:?}", package.id, package.grammar_error));
                continue;
            };
            if let Err(err) = crate::highlight::QueryHighlighter::new(grammar, &package.highlights)
            {
                failures.push(format!("{}: {err}", package.id));
            }
        }
        assert!(failures.is_empty(), "{failures:#?}");
    }

    #[test]
    fn the_first_package_with_an_id_wins() {
        let base = std::env::temp_dir().join(format!("ide-lang-dup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (a, b) = (base.join("a"), base.join("b"));
        write_package(&a, "x", r#"{"id":"x","name":"First","extensions":["x"]}"#);
        write_package(&b, "x", r#"{"id":"x","name":"Second","extensions":["x"]}"#);
        let registry = Registry::load_from(&[a, b]);
        assert_eq!(registry.all().len(), 1);
        assert_eq!(registry.by_id("x").unwrap().name, "First");
        let _ = std::fs::remove_dir_all(&base);
    }
}
