//! The project's Jupyter kernel: one IPython per project, as Spyder has.
//!
//! The IDE does not speak ZeroMQ. It starts `bridge.py` (built into the
//! program) with the project's interpreter; the bridge starts an ipykernel
//! with `jupyter_client` and turns its messages into JSON lines. Commands go
//! to the bridge's stdin the same way. A reader thread parses the events and
//! wakes the window; [`Kernel::poll`] hands them over on the next frame.
//!
//! The console, the plots and the variables all come from these events.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::Waker;

/// The bridge, written next to the IDE's settings when a kernel starts.
const BRIDGE: &str = include_str!("bridge.py");

/// One variable of the kernel's namespace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variable {
    pub name: String,
    /// `int`, `DataFrame`, `ndarray float64`.
    pub kind: String,
    /// `3 x 4` for tables and arrays, the length of a list or a string.
    pub size: String,
    /// The repr on one line, cut at 300 characters.
    pub value: String,
    /// A pandas `DataFrame` or `Series`: can open as a table.
    pub table: bool,
}

/// One page of a DataFrame, Series or array, for the table view.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TablePage {
    /// The number [`Kernel::table`] returned.
    pub request: u64,
    pub name: String,
    pub columns: Vec<String>,
    /// `int64`, `float64`, `object` per column.
    pub dtypes: Vec<String>,
    /// The index labels (row numbers for an array).
    pub index: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub total_rows: usize,
    pub total_cols: usize,
    /// «Переменной df больше нет.», «x — не таблица.»
    pub error: Option<String>,
}

/// What the kernel reports. `id` is the one [`Kernel::execute`] returned.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Started (or restarted) and ready for code.
    Ready {
        python: String,
        restarted: bool,
    },
    Busy(u64),
    Idle(u64),
    /// The code was taken as `In [count]`.
    Echo {
        id: u64,
        count: Option<u64>,
    },
    /// `print()` and errors written to stderr.
    Stream {
        id: u64,
        stderr: bool,
        text: String,
    },
    /// A result or a `display()`: text, a PNG picture (plots), HTML.
    /// `data` is the whole MIME bundle (pictures in base64), for notebooks.
    Display {
        id: u64,
        count: Option<u64>,
        text: Option<String>,
        png: Option<Vec<u8>>,
        html: Option<String>,
        data: serde_json::Map<String, Value>,
        metadata: Value,
        /// `execute_result` (the value of the last line), not `display()`.
        result: bool,
    },
    /// An exception; the traceback lines carry ANSI colors.
    Exception {
        id: u64,
        name: String,
        value: String,
        traceback: Vec<String>,
    },
    /// `clear_output()`: the output of `id` so far goes away.
    Clear(u64),
    /// Finished: `ok`, `error` or `aborted` (an earlier error stopped it).
    Done {
        id: u64,
        status: String,
        count: Option<u64>,
    },
    /// The code called `input()` and waits for [`Kernel::input`].
    Stdin {
        prompt: String,
        password: bool,
    },
    Variables(Vec<Variable>),
    Table(TablePage),
    /// Completions for [`Kernel::complete`]: replace characters
    /// `start..end` of the code with one of `items` (text, kind).
    Complete {
        request: u64,
        start: usize,
        end: usize,
        items: Vec<(String, String)>,
    },
    /// The kernel process died (it is restarted by the bridge).
    Died,
    /// The kernel cannot run. `missing`: ipykernel is not installed.
    Fatal {
        message: String,
        missing: bool,
    },
    /// The bridge itself stopped; what it last wrote to stderr.
    Exited(String),
}

pub struct Kernel {
    child: Child,
    stdin: ChildStdin,
    events: Receiver<Event>,
    next_id: u64,
    next_table: u64,
    /// The interpreter it runs with, to notice a change of interpreter.
    pub python: PathBuf,
}

