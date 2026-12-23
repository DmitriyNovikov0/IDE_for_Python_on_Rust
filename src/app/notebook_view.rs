//! A Jupyter notebook as an editor tab: code and Markdown cells, run with
//! the notebook's own kernel, outputs under each cell (text, pictures,
//! errors), saved back as `.ipynb` (see [`crate::notebook`]).
//!
//! Keys as in Jupyter: Shift+Enter runs the cell and goes to the next one,
//! Ctrl+Enter runs it and stays, Alt+Enter runs it and adds a cell below,
//! Esc leaves the cell. ↑ on a cell's first line goes to the cell above,
//! ↓ on its last line to the one below. Out of the cells (after Esc) ↑ ↓
//! pick a cell, Enter goes into it, Delete removes it and Ctrl+Z brings the
//! removed cells back, one by one. Ctrl+S saves.
//!
//! HTML tables (pandas DataFrames) are drawn as tables: a click picks a
//! cell, the arrows move through them, Ctrl+C copies its value.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use egui::{Color32, Key, Modifiers, RichText, TextureHandle};

use super::console_view::KernelStatus;
use super::html_table::{self, HtmlTable};
use crate::highlight::{Highlighter, QueryHighlighter, Span};
use crate::kernel::{decode_base64, strip_ansi, Event, Kernel};
use crate::notebook::{Cell, CellKind, Notebook, Output};
use crate::Waker;

const DIM: Color32 = Color32::from_rgb(140, 140, 150);
const PROMPT: Color32 = Color32::from_rgb(13, 188, 121);
const ERROR: Color32 = Color32::from_rgb(240, 120, 120);
const SELECTED: Color32 = Color32::from_rgb(66, 133, 244);
const CELL_BG: Color32 = Color32::from_rgb(30, 30, 34);
/// Longest output shown, in lines; the rest is counted.
const MAX_LINES: usize = 400;

/// What the IDE keeps of a cell beside the notebook's own data.
struct CellUi {
    /// Stable while cells move: runs are matched to cells by it.
    uid: u64,
    /// A Markdown cell being typed into (otherwise it is shown rendered).
    editing: bool,
    /// Colors of the code, and the text they are for.
    spans: Option<(String, Vec<Span>)>,
}

/// Where the caret goes when a cell takes the focus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Caret {
    Start,
    End,
    /// After this many characters (a completion put in).
    At(usize),
}

/// The kernel's completions for a cell: characters `start..end` of its
/// text are replaced by the chosen one.
struct Completion {
    uid: u64,
    items: Vec<(String, String)>,
    selected: usize,
    start: usize,
    end: usize,
}

/// The table cell picked in an output: arrows move it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TableFocus {
    uid: u64,
    output: usize,
    row: usize,
    column: usize,
    /// The table's size, as last drawn.
    rows: usize,
    columns: usize,
    /// Moved by a key: scroll it into view.
    scroll: bool,
}

/// How many removed cells «Вернуть удалённую» remembers.
const UNDO_DEPTH: usize = 100;

pub struct NotebookView {
    pub path: PathBuf,
    notebook: Notebook,
    cells: Vec<CellUi>,
    next_uid: u64,
    dirty: bool,
    selected: usize,
    /// Put the caret into this cell on the next frame.
    focus: Option<usize>,
    pub kernel: Option<Kernel>,
    /// The completion list under a cell, while it is open.
    completion: Option<Completion>,
    /// The completion asked last: request, Tab asked it, which cell.
    asked: Option<(u64, bool, u64)>,
    pub status: KernelStatus,
    python: String,
    /// Run id → cell uid.
    running: HashMap<u64, u64>,
    /// When each running cell (by uid) started.
    started: HashMap<u64, std::time::Instant>,
    /// How each cell's last run in this session ended: PyCharm's green
    /// tick (or red cross) with the time it took.
    ran: HashMap<u64, (bool, std::time::Duration)>,
    /// Cells sent before the kernel was ready.
    queue: VecDeque<u64>,
    /// `input()` of a running cell: prompt, password, cell uid.
    stdin: Option<(String, bool, u64)>,
    stdin_value: String,
    highlighter: Option<QueryHighlighter>,
    /// Pictures by their base64 text.
    textures: HashMap<String, Option<TextureHandle>>,
    focus_caret: Option<Caret>,
    /// Scroll this cell into view (picked with the keys).
    scroll_to: Option<usize>,
    /// Removed cells, newest last: where they were, and what they were.
    deleted: Vec<(usize, Cell, CellUi)>,
    /// The empty cell put in when the last one was removed: taken out
    /// again when a removed cell comes back.
    filler: Option<u64>,
    /// HTML outputs read as tables, by their text.
    tables: HashMap<String, Option<HtmlTable>>,
    table_focus: Option<TableFocus>,
    /// A table cell was clicked this frame: the click is not the cell's.
    table_clicked: bool,
    /// Where the caret was last frame (cell uid, character): when it moves,
    /// the view follows it.
    last_caret: Option<(u64, usize)>,
    /// Cells run again whose old outputs stay on screen until the first new
    /// output (or the end of the run), so the page does not jump.
    stale: HashSet<u64>,
    /// Screen rows to bring into view, noted while drawing this frame.
    reveal: Option<(f32, f32)>,
    /// The notebook's scroll offset to set on the next frame.
    scroll_offset: Option<f32>,
    /// Why the file could not be read; the tab shows it and saves nothing.
    pub error: Option<String>,
    /// How the last save went.
    note: Option<Result<String, String>>,
}

/// What the tab asks of the window.
pub enum NotebookAction {
    None,
    /// Start (or restart) the kernel with the project's interpreter.
    StartKernel,
    /// `pip install ipykernel` in the terminal.
    InstallKernel,
}

impl NotebookView {
    pub fn open(path: PathBuf) -> Self {
        let (notebook, error) = match std::fs::read_to_string(&path) {
            Ok(text) => match Notebook::parse(&text) {
                Ok(notebook) => (notebook, None),
                Err(err) => (Notebook::empty(), Some(err)),
            },
            Err(err) => (
                Notebook::empty(),
                Some(format!("{}: {err}", path.display())),
            ),
        };
        let highlighter = crate::languages::registry()
            .by_id("python")
            .and_then(|package| {
                let language = package.language.as_ref()?;
                QueryHighlighter::new(language, &package.highlights).ok()
            });
        let mut view = Self {
            path,
            cells: Vec::new(),
            next_uid: 1,
            dirty: false,
            selected: 0,
            focus: None,
            kernel: None,
            completion: None,
            asked: None,
            status: KernelStatus::Off,
            python: String::new(),
            running: HashMap::new(),
            started: HashMap::new(),
            ran: HashMap::new(),
            queue: VecDeque::new(),
            stdin: None,
            stdin_value: String::new(),
            highlighter,
            textures: HashMap::new(),
            error,
            note: None,
            focus_caret: None,
            scroll_to: None,
            deleted: Vec::new(),
            filler: None,
            tables: HashMap::new(),
            table_focus: None,
            table_clicked: false,
            last_caret: None,
            stale: HashSet::new(),
            reveal: None,
            scroll_offset: None,
            notebook,
        };
        view.cells = (0..view.notebook.cells.len())
            .map(|_| view.new_cell_ui())
            .collect();
        view
    }

    fn new_cell_ui(&mut self) -> CellUi {
        let uid = self.next_uid;
        self.next_uid += 1;
        CellUi {
            uid,
            editing: false,
            spans: None,
        }
    }

    pub fn title(&self) -> String {
        self.path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "ноутбук".into())
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Whether the kernel should be started now: the tab is shown and it
    /// has none (and did not fail).
    pub fn wants_kernel(&self) -> bool {
        self.kernel.is_none() && self.status == KernelStatus::Off && self.error.is_none()
    }

    /// Starts the notebook's kernel in the notebook's folder, as Jupyter does.
    pub fn start_kernel(&mut self, python: Option<&Path>, wake: Waker) {
        self.stop_kernel(KernelStatus::Off);
        let Some(python) = python else {
            self.status = KernelStatus::Failed(
                "Python не найден: выберите интерпретатор в меню над терминалом.".into(),
            );
            return;
        };
        let folder = self
            .path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        match Kernel::start(python, &folder, wake) {
            Ok(kernel) => {
                self.kernel = Some(kernel);
                self.status = KernelStatus::Starting;
            }
            Err(err) => self.status = KernelStatus::Failed(err),
        }
    }

    /// Lets the kernel go (in the background: shutting down takes a moment).
    pub fn stop_kernel(&mut self, status: KernelStatus) {
        if let Some(kernel) = self.kernel.take() {
            std::thread::spawn(move || drop(kernel));
        }
        self.status = status;
        self.running.clear();
        self.stdin = None;
    }

    pub fn save(&mut self) {
        if self.error.is_some() {
            self.note = Some(Err("Файл не прочитан — сохранять нечего.".into()));
            return;
        }
        match std::fs::write(&self.path, self.notebook.to_text()) {
            Ok(()) => {
                self.dirty = false;
                self.note = Some(Ok("Сохранено".into()));
            }
            Err(err) => self.note = Some(Err(format!("{}: {err}", self.path.display()))),
        }
    }

