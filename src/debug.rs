//! Python debugging with debugpy over the Debug Adapter Protocol.
//!
//! The script runs in the terminal as
//! `python -m debugpy --listen 127.0.0.1:<port> --wait-for-client file.py`,
//! so its output and `input()` stay where «Запустить» puts them. This side
//! connects to that port and speaks DAP: `initialize`, `attach`, the
//! breakpoints, `configurationDone`; then `stopped` events are answered
//! with the stack and the variables, and the step buttons send
//! `continue` / `next` / `stepIn` / `stepOut`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::Waker;

/// The editor's breakpoints: file → line (from 0) → condition (empty: none).
pub type Breakpoints = BTreeMap<PathBuf, BTreeMap<usize, String>>;

/// How long the script gets to start listening.
const CONNECT_FOR: Duration = Duration::from_secs(40);

/// One stack frame of the paused script (line from 0).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub id: i64,
    pub function: String,
    pub file: Option<PathBuf>,
    pub line: usize,
}

/// A variable, or a scope («Locals», «Globals») at the top.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Var {
    pub name: String,
    pub value: String,
    pub kind: String,
    /// DAP's `variablesReference`: non-zero when it has children. Valid
    /// only during one pause.
    pub reference: i64,
    /// The path of names from the scope (`Locals/df/columns`): what stays
    /// the same from one pause to the next, so open rows stay open.
    pub key: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// Waiting for the script to listen.
    Connecting,
    Running,
    Paused,
    Ended,
}

/// News for the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Stopped at this file and line (from 0).
    Stopped(PathBuf, usize),
    Running,
    /// The session is over; the text says why when it went wrong.
    Ended(Option<String>),
}

enum Incoming {
    Connected(TcpStream),
    Message(Value),
    Closed(String),
}

/// What a request's answer is for, and in which pause it was asked.
#[derive(Clone, Copy)]
enum Asked {
    Stack(u64),
    Scopes(u64),
    Variables(u64, i64),
    /// The answer for watch `usize`.
    Evaluate(u64, usize),
    Attach,
    Other,
}

pub struct Session {
    incoming: Receiver<Incoming>,
    writer: Option<TcpStream>,
    seq: i64,
    asked: HashMap<i64, Asked>,
    pub state: State,
    thread: Option<i64>,
    /// Counts pauses: answers from an earlier pause are dropped.
    pause: u64,
    pub frames: Vec<Frame>,
    /// The frame whose variables are shown.
    pub frame: usize,
    pub scopes: Vec<Var>,
    pub children: HashMap<i64, Vec<Var>>,
    loading: HashSet<i64>,
    /// Open rows, by [`Var::key`]; «Locals» is open from the start.
    pub expanded: HashSet<String>,
    /// Breakpoints as last given to debugpy, with the run-to-cursor one.
    sent: Breakpoints,
    /// «Выполнить до курсора»: a breakpoint of its own until the next stop.
    temporary: Option<(PathBuf, usize)>,
    /// «Вычислить»: the expressions asked in this pause, with their values
    /// (kept, and asked again, from pause to pause).
    pub watches: Vec<Var>,
    configured: bool,
}

/// A free port on this computer for debugpy to listen on.
pub fn free_port() -> Result<u16, String> {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .map(|addr| addr.port())
        .map_err(|err| format!("Нет свободного порта для отладки: {err}"))
}

