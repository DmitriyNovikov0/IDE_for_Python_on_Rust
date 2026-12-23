//! One language server process, spoken to over stdio with JSON-RPC.
//!
//! A reader thread parses the server's messages, answers the requests the
//! server sends to us (a server that waits for an answer otherwise stalls
//! for good), and hands everything else to the window through a channel.
//! The window calls [`LspClient::poll`] each frame; nothing here blocks it.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use super::position::Encoding;
use super::uri::{path_to_uri, uri_to_path};
use crate::Waker;

/// Where the server is in its life.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerState {
    /// `initialize` sent, no answer yet. Document messages wait in a queue.
    Starting,
    Ready,
    /// The process exited or never answered properly. The text says why.
    Failed(String),
}

/// One diagnostic as the server sent it: LSP positions, not yet bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LspDiagnostic {
    pub start: (u32, u32),
    pub end: (u32, u32),
    /// 1 error, 2 warning, 3 information, 4 hint (LSP numbering).
    pub severity: u8,
    pub message: String,
}

/// A place in a file, as the server sent it: LSP positions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LspLocation {
    pub path: PathBuf,
    pub start: (u32, u32),
    pub end: (u32, u32),
}

/// What a navigation request asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavKind {
    /// `textDocument/definition`: where the symbol is declared.
    Definition,
    /// `textDocument/references`: every place it is used.
    References,
}

/// A text change a completion makes: LSP range, new text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LspEdit {
    pub start: (u32, u32),
    pub end: (u32, u32),
    pub text: String,
}

/// One completion suggestion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LspCompletion {
    pub label: String,
    /// LSP CompletionItemKind: 2 method, 3 function, 6 variable, 7 class...
    pub kind: u8,
    /// Type or signature, shown dimmed on the right.
    pub detail: String,
    /// Text matched against what was typed (`filterText`, else the label).
    pub filter: String,
    /// Order the server wants (`sortText`, else the label).
    pub sort: String,
    /// What to insert, snippet syntax already removed.
    pub insert: String,
    /// Where to insert it, when the server says so.
    pub edit: Option<LspEdit>,
    /// More edits, e.g. a `use` line added at the top.
    pub extra: Vec<LspEdit>,
}

/// News from the server for the window.
#[derive(Debug)]
pub enum LspUpdate {
    Diagnostics {
        path: PathBuf,
        items: Vec<LspDiagnostic>,
    },
    /// The answer to [`LspClient::navigate`]. Empty when nothing was found
    /// or the server failed the request.
    Locations {
        id: i64,
        kind: NavKind,
        items: Vec<LspLocation>,
    },
    /// The answer to [`LspClient::hover`]: markdown or plain text, empty
    /// when the server has nothing to say.
    Hover { id: i64, text: String },
    /// The answer to [`LspClient::complete`]. `incomplete`: the list
    /// depends on what is typed next, so ask again on the next key.
    Completions {
        id: i64,
        items: Vec<LspCompletion>,
        incomplete: bool,
    },
    /// The answer to [`LspClient::format`]: edits to apply together;
    /// `None` when the server failed the request.
    Formatted {
        id: i64,
        edits: Option<Vec<LspEdit>>,
    },
}

/// What a request waits for.
#[derive(Clone, Copy, Debug)]
enum Pending {
    Nav(NavKind),
    Completion,
    Hover,
    Format,
}

enum Event {
    Message(Value),
    Exited(String),
}

pub struct LspClient {
    child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    events: Receiver<Event>,
    state: ServerState,
    encoding: Encoding,
    next_id: i64,
    /// Notifications sent before `initialize` was answered; the protocol
    /// forbids sending them earlier.
    queued: Vec<Value>,
    /// Open documents and the version last sent for each.
    open: HashMap<PathBuf, i64>,
    /// Requests waiting for an answer, by id.
    pending: HashMap<i64, Pending>,
    /// Characters after which the server offers completion on its own
    /// (`.`, `>`, `:`, `$`...).
    triggers: Vec<String>,
    /// The server formats whole files, and selections.
    formats: bool,
    formats_range: bool,
}