    /// Reads the file again: the changes since the last save are dropped.
    pub fn revert(&mut self) {
        let kernel = self.kernel.take();
        let status = std::mem::take(&mut self.status);
        let python = std::mem::take(&mut self.python);
        *self = Self::open(self.path.clone());
        self.kernel = kernel;
        self.status = status;
        self.python = python;
    }

    fn index_of(&self, uid: u64) -> Option<usize> {
        self.cells.iter().position(|cell| cell.uid == uid)
    }

    fn running_cell(&self, id: u64) -> Option<usize> {
        self.running.get(&id).and_then(|uid| self.index_of(*uid))
    }

    fn is_running(&self, index: usize) -> bool {
        let uid = self.cells[index].uid;
        self.running.values().any(|running| *running == uid) || self.queue.contains(&uid)
    }

    /// Runs cell `index`: a Markdown cell is just shown rendered.
    pub fn run(&mut self, index: usize) {
        let Some(cell) = self.notebook.cells.get_mut(index) else {
            return;
        };
        self.cells[index].editing = false;
        if cell.kind != CellKind::Code || cell.source.trim().is_empty() {
            return;
        }
        cell.count = None;
        self.dirty = true;
        let uid = self.cells[index].uid;
        if !cell.outputs.is_empty() {
            self.stale.insert(uid);
        }
        match (&mut self.kernel, &self.status) {
            (Some(kernel), KernelStatus::Ready) => {
                let id = kernel.execute(&cell.source);
                self.running.insert(id, uid);
                self.started.insert(uid, std::time::Instant::now());
            }
            (None, KernelStatus::Missing(_) | KernelStatus::Failed(_)) => {
                // A run asked by hand tries the kernel once more (pip may
                // have been run meanwhile); failing again drops the queue.
                self.status = KernelStatus::Off;
                self.queue.push_back(uid);
            }
            _ => self.queue.push_back(uid),
        }
    }

    pub fn run_all(&mut self) {
        for index in 0..self.notebook.cells.len() {
            self.run(index);
        }
    }

    /// Runs what waited for the kernel.
    fn flush_queue(&mut self) {
        while let Some(uid) = self.queue.pop_front() {
            let (Some(index), Some(kernel)) = (self.index_of(uid), self.kernel.as_mut()) else {
                continue;
            };
            let id = kernel.execute(&self.notebook.cells[index].source);
            self.running.insert(id, uid);
            self.started.insert(uid, std::time::Instant::now());
        }
    }

    pub fn interrupt(&mut self) {
        if let Some(kernel) = self.kernel.as_mut() {
            kernel.interrupt();
        }
    }

    pub fn restart(&mut self) {
        if let Some(kernel) = self.kernel.as_mut() {
            kernel.restart();
            self.status = KernelStatus::Starting;
            self.running.clear();
            self.queue.clear();
            self.stdin = None;
        }
    }

    pub fn busy(&self) -> bool {
        !self.running.is_empty() || !self.queue.is_empty()
    }

    /// The kernel's events since the last frame.
    pub fn poll(&mut self) {
        let events = match self.kernel.as_mut() {
            Some(kernel) => kernel.poll(),
            None => return,
        };
        for event in events {
            self.apply(event);
        }
    }

    /// Forgets queued and running cells when the kernel is gone, so none
    /// stays at [*]; their old outputs stay.
    fn drop_runs(&mut self) {
        self.queue.clear();
        self.running.clear();
        self.stale.clear();
        self.stdin = None;
    }

    /// The cell that `id` runs, with its old outputs dropped now that new
    /// ones are coming.
    fn output_cell(&mut self, id: u64) -> Option<usize> {
        let index = self.running_cell(id)?;
        if self.stale.remove(&self.cells[index].uid) {
            self.notebook.cells[index].outputs.clear();
        }
        Some(index)
    }

    fn apply(&mut self, event: Event) {
        match event {
            Event::Ready { python, .. } => {
                self.python = python;
                self.status = KernelStatus::Ready;
                self.running.clear();
                self.flush_queue();
            }
            Event::Echo { id, count } => {
                if let Some(index) = self.running_cell(id) {
                    self.notebook.cells[index].count = count;
                }
            }
            Event::Stream { id, stderr, text } => {
                if let Some(index) = self.output_cell(id) {
                    let outputs = &mut self.notebook.cells[index].outputs;
                    match outputs.last_mut() {
                        Some(Output::Stream {
                            stderr: last_err,
                            text: last,
                        }) if *last_err == stderr => last.push_str(&text),
                        _ => outputs.push(Output::Stream { stderr, text }),
                    }
                }
            }
            Event::Display {
                id,
                count,
                data,
                metadata,
                result,
                ..
            } => {
                if let Some(index) = self.output_cell(id) {
                    self.notebook.cells[index].outputs.push(Output::Display {
                        data,
                        metadata: if metadata.is_null() {
                            serde_json::json!({})
                        } else {
                            metadata
                        },
                        result: result.then_some(count),
                    });
                }
            }
            Event::Exception {
                id,
                name,
                value,
                traceback,
            } => {
                if let Some(index) = self.output_cell(id) {
                    self.notebook.cells[index].outputs.push(Output::Error {
                        name,
                        value,
                        traceback,
                    });
                }
            }
            Event::Clear(id) => {
                if let Some(index) = self.output_cell(id) {
                    self.notebook.cells[index].outputs.clear();
                }
            }
            Event::Done { id, count, status } => {
                if let Some(index) = self.output_cell(id) {
                    let cell = &mut self.notebook.cells[index];
                    cell.count = cell.count.or(count);
                    let uid = self.cells[index].uid;
                    let took = self
                        .started
                        .remove(&uid)
                        .map(|start| start.elapsed())
                        .unwrap_or_default();
                    self.ran.insert(uid, (status == "ok", took));
                }
                self.running.remove(&id);
                self.stdin = None;
            }
            Event::Stdin { prompt, password } => {
                let uid = self.running.values().next().copied().unwrap_or(0);
                self.stdin = Some((prompt, password, uid));
                self.stdin_value.clear();
            }
            Event::Died => {
                self.status = KernelStatus::Starting;
                self.running.clear();
            }
            Event::Fatal { message, missing } => {
                let status = if missing {
                    KernelStatus::Missing(message)
                } else {
                    KernelStatus::Failed(message)
                };
                self.stop_kernel(status);
                self.drop_runs();
            }
            Event::Exited(tail) => {
                if !matches!(
                    self.status,
                    KernelStatus::Missing(_) | KernelStatus::Failed(_)
                ) {
                    let why = if tail.trim().is_empty() {
                        "Процесс ядра завершился.".to_string()
                    } else {
                        format!("Процесс ядра завершился:\n{tail}")
                    };
                    self.stop_kernel(KernelStatus::Failed(why));
                    self.drop_runs();
                }
            }
            Event::Complete {
                request,
                start,
                end,
                items,
            } => {
                let Some((asked, explicit, uid)) = self.asked else {
                    return;
                };
                if asked != request {
                    return;
                }
                self.asked = None;
                self.completion = None;
                if items.len() == 1 && explicit {
                    if let Some(index) = self.cells.iter().position(|cell| cell.uid == uid) {
                        self.insert_completion(index, start, end, &items[0].0);
                    }
                } else if !items.is_empty() {
                    self.completion = Some(Completion {
                        uid,
                        items,
                        selected: 0,
                        start,
                        end,
                    });
                }
            }
            Event::Busy(_) | Event::Idle(_) | Event::Variables(_) | Event::Table(_) => {}
        }
    }

    // ---- completion -------------------------------------------------------

    /// Asks the kernel what may follow `caret` (in characters) in cell
    /// `index`; `explicit`: Tab asked.
    fn ask_completion(&mut self, index: usize, caret: usize, explicit: bool) {
        let (Some(kernel), KernelStatus::Ready) = (self.kernel.as_mut(), &self.status) else {
            return;
        };
        let code = &self.notebook.cells[index].source;
        let request = kernel.complete(code, caret);
        self.asked = Some((request, explicit, self.cells[index].uid));
    }

    /// The open list keeps what still fits the letters typed since it
    /// opened; the kernel's fresh answer replaces it after.
    fn narrow_completion(&mut self, index: usize, caret: usize) {
        let Some(popup) = self.completion.as_mut() else {
            return;
        };
        if caret < popup.start {
            self.completion = None;
            return;
        }
        let typed: String = self.notebook.cells[index]
            .source
            .chars()
            .skip(popup.start)
            .take(caret - popup.start)
            .collect::<String>()
            .to_lowercase();
        popup
            .items
            .retain(|(text, _)| text.to_lowercase().starts_with(&typed));
        popup.end = caret;
        popup.selected = 0;
        if popup.items.is_empty() {
            self.completion = None;
        }
    }

