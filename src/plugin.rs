//! Loads every cdylib from the project `plugins` folder.

use std::ffi::{c_char, CStr, CString};
use std::path::{Path, PathBuf};

use highlight::{Issue, Kind, Span};
use libloading::Library;
use plugin_api::{
    caps, AbiVersionFn, CLineComment, CSpanList, CapabilitiesFn, CheckSyntaxFn, HighlightFn,
    LineCommentFn, ABI_VERSION,
};

struct Plugin {
    /// Owns the DLL mapping. The function pointers below dangle once it drops,
    /// so it lives exactly as long as they do.
    _library: Library,
    check_syntax: CheckSyntaxFn,
    highlight: HighlightFn,
    /// `None` unless the plugin claims [`caps::LINE_COMMENT`] and exports it.
    line_comment: Option<LineCommentFn>,
    caps: u32,
}

impl Plugin {
    fn has(&self, cap: u32) -> bool {
        self.caps & cap != 0
    }
}

#[derive(Default)]
pub struct PluginHost {
    plugins: Vec<Plugin>,
    errors: Vec<String>,
}

impl PluginHost {
    /// Loads every plugin DLL in the first `plugins` folder found.
    ///
    /// See [`plugins_dir`] for the search order. A DLL with a different
    /// [`ABI_VERSION`] is rejected with a message instead of being called.
    pub fn load() -> Self {
        let mut host = Self::default();
        let Some(dir) = plugins_dir() else {
            return host;
        };
        let mut paths: Vec<PathBuf> = match std::fs::read_dir(&dir) {
            Ok(entries) => entries
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.path())
                .filter(|path| is_plugin_file(path))
                .collect(),
            Err(err) => {
                host.errors.push(format!("{}: {err}", dir.display()));
                return host;
            }
        };
        paths.sort();
        for path in paths {
            match load_one(&path) {
                Ok(plugin) => host.plugins.push(plugin),
                Err(err) => host.errors.push(format!("{}: {err}", path.display())),
            }
        }
        host
    }

    pub fn errors(&self) -> &[String] {
        &self.errors
    }

    /// Color spans from plugins that handle highlighting.
    ///
    /// `None` means no coloring plugin ran, and the editor should use its
    /// built-in highlighter. The `CSpanList` pointers are copied here, before
    /// the next plugin call reuses that DLL's buffer. The result is sorted by
    /// start, which the editor's layout relies on.
    pub fn highlight(&self, text: &str, path: &Path) -> Option<Vec<Span>> {
        let mut handled = false;
        let mut spans = Vec::new();
        let path = c_path(path);
        for plugin in self.plugins.iter().filter(|p| p.has(caps::HIGHLIGHT)) {
            let list = call(plugin.highlight, text, &path);
            if list.spans.is_null() {
                continue;
            }
            handled = true;
            spans.extend(owned_rows(list).into_iter().filter_map(|row| {
                Some(Span {
                    start: row.start,
                    end: row.end,
                    kind: Kind::from_code(row.kind)?,
                })
            }));
        }
        spans.sort_by_key(|span| span.start);
        handled.then_some(spans)
    }

    /// Syntax spans and messages from every loaded plugin.
    pub fn check_syntax(&self, text: &str, path: &Path) -> Vec<Issue> {
        let mut issues = Vec::new();
        let path = c_path(path);
        for plugin in self.plugins.iter().filter(|p| p.has(caps::SYNTAX)) {
            let list = call(plugin.check_syntax, text, &path);
            if list.spans.is_null() {
                continue;
            }
            issues.extend(owned_rows(list).into_iter().filter_map(|row| {
                let message = row.message.filter(|message| !message.is_empty())?;
                Some(Issue {
                    start: row.start,
                    end: row.end,
                    message,
                })
            }));
        }
        issues
    }

    /// Line-comment marker for `path`. The first plugin that answers wins.
    ///
    /// `None` means do not comment. JSON is that case: an empty prefix is a
    /// real answer, so this does not fall through to `//`. A null prefix means
    /// "not my file" and the next plugin is asked. If none answer, `//` is
    /// used, and JSON still returns `None`.
    pub fn line_comment(&self, path: &Path) -> Option<(String, String)> {
        let path_c = c_path(path);
        for plugin in &self.plugins {
            let Some(function) = plugin.line_comment else {
                continue;
            };
            match read_comment(unsafe { function(path_c.as_ptr()) }) {
                CommentReply::Skip => continue,
                CommentReply::Silent => return None,
                CommentReply::Token(prefix, suffix) => return Some((prefix, suffix)),
            }
        }
        fallback_line_comment(path)
    }
}

/// What one plugin said about a path.
enum CommentReply {
    /// Null prefix: this plugin does not know the file.
    Skip,
    /// Empty prefix: the file has no comment. Do not invent `//`.
    Silent,
    Token(String, String),
}

struct OwnedRow {
    start: usize,
    end: usize,
    kind: u32,
    message: Option<String>,
}