impl Kernel {
    /// Starts the bridge with `python` in `root`. The kernel itself comes
    /// up a second or two later: [`Event::Ready`].
    pub fn start(python: &Path, root: &Path, wake: Waker) -> Result<Self, String> {
        let script = write_bridge()?;
        let mut command = crate::tools::command(python);
        command
            .arg("-u")
            .arg(&script)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        crate::git::hide_console(&mut command);
        let mut child = command
            .spawn()
            .map_err(|err| format!("Не удалось запустить {}: {err}", python.display()))?;
        let stdin = child.stdin.take().ok_or("нет stdin у процесса ядра")?;
        let stdout = child.stdout.take().ok_or("нет stdout у процесса ядра")?;
        let stderr = child.stderr.take().ok_or("нет stderr у процесса ядра")?;

        // The last lines of stderr, for the message when the bridge stops.
        let tail = Arc::new(Mutex::new(Vec::<String>::new()));
        let tail_writer = Arc::clone(&tail);
        std::thread::Builder::new()
            .name("kernel-stderr".into())
            .spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    let mut tail = tail_writer.lock().unwrap_or_else(|err| err.into_inner());
                    tail.push(line);
                    let excess = tail.len().saturating_sub(12);
                    tail.drain(..excess);
                }
            })
            .map_err(|err| err.to_string())?;

        let (sender, events) = mpsc::channel();
        std::thread::Builder::new()
            .name("kernel-events".into())
            .spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    if let Some(event) = parse_event(&line) {
                        if sender.send(event).is_err() {
                            return;
                        }
                        wake();
                    }
                }
                // Let stderr catch up before taking its tail.
                std::thread::sleep(Duration::from_millis(100));
                let tail = tail.lock().unwrap_or_else(|err| err.into_inner());
                let _ = sender.send(Event::Exited(tail.join("\n")));
                wake();
            })
            .map_err(|err| err.to_string())?;

        Ok(Self {
            child,
            stdin,
            events,
            next_id: 1,
            next_table: 1,
            python: python.to_path_buf(),
        })
    }

    /// Runs `code` as the next `In [n]`; returns its id for the events.
    pub fn execute(&mut self, code: &str) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({"cmd": "execute", "id": id, "code": code}));
        id
    }

    /// The answer to an `input()` prompt.
    pub fn input(&mut self, value: &str) {
        self.send(json!({"cmd": "input", "value": value}));
    }

    /// Asks for the variables: [`Event::Variables`].
    pub fn variables(&mut self) {
        self.send(json!({"cmd": "variables"}));
    }

    /// A page of the table variable `name`: rows `offset..offset + limit`,
    /// sorted by a column (`-1`: the index) and «descending». Answered by
    /// [`Event::Table`] with the returned number.
    pub fn table(
        &mut self,
        name: &str,
        offset: usize,
        limit: usize,
        sort: Option<(i64, bool)>,
    ) -> u64 {
        let request = self.next_table;
        self.next_table += 1;
        self.send(json!({
            "cmd": "table",
            "request": request,
            "name": name,
            "offset": offset,
            "limit": limit,
            "sort": sort.map(|(column, _)| column),
            "desc": sort.is_some_and(|(_, desc)| desc),
        }));
        request
    }

    /// Completions at character `pos` of `code`: [`Event::Complete`].
    pub fn complete(&mut self, code: &str, pos: usize) -> u64 {
        let request = self.next_table;
        self.next_table += 1;
        self.send(json!({"cmd": "complete", "request": request, "code": code, "pos": pos}));
        request
    }

    /// KeyboardInterrupt in the running code.
    pub fn interrupt(&mut self) {
        self.send(json!({"cmd": "interrupt"}));
    }

    /// A fresh kernel: every variable is gone.
    pub fn restart(&mut self) {
        self.send(json!({"cmd": "restart"}));
    }

    /// Events since the last call.
    pub fn poll(&mut self) -> Vec<Event> {
        self.events.try_iter().collect()
    }

    fn send(&mut self, command: Value) {
        let _ = writeln!(self.stdin, "{command}").and_then(|()| self.stdin.flush());
    }
}