    /// Puts `text` in place of characters `start..end` of cell `index`,
    /// the caret after it.
    fn insert_completion(&mut self, index: usize, start: usize, end: usize, text: &str) {
        let source = &mut self.notebook.cells[index].source;
        let byte = |at: usize| {
            source
                .char_indices()
                .nth(at)
                .map_or(source.len(), |(byte, _)| byte)
        };
        let (from, to) = (byte(start), byte(end.max(start)));
        source.replace_range(from..to, text);
        self.dirty = true;
        self.completion = None;
        self.focus = Some(index);
        self.focus_caret = Some(Caret::At(start + text.chars().count()));
    }

    // ---- editing the cell list -------------------------------------------

    fn insert(&mut self, at: usize, kind: CellKind) {
        let at = at.min(self.notebook.cells.len());
        self.notebook.cells.insert(at, Cell::new(kind));
        let ui = CellUi {
            editing: kind == CellKind::Markdown,
            ..self.new_cell_ui()
        };
        self.cells.insert(at, ui);
        self.selected = at;
        self.focus = Some(at);
        self.dirty = true;
    }

    fn remove(&mut self, at: usize) {
        if at >= self.notebook.cells.len() {
            return;
        }
        let cell = self.notebook.cells.remove(at);
        let ui = self.cells.remove(at);
        self.deleted.push((at, cell, ui));
        if self.deleted.len() > UNDO_DEPTH {
            self.deleted.remove(0);
        }
        if self.notebook.cells.is_empty() {
            self.insert(0, CellKind::Code);
            self.filler = Some(self.cells[0].uid);
            self.focus = None;
        }
        self.selected = self.selected.min(self.notebook.cells.len() - 1);
        self.table_focus = None;
        self.dirty = true;
    }

    /// Brings back the cell removed last, where it was.
    pub fn undo_remove(&mut self) {
        let Some((at, cell, ui)) = self.deleted.pop() else {
            return;
        };
        // The empty cell that stood in for an empty notebook goes.
        if let Some(filler) = self.filler.take() {
            if let Some(index) = self.index_of(filler) {
                if self.notebook.cells[index].source.is_empty() {
                    self.notebook.cells.remove(index);
                    self.cells.remove(index);
                }
            }
        }
        let at = at.min(self.notebook.cells.len());
        self.notebook.cells.insert(at, cell);
        self.cells.insert(at, ui);
        self.selected = at;
        self.scroll_to = Some(at);
        self.dirty = true;
    }

    /// Picks cell `at`; with `edit` the caret goes into it.
    fn go_to(&mut self, at: usize, edit: bool, caret: Caret) {
        if at >= self.notebook.cells.len() {
            return;
        }
        self.selected = at;
        self.scroll_to = Some(at);
        self.table_focus = None;
        let markdown = self.notebook.cells[at].kind == CellKind::Markdown;
        if edit && (!markdown || self.cells[at].editing) {
            self.focus = Some(at);
            self.focus_caret = Some(caret);
        }
    }

    fn swap(&mut self, a: usize, b: usize) {
        if a < self.notebook.cells.len() && b < self.notebook.cells.len() {
            self.notebook.cells.swap(a, b);
            self.cells.swap(a, b);
            self.selected = b;
            self.dirty = true;
        }
    }

    fn set_kind(&mut self, at: usize, kind: CellKind) {
        let Some(cell) = self.notebook.cells.get_mut(at) else {
            return;
        };
        if cell.kind != kind {
            cell.kind = kind;
            cell.outputs.clear();
            cell.count = None;
            self.cells[at].editing = kind == CellKind::Markdown;
            self.dirty = true;
        }
    }

    /// Shift+Enter: run, then the next cell (a new one after the last).
    fn run_and_advance(&mut self) {
        let at = self.selected;
        self.run(at);
        if at + 1 >= self.notebook.cells.len() {
            self.insert(at + 1, CellKind::Code);
        } else {
            self.selected = at + 1;
            self.focus = Some(at + 1);
        }
    }

    fn clear_outputs(&mut self) {
        for cell in &mut self.notebook.cells {
            if !cell.outputs.is_empty() || cell.count.is_some() {
                cell.outputs.clear();
                cell.count = None;
                self.dirty = true;
            }
        }
    }
}

/// Draws the notebook tab.
pub fn show_notebook(ui: &mut egui::Ui, view: &mut NotebookView) -> NotebookAction {
    let mut action = NotebookAction::None;
    // The tab's own keys come before the cells' text fields see them.
    let (save, run_next, run_stay, run_insert, escape) = ui.input_mut(|input| {
        (
            input.consume_key(Modifiers::COMMAND, Key::S),
            input.consume_key(Modifiers::SHIFT, Key::Enter),
            input.consume_key(Modifiers::COMMAND, Key::Enter),
            input.consume_key(Modifiers::ALT, Key::Enter),
            input.key_pressed(Key::Escape),
        )
    });
    if save {
        view.save();
    }
    if view.error.is_none() {
        if run_next {
            view.run_and_advance();
        } else if run_stay {
            view.run(view.selected);
        } else if run_insert {
            let at = view.selected;
            view.run(at);
            view.insert(at + 1, CellKind::Code);
        }
        if let Some(popup) = escape.then(|| view.completion.take()).flatten() {
            // Esc with the completion list open only closes the list: egui
            // drops the focus on Esc, so the cell takes it back, caret kept.
            view.asked = None;
            ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
            if let Some(index) = view.cells.iter().position(|cell| cell.uid == popup.uid) {
                view.focus = Some(index);
                view.focus_caret = Some(Caret::At(popup.end));
            }
        } else if escape {
            if let Some(cell) = view.cells.get_mut(view.selected) {
                cell.editing = false;
            }
            view.table_focus = None;
            ui.memory_mut(|memory| memory.stop_text_input());
        }
        let typing = ui.ctx().wants_keyboard_input();
        if !typing {
            command_keys(ui, view);
        }
    }
    // Only a kernel that was never started starts by itself: one that failed
    // (no jupyter_client, say) waits for a button, or it would restart
    // every frame and the error line would blink and shake the page.
    if view.status == KernelStatus::Off && view.busy() && view.kernel.is_none() {
        action = NotebookAction::StartKernel;
    }

    toolbar(ui, view, &mut action);
    ui.separator();
    if let Some(error) = &view.error {
        ui.colored_label(ERROR, error);
        return action;
    }
    match &view.status {
        KernelStatus::Missing(message) => {
            // The whole message, wrapped, with the buttons on their own line.
            ui.add(egui::Label::new(RichText::new(message).color(ERROR)).wrap());
            ui.horizontal(|ui| {
                if ui.button("Установить ipykernel (pip)").clicked() {
                    action = NotebookAction::InstallKernel;
                }
                if ui.small_button("Проверить снова").clicked() {
                    action = NotebookAction::StartKernel;
                }
            });
        }
        KernelStatus::Failed(message) => {
            ui.add(egui::Label::new(RichText::new(message).color(ERROR)).wrap());
            ui.horizontal(|ui| {
                if ui.small_button("Запустить ядро снова").clicked() {
                    action = NotebookAction::StartKernel;
                }
            });
        }
        _ => {}
    }

    // The notebook's scrolling is set here, not with `scroll_to_rect`: egui
    // gives a scroll request to the first scroll area that finishes, which
    // may be a table's inside a cell — the table jerked and the notebook
    // stayed. So what must be seen is noted while drawing (`reveal`), and
    // the offset is set straight on the next frame.
    let mut area = egui::ScrollArea::vertical()
        .id_salt(("notebook", view.path.as_path()))
        .auto_shrink([false, false]);
    if let Some(offset) = view.scroll_offset.take() {
        area = area.vertical_scroll_offset(offset);
    }
    let shown = area.show(ui, |ui| {
        let origin = ui.min_rect().top();
        for index in 0..view.notebook.cells.len() {
            show_cell(ui, view, index);
            ui.add_space(6.0);
        }
        ui.horizontal(|ui| {
            let end = view.notebook.cells.len();
            if ui.small_button("+ Код").clicked() {
                view.insert(end, CellKind::Code);
            }
            if ui.small_button("+ Markdown").clicked() {
                view.insert(end, CellKind::Markdown);
            }
        });
        ui.add_space(40.0);
        origin
    });
    if let Some((top, bottom)) = view.reveal.take() {
        let origin = shown.inner;
        let offset = shown.state.offset.y;
        let height = shown.inner_rect.height();
        let wanted = reveal_offset(top - origin, bottom - origin, offset, height);
        if (wanted - offset).abs() > 0.5 {
            view.scroll_offset = Some(wanted);
            ui.ctx().request_repaint();
        }
    }
    action
}

/// The scroll offset that shows content rows `top..bottom` with a line to
/// spare, moving as little as possible; `offset` when they are in view.
fn reveal_offset(top: f32, bottom: f32, offset: f32, height: f32) -> f32 {
    const SPARE: f32 = 24.0;
    if top - SPARE < offset || bottom - top + 2.0 * SPARE > height {
        (top - SPARE).max(0.0)
    } else if bottom + SPARE > offset + height {
        bottom + SPARE - height
    } else {
        offset
    }
}