/// First `plugins` folder with at least one plugin file.
///
/// Walks up from the working directory, then from the exe's folder. A
/// folder outside `target/` wins, so a run from the project root uses
/// `./plugins`; `target/<profile>/plugins` is the fallback.
fn plugins_dir() -> Option<PathBuf> {
    let mut under_target = None;
    for start in search_roots() {
        for dir in start.ancestors() {
            let candidate = dir.join("plugins");
            if !has_plugin_file(&candidate) {
                continue;
            }
            if !path_is_under_target(&candidate) {
                return Some(candidate);
            }
            under_target.get_or_insert(candidate);
        }
    }
    under_target
}

fn search_roots() -> Vec<PathBuf> {
    let cwd = std::env::current_dir().ok();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    cwd.into_iter().chain(exe_dir).collect()
}

fn has_plugin_file(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries
            .filter_map(|entry| entry.ok())
            .any(|entry| is_plugin_file(&entry.path()))
    })
}

/// `.dll` / `.so` / `.dylib`. A leftover `name.dll.locked-…` copy does not match.
fn is_plugin_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case(std::env::consts::DLL_EXTENSION))
}

fn path_is_under_target(path: &Path) -> bool {
    path.components()
        .any(|component| component.as_os_str() == "target")
}

fn load_one(path: &Path) -> Result<Plugin, String> {
    // SAFETY: loading runs the DLL's initialisers. Only files from the
    // project's own `plugins` folder get here.
    let library = unsafe { Library::new(path) }.map_err(|err| err.to_string())?;
    // SAFETY: each symbol is read with the type `plugin-api` declares for it,
    // and the version check below runs before any of them is called.
    unsafe {
        let version = library
            .get::<AbiVersionFn>(b"ide_abi_version\0")
            .map(|symbol| symbol())
            .map_err(|_| "no ide_abi_version: rebuild the plugin".to_string())?;
        if version != ABI_VERSION {
            return Err(format!(
                "plugin ABI {version}, editor expects {ABI_VERSION}: rebuild the plugin"
            ));
        }
        let caps = library
            .get::<CapabilitiesFn>(b"ide_capabilities\0")
            .map(|symbol| symbol())
            .map_err(|err| err.to_string())?;
        let check_syntax = *library
            .get::<CheckSyntaxFn>(b"ide_check_syntax\0")
            .map_err(|err| err.to_string())?;
        let highlight = *library
            .get::<HighlightFn>(b"ide_highlight\0")
            .map_err(|err| err.to_string())?;
        let line_comment = if caps & caps::LINE_COMMENT != 0 {
            library
                .get::<LineCommentFn>(b"ide_line_comment\0")
                .ok()
                .map(|symbol| *symbol)
        } else {
            None
        };
        Ok(Plugin {
            _library: library,
            check_syntax,
            highlight,
            line_comment,
            caps,
        })
    }
}

fn read_comment(spec: CLineComment) -> CommentReply {
    if spec.prefix.is_null() {
        return CommentReply::Skip;
    }
    let prefix = unsafe { CStr::from_ptr(spec.prefix) }
        .to_string_lossy()
        .into_owned();
    if prefix.is_empty() {
        return CommentReply::Silent;
    }
    let suffix = if spec.suffix.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(spec.suffix) }
            .to_string_lossy()
            .into_owned()
    };
    CommentReply::Token(prefix, suffix)
}

/// Used when no plugin answers. JSON still has no comment.
fn fallback_line_comment(path: &Path) -> Option<(String, String)> {
    if path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
    {
        return None;
    }
    // Plain text has no grammar; `//` is the most common marker.
    Some(("//".to_string(), String::new()))
}

/// `path` as a C string. Interior NULs cannot occur in a real path; they are dropped.
fn c_path(path: &Path) -> CString {
    CString::new(path.to_string_lossy().replace('\0', "")).unwrap_or_default()
}

fn call(
    function: unsafe extern "C" fn(*const u8, usize, *const c_char) -> CSpanList,
    text: &str,
    path: &CStr,
) -> CSpanList {
    let bytes = text.as_bytes();
    let ptr = if bytes.is_empty() {
        std::ptr::null()
    } else {
        bytes.as_ptr()
    };
    // SAFETY: `text` and `path` outlive the call; the plugin copies nothing past it.
    unsafe { function(ptr, bytes.len(), path.as_ptr()) }
}

fn owned_rows(list: CSpanList) -> Vec<OwnedRow> {
    if list.spans.is_null() || list.len == 0 {
        return Vec::new();
    }
    let slice = unsafe { std::slice::from_raw_parts(list.spans, list.len) };
    slice
        .iter()
        .map(|span| {
            let message = if span.message.is_null() {
                None
            } else {
                Some(
                    unsafe { CStr::from_ptr(span.message) }
                        .to_string_lossy()
                        .into_owned(),
                )
            };
            OwnedRow {
                start: span.start as usize,
                end: span.end as usize,
                kind: span.kind,
                message,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::fallback_line_comment;

    #[test]
    fn fallback_comments_plain_text_and_refuses_json() {
        let plain = fallback_line_comment(Path::new("notes.txt"));
        assert_eq!(
            plain.as_ref().map(|(p, s)| (p.as_str(), s.as_str())),
            Some(("//", ""))
        );
        assert_eq!(fallback_line_comment(Path::new("package.json")), None);
    }
}