impl LspClient {
    /// Starts `program args…` for the project in `root` and sends `initialize`.
    pub fn start(
        program: &Path,
        args: &[String],
        root: &Path,
        wake: Waker,
    ) -> Result<Self, String> {
        let mut command = crate::tools::command(program);
        command
            .args(args)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        hide_console(&mut command);
        let mut child = command
            .spawn()
            .map_err(|err| format!("{}: {err}", program.display()))?;
        let stdin = Arc::new(Mutex::new(child.stdin.take().ok_or("no stdin")?));
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let stderr = child.stderr.take().ok_or("no stderr")?;

        let (tx, events) = mpsc::channel();
        spawn_reader(stdout, Arc::clone(&stdin), tx, wake);
        // Nobody reads stderr, but a full pipe would block the server.
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut BufReader::new(stderr), &mut std::io::sink());
        });

        let mut client = Self {
            child,
            stdin,
            events,
            state: ServerState::Starting,
            encoding: Encoding::Utf16,
            next_id: 1,
            queued: Vec::new(),
            open: HashMap::new(),
            pending: HashMap::new(),
            triggers: Vec::new(),
            formats: false,
            formats_range: false,
        };
        let root_uri = path_to_uri(root);
        let folder_name = root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        client.request(
            "initialize",
            json!({
                "processId": std::process::id(),
                "clientInfo": { "name": "rust-ide" },
                "rootUri": root_uri,
                "workspaceFolders": [{ "uri": root_uri, "name": folder_name }],
                "capabilities": {
                    "general": { "positionEncodings": ["utf-8", "utf-16"] },
                    "textDocument": {
                        "synchronization": { "didSave": true },
                        "publishDiagnostics": { "relatedInformation": false },
                        "definition": { "linkSupport": true },
                        "references": {},
                        "hover": { "contentFormat": ["markdown", "plaintext"] },
                        "formatting": {},
                        "rangeFormatting": {},
                        "completion": {
                            "completionItem": {
                                "snippetSupport": false,
                                "labelDetailsSupport": true,
                                "insertReplaceSupport": true,
                            },
                            "contextSupport": true,
                        },
                    },
                    "workspace": { "workspaceFolders": true, "configuration": true },
                },
            }),
        );
        Ok(client)
    }

    pub fn state(&self) -> &ServerState {
        &self.state
    }

    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    /// `true` when `path` has been opened with the server.
    pub fn is_open(&self, path: &Path) -> bool {
        self.open.contains_key(path)
    }

    /// Version last sent for `path`, if it is open.
    pub fn version(&self, path: &Path) -> Option<i64> {
        self.open.get(path).copied()
    }

    /// Paths currently open with the server.
    pub fn open_paths(&self) -> Vec<PathBuf> {
        self.open.keys().cloned().collect()
    }

    /// Takes what arrived since the last call. Finishes the handshake when
    /// the `initialize` answer is among it.
    pub fn poll(&mut self) -> Vec<LspUpdate> {
        let mut updates = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Exited(why) => self.state = ServerState::Failed(why),
                Event::Message(message) => self.handle(message, &mut updates),
            }
        }
        updates
    }

    fn handle(&mut self, message: Value, updates: &mut Vec<LspUpdate>) {
        let answer_id = message
            .get("id")
            .and_then(Value::as_i64)
            .filter(|_| message.get("method").is_none());
        if let Some(pending) = answer_id.and_then(|id| self.pending.remove(&id)) {
            let id = answer_id.unwrap_or_default();
            let result = &message["result"];
            updates.push(match pending {
                Pending::Nav(kind) => LspUpdate::Locations {
                    id,
                    kind,
                    items: parse_locations(result),
                },
                Pending::Hover => LspUpdate::Hover {
                    id,
                    text: hover_text(&result["contents"]),
                },
                Pending::Format => LspUpdate::Formatted {
                    id,
                    edits: if message.get("error").is_some() {
                        None
                    } else {
                        Some(parse_edits(result))
                    },
                },
                Pending::Completion => {
                    let (items, incomplete) = parse_completions(result);
                    LspUpdate::Completions {
                        id,
                        items,
                        incomplete,
                    }
                }
            });
            return;
        }
        // Our only request so far is `initialize`, id 1.
        if message.get("id").and_then(Value::as_i64) == Some(1) && message.get("method").is_none() {
            if let Some(error) = message.get("error") {
                self.state = ServerState::Failed(format!("initialize: {error}"));
                return;
            }
            let caps = &message["result"]["capabilities"];
            self.encoding = Encoding::from_capability(caps["positionEncoding"].as_str());
            // `true` or an options object: both mean yes.
            let offered = |value: &Value| !value.is_null() && value != &Value::Bool(false);
            self.formats = offered(&caps["documentFormattingProvider"]);
            self.formats_range = offered(&caps["documentRangeFormattingProvider"]);
            self.triggers = caps["completionProvider"]["triggerCharacters"]
                .as_array()
                .map(|list| {
                    list.iter()
                        .filter_map(|ch| ch.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            self.state = ServerState::Ready;
            self.notify_now("initialized", json!({}));
            for queued in std::mem::take(&mut self.queued) {
                self.write(&queued);
            }
            return;
        }
        if message.get("method").and_then(Value::as_str) == Some("textDocument/publishDiagnostics")
        {
            let params = &message["params"];
            let Some(path) = params["uri"].as_str().and_then(uri_to_path) else {
                return;
            };
            let items = params["diagnostics"]
                .as_array()
                .map(|list| list.iter().filter_map(parse_diagnostic).collect())
                .unwrap_or_default();
            updates.push(LspUpdate::Diagnostics { path, items });
        }
    }

    /// `textDocument/didOpen`.
    pub fn open(&mut self, path: &Path, language: &str, version: i64, text: &str) {
        self.open.insert(path.to_path_buf(), version);
        self.notify(
            "textDocument/didOpen",
            json!({ "textDocument": {
                "uri": path_to_uri(path), "languageId": language, "version": version, "text": text,
            }}),
        );
    }

    /// `textDocument/didChange` with the whole text. A change without a
    /// range replaces the document, which every server accepts.
    pub fn change(&mut self, path: &Path, version: i64, text: &str) {
        self.open.insert(path.to_path_buf(), version);
        self.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": path_to_uri(path), "version": version },
                "contentChanges": [{ "text": text }],
            }),
        );
    }

    pub fn save(&mut self, path: &Path) {
        if self.is_open(path) {
            self.notify(
                "textDocument/didSave",
                json!({ "textDocument": { "uri": path_to_uri(path) } }),
            );
        }
    }

    pub fn close(&mut self, path: &Path) {
        if self.open.remove(path).is_some() {
            self.notify(
                "textDocument/didClose",
                json!({ "textDocument": { "uri": path_to_uri(path) } }),
            );
        }
    }

    /// Asks where the symbol at `(line, character)` of `path` is declared,
    /// or where it is used. `None` while the server is not ready or the file
    /// is not open with it. The answer comes through [`Self::poll`].
    pub fn navigate(&mut self, kind: NavKind, path: &Path, position: (u32, u32)) -> Option<i64> {
        if self.state != ServerState::Ready || !self.is_open(path) {
            return None;
        }
        let mut params = json!({
            "textDocument": { "uri": path_to_uri(path) },
            "position": { "line": position.0, "character": position.1 },
        });
        let method = match kind {
            NavKind::Definition => "textDocument/definition",
            NavKind::References => {
                params["context"] = json!({ "includeDeclaration": false });
                "textDocument/references"
            }
        };
        let id = self.request(method, params);
        self.pending.insert(id, Pending::Nav(kind));
        Some(id)
    }

    /// Asks what the symbol at `position` is: type, signature, docs.
    pub fn hover(&mut self, path: &Path, position: (u32, u32)) -> Option<i64> {
        if self.state != ServerState::Ready || !self.is_open(path) {
            return None;
        }
        let id = self.request(
            "textDocument/hover",
            json!({
                "textDocument": { "uri": path_to_uri(path) },
                "position": { "line": position.0, "character": position.1 },
            }),
        );
        self.pending.insert(id, Pending::Hover);
        Some(id)
    }

    /// The server can format the whole file (`range: false`) or a part.
    pub fn can_format(&self, range: bool) -> bool {
        self.state == ServerState::Ready
            && if range {
                self.formats_range
            } else {
                self.formats
            }
    }

    /// Asks for formatting edits for the file, or for `range` of it.
    pub fn format(
        &mut self,
        path: &Path,
        range: Option<((u32, u32), (u32, u32))>,
        tab_size: u32,
        spaces: bool,
    ) -> Option<i64> {
        if !self.can_format(range.is_some()) || !self.is_open(path) {
            return None;
        }
        let options = json!({ "tabSize": tab_size, "insertSpaces": spaces });
        let document = json!({ "uri": path_to_uri(path) });
        let id = match range {
            Some((start, end)) => self.request(
                "textDocument/rangeFormatting",
                json!({
                    "textDocument": document,
                    "range": {
                        "start": { "line": start.0, "character": start.1 },
                        "end": { "line": end.0, "character": end.1 },
                    },
                    "options": options,
                }),
            ),
            None => self.request(
                "textDocument/formatting",
                json!({ "textDocument": document, "options": options }),
            ),
        };
        self.pending.insert(id, Pending::Format);
        Some(id)
    }

    /// `true` when typing `ch` should open completion by itself.
    pub fn is_trigger(&self, ch: &str) -> bool {
        self.triggers.iter().any(|trigger| trigger == ch)
    }

    /// Asks for completions at `position`. `trigger`: the character that
    /// opened the list, `None` when it was Ctrl+Space or a typed letter.
    pub fn complete(
        &mut self,
        path: &Path,
        position: (u32, u32),
        trigger: Option<&str>,
    ) -> Option<i64> {
        if self.state != ServerState::Ready || !self.is_open(path) {
            return None;
        }
        let context = match trigger {
            Some(ch) => json!({ "triggerKind": 2, "triggerCharacter": ch }),
            None => json!({ "triggerKind": 1 }),
        };
        let id = self.request(
            "textDocument/completion",
            json!({
                "textDocument": { "uri": path_to_uri(path) },
                "position": { "line": position.0, "character": position.1 },
                "context": context,
            }),
        );
        self.pending.insert(id, Pending::Completion);
        Some(id)
    }

    fn request(&mut self, method: &str, params: Value) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        self.write(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        id
    }

    /// Sends now, or queues until the handshake is done.
    /// Tells the server its settings changed (another interpreter); it
    /// asks for them again with `workspace/configuration`.
    pub fn settings_changed(&mut self) {
        self.notify(
            "workspace/didChangeConfiguration",
            json!({ "settings": {} }),
        );
    }

    fn notify(&mut self, method: &str, params: Value) {
        let message = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        match self.state {
            ServerState::Ready => self.write(&message),
            ServerState::Starting => self.queued.push(message),
            ServerState::Failed(_) => {}
        }
    }

    fn notify_now(&mut self, method: &str, params: Value) {
        self.write(&json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    fn write(&mut self, message: &Value) {
        if let Err(err) = send(&self.stdin, message) {
            self.state = ServerState::Failed(format!("write: {err}"));
        }
    }
}

impl Drop for LspClient {
    /// Asks the server to stop, then makes sure it does.
    fn drop(&mut self) {
        if self.state == ServerState::Ready {
            let id = self.next_id;
            let _ = send(
                &self.stdin,
                &json!({ "jsonrpc": "2.0", "id": id, "method": "shutdown" }),
            );
            let _ = send(&self.stdin, &json!({ "jsonrpc": "2.0", "method": "exit" }));
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        kill_tree(&mut self.child);
        let _ = self.child.wait();
    }
}

/// Stops the server and anything it started. On Windows a server installed
/// with npm is a `.cmd` file: killing `cmd.exe` alone would leave `node`
/// running, so the whole process tree goes.
#[cfg(windows)]
fn kill_tree(child: &mut Child) {
    let mut taskkill = Command::new("taskkill");
    taskkill
        .args(["/T", "/F", "/PID", &child.id().to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    hide_console(&mut taskkill);
    let _ = taskkill.status();
    let _ = child.kill();
}

#[cfg(not(windows))]
fn kill_tree(child: &mut Child) {
    let _ = child.kill();
}

fn send(stdin: &Mutex<ChildStdin>, message: &Value) -> std::io::Result<()> {
    let body = message.to_string();
    let mut stdin = stdin.lock().unwrap_or_else(|err| err.into_inner());
    write!(stdin, "Content-Length: {}\r\n\r\n{body}", body.len())?;
    stdin.flush()
}

/// Reads `Content-Length` framed messages until the server closes stdout.
fn spawn_reader(
    stdout: impl Read + Send + 'static,
    stdin: Arc<Mutex<ChildStdin>>,
    tx: Sender<Event>,
    wake: Waker,
) {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let why = loop {
            match read_message(&mut reader) {
                Ok(Some(message)) => {
                    if let Some(answer) = answer_server_request(&message) {
                        let _ = send(&stdin, &answer);
                        continue;
                    }
                    if tx.send(Event::Message(message)).is_err() {
                        return;
                    }
                    wake();
                }
                Ok(None) => break "сервер завершился".to_string(),
                Err(err) => break format!("ошибка чтения: {err}"),
            }
        };
        let _ = tx.send(Event::Exited(why));
        wake();
    });
}

/// One framed message. `Ok(None)` at end of stream.
fn read_message(reader: &mut impl BufRead) -> std::io::Result<Option<Value>> {
    let mut length = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse::<usize>().ok();
            }
        }
    }
    let Some(length) = length else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "no Content-Length",
        ));
    };
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))
}