/// Keys while no cell is being typed into: a picked table cell moves, or
/// the cells are walked as in Jupyter's command mode.
fn command_keys(ui: &mut egui::Ui, view: &mut NotebookView) {
    let pressed =
        |ui: &mut egui::Ui, key| ui.input_mut(|input| input.consume_key(Modifiers::NONE, key));
    if let Some(mut focus) = view.table_focus {
        let copy = ui.input(|input| {
            input
                .events
                .iter()
                .any(|event| matches!(event, egui::Event::Copy))
        });
        if copy {
            if let Some(text) = table_cell_text(view, &focus) {
                ui.ctx().copy_text(text);
            }
        }
        let before = (focus.row, focus.column);
        let last_row = focus.rows.saturating_sub(1);
        let last_column = focus.columns.saturating_sub(1);
        if pressed(ui, Key::ArrowUp) {
            focus.row = focus.row.saturating_sub(1);
        }
        if pressed(ui, Key::ArrowDown) {
            focus.row = (focus.row + 1).min(last_row);
        }
        if pressed(ui, Key::ArrowLeft) {
            focus.column = focus.column.saturating_sub(1);
        }
        if pressed(ui, Key::ArrowRight) {
            focus.column = (focus.column + 1).min(last_column);
        }
        if pressed(ui, Key::Home) {
            focus.column = 0;
        }
        if pressed(ui, Key::End) {
            focus.column = last_column;
        }
        if pressed(ui, Key::PageUp) {
            focus.row = focus.row.saturating_sub(10);
        }
        if pressed(ui, Key::PageDown) {
            focus.row = (focus.row + 10).min(last_row);
        }
        focus.scroll = (focus.row, focus.column) != before;
        view.table_focus = Some(focus);
        return;
    }
    if ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::Z)) {
        view.undo_remove();
    }
    let last = view.notebook.cells.len().saturating_sub(1);
    if pressed(ui, Key::ArrowUp) {
        view.go_to(view.selected.saturating_sub(1), false, Caret::End);
    } else if pressed(ui, Key::ArrowDown) {
        view.go_to((view.selected + 1).min(last), false, Caret::Start);
    } else if pressed(ui, Key::Enter) {
        let at = view.selected;
        if at < view.cells.len() && view.notebook.cells[at].kind == CellKind::Markdown {
            view.cells[at].editing = true;
        }
        view.go_to(at, true, Caret::Start);
    } else if pressed(ui, Key::Delete) {
        view.remove(view.selected);
    }
}

/// `text/html` as one string (Jupyter may keep it as a list of lines).
fn html_of(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Array(parts) => parts.iter().filter_map(|part| part.as_str()).collect(),
        _ => String::new(),
    }
}

/// The text of the picked table cell.
fn table_cell_text(view: &NotebookView, focus: &TableFocus) -> Option<String> {
    let index = view.index_of(focus.uid)?;
    let Output::Display { data, .. } = view.notebook.cells[index].outputs.get(focus.output)? else {
        return None;
    };
    let html = html_of(data.get("text/html")?);
    let table = view.tables.get(&html)?.as_ref()?;
    Some(table.body.get(focus.row)?.get(focus.column)?.text.clone())
}

fn toolbar(ui: &mut egui::Ui, view: &mut NotebookView, action: &mut NotebookAction) {
    // One line that scrolls sideways when narrow: a toolbar that wraps
    // changes height while a cell runs and shakes the whole page.
    egui::ScrollArea::horizontal()
        .id_salt("nb-toolbar")
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .show(ui, |ui| toolbar_row(ui, view, action));
}

fn toolbar_row(ui: &mut egui::Ui, view: &mut NotebookView, action: &mut NotebookAction) {
    ui.horizontal(|ui| {
        let ok = view.error.is_none();
        let save = if view.dirty {
            "Сохранить •"
        } else {
            "Сохранить"
        };
        if ui
            .add_enabled(ok, egui::Button::new(save).small())
            .on_hover_text("Ctrl+S")
            .clicked()
        {
            view.save();
        }
        // Always there (greyed when saved) so the buttons never shift.
        if ui
            .add_enabled(view.dirty, egui::Button::new("Отменить изменения").small())
            .on_hover_text("Прочитать файл заново")
            .clicked()
        {
            view.revert();
        }
        ui.separator();
        if ui
            .add_enabled(ok, egui::Button::new("▶ Ячейка").small())
            .on_hover_text(
                "Shift+Enter — и к следующей; Ctrl+Enter — остаться; Alt+Enter — и новая ниже",
            )
            .clicked()
        {
            view.run_and_advance();
        }
        if ui
            .add_enabled(ok, egui::Button::new("▶ Все").small())
            .on_hover_text("Выполнить все ячейки по порядку")
            .clicked()
        {
            view.run_all();
        }
        if ui
            .add_enabled(view.busy(), egui::Button::new("■ Прервать").small())
            .clicked()
        {
            view.interrupt();
        }
        if ui
            .add_enabled(
                view.status == KernelStatus::Ready,
                egui::Button::new("⟳ Перезапустить").small(),
            )
            .on_hover_text("Новое ядро: все переменные пропадут")
            .clicked()
        {
            view.restart();
        }
        if ui.small_button("Очистить вывод").clicked() {
            view.clear_outputs();
        }
        ui.separator();
        let at = view.selected;
        if ui
            .small_button("+ Код")
            .on_hover_text("Ячейка ниже выбранной")
            .clicked()
        {
            view.insert(at + 1, CellKind::Code);
        }
        if ui
            .small_button("+ Markdown")
            .on_hover_text("Ячейка текста ниже выбранной")
            .clicked()
        {
            view.insert(at + 1, CellKind::Markdown);
        }
        if ui
            .small_button("Выше")
            .on_hover_text("Переместить ячейку вверх")
            .clicked()
            && at > 0
        {
            view.swap(at, at - 1);
        }
        if ui
            .small_button("Ниже")
            .on_hover_text("Переместить ячейку вниз")
            .clicked()
        {
            view.swap(at, at + 1);
        }
        if ui
            .small_button("Удалить")
            .on_hover_text("Удалить выбранную ячейку (Delete, когда курсор не в ячейке)")
            .clicked()
        {
            view.remove(at);
        }
        let undo = if view.deleted.is_empty() {
            "Вернуть удалённую".to_string()
        } else {
            format!("Вернуть удалённую ({})", view.deleted.len())
        };
        if ui
            .add_enabled(!view.deleted.is_empty(), egui::Button::new(undo).small())
            .on_hover_text("Ctrl+Z, когда курсор не в ячейке; по одной, с последней")
            .clicked()
        {
            view.undo_remove();
        }
        if let Some(cell) = view.notebook.cells.get(at) {
            let mut kind = cell.kind;
            egui::ComboBox::from_id_salt("cell-kind")
                .width(100.0)
                .selected_text(match kind {
                    CellKind::Code => "Код",
                    CellKind::Markdown => "Markdown",
                    CellKind::Raw => "Raw",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut kind, CellKind::Code, "Код");
                    ui.selectable_value(&mut kind, CellKind::Markdown, "Markdown");
                    ui.selectable_value(&mut kind, CellKind::Raw, "Raw");
                });
            view.set_kind(at, kind);
        }
        ui.separator();
        let (text, color) = match &view.status {
            KernelStatus::Off => ("ядро не запущено".to_string(), DIM),
            KernelStatus::Starting => ("ядро запускается…".to_string(), DIM),
            KernelStatus::Ready if view.busy() => (
                format!("Python {} — выполняется…", view.python),
                Color32::from_rgb(110, 160, 240),
            ),
            KernelStatus::Ready => (format!("Python {} — готово", view.python), PROMPT),
            KernelStatus::Missing(_) => ("нет ipykernel".to_string(), ERROR),
            KernelStatus::Failed(_) => ("ядро остановлено".to_string(), ERROR),
        };
        ui.label(RichText::new(text).color(color));
        if view.status == KernelStatus::Off && ui.small_button("Запустить ядро").clicked()
        {
            *action = NotebookAction::StartKernel;
        }
        match &view.note {
            Some(Ok(done)) => {
                ui.label(RichText::new(done).color(DIM));
            }
            Some(Err(err)) => {
                ui.colored_label(ERROR, err);
            }
            None => {}
        }
    });
}