/// Whether `python` can import debugpy.
pub fn has_debugpy(python: &Path) -> bool {
    let mut command = std::process::Command::new(python);
    command
        .args(["-c", "import debugpy"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    crate::git::hide_console(&mut command);
    command.status().is_ok_and(|status| status.success())
}

impl Session {
    /// Starts connecting to `port` in the background; the script is
    /// started by the caller.
    pub fn connect(port: u16, wake: Waker) -> Self {
        let (sender, incoming) = channel();
        std::thread::spawn(move || {
            let started = Instant::now();
            let stream = loop {
                match TcpStream::connect(("127.0.0.1", port)) {
                    Ok(stream) => break stream,
                    Err(_) if started.elapsed() < CONNECT_FOR => {
                        std::thread::sleep(Duration::from_millis(200));
                    }
                    Err(err) => {
                        let _ = sender.send(Incoming::Closed(format!(
                            "Отладчик не ответил на порту {port}: {err}. Смотрите вывод в терминале."
                        )));
                        wake();
                        return;
                    }
                }
            };
            let _ = stream.set_nodelay(true);
            match stream.try_clone() {
                Ok(writer) => {
                    let _ = sender.send(Incoming::Connected(writer));
                }
                Err(err) => {
                    let _ = sender.send(Incoming::Closed(err.to_string()));
                    wake();
                    return;
                }
            }
            wake();
            let mut reader = BufReader::new(stream);
            loop {
                match read_message(&mut reader) {
                    Ok(message) => {
                        if sender.send(Incoming::Message(message)).is_err() {
                            return;
                        }
                    }
                    Err(err) => {
                        let _ = sender.send(Incoming::Closed(err));
                        wake();
                        return;
                    }
                }
                wake();
            }
        });
        let mut expanded = HashSet::new();
        expanded.insert("Locals".to_string());
        Self {
            incoming,
            writer: None,
            seq: 0,
            asked: HashMap::new(),
            state: State::Connecting,
            thread: None,
            pause: 0,
            frames: Vec::new(),
            frame: 0,
            scopes: Vec::new(),
            children: HashMap::new(),
            loading: HashSet::new(),
            expanded,
            sent: BTreeMap::new(),
            temporary: None,
            watches: Vec::new(),
            configured: false,
        }
    }

    pub fn paused(&self) -> bool {
        self.state == State::Paused
    }

    #[cfg(test)]
    pub fn ended(&self) -> bool {
        self.state == State::Ended
    }

    /// Takes what came in; `breakpoints` are the editor's, given to
    /// debugpy when they change.
    pub fn poll(&mut self, breakpoints: &Breakpoints) -> Vec<Event> {
        let mut events = Vec::new();
        while let Ok(incoming) = self.incoming.try_recv() {
            match incoming {
                Incoming::Connected(writer) => {
                    self.writer = Some(writer);
                    self.request(
                        "initialize",
                        json!({
                            "clientID": "rust-ide",
                            "clientName": "Rust-IDE Python",
                            "adapterID": "debugpy",
                            "pathFormat": "path",
                            "linesStartAt1": true,
                            "columnsStartAt1": true,
                            "supportsVariableType": true,
                        }),
                        Asked::Other,
                    );
                    self.request("attach", json!({ "justMyCode": true }), Asked::Attach);
                }
                Incoming::Message(message) => self.handle(message, breakpoints, &mut events),
                Incoming::Closed(why) => {
                    if self.state != State::Ended {
                        self.state = State::Ended;
                        // Closed after it ran: the script ended normally.
                        let why = (!self.configured).then_some(why);
                        events.push(Event::Ended(why));
                    }
                }
            }
        }
        if self.configured && self.state != State::Ended && self.sent != self.merged(breakpoints) {
            self.send_breakpoints(breakpoints);
        }
        if self.paused() {
            self.fetch_children();
        }
        events
    }

    fn handle(&mut self, message: Value, breakpoints: &Breakpoints, events: &mut Vec<Event>) {
        match message["type"].as_str() {
            Some("event") => self.on_event(&message, breakpoints, events),
            Some("response") => self.on_response(&message, events),
            _ => {}
        }
    }

    fn on_event(&mut self, message: &Value, breakpoints: &Breakpoints, events: &mut Vec<Event>) {
        let body = &message["body"];
        match message["event"].as_str().unwrap_or_default() {
            "initialized" => {
                self.send_breakpoints(breakpoints);
                self.request(
                    "setExceptionBreakpoints",
                    json!({ "filters": ["uncaught"] }),
                    Asked::Other,
                );
                self.request("configurationDone", json!({}), Asked::Other);
                self.configured = true;
                if self.state == State::Connecting {
                    self.state = State::Running;
                    events.push(Event::Running);
                }
            }
            "stopped" => {
                self.thread = body["threadId"].as_i64().or(self.thread);
                // Run-to-cursor is done once anything stops the program.
                if self.temporary.take().is_some() {
                    self.send_breakpoints(breakpoints);
                }
                self.state = State::Paused;
                self.pause += 1;
                self.clear_pause();
                if let Some(thread) = self.thread {
                    self.request(
                        "stackTrace",
                        json!({ "threadId": thread, "startFrame": 0, "levels": 60 }),
                        Asked::Stack(self.pause),
                    );
                }
            }
            "continued" => {
                if self.state == State::Paused {
                    self.state = State::Running;
                    self.clear_pause();
                    events.push(Event::Running);
                }
            }
            "terminated" | "exited" if self.state != State::Ended => {
                self.state = State::Ended;
                events.push(Event::Ended(None));
            }
            _ => {}
        }
    }

    fn on_response(&mut self, message: &Value, events: &mut Vec<Event>) {
        let Some(asked) = message["request_seq"]
            .as_i64()
            .and_then(|seq| self.asked.remove(&seq))
        else {
            return;
        };
        let body = &message["body"];
        if message["success"].as_bool() == Some(false) {
            if let Asked::Evaluate(pause, index) = asked {
                if let Some(watch) = self.watches.get_mut(index).filter(|_| pause == self.pause) {
                    watch.value = message["message"].as_str().unwrap_or("ошибка").to_string();
                    watch.kind = "error".into();
                    watch.reference = 0;
                }
            }
            if let Asked::Variables(_, reference) = asked {
                self.loading.remove(&reference);
                self.children.insert(reference, Vec::new());
            }
            if matches!(asked, Asked::Attach) {
                self.state = State::Ended;
                let why = message["message"].as_str().unwrap_or("attach не удался");
                events.push(Event::Ended(Some(format!("Отладчик: {why}"))));
            }
            return;
        }
        match asked {
            Asked::Stack(pause) if pause == self.pause => {
                self.frames = body["stackFrames"]
                    .as_array()
                    .map(|frames| frames.iter().map(frame_of).collect())
                    .unwrap_or_default();
                self.frame = 0;
                self.ask_scopes();
                self.ask_watches();
                if let Some(Frame {
                    file: Some(file),
                    line,
                    ..
                }) = self.frames.first()
                {
                    events.push(Event::Stopped(file.clone(), *line));
                }
            }
            Asked::Scopes(pause) if pause == self.pause => {
                self.scopes = body["scopes"]
                    .as_array()
                    .map(|scopes| {
                        scopes
                            .iter()
                            .map(|scope| {
                                let name = scope["name"].as_str().unwrap_or("?").to_string();
                                Var {
                                    key: name.clone(),
                                    name,
                                    value: String::new(),
                                    kind: "scope".into(),
                                    reference: scope["variablesReference"].as_i64().unwrap_or(0),
                                }
                            })
                            .collect()
                    })
                    .unwrap_or_default();
            }
            Asked::Evaluate(pause, index) if pause == self.pause => {
                if let Some(watch) = self.watches.get_mut(index) {
                    watch.value = body["result"].as_str().unwrap_or_default().to_string();
                    watch.kind = body["type"].as_str().unwrap_or_default().to_string();
                    watch.reference = body["variablesReference"].as_i64().unwrap_or(0);
                }
            }
            Asked::Variables(pause, reference) if pause == self.pause => {
                self.loading.remove(&reference);
                let parent = self.key_of(reference).unwrap_or_default();
                let list = body["variables"]
                    .as_array()
                    .map(|vars| {
                        vars.iter()
                            .map(|var| {
                                let name = var["name"].as_str().unwrap_or("?").to_string();
                                Var {
                                    key: format!("{parent}/{name}"),
                                    value: var["value"].as_str().unwrap_or_default().to_string(),
                                    kind: var["type"].as_str().unwrap_or_default().to_string(),
                                    reference: var["variablesReference"].as_i64().unwrap_or(0),
                                    name,
                                }
                            })
                            // debugpy's «special variables» / «function variables» groups.
                            .filter(|var| {
                                !(var.name.starts_with("special ")
                                    || var.name.starts_with("function "))
                                    || var.reference != 0
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                self.children.insert(reference, list);
            }
            _ => {}
        }
    }

    /// The key of the row whose children are `reference`.
    fn key_of(&self, reference: i64) -> Option<String> {
        self.scopes
            .iter()
            .chain(&self.watches)
            .chain(self.children.values().flatten())
            .find(|var| var.reference == reference)
            .map(|var| var.key.clone())
    }

    fn clear_pause(&mut self) {
        for watch in &mut self.watches {
            watch.reference = 0;
        }
        self.frames.clear();
        self.scopes.clear();
        self.children.clear();
        self.loading.clear();
    }

    fn ask_scopes(&mut self) {
        self.scopes.clear();
        self.children.clear();
        self.loading.clear();
        if let Some(frame) = self.frames.get(self.frame) {
            let id = frame.id;
            self.request(
                "scopes",
                json!({ "frameId": id }),
                Asked::Scopes(self.pause),
            );
        }
    }

    /// Asks for the children of open rows that have none yet.
    fn fetch_children(&mut self) {
        let mut wanted = Vec::new();
        let mut stack: Vec<&Var> = self.scopes.iter().chain(&self.watches).collect();
        while let Some(var) = stack.pop() {
            if var.reference == 0 || !self.expanded.contains(&var.key) {
                continue;
            }
            match self.children.get(&var.reference) {
                Some(children) => stack.extend(children.iter()),
                None if !self.loading.contains(&var.reference) => wanted.push(var.reference),
                None => {}
            }
        }
        for reference in wanted {
            self.loading.insert(reference);
            self.request(
                "variables",
                json!({ "variablesReference": reference }),
                Asked::Variables(self.pause, reference),
            );
        }
    }

    /// Shows the variables of stack frame `index`.
    pub fn select_frame(&mut self, index: usize) {
        if index < self.frames.len() && index != self.frame {
            self.frame = index;
            self.ask_scopes();
            self.ask_watches();
        }
    }

    /// Adds `expression` to the watches and asks its value now.
    pub fn evaluate(&mut self, expression: &str) {
        let expression = expression.trim();
        if expression.is_empty() {
            return;
        }
        let index = match self
            .watches
            .iter()
            .position(|watch| watch.name == expression)
        {
            Some(index) => index,
            None => {
                self.watches.push(Var {
                    name: expression.to_string(),
                    key: format!("watch:{expression}"),
                    ..Var::default()
                });
                self.watches.len() - 1
            }
        };
        self.ask_watch(index);
    }

    pub fn remove_watch(&mut self, index: usize) {
        if index < self.watches.len() {
            self.watches.remove(index);
            // The answers in flight point at old places: ask again.
            self.ask_watches();
        }
    }

    fn ask_watches(&mut self) {
        for index in 0..self.watches.len() {
            self.ask_watch(index);
        }
    }

    fn ask_watch(&mut self, index: usize) {
        let Some(frame) = self.frames.get(self.frame).map(|frame| frame.id) else {
            return;
        };
        let Some(watch) = self.watches.get_mut(index) else {
            return;
        };
        watch.value = "…".into();
        watch.kind.clear();
        watch.reference = 0;
        let expression = watch.name.clone();
        self.request(
            "evaluate",
            json!({ "expression": expression, "frameId": frame, "context": "watch" }),
            Asked::Evaluate(self.pause, index),
        );
    }

    pub fn toggle(&mut self, key: &str) {
        if !self.expanded.remove(key) {
            self.expanded.insert(key.to_string());
        }
    }

    /// `continue`, `next`, `stepIn` or `stepOut`.
    pub fn go(&mut self, command: &str) {
        let Some(thread) = self.thread.filter(|_| self.paused()) else {
            return;
        };
        self.request(command, json!({ "threadId": thread }), Asked::Other);
        self.state = State::Running;
        self.clear_pause();
    }

    /// «Выполнить до курсора»: continues and stops at `line` of `file`
    /// (or at a breakpoint before it).
    pub fn run_to(&mut self, file: PathBuf, line: usize, breakpoints: &Breakpoints) {
        if !self.paused() {
            return;
        }
        self.temporary = Some((file, line));
        self.send_breakpoints(breakpoints);
        self.go("continue");
    }

    /// The editor's breakpoints with the run-to-cursor one.
    fn merged(&self, breakpoints: &Breakpoints) -> Breakpoints {
        let mut all = breakpoints.clone();
        if let Some((file, line)) = &self.temporary {
            all.entry(file.clone())
                .or_default()
                .entry(*line)
                .or_default();
        }
        all
    }

    /// Ends the script.
    pub fn stop(&mut self) {
        if self.writer.is_some() {
            self.request(
                "disconnect",
                json!({ "terminateDebuggee": true }),
                Asked::Other,
            );
        }
        self.state = State::Ended;
        self.clear_pause();
    }

    fn send_breakpoints(&mut self, breakpoints: &Breakpoints) {
        let all = self.merged(breakpoints);
        let files: BTreeSet<PathBuf> = all.keys().chain(self.sent.keys()).cloned().collect();
        for file in files {
            let now = all.get(&file).cloned().unwrap_or_default();
            if self.sent.get(&file).cloned().unwrap_or_default() == now && self.configured {
                continue;
            }
            let lines: Vec<Value> = now
                .iter()
                .map(|(line, condition)| {
                    if condition.trim().is_empty() {
                        json!({ "line": line + 1 })
                    } else {
                        json!({ "line": line + 1, "condition": condition })
                    }
                })
                .collect();
            self.request(
                "setBreakpoints",
                json!({
                    "source": { "path": crate::tools::plain(&file) },
                    "breakpoints": lines,
                }),
                Asked::Other,
            );
        }
        self.sent = all;
    }

    fn request(&mut self, command: &str, arguments: Value, asked: Asked) {
        let Some(writer) = self.writer.as_mut() else {
            return;
        };
        self.seq += 1;
        let message = json!({
            "seq": self.seq,
            "type": "request",
            "command": command,
            "arguments": arguments,
        });
        self.asked.insert(self.seq, asked);
        let text = message.to_string();
        let framed = format!("Content-Length: {}\r\n\r\n{text}", text.len());
        if writer.write_all(framed.as_bytes()).is_err() {
            self.writer = None;
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(writer) = &self.writer {
            let _ = writer.shutdown(std::net::Shutdown::Both);
        }
    }
}

fn frame_of(frame: &Value) -> Frame {
    Frame {
        id: frame["id"].as_i64().unwrap_or(0),
        function: frame["name"].as_str().unwrap_or("?").to_string(),
        file: frame["source"]["path"].as_str().map(PathBuf::from),
        line: frame["line"].as_u64().unwrap_or(1).saturating_sub(1) as usize,
    }
}

/// One DAP message: `Content-Length` headers, a blank line, JSON.
fn read_message(reader: &mut impl BufRead) -> Result<Value, String> {
    let mut length = None;
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).map_err(|err| err.to_string())?;
        if read == 0 {
            return Err("отладчик закрыл соединение".into());
        }
        let line = line.trim();
        if line.is_empty() {
            if length.is_some() {
                break;
            }
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                length = value.trim().parse::<usize>().ok();
            }
        }
    }
    let mut body = vec![0; length.unwrap_or(0)];
    reader
        .read_exact(&mut body)
        .map_err(|err| err.to_string())?;
    serde_json::from_slice(&body).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_read_by_their_length() {
        let one = r#"{"type":"event","event":"initialized"}"#;
        let two = r#"{"type":"event","event":"stopped","body":{"threadId":1}}"#;
        let text = format!(
            "Content-Length: {}\r\n\r\n{one}Content-Length: {}\r\n\r\n{two}",
            one.len(),
            two.len()
        );
        let mut reader = BufReader::new(text.as_bytes());
        assert_eq!(read_message(&mut reader).unwrap()["event"], "initialized");
        assert_eq!(read_message(&mut reader).unwrap()["body"]["threadId"], 1);
        assert!(read_message(&mut reader).is_err());
    }

    /// A condition, an expression and run-to-cursor against a real debugpy.
    #[test]
    fn conditions_watches_and_run_to_cursor() {
        let Ok(python) = std::env::var("RUST_IDE_TEST_PYTHON") else {
            return;
        };
        if !has_debugpy(Path::new(&python)) {
            return;
        }
        let dir = std::env::temp_dir().join(format!("ide-dbg2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("s.py");
        std::fs::write(
            &script,
            "for i in range(10):\n    x = i * 2\ndone = True\nprint(x)\n",
        )
        .unwrap();
        let port = free_port().unwrap();
        let mut child = std::process::Command::new(&python)
            .args(["-m", "debugpy", "--listen"])
            .arg(format!("127.0.0.1:{port}"))
            .arg("--wait-for-client")
            .arg(&script)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut session = Session::connect(port, std::sync::Arc::new(|| {}));
        let mut breakpoints = Breakpoints::new();
        breakpoints.insert(
            script.clone(),
            BTreeMap::from([(1usize, "i == 7".to_string())]),
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        let wait =
            |session: &mut Session, breakpoints: &Breakpoints, done: &dyn Fn(&Session) -> bool| {
                while Instant::now() < deadline {
                    session.poll(breakpoints);
                    if done(session) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(30));
                }
                panic!("timed out");
            };
        wait(&mut session, &breakpoints, &|session| {
            session.paused() && session.frames.first().is_some_and(|frame| frame.line == 1)
        });
        session.evaluate("i * 3");
        wait(&mut session, &breakpoints, &|session| {
            session
                .watches
                .first()
                .is_some_and(|watch| watch.value == "21")
        });
        // The breakpoint off, on to line 2 («done = True»).
        breakpoints.clear();
        session.run_to(script.clone(), 2, &breakpoints);
        wait(&mut session, &breakpoints, &|session| {
            session.paused() && session.frames.first().is_some_and(|frame| frame.line == 2)
        });
        // The watch is asked again in the new pause: i is 9 now.
        wait(&mut session, &breakpoints, &|session| {
            session
                .watches
                .first()
                .is_some_and(|watch| watch.value == "27")
        });
        session.go("continue");
        wait(&mut session, &breakpoints, &|session| session.ended());
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The whole round against a real debugpy: stop at a breakpoint, see a
    /// local, step, run to the end.
    #[test]
    fn a_real_debugpy_stops_at_the_breakpoint() {
        let Ok(python) = std::env::var("RUST_IDE_TEST_PYTHON") else {
            return;
        };
        if !has_debugpy(Path::new(&python)) {
            return;
        }
        let dir = std::env::temp_dir().join(format!("ide-dbg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("s.py");
        std::fs::write(&script, "a = 1\nb = a + 41\nprint(b)\n").unwrap();
        let port = free_port().unwrap();
        let mut child = std::process::Command::new(&python)
            .args(["-m", "debugpy", "--listen"])
            .arg(format!("127.0.0.1:{port}"))
            .arg("--wait-for-client")
            .arg(&script)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut session = Session::connect(port, std::sync::Arc::new(|| {}));
        let mut breakpoints = BTreeMap::new();
        breakpoints.insert(script.clone(), BTreeMap::from([(1usize, String::new())]));
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut all = Vec::new();
        let mut until = |session: &mut Session, done: &dyn Fn(&Session, &[Event]) -> bool| {
            while Instant::now() < deadline {
                all.extend(session.poll(&breakpoints));
                if done(session, &all) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(30));
            }
            panic!("timed out: {all:?}");
        };
        until(&mut session, &|_, events| {
            events
                .iter()
                .any(|event| matches!(event, Event::Stopped(_, 1)))
        });
        // Locals open by itself, with `a` in it.
        until(&mut session, &|session, _| {
            session
                .scopes
                .first()
                .and_then(|scope| session.children.get(&scope.reference))
                .is_some_and(|vars| vars.iter().any(|var| var.name == "a" && var.value == "1"))
        });
        session.go("next");
        until(&mut session, &|_, events| {
            events
                .iter()
                .any(|event| matches!(event, Event::Stopped(_, 2)))
        });
        session.go("continue");
        until(&mut session, &|session, _| session.ended());
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(dir);
    }
}