/// The reply to a request the server sent us, or `None` for anything else.
///
/// `workspace/configuration` gets the chosen interpreter for the
/// `python` section (Pyright then sees the venv's packages) and `null` for
/// everything else (the server uses its defaults); any other request gets
/// an empty success.
fn answer_server_request(message: &Value) -> Option<Value> {
    let method = message.get("method")?.as_str()?;
    let id = message.get("id")?.clone();
    let result = match method {
        "workspace/configuration" => {
            let python = crate::tools::current_python();
            let items = message["params"]["items"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            Value::Array(
                items
                    .iter()
                    .map(|item| configuration(item["section"].as_str(), python.as_deref()))
                    .collect(),
            )
        }
        "workspace/workspaceFolders" => Value::Array(Vec::new()),
        _ => Value::Null,
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

/// One section of the settings a server asks for.
fn configuration(section: Option<&str>, python: Option<&Path>) -> Value {
    match (section, python) {
        (Some("python"), Some(python)) => json!({ "pythonPath": python.to_string_lossy() }),
        _ => Value::Null,
    }
}

/// Hover `contents` in any of its shapes as markdown: `MarkupContent`,
/// a string, `{ language, value }`, or a list of those.
fn hover_text(contents: &Value) -> String {
    match contents {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .map(hover_text)
            .filter(|part| !part.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n---\n\n"),
        Value::Object(_) => {
            let value = contents["value"].as_str().unwrap_or_default();
            match contents["language"].as_str() {
                Some(language) => format!("```{language}\n{value}\n```"),
                None => value.to_string(),
            }
        }
        _ => String::new(),
    }
}

/// `TextEdit[]` (or null: nothing to change).
fn parse_edits(result: &Value) -> Vec<LspEdit> {
    result
        .as_array()
        .map(|edits| {
            edits
                .iter()
                .filter_map(|edit| {
                    Some(LspEdit {
                        start: point(&edit["range"]["start"])?,
                        end: point(&edit["range"]["end"])?,
                        text: edit["newText"].as_str()?.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `CompletionItem[]` or `CompletionList`; `(items, isIncomplete)`.
fn parse_completions(result: &Value) -> (Vec<LspCompletion>, bool) {
    let (list, incomplete) = match result {
        Value::Array(items) => (items.as_slice(), false),
        Value::Object(_) => (
            result["items"].as_array().map_or(&[][..], Vec::as_slice),
            result["isIncomplete"].as_bool().unwrap_or(false),
        ),
        _ => (&[][..], false),
    };
    let items = list.iter().filter_map(parse_completion).collect();
    (items, incomplete)
}

fn parse_completion(item: &Value) -> Option<LspCompletion> {
    let label = item["label"].as_str()?.to_string();
    let snippet = item["insertTextFormat"].as_u64() == Some(2);
    let plain = |text: &str| {
        if snippet {
            strip_snippet(text)
        } else {
            text.to_string()
        }
    };
    let edit = item.get("textEdit").and_then(|edit| {
        // TextEdit has `range`; InsertReplaceEdit has `insert` and `replace`.
        let range = edit
            .get("range")
            .or_else(|| edit.get("replace"))
            .or_else(|| edit.get("insert"))?;
        Some(LspEdit {
            start: point(&range["start"])?,
            end: point(&range["end"])?,
            text: plain(edit["newText"].as_str()?),
        })
    });
    let insert = match &edit {
        Some(edit) => edit.text.clone(),
        None => plain(item["insertText"].as_str().unwrap_or(&label)),
    };
    let extra = item["additionalTextEdits"]
        .as_array()
        .map(|edits| {
            edits
                .iter()
                .filter_map(|edit| {
                    Some(LspEdit {
                        start: point(&edit["range"]["start"])?,
                        end: point(&edit["range"]["end"])?,
                        text: edit["newText"].as_str()?.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let mut detail = item["detail"].as_str().unwrap_or_default().to_string();
    if detail.is_empty() {
        detail = item["labelDetails"]["description"]
            .as_str()
            .unwrap_or_default()
            .to_string();
    }
    Some(LspCompletion {
        filter: item["filterText"].as_str().unwrap_or(&label).to_string(),
        sort: item["sortText"].as_str().unwrap_or(&label).to_string(),
        kind: item["kind"].as_u64().map_or(1, |kind| kind.min(25) as u8),
        detail: detail.lines().next().unwrap_or_default().to_string(),
        label,
        insert,
        edit,
        extra,
    })
}

/// `foo(${1:bar}, $2)$0` → `foo(bar, )`: snippet placeholders become their
/// default text; tab stops disappear.
fn strip_snippet(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            }
            '$' if chars.peek().is_some_and(char::is_ascii_digit) => {
                while chars.peek().is_some_and(char::is_ascii_digit) {
                    chars.next();
                }
            }
            '$' if chars.peek() == Some(&'{') => {
                chars.next();
                while chars.peek().is_some_and(char::is_ascii_digit) {
                    chars.next();
                }
                // `${1:default}` keeps the default; `${1|a,b|}` keeps `a`.
                match chars.next() {
                    Some(':') => {
                        let mut depth = 1;
                        for inner in chars.by_ref() {
                            match inner {
                                '{' => depth += 1,
                                '}' => {
                                    depth -= 1;
                                    if depth == 0 {
                                        break;
                                    }
                                }
                                _ => {}
                            }
                            out.push(inner);
                        }
                    }
                    Some('|') => {
                        let choices: String = chars.by_ref().take_while(|c| *c != '|').collect();
                        out.push_str(choices.split(',').next().unwrap_or_default());
                        chars.next(); // '}'
                    }
                    _ => {}
                }
            }
            _ => out.push(ch),
        }
    }
    out
}

fn point(value: &Value) -> Option<(u32, u32)> {
    Some((
        u32::try_from(value["line"].as_u64()?).ok()?,
        u32::try_from(value["character"].as_u64()?).ok()?,
    ))
}

/// `Location`, `Location[]`, `LocationLink[]` or `null`: every shape a
/// definition or references answer may take.
fn parse_locations(result: &Value) -> Vec<LspLocation> {
    let one = |value: &Value| -> Option<LspLocation> {
        // LocationLink names the target; Location names the uri.
        let (uri, range) = match value.get("targetUri") {
            Some(uri) => (
                uri,
                value
                    .get("targetSelectionRange")
                    .unwrap_or(&value["targetRange"]),
            ),
            None => (&value["uri"], &value["range"]),
        };
        let at = |point: &Value| -> Option<(u32, u32)> {
            Some((
                u32::try_from(point["line"].as_u64()?).ok()?,
                u32::try_from(point["character"].as_u64()?).ok()?,
            ))
        };
        Some(LspLocation {
            path: uri_to_path(uri.as_str()?)?,
            start: at(&range["start"])?,
            end: at(&range["end"])?,
        })
    };
    match result {
        Value::Array(items) => items.iter().filter_map(one).collect(),
        Value::Object(_) => one(result).into_iter().collect(),
        _ => Vec::new(),
    }
}

fn parse_diagnostic(value: &Value) -> Option<LspDiagnostic> {
    let range = &value["range"];
    let at = |point: &Value| -> Option<(u32, u32)> {
        Some((
            u32::try_from(point["line"].as_u64()?).ok()?,
            u32::try_from(point["character"].as_u64()?).ok()?,
        ))
    };
    Some(LspDiagnostic {
        start: at(&range["start"])?,
        end: at(&range["end"])?,
        severity: value["severity"]
            .as_u64()
            .map_or(1, |s| s.clamp(1, 4) as u8),
        message: value["message"].as_str()?.to_string(),
    })
}

/// No console window flashing up for the server on Windows.
#[cfg(windows)]
fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_console(_command: &mut Command) {}

#[cfg(test)]
mod tests {
    use super::{answer_server_request, parse_diagnostic, read_message};
    use serde_json::{json, Value};

    #[test]
    fn frames_are_read_by_content_length() {
        let body = r#"{"jsonrpc":"2.0","method":"x","params":{"a":"ф"}}"#;
        let stream = format!(
            "Content-Length: {}\r\nContent-Type: x\r\n\r\n{body}",
            body.len()
        );
        let mut reader = std::io::Cursor::new(stream.into_bytes());
        let message = read_message(&mut reader).unwrap().unwrap();
        assert_eq!(message["params"]["a"], "ф");
        assert!(read_message(&mut reader).unwrap().is_none());
    }

    #[test]
    fn server_requests_get_answers_and_notifications_do_not() {
        let config = json!({"jsonrpc":"2.0","id":7,"method":"workspace/configuration",
            "params":{"items":[{"section":"a"},{"section":"b"}]}});
        assert_eq!(
            answer_server_request(&config).unwrap()["result"],
            json!([null, null])
        );
        let python = std::path::Path::new("/p/.venv/bin/python");
        assert_eq!(
            super::configuration(Some("python"), Some(python)),
            json!({"pythonPath": "/p/.venv/bin/python"})
        );
        assert_eq!(super::configuration(Some("python"), None), json!(null));
        assert_eq!(
            super::configuration(Some("python.analysis"), Some(python)),
            json!(null)
        );
        let register =
            json!({"jsonrpc":"2.0","id":"r1","method":"client/registerCapability","params":{}});
        let answer = answer_server_request(&register).unwrap();
        assert_eq!(
            (answer["id"].clone(), answer["result"].clone()),
            (json!("r1"), json!(null))
        );
        let note = json!({"jsonrpc":"2.0","method":"window/logMessage","params":{}});
        assert!(answer_server_request(&note).is_none());
    }

    #[test]
    fn hover_contents_become_markdown() {
        let markup = json!({"kind": "markdown", "value": "**f**"});
        assert_eq!(super::hover_text(&markup), "**f**");
        let marked = json!([{"language": "php", "value": "function f()"}, "Docs"]);
        assert_eq!(
            super::hover_text(&marked),
            "```php\nfunction f()\n```\n\n---\n\nDocs"
        );
        assert_eq!(super::hover_text(&Value::Null), "");
    }

    #[test]
    fn snippets_lose_their_tab_stops() {
        assert_eq!(super::strip_snippet("foo(${1:bar}, $2)$0"), "foo(bar, )");
        assert_eq!(super::strip_snippet("${1|a,b|} \\$x"), "a $x");
        assert_eq!(super::strip_snippet("$this->name"), "$this->name");
    }

    #[test]
    fn completions_parse_from_a_list_with_edits() {
        let list = json!({"isIncomplete": true, "items": [
            {"label": "getName", "kind": 2, "detail": "string",
             "textEdit": {"range": {"start":{"line":1,"character":7},"end":{"line":1,"character":9}},
                          "newText": "getName()"},
             "additionalTextEdits": [{"range": {"start":{"line":1,"character":0},"end":{"line":1,"character":0}},
                                      "newText": "use A;\n"}]},
            {"label": "print", "insertText": "print(${1:x})", "insertTextFormat": 2}
        ]});
        let (items, incomplete) = super::parse_completions(&list);
        assert!(incomplete);
        assert_eq!(items[0].insert, "getName()");
        assert_eq!(items[0].edit.as_ref().unwrap().start, (1, 7));
        assert_eq!(items[0].extra.len(), 1);
        assert_eq!((items[1].insert.as_str(), items[1].kind), ("print(x)", 1));
        assert!(super::parse_completions(&Value::Null).0.is_empty());
    }

    #[test]
    fn locations_parse_in_every_shape() {
        let uri = if cfg!(windows) {
            "file:///C:/p/a.php"
        } else {
            "file:///p/a.php"
        };
        let range = json!({"start":{"line":3,"character":4},"end":{"line":3,"character":9}});
        let single = json!({"uri": uri, "range": range});
        let link = json!({"targetUri": uri, "targetRange": {"start":{"line":0,"character":0},
            "end":{"line":9,"character":0}}, "targetSelectionRange": range});
        for value in [single.clone(), json!([single]), json!([link])] {
            let items = super::parse_locations(&value);
            assert_eq!(items.len(), 1, "{value}");
            assert_eq!((items[0].start, items[0].end), ((3, 4), (3, 9)));
        }
        assert!(super::parse_locations(&Value::Null).is_empty());
    }

    #[test]
    fn diagnostics_parse_with_default_severity() {
        let value = json!({"range":{"start":{"line":10,"character":20},"end":{"line":10,"character":24}},
            "message":"Undefined variable '$itm'"});
        let diag = parse_diagnostic(&value).unwrap();
        assert_eq!(
            (diag.start, diag.end, diag.severity),
            ((10, 20), (10, 24), 1)
        );
    }
}