fn show_cell(ui: &mut egui::Ui, view: &mut NotebookView, index: usize) {
    let selected = index == view.selected;
    let kind = view.notebook.cells[index].kind;
    let running = view.is_running(index);
    let stroke = if selected {
        egui::Stroke::new(1.5_f32, SELECTED)
    } else {
        egui::Stroke::new(1.0_f32, Color32::from_rgb(50, 50, 56))
    };
    let frame = egui::Frame::none()
        .stroke(stroke)
        .rounding(4.0)
        .inner_margin(egui::Margin::symmetric(6.0, 4.0));
    let response = frame.show(ui, |ui| {
        // Every cell as wide as the tab, whatever it holds.
        ui.set_min_width(ui.available_width());
        ui.horizontal_top(|ui| {
            let label = match (kind, running, view.notebook.cells[index].count) {
                (CellKind::Code, true, _) => "[*]:".to_string(),
                (CellKind::Code, false, Some(count)) => format!("[{count}]:"),
                (CellKind::Code, false, None) => "[ ]:".to_string(),
                _ => String::new(),
            };
            let uid = view.cells[index].uid;
            let ran = (kind == CellKind::Code && !running)
                .then(|| view.ran.get(&uid).copied())
                .flatten();
            let height = if ran.is_some() { 34.0 } else { 18.0 };
            let (gutter, _) =
                ui.allocate_exact_size(egui::vec2(48.0, height), egui::Sense::hover());
            ui.painter().text(
                gutter.right_top() + egui::vec2(-4.0, 2.0),
                egui::Align2::RIGHT_TOP,
                label,
                egui::FontId::monospace(12.0),
                PROMPT,
            );
            if let Some((ok, took)) = ran {
                ran_mark(ui, gutter, ok, took);
            }
            ui.vertical(|ui| {
                match kind {
                    CellKind::Code | CellKind::Raw => code_editor(ui, view, index),
                    CellKind::Markdown => markdown_cell(ui, view, index),
                }
                if kind == CellKind::Code {
                    show_outputs(ui, view, index);
                }
            });
        });
    });
    // A cell picked with the keys shows its top (a tall cell with a plot
    // would hide its code if centered); just enough scrolling to see it.
    if view.scroll_to == Some(index) {
        let rect = response.response.rect;
        view.reveal = Some((rect.top(), rect.top() + rect.height().min(80.0)));
        view.scroll_to = None;
    }
    // A click anywhere in the cell picks it. Read from the pointer, not
    // from a widget over the cell, which would take the clicks of the
    // table and the text inside.
    let clicked = ui.rect_contains_pointer(response.response.rect)
        && ui.input(|input| input.pointer.primary_clicked());
    if clicked {
        view.selected = index;
        if !std::mem::take(&mut view.table_clicked) {
            view.table_focus = None;
        }
    }
}

/// ↑ on the first line, ↓ on the last: to the cell above or below. Read
/// before the text field takes the key.
fn cross_cell_keys(ui: &mut egui::Ui, view: &mut NotebookView, index: usize, id: egui::Id) {
    if !ui.memory(|memory| memory.has_focus(id)) {
        return;
    }
    let source = &view.notebook.cells[index].source;
    let caret = egui::TextEdit::load_state(ui.ctx(), id)
        .and_then(|state| state.cursor.char_range())
        .map_or(0, |range| range.primary.index);
    let first_line = !source.chars().take(caret).any(|ch| ch == '\n');
    let last_line = !source.chars().skip(caret).any(|ch| ch == '\n');
    let up = first_line
        && index > 0
        && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowUp));
    let down = !up
        && last_line
        && index + 1 < view.notebook.cells.len()
        && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowDown));
    let target = if up {
        Some((index - 1, Caret::End))
    } else if down {
        Some((index + 1, Caret::Start))
    } else {
        None
    };
    if let Some((target, caret)) = target {
        ui.memory_mut(|memory| memory.surrender_focus(id));
        view.cells[index].editing = false;
        view.go_to(target, true, caret);
    }
}

/// When the caret moved (a key, a click, a jump from another cell), the
/// notebook scrolls just enough to show it, with a line to spare.
fn follow_caret(
    _ui: &egui::Ui,
    view: &mut NotebookView,
    uid: u64,
    output: &egui::text_edit::TextEditOutput,
) {
    if !output.response.has_focus() {
        return;
    }
    let Some(range) = output.cursor_range else {
        return;
    };
    let at = (uid, range.primary.ccursor.index);
    if view.last_caret == Some(at) {
        return;
    }
    view.last_caret = Some(at);
    let caret = output
        .galley
        .pos_from_cursor(&range.primary)
        .translate(output.galley_pos.to_vec2());
    view.reveal = Some((caret.top(), caret.bottom()));
}

/// Puts the caret at the start or the end of a cell's text.
fn place_caret(ui: &egui::Ui, id: egui::Id, text: &str, caret: Caret) {
    let at = match caret {
        Caret::Start => 0,
        Caret::End => text.chars().count(),
        Caret::At(at) => at.min(text.chars().count()),
    };
    let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::one(
            egui::text::CCursor::new(at),
        )));
    state.store(ui.ctx(), id);
}

/// The tick (or cross) and run time under the cell's `[n]:`, as PyCharm.
fn ran_mark(ui: &egui::Ui, gutter: egui::Rect, ok: bool, took: std::time::Duration) {
    let painter = ui.painter();
    let y = gutter.top() + 24.0;
    let x = gutter.left() + 6.0;
    if ok {
        let green = Color32::from_rgb(95, 184, 101);
        let stroke = egui::Stroke::new(1.8_f32, green);
        painter.line_segment([egui::pos2(x, y), egui::pos2(x + 3.5, y + 3.5)], stroke);
        painter.line_segment(
            [egui::pos2(x + 3.5, y + 3.5), egui::pos2(x + 9.5, y - 4.0)],
            stroke,
        );
    } else {
        let red = Color32::from_rgb(219, 92, 92);
        let stroke = egui::Stroke::new(1.8_f32, red);
        painter.line_segment(
            [egui::pos2(x, y - 4.0), egui::pos2(x + 8.0, y + 4.0)],
            stroke,
        );
        painter.line_segment(
            [egui::pos2(x, y + 4.0), egui::pos2(x + 8.0, y - 4.0)],
            stroke,
        );
    }
    painter.text(
        egui::pos2(gutter.right() - 4.0, y),
        egui::Align2::RIGHT_CENTER,
        short_time(took),
        egui::FontId::proportional(10.0),
        Color32::GRAY,
    );
}

/// `0.3с`, `12с`, `2м 5с`.
fn short_time(took: std::time::Duration) -> String {
    let secs = took.as_secs_f32();
    if secs < 10.0 {
        format!("{secs:.1}с")
    } else if secs < 60.0 {
        format!("{}с", secs as u64)
    } else {
        let whole = secs as u64;
        format!("{}м {}с", whole / 60, whole % 60)
    }
}

fn code_editor(ui: &mut egui::Ui, view: &mut NotebookView, index: usize) {
    let uid = view.cells[index].uid;
    let id = egui::Id::new(("cell", view.path.as_path(), uid));
    // Colors follow the text; recomputed only when it changed.
    let source = view.notebook.cells[index].source.clone();
    let python = view.notebook.cells[index].kind == CellKind::Code;
    if python
        && view.cells[index]
            .spans
            .as_ref()
            .is_none_or(|(text, _)| *text != source)
    {
        let spans = view
            .highlighter
            .as_mut()
            .and_then(|engine| engine.highlight(&source).ok())
            .unwrap_or_default();
        view.cells[index].spans = Some((source.clone(), spans));
    }
    let spans: Vec<Span> = view.cells[index]
        .spans
        .as_ref()
        .map(|(_, spans)| spans.clone())
        .unwrap_or_default();
    let mut layouter = |ui: &egui::Ui, text: &str, wrap: f32| {
        let mut job = colored(text, if text == source { &spans } else { &[] });
        job.wrap.max_width = wrap;
        ui.fonts(|fonts| fonts.layout_job(job))
    };
    let list_keys = python && completion_keys(ui, view, index, id);
    if !list_keys {
        cross_cell_keys(ui, view, index, id);
    }
    if view.focus == Some(index) {
        if let Some(caret) = view.focus_caret.take() {
            place_caret(ui, id, &view.notebook.cells[index].source, caret);
        }
    }
    let before = view.notebook.cells[index].source.clone();
    let mut text = std::mem::take(&mut view.notebook.cells[index].source);
    let output = egui::Frame::none().fill(CELL_BG).show(ui, |ui| {
        egui::TextEdit::multiline(&mut text)
            .id(id)
            .code_editor()
            .desired_rows(1)
            .desired_width(f32::INFINITY)
            .frame(false)
            .layouter(&mut layouter)
            .show(ui)
    });
    let uid = view.cells[index].uid;
    follow_caret(ui, view, uid, &output.inner);
    let response = output.inner.response;
    if response.changed() {
        view.dirty = true;
    }
    if response.has_focus() || response.clicked() {
        view.selected = index;
        view.table_focus = None;
    }
    if view.focus == Some(index) {
        response.request_focus();
        view.focus = None;
    }
    let rect = response.rect;
    let caret = output
        .inner
        .cursor_range
        .map(|range| range.primary.ccursor.index);
    view.notebook.cells[index].source = text;
    if python {
        if let Some(caret) = caret.filter(|_| response.has_focus()) {
            completion_typing(view, index, &before, caret);
            show_completion(ui, view, index, uid, rect, caret);
        }
    }
}