impl Drop for Kernel {
    /// Asks the bridge to shut the kernel down; kills it if it does not
    /// stop within two seconds, so no python process is left behind.
    fn drop(&mut self) {
        self.send(json!({"cmd": "shutdown"}));
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Writes the bridge where the kernel can run it; rewritten only when this
/// build carries another version.
fn write_bridge() -> Result<PathBuf, String> {
    let dir = crate::settings::config_dir().unwrap_or_else(std::env::temp_dir);
    std::fs::create_dir_all(&dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    let path = dir.join("kernel_bridge.py");
    if std::fs::read_to_string(&path).ok().as_deref() != Some(BRIDGE) {
        std::fs::write(&path, BRIDGE).map_err(|err| format!("{}: {err}", path.display()))?;
    }
    Ok(path)
}

/// One line of the bridge's stdout. Lines that are not events are skipped.
pub fn parse_event(line: &str) -> Option<Event> {
    let value: Value = serde_json::from_str(line).ok()?;
    let text = |key: &str| value[key].as_str().unwrap_or_default().to_string();
    let id = || value["id"].as_u64().unwrap_or(0);
    let count = || value["count"].as_u64();
    Some(match value["ev"].as_str()? {
        "ready" => Event::Ready {
            python: text("python"),
            restarted: value["restarted"].as_bool().unwrap_or(false),
        },
        "busy" => Event::Busy(id()),
        "idle" => Event::Idle(id()),
        "input_echo" => Event::Echo {
            id: id(),
            count: count(),
        },
        "stream" => Event::Stream {
            id: id(),
            stderr: value["name"] == "stderr",
            text: text("text"),
        },
        "display" => {
            let data = &value["data"];
            let field = |key: &str| data[key].as_str().map(str::to_string);
            Event::Display {
                id: id(),
                count: count(),
                text: field("text/plain"),
                png: field("image/png").and_then(|png| decode_base64(&png)),
                html: field("text/html"),
                data: data.as_object().cloned().unwrap_or_default(),
                metadata: value["metadata"].clone(),
                result: value["result"].as_bool().unwrap_or(false),
            }
        }
        "exception" => Event::Exception {
            id: id(),
            name: text("ename"),
            value: text("evalue"),
            traceback: value["traceback"]
                .as_array()
                .map(|lines| {
                    lines
                        .iter()
                        .filter_map(|line| line.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
        },
        "clear" => Event::Clear(id()),
        "done" => Event::Done {
            id: id(),
            status: text("status"),
            count: count(),
        },
        "stdin" => Event::Stdin {
            prompt: text("prompt"),
            password: value["password"].as_bool().unwrap_or(false),
        },
        "variables" => Event::Variables(
            value["items"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .map(|item| Variable {
                            name: item["name"].as_str().unwrap_or_default().to_string(),
                            kind: item["type"].as_str().unwrap_or_default().to_string(),
                            size: item["size"].as_str().unwrap_or_default().to_string(),
                            value: item["value"].as_str().unwrap_or_default().to_string(),
                            table: item["table"].as_bool().unwrap_or(false),
                        })
                        .collect()
                })
                .unwrap_or_default(),
        ),
        "table" => {
            let strings = |value: &Value| -> Vec<String> {
                value
                    .as_array()
                    .map(|items| {
                        items
                            .iter()
                            .map(|item| item.as_str().unwrap_or_default().to_string())
                            .collect()
                    })
                    .unwrap_or_default()
            };
            Event::Table(TablePage {
                request: value["request"].as_u64().unwrap_or(0),
                name: text("name"),
                columns: strings(&value["columns"]),
                dtypes: strings(&value["dtypes"]),
                index: strings(&value["index"]),
                rows: value["rows"]
                    .as_array()
                    .map(|rows| rows.iter().map(&strings).collect())
                    .unwrap_or_default(),
                total_rows: value["total_rows"].as_u64().unwrap_or(0) as usize,
                total_cols: value["total_cols"].as_u64().unwrap_or(0) as usize,
                error: value["error"].as_str().map(str::to_string),
            })
        }
        "complete" => Event::Complete {
            request: value["request"].as_u64().unwrap_or(0),
            start: value["start"].as_u64().unwrap_or(0) as usize,
            end: value["end"].as_u64().unwrap_or(0) as usize,
            items: value["items"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .map(|item| {
                            (
                                item["text"].as_str().unwrap_or_default().to_string(),
                                item["type"].as_str().unwrap_or_default().to_string(),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default(),
        },
        "died" => Event::Died,
        "fatal" => Event::Fatal {
            message: text("message"),
            missing: value["reason"] == "missing",
        },
        _ => return None,
    })
}

/// Base64 of a PNG as Jupyter sends it (lines may be wrapped).
pub fn decode_base64(text: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    let clean: String = text.chars().filter(|ch| !ch.is_whitespace()).collect();
    base64::engine::general_purpose::STANDARD.decode(clean).ok()
}

/// Text with the ANSI color codes of IPython tracebacks taken out.
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            // Parameters and intermediates, then one final letter.
            for next in chars.by_ref() {
                if next.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_read_from_json_lines() {
        assert_eq!(
            parse_event(r#"{"ev":"ready","python":"3.12.1","seconds":1.2}"#),
            Some(Event::Ready {
                python: "3.12.1".into(),
                restarted: false
            })
        );
        assert_eq!(
            parse_event(r#"{"ev":"stream","id":3,"name":"stderr","text":"ой\n"}"#),
            Some(Event::Stream {
                id: 3,
                stderr: true,
                text: "ой\n".into()
            })
        );
        // "hi" as a 1x1 PNG is not needed: any base64 decodes.
        let Some(Event::Display { png, text, .. }) = parse_event(
            r#"{"ev":"display","id":2,"count":5,"data":{"text/plain":"<Figure>","image/png":"aGVs\nbG8="}}"#,
        ) else {
            panic!("display");
        };
        assert_eq!(png.as_deref(), Some(&b"hello"[..]));
        assert_eq!(text.as_deref(), Some("<Figure>"));
        let Some(Event::Variables(items)) = parse_event(
            r#"{"ev":"variables","items":[{"name":"df","type":"DataFrame","size":"2 x 2","value":"a b","table":true}]}"#,
        ) else {
            panic!("variables");
        };
        assert_eq!((items[0].name.as_str(), items[0].table), ("df", true));
        assert_eq!(
            parse_event(r#"{"ev":"fatal","reason":"missing","message":"нет ipykernel"}"#),
            Some(Event::Fatal {
                message: "нет ipykernel".into(),
                missing: true
            })
        );
        let Some(Event::Table(page)) = parse_event(
            r#"{"ev":"table","request":4,"name":"df","columns":["b","a"],"dtypes":["int64","object"],"index":["1","2"],"rows":[["1","y"],["2","nan"]],"total_rows":3,"total_cols":2}"#,
        ) else {
            panic!("table");
        };
        assert_eq!(
            (page.request, page.total_rows, page.rows[1][1].as_str()),
            (4, 3, "nan")
        );
        assert_eq!(page.error, None);
        let Some(Event::Table(gone)) = parse_event(
            r#"{"ev":"table","request":5,"name":"x","error":"Переменной x больше нет."}"#,
        ) else {
            panic!("gone");
        };
        assert!(gone.error.is_some() && gone.rows.is_empty());
        assert_eq!(
            parse_event(
                r#"{"ev":"complete","request":2,"start":3,"end":5,"items":[{"text":"head","type":"function"}]}"#
            ),
            Some(Event::Complete {
                request: 2,
                start: 3,
                end: 5,
                items: vec![("head".into(), "function".into())]
            })
        );
        assert_eq!(parse_event("[IPKernelApp] WARNING | not json"), None);
        assert_eq!(parse_event(r#"{"ev":"something-new"}"#), None);
    }

    #[test]
    fn ansi_colors_are_stripped() {
        assert_eq!(
            strip_ansi("\u{1b}[31mZeroDivisionError\u{1b}[39m: division by zero"),
            "ZeroDivisionError: division by zero"
        );
        assert_eq!(strip_ansi("\u{1b}[1;32mok\u{1b}[0m"), "ok");
        assert_eq!(strip_ansi("plain"), "plain");
    }

    /// Runs a real kernel when `RUST_IDE_TEST_PYTHON` names an interpreter
    /// with ipykernel; skipped otherwise.
    #[test]
    fn a_real_kernel_prints_plots_and_lists_variables() {
        let Some(python) = std::env::var_os("RUST_IDE_TEST_PYTHON") else {
            return;
        };
        let root = std::env::temp_dir();
        let mut kernel = Kernel::start(Path::new(&python), &root, Arc::new(|| {})).unwrap();
        let mut seen = Vec::new();
        let mut wait_for = |kernel: &mut Kernel, done: &dyn Fn(&Event) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(30);
            while Instant::now() < deadline {
                for event in kernel.poll() {
                    let stop = done(&event);
                    seen.push(event);
                    if stop {
                        return;
                    }
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            panic!("timed out; got {seen:?}");
        };
        wait_for(&mut kernel, &|event| matches!(event, Event::Ready { .. }));
        let first = kernel.execute("x = 6 * 7\nprint('привет', x)\nx");
        wait_for(
            &mut kernel,
            &|event| matches!(event, Event::Done { id, .. } if *id == first),
        );
        kernel.variables();
        wait_for(&mut kernel, &|event| matches!(event, Event::Variables(_)));
        let printed = seen
            .iter()
            .any(|event| matches!(event, Event::Stream { text, .. } if text.contains("привет 42")));
        let result = seen
            .iter()
            .any(|event| matches!(event, Event::Display { text: Some(text), .. } if text == "42"));
        let listed = seen.iter().any(|event| {
            matches!(event, Event::Variables(items) if items.iter().any(|item| item.name == "x"))
        });
        assert!(printed && result && listed, "{seen:?}");
    }
}