/// The completion list takes ↑ ↓, Enter, Tab and Esc while it is open in
/// this cell; Tab after a name asks for it. `true`: a key was taken.
fn completion_keys(ui: &mut egui::Ui, view: &mut NotebookView, index: usize, id: egui::Id) -> bool {
    use egui::{Key, Modifiers};
    if !ui.memory(|memory| memory.has_focus(id)) {
        return false;
    }
    let uid = view.cells[index].uid;
    let pressed =
        |ui: &mut egui::Ui, key| ui.input_mut(|input| input.consume_key(Modifiers::NONE, key));
    if view
        .completion
        .as_ref()
        .is_some_and(|popup| popup.uid == uid)
    {
        if pressed(ui, Key::Escape) {
            view.completion = None;
        } else if pressed(ui, Key::ArrowDown) {
            if let Some(popup) = view.completion.as_mut() {
                popup.selected = (popup.selected + 1).min(popup.items.len() - 1);
            }
        } else if pressed(ui, Key::ArrowUp) {
            if let Some(popup) = view.completion.as_mut() {
                popup.selected = popup.selected.saturating_sub(1);
            }
        } else if pressed(ui, Key::Enter) || pressed(ui, Key::Tab) {
            if let Some(popup) = view.completion.take() {
                let text = popup.items[popup.selected].0.clone();
                view.insert_completion(index, popup.start, popup.end, &text);
            }
        }
        return true;
    }
    // Tab after a name asks; at the start of a line it stays an indent.
    let caret = egui::TextEdit::load_state(ui.ctx(), id)
        .and_then(|state| state.cursor.char_range())
        .map(|range| range.primary.index);
    let Some(caret) = caret else {
        return false;
    };
    let source = &view.notebook.cells[index].source;
    let line: String = source.chars().take(caret).collect();
    let line = line.rsplit('\n').next().unwrap_or("").to_string();
    if !line.trim().is_empty()
        && !line.ends_with(char::is_whitespace)
        && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Tab))
    {
        view.ask_completion(index, caret, true);
        return true;
    }
    false
}

/// After typing in a cell: a dot asks for completions; with the list open
/// each letter narrows it and asks again; anything else closes it.
fn completion_typing(view: &mut NotebookView, index: usize, before: &str, caret: usize) {
    if view.notebook.cells[index].source == before {
        return;
    }
    let uid = view.cells[index].uid;
    let open_here = view
        .completion
        .as_ref()
        .is_some_and(|popup| popup.uid == uid);
    let typed = view.notebook.cells[index].source.chars().take(caret).last();
    match typed {
        Some('.') => {
            view.completion = None;
            view.ask_completion(index, caret, false);
        }
        Some(ch) if (ch.is_alphanumeric() || ch == '_') && open_here => {
            view.narrow_completion(index, caret);
            view.ask_completion(index, caret, false);
        }
        _ => {
            if open_here {
                view.completion = None;
            }
            view.asked = None;
        }
    }
}

/// The list under the caret's line of the cell.
fn show_completion(
    ui: &mut egui::Ui,
    view: &mut NotebookView,
    index: usize,
    uid: u64,
    cell: egui::Rect,
    caret: usize,
) {
    let Some(popup) = view.completion.as_ref().filter(|popup| popup.uid == uid) else {
        return;
    };
    let source = &view.notebook.cells[index].source;
    let line = source.chars().take(caret).filter(|&ch| ch == '\n').count();
    let row = ui.fonts(|fonts| fonts.row_height(&egui::FontId::monospace(13.0)));
    let at = egui::pos2(
        cell.left() + 4.0,
        cell.top() + (line as f32 + 1.0) * row + 2.0,
    );
    let mut picked = None;
    let selected = popup.selected;
    egui::Area::new(egui::Id::new(("nb-completion", uid)))
        .order(egui::Order::Foreground)
        .fixed_pos(at)
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_min_width(260.0);
                egui::ScrollArea::vertical()
                    .max_height(220.0)
                    .show(ui, |ui| {
                        for (row, (text, kind)) in popup.items.iter().enumerate() {
                            let line = ui.horizontal(|ui| {
                                let label = ui.selectable_label(
                                    row == selected,
                                    RichText::new(text).monospace(),
                                );
                                if !kind.is_empty() && kind != "<unknown>" {
                                    ui.label(RichText::new(kind).small().color(Color32::GRAY));
                                }
                                label
                            });
                            if row == selected {
                                line.inner.scroll_to_me(None);
                            }
                            if line.inner.clicked() {
                                picked = Some(row);
                            }
                        }
                    });
            });
        });
    if let Some(row) = picked {
        if let Some(popup) = view.completion.take() {
            let text = popup.items[row].0.clone();
            view.insert_completion(index, popup.start, popup.end, &text);
        }
    }
}

/// The code with its colors, as egui lays text out.
fn colored(text: &str, spans: &[Span]) -> egui::text::LayoutJob {
    let font = egui::FontId::monospace(13.0);
    let plain = Color32::from_rgb(212, 212, 212);
    let mut job = egui::text::LayoutJob::default();
    let mut at = 0;
    let push = |job: &mut egui::text::LayoutJob, piece: &str, color: Color32| {
        job.append(piece, 0.0, egui::TextFormat::simple(font.clone(), color));
    };
    for span in spans {
        if span.start < at
            || span.end > text.len()
            || !text.is_char_boundary(span.start)
            || !text.is_char_boundary(span.end)
        {
            continue;
        }
        push(&mut job, &text[at..span.start], plain);
        push(
            &mut job,
            &text[span.start..span.end],
            super::editor_view::kind_color(span.kind),
        );
        at = span.end;
    }
    push(&mut job, &text[at..], plain);
    job
}

fn markdown_cell(ui: &mut egui::Ui, view: &mut NotebookView, index: usize) {
    let empty = view.notebook.cells[index].source.trim().is_empty();
    if view.cells[index].editing || empty {
        let uid = view.cells[index].uid;
        let id = egui::Id::new(("cell", view.path.as_path(), uid));
        cross_cell_keys(ui, view, index, id);
        if view.focus == Some(index) {
            if let Some(caret) = view.focus_caret.take() {
                place_caret(ui, id, &view.notebook.cells[index].source, caret);
            }
        }
        let mut text = std::mem::take(&mut view.notebook.cells[index].source);
        let output = egui::TextEdit::multiline(&mut text)
            .id(id)
            .desired_rows(1)
            .desired_width(f32::INFINITY)
            .hint_text("Текст Markdown — Shift+Enter: показать")
            .show(ui);
        follow_caret(ui, view, uid, &output);
        let response = output.response;
        if response.changed() {
            view.dirty = true;
        }
        if response.has_focus() {
            view.selected = index;
        }
        if view.focus == Some(index) {
            response.request_focus();
            view.focus = None;
        }
        view.notebook.cells[index].source = text;
        return;
    }
    let source = view.notebook.cells[index].source.clone();
    let response = ui
        .vertical(|ui| render_markdown(ui, &source))
        .response
        .interact(egui::Sense::click());
    if response.double_clicked() {
        view.cells[index].editing = true;
        view.focus = Some(index);
    }
    if response.clicked() {
        view.selected = index;
    }
    response.on_hover_text("Двойной щелчок — править");
}

/// Markdown as far as notes need it: headings, lists, code blocks, quotes,
/// rules, and **bold**, *italic*, `code` inside lines.
fn render_markdown(ui: &mut egui::Ui, source: &str) {
    let mut code = false;
    for line in source.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            code = !code;
            continue;
        }
        if code {
            egui::Frame::none().fill(CELL_BG).show(ui, |ui| {
                ui.label(RichText::new(line).monospace());
            });
            continue;
        }
        if trimmed.is_empty() {
            ui.add_space(4.0);
            continue;
        }
        let level = trimmed.chars().take_while(|ch| *ch == '#').count();
        if (1..=6).contains(&level) && trimmed[level..].starts_with(' ') {
            let size = [22.0, 19.0, 16.5, 15.0, 14.0, 13.0][level - 1];
            ui.label(RichText::new(trimmed[level..].trim()).size(size).strong());
            continue;
        }
        if trimmed == "---" || trimmed == "***" {
            ui.separator();
            continue;
        }
        if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("+ "))
        {
            ui.horizontal_wrapped(|ui| {
                ui.label("  •");
                inline(ui, rest);
            });
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("> ") {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("▌").color(DIM));
                inline(ui, rest);
            });
            continue;
        }
        let numbered = trimmed.split_once(". ").filter(|(number, _)| {
            !number.is_empty() && number.chars().all(|ch| ch.is_ascii_digit())
        });
        if let Some((number, rest)) = numbered {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("  {number}."));
                inline(ui, rest);
            });
            continue;
        }
        ui.horizontal_wrapped(|ui| inline(ui, trimmed));
    }
}

/// `**bold**`, `*italic*` and `` `code` `` inside a line.
fn inline(ui: &mut egui::Ui, text: &str) {
    ui.spacing_mut().item_spacing.x = 0.0;
    for (piece, style) in inline_pieces(text) {
        let rich = RichText::new(piece);
        let rich = match style {
            Style::Bold => rich.strong(),
            Style::Italic => rich.italics(),
            Style::Code => rich.monospace().background_color(CELL_BG),
            Style::Plain => rich,
        };
        ui.label(rich);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Style {
    Plain,
    Bold,
    Italic,
    Code,
}

fn inline_pieces(text: &str) -> Vec<(String, Style)> {
    let mut pieces = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let found = [
            ("**", Style::Bold),
            ("`", Style::Code),
            ("*", Style::Italic),
        ]
        .iter()
        .filter_map(|(mark, style)| {
            let start = rest.find(mark)?;
            let end = rest[start + mark.len()..].find(mark)? + start + mark.len();
            Some((start, end, mark.len(), *style))
        })
        .min_by_key(|(start, ..)| *start);
        match found {
            Some((start, end, len, style)) => {
                if start > 0 {
                    pieces.push((rest[..start].to_string(), Style::Plain));
                }
                pieces.push((rest[start + len..end].to_string(), style));
                rest = &rest[end + len..];
            }
            None => {
                pieces.push((rest.to_string(), Style::Plain));
                break;
            }
        }
    }
    pieces
}

fn show_outputs(ui: &mut egui::Ui, view: &mut NotebookView, index: usize) {
    if view.notebook.cells[index].outputs.is_empty() {
        if let Some((prompt, password, uid)) = view.stdin.clone() {
            if uid == view.cells[index].uid {
                stdin_line(ui, view, &prompt, password);
            }
        }
        return;
    }
    let outputs = view.notebook.cells[index].outputs.clone();
    let uid = view.cells[index].uid;
    for (at, output) in outputs.iter().enumerate() {
        match output {
            Output::Stream { stderr, text } => {
                let color = if *stderr {
                    ERROR
                } else {
                    ui.visuals().text_color()
                };
                long_text(ui, text, color);
            }
            Output::Display { data, .. } => {
                let html = data.get("text/html").map(html_of);
                let table = html.as_ref().and_then(|html| {
                    view.tables
                        .entry(html.clone())
                        .or_insert_with(|| html_table::parse(html))
                        .clone()
                });
                if let Some(table) = table {
                    show_table(ui, view, index, uid, at, &table);
                } else if let Some(png) = output.png() {
                    picture(ui, view, &png, output.png_size());
                } else if let Some(text) = output.text() {
                    long_text(ui, &text, ui.visuals().text_color());
                } else {
                    ui.label(
                        RichText::new("(вывод в формате, который IDE не показывает)").color(DIM),
                    );
                }
            }
            Output::Error {
                name,
                value,
                traceback,
            } => {
                let text = if traceback.is_empty() {
                    format!("{name}: {value}")
                } else {
                    strip_ansi(&traceback.join("\n"))
                };
                long_text(ui, &text, ERROR);
            }
        }
    }
    if let Some((prompt, password, uid)) = view.stdin.clone() {
        if uid == view.cells[index].uid {
            stdin_line(ui, view, &prompt, password);
        }
    }
}

/// An HTML table (a DataFrame): header, index, cells; a click picks a cell.
fn show_table(
    ui: &mut egui::Ui,
    view: &mut NotebookView,
    index: usize,
    uid: u64,
    output: usize,
    table: &HtmlTable,
) {
    let width = table.width();
    let focus = view
        .table_focus
        .filter(|focus| focus.uid == uid && focus.output == output);
    let numeric = |text: &str| {
        let text = text.trim();
        text.chars().any(|ch| ch.is_ascii_digit())
            && text
                .chars()
                .all(|ch| ch.is_ascii_digit() || "+-.eE,_ %".contains(ch))
    };
    let mut picked = None;
    // Tall enough for every row (up to 380 points, then it scrolls): the
    // area's own guess cuts the last row off.
    let row = ui.text_style_height(&egui::TextStyle::Monospace) + 3.0;
    let rows_shown = (table.head.len() + table.body.len()) as f32;
    let height = (rows_shown * row + 16.0).min(380.0);
    egui::ScrollArea::both()
        .id_salt(("nb-table", uid, output))
        .min_scrolled_height(height)
        .max_height(380.0)
        .auto_shrink([true, true])
        .show(ui, |ui| {
            egui::Frame::none()
                .fill(CELL_BG)
                .inner_margin(4.0)
                .show(ui, |ui| {
                    egui::Grid::new(("nb-grid", uid, output))
                        .striped(true)
                        .spacing([14.0, 3.0])
                        .show(ui, |ui| {
                            for row in &table.head {
                                for column in 0..width {
                                    let text =
                                        row.get(column).map_or("", |cell| cell.text.as_str());
                                    ui.label(RichText::new(text).monospace().strong());
                                }
                                ui.end_row();
                            }
                            for (row_at, row) in table.body.iter().enumerate() {
                                for column in 0..width {
                                    let cell = row.get(column);
                                    let text = cell.map_or("", |cell| cell.text.as_str());
                                    let header = cell.is_some_and(|cell| cell.header);
                                    let selected = focus.is_some_and(|focus| {
                                        focus.row == row_at && focus.column == column
                                    });
                                    let mut rich = RichText::new(text).monospace();
                                    if header {
                                        rich = rich.strong();
                                    }
                                    if selected {
                                        rich =
                                            rich.background_color(SELECTED).color(Color32::WHITE);
                                    }
                                    let layout = if !header && numeric(text) {
                                        egui::Layout::right_to_left(egui::Align::Center)
                                    } else {
                                        egui::Layout::left_to_right(egui::Align::Center)
                                    };
                                    let response = ui
                                        .with_layout(layout, |ui| {
                                            ui.add(
                                                egui::Label::new(rich)
                                                    .selectable(false)
                                                    .sense(egui::Sense::click()),
                                            )
                                        })
                                        .inner;
                                    if response.clicked() {
                                        picked = Some((row_at, column));
                                    }
                                    if selected && focus.is_some_and(|focus| focus.scroll) {
                                        response.scroll_to_me(None);
                                    }
                                }
                                ui.end_row();
                            }
                        });
                });
        });
    if let Some(caption) = &table.caption {
        ui.label(RichText::new(caption).color(DIM));
    }
    let rows = table.body.len();
    if let Some((row, column)) = picked {
        view.selected = index;
        view.table_clicked = true;
        ui.memory_mut(|memory| memory.stop_text_input());
        view.table_focus = Some(TableFocus {
            uid,
            output,
            row,
            column,
            rows,
            columns: width,
            scroll: false,
        });
    } else if let Some(mut focus) = focus {
        // The size may change when the cell runs again.
        focus.rows = rows;
        focus.columns = width;
        focus.row = focus.row.min(rows.saturating_sub(1));
        focus.column = focus.column.min(width.saturating_sub(1));
        focus.scroll = false;
        view.table_focus = Some(focus);
    }
}

fn long_text(ui: &mut egui::Ui, text: &str, color: Color32) {
    let text = text.strip_suffix('\n').unwrap_or(text);
    let total = text.lines().count();
    if total > MAX_LINES {
        let shown: Vec<&str> = text.lines().take(MAX_LINES).collect();
        ui.label(RichText::new(shown.join("\n")).monospace().color(color));
        ui.label(RichText::new(format!("… ещё {} строк", total - MAX_LINES)).color(DIM));
    } else {
        ui.label(RichText::new(text).monospace().color(color));
    }
}

fn picture(ui: &mut egui::Ui, view: &mut NotebookView, png: &str, size: Option<(f32, f32)>) {
    let ctx = ui.ctx().clone();
    let texture = view
        .textures
        .entry(png.to_string())
        .or_insert_with(|| {
            let bytes = decode_base64(png)?;
            let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
                .ok()?
                .to_rgba8();
            let pixels = [image.width() as usize, image.height() as usize];
            let color = egui::ColorImage::from_rgba_unmultiplied(pixels, image.as_raw());
            Some(ctx.load_texture("notebook-plot", color, egui::TextureOptions::LINEAR))
        })
        .clone();
    let Some(texture) = texture else {
        ui.colored_label(ERROR, "Картинку не удалось прочитать.");
        return;
    };
    // The size the plot asks for (half its pixels for "retina"), within the width.
    let natural = texture.size_vec2();
    let wanted = size.map_or(natural, |(width, height)| egui::vec2(width, height));
    let scale = (ui.available_width() / wanted.x).min(1.0);
    ui.add(egui::Image::new((texture.id(), wanted * scale)));
}

fn stdin_line(ui: &mut egui::Ui, view: &mut NotebookView, prompt: &str, password: bool) {
    let mut send = false;
    ui.horizontal(|ui| {
        ui.label(RichText::new(prompt).monospace());
        let field = ui.add(
            egui::TextEdit::singleline(&mut view.stdin_value)
                .password(password)
                .desired_width(280.0),
        );
        if !field.has_focus() && !field.lost_focus() {
            field.request_focus();
        }
        send = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
    });
    if send {
        let value = std::mem::take(&mut view.stdin_value);
        view.stdin = None;
        if let Some(kernel) = view.kernel.as_mut() {
            kernel.input(&value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view_with(cells: &[(CellKind, &str)]) -> NotebookView {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("ide-nb-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.ipynb");
        let mut notebook = Notebook::empty();
        notebook.cells = cells
            .iter()
            .map(|(kind, source)| {
                let mut cell = Cell::new(*kind);
                cell.source = source.to_string();
                cell
            })
            .collect();
        std::fs::write(&path, notebook.to_text()).unwrap();
        NotebookView::open(path)
    }

    #[test]
    fn completions_narrow_and_go_in_at_the_caret() {
        let mut view = view_with(&[(CellKind::Code, "x = np.li")]);
        let uid = view.cells[0].uid;
        view.completion = Some(Completion {
            uid,
            items: vec![
                ("linspace".into(), "function".into()),
                ("linalg".into(), "module".into()),
                ("log".into(), "function".into()),
            ],
            selected: 0,
            start: 7,
            end: 7,
        });
        view.narrow_completion(0, 9);
        let popup = view.completion.as_ref().unwrap();
        assert_eq!(popup.items.len(), 2, "«li» keeps linspace and linalg");
        view.insert_completion(0, 7, 9, "linspace");
        assert_eq!(view.notebook.cells[0].source, "x = np.linspace");
        assert_eq!(view.focus_caret, Some(Caret::At(15)));
        assert!(view.completion.is_none());
        let _ = std::fs::remove_dir_all(view.path.parent().unwrap());
    }

    #[test]
    fn run_times_read_short() {
        use std::time::Duration;
        assert_eq!(short_time(Duration::from_millis(340)), "0.3с");
        assert_eq!(short_time(Duration::from_secs(12)), "12с");
        assert_eq!(short_time(Duration::from_secs(125)), "2м 5с");
    }

    #[test]
    fn old_outputs_stay_until_new_ones_come() {
        let mut view = view_with(&[(CellKind::Code, "print(1)")]);
        let uid = view.cells[0].uid;
        let old = Output::Stream {
            stderr: false,
            text: "old\n".into(),
        };
        view.notebook.cells[0].outputs.push(old.clone());
        // Run again: the old text stays while the kernel works...
        view.run(0);
        view.queue.clear();
        view.running.insert(1, uid);
        assert_eq!(view.notebook.cells[0].outputs, vec![old.clone()]);
        // ...and is replaced by the first new output.
        view.apply(Event::Stream {
            id: 1,
            stderr: false,
            text: "new\n".into(),
        });
        assert_eq!(view.notebook.cells[0].outputs.len(), 1);
        assert!(matches!(&view.notebook.cells[0].outputs[0],
            Output::Stream { text, .. } if text == "new\n"));
        view.apply(Event::Done {
            id: 1,
            status: "ok".into(),
            count: Some(2),
        });
        assert_eq!(view.notebook.cells[0].outputs.len(), 1);
        // A run that prints nothing clears the old output at the end.
        view.run(0);
        view.queue.clear();
        view.running.insert(2, uid);
        assert_eq!(view.notebook.cells[0].outputs.len(), 1);
        view.apply(Event::Done {
            id: 2,
            status: "ok".into(),
            count: Some(3),
        });
        assert!(view.notebook.cells[0].outputs.is_empty());
        let _ = std::fs::remove_dir_all(view.path.parent().unwrap());
    }

    #[test]
    fn kernel_events_land_in_the_running_cell() {
        let mut view = view_with(&[(CellKind::Code, "print(1)"), (CellKind::Code, "x")]);
        view.run(0);
        assert_eq!(view.queue.len(), 1, "waits for the kernel");
        // A kernel answers as if it ran cell 0 as run 7.
        view.queue.clear();
        view.running.insert(7, view.cells[0].uid);
        view.apply(Event::Echo {
            id: 7,
            count: Some(3),
        });
        view.apply(Event::Stream {
            id: 7,
            stderr: false,
            text: "1\n".into(),
        });
        view.apply(Event::Display {
            id: 7,
            count: Some(3),
            text: Some("2".into()),
            png: None,
            html: None,
            data: serde_json::json!({"text/plain": "2"})
                .as_object()
                .cloned()
                .unwrap(),
            metadata: serde_json::Value::Null,
            result: true,
        });
        view.apply(Event::Done {
            id: 7,
            status: "ok".into(),
            count: Some(3),
        });
        let cell = &view.notebook.cells[0];
        assert_eq!(cell.count, Some(3));
        assert_eq!(cell.outputs.len(), 2);
        assert!(matches!(
            &cell.outputs[1],
            Output::Display {
                result: Some(Some(3)),
                ..
            }
        ));
        assert!(!view.busy() && view.is_dirty());
        // Saved and read back, the outputs stay.
        view.save();
        let again = NotebookView::open(view.path.clone());
        assert_eq!(again.notebook.cells[0].outputs.len(), 2);
        assert_eq!(again.notebook.cells[0].count, Some(3));
        let _ = std::fs::remove_dir_all(view.path.parent().unwrap());
    }

    #[test]
    fn cells_are_added_moved_and_removed() {
        let mut view = view_with(&[(CellKind::Code, "a"), (CellKind::Code, "b")]);
        view.selected = 1;
        view.run_and_advance();
        assert_eq!(view.notebook.cells.len(), 3, "a new cell after the last");
        assert_eq!(view.selected, 2);
        view.swap(2, 1);
        assert_eq!(view.notebook.cells[2].source, "b");
        view.set_kind(0, CellKind::Markdown);
        assert_eq!(view.notebook.cells[0].kind, CellKind::Markdown);
        view.remove(0);
        view.remove(0);
        view.remove(0);
        assert_eq!(view.notebook.cells.len(), 1, "never empty");
        let _ = std::fs::remove_dir_all(view.path.parent().unwrap());
    }

    #[test]
    fn removed_cells_come_back_where_they_were() {
        let mut view = view_with(&[
            (CellKind::Code, "a"),
            (CellKind::Code, "b"),
            (CellKind::Code, "c"),
        ]);
        view.remove(1);
        view.remove(0);
        assert_eq!(view.notebook.cells.len(), 1);
        view.undo_remove();
        view.undo_remove();
        let sources: Vec<&str> = view
            .notebook
            .cells
            .iter()
            .map(|cell| cell.source.as_str())
            .collect();
        assert_eq!(sources, ["a", "b", "c"]);
        // Removing every cell leaves a blank one; undo takes it away again.
        view.remove(0);
        view.remove(0);
        view.remove(0);
        assert_eq!(view.notebook.cells.len(), 1);
        assert!(view.notebook.cells[0].source.is_empty());
        view.undo_remove();
        assert_eq!(view.notebook.cells.len(), 1);
        assert_eq!(view.notebook.cells[0].source, "c");
        let _ = std::fs::remove_dir_all(view.path.parent().unwrap());
    }

    #[test]
    fn going_to_a_cell_moves_the_caret_into_code_but_not_into_rendered_markdown() {
        let mut view = view_with(&[
            (CellKind::Code, "a"),
            (CellKind::Markdown, "# t"),
            (CellKind::Code, "b"),
            (CellKind::Code, "d"),
        ]);
        view.go_to(2, true, Caret::Start);
        assert_eq!(
            (view.selected, view.focus, view.focus_caret),
            (2, Some(2), Some(Caret::Start))
        );
        view.focus = None;
        view.go_to(1, true, Caret::End);
        assert_eq!(
            (view.selected, view.focus),
            (1, None),
            "rendered markdown is only picked"
        );
        view.go_to(9, true, Caret::End);
        assert_eq!(view.selected, 1, "out of range stays");
        let _ = std::fs::remove_dir_all(view.path.parent().unwrap());
    }

    #[test]
    fn the_view_moves_as_little_as_it_can() {
        // Visible rows 100..400.
        assert_eq!(
            reveal_offset(200.0, 220.0, 100.0, 300.0),
            100.0,
            "in view: stays"
        );
        assert_eq!(
            reveal_offset(390.0, 410.0, 100.0, 300.0),
            134.0,
            "below: just enough"
        );
        assert_eq!(
            reveal_offset(90.0, 110.0, 100.0, 300.0),
            66.0,
            "above: just enough"
        );
        assert_eq!(
            reveal_offset(10.0, 30.0, 100.0, 300.0),
            0.0,
            "never past the top"
        );
        assert_eq!(
            reveal_offset(500.0, 900.0, 100.0, 300.0),
            476.0,
            "taller than the view: its top"
        );
    }

    #[test]
    fn markdown_inline_styles() {
        assert_eq!(
            inline_pieces("a **b** c `d` *e*"),
            vec![
                ("a ".to_string(), Style::Plain),
                ("b".to_string(), Style::Bold),
                (" c ".to_string(), Style::Plain),
                ("d".to_string(), Style::Code),
                (" ".to_string(), Style::Plain),
                ("e".to_string(), Style::Italic),
            ]
        );
        assert_eq!(
            inline_pieces("2 * 3"),
            vec![("2 * 3".to_string(), Style::Plain)]
        );
    }
}
