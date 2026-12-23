//! Spyder's part of the IDE: the IPython console (a tab of the bottom
//! panel), and the «Переменные» and «Графики» panes on the right. All three
//! show what the project's kernel ([`crate::kernel`]) reports.
//!
//! Plots go to the plots pane, as in Spyder; the console keeps a link to
//! each one. Code sent from the editor (F9, Ctrl+Enter) shows in the
//! console as if it was typed there.

use std::collections::VecDeque;

use egui::{Color32, Key, Modifiers, RichText, ScrollArea, TextureHandle};

use crate::kernel::{strip_ansi, Event, Kernel, Variable};

const PROMPT_IN: Color32 = Color32::from_rgb(13, 188, 121);
const PROMPT_OUT: Color32 = Color32::from_rgb(220, 90, 90);
const ERROR: Color32 = Color32::from_rgb(240, 120, 120);
const DIM: Color32 = Color32::from_rgb(140, 140, 150);

/// Where the kernel stands.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum KernelStatus {
    /// Not started; starts when the console or a run command needs it.
    #[default]
    Off,
    Starting,
    Ready,
    /// The interpreter has no ipykernel: the console offers to install it.
    Missing(String),
    /// It cannot start or stopped; the console offers to try again.
    Failed(String),
}

/// One `In [n]` and what it printed.
pub struct Entry {
    id: u64,
    count: Option<u64>,
    code: String,
    outputs: Vec<Output>,
    running: bool,
}

enum Output {
    Text {
        text: String,
        stderr: bool,
    },
    /// `Out[n]`: the value of the last line.
    Result {
        count: Option<u64>,
        text: String,
    },
    /// A picture: its [`Plot::uid`] in the plots pane.
    Plot(u64),
    Error(String),
}

/// One picture of the plots pane.
pub struct Plot {
    uid: u64,
    png: Vec<u8>,
    /// `In [n]` that drew it.
    count: Option<u64>,
    /// Made on first draw; `None` again if the PNG does not decode.
    texture: Option<Option<TextureHandle>>,
}

/// The console, the variables and the plots of one project.
#[derive(Default)]
pub struct Console {
    pub kernel: Option<Kernel>,
    pub status: KernelStatus,
    /// `3.12.4`, once the kernel is ready.
    pub python: String,
    entries: Vec<Entry>,
    /// Code sent before the kernel was ready; run as soon as it is.
    pending: VecDeque<String>,
    input: String,
    history: Vec<String>,
    /// Where ↑ / ↓ stand in `history` while browsing it.
    history_at: Option<usize>,
    /// `input()` waiting for an answer: its prompt, and whether it is a password.
    stdin: Option<(String, bool)>,
    stdin_value: String,
    pub plots: Vec<Plot>,
    /// Index into `plots` shown large.
    pub plot_selected: usize,
    next_plot: u64,
    pub variables: Vec<Variable>,
    /// Scroll to the end on the next frame (new output).
    scroll_down: bool,
    focus_input: bool,
    /// Height of the input part last frame: the runs get the rest.
    input_height: f32,
    /// The completion list under the input, while it is open.
    completion: Option<Popup>,
    /// The completion asked last, and whether Tab asked for it (one match is
    /// then put in at once).
    asked: Option<(u64, bool)>,
    /// The caret in the input, in characters, as of the last frame.
    caret: usize,
    /// Where the caret goes on the next frame (after a completion).
    set_caret: Option<usize>,
    /// The input as of the last frame, to notice typing.
    last_input: String,
}

/// The kernel's completions for the input: characters `start..end` are
/// replaced by the chosen one.
struct Popup {
    items: Vec<(String, String)>,
    selected: usize,
    start: usize,
    end: usize,
}

/// What the console asks the window to do.
pub enum ConsoleAction {
    None,
    /// Run this code (typed in the console).
    Execute(String),
    Interrupt,
    Restart,
    /// `pip install ipykernel` in the terminal.
    Install,
    /// Start again after a failure.
    Start,
    /// Show the plots pane at this picture.
    ShowPlot(u64),
}

/// What the right-hand panes ask for.
pub enum SideAction {
    None,
    Close,
    SavePlot(usize),
    RemovePlot(usize),
    ClearPlots,
    /// A table variable to open in a tab of the editor.
    ShowVariable(String),
    /// The plots into a window of their own, and back.
    Detach,
    Attach,
    /// Bring the plots window to the front.
    FocusWindow,
}

/// Which pane of the right-hand panel is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SideTab {
    Variables,
    Plots,
}

/// What [`Console::apply`] found worth acting on.
#[derive(Default)]
pub struct Applied {
    /// A run from the console or the editor ended: refresh the variables.
    pub finished: bool,
    /// A new picture arrived: show the plots pane.
    pub plot: bool,
    /// The kernel became ready: run what waited.
    pub ready: bool,
}

impl Console {
    /// `true` while code runs.
    pub fn busy(&self) -> bool {
        self.entries.iter().any(|entry| entry.running)
    }

    /// Sends `code` to the kernel, or keeps it until the kernel is ready.
    pub fn submit(&mut self, code: String) {
        let code = code.trim_end().to_string();
        if code.trim().is_empty() {
            return;
        }
        if self.history.last() != Some(&code) {
            self.history.push(code.clone());
        }
        self.history_at = None;
        match (&mut self.kernel, &self.status) {
            (Some(kernel), KernelStatus::Ready) => {
                let id = kernel.execute(&code);
                self.entries.push(Entry {
                    id,
                    count: None,
                    code,
                    outputs: Vec::new(),
                    running: true,
                });
            }
            _ => self.pending.push_back(code),
        }
        self.scroll_down = true;
    }

    /// Runs the code that waited for the kernel.
    pub fn flush_pending(&mut self) {
        while let Some(code) = self.pending.pop_front() {
            let Some(kernel) = self.kernel.as_mut() else {
                self.pending.push_front(code);
                return;
            };
            let id = kernel.execute(&code);
            self.entries.push(Entry {
                id,
                count: None,
                code,
                outputs: Vec::new(),
                running: true,
            });
        }
    }

    /// Forgets the kernel (another interpreter, or a failure); the history
    /// and the plots stay.
    pub fn stop(&mut self, status: KernelStatus) {
        // Shutting a kernel down can take a second or two: not on the
        // window's thread.
        if let Some(kernel) = self.kernel.take() {
            std::thread::spawn(move || drop(kernel));
        }
        self.status = status;
        self.stdin = None;
        for entry in &mut self.entries {
            entry.running = false;
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Takes one kernel event into the console.
    pub fn apply(&mut self, event: Event) -> Applied {
        let mut applied = Applied::default();
        self.scroll_down = true;
        match event {
            Event::Ready { python, restarted } => {
                self.python = python;
                self.status = KernelStatus::Ready;
                self.variables.clear();
                if restarted {
                    for entry in &mut self.entries {
                        entry.running = false;
                    }
                    self.stdin = None;
                }
                applied.ready = true;
            }
            Event::Busy(_) | Event::Idle(_) => {}
            Event::Echo { id, count } => {
                if let Some(entry) = self.entry(id) {
                    entry.count = count;
                }
            }
            Event::Stream { id, stderr, text } => {
                if let Some(entry) = self.entry(id) {
                    // Consecutive prints join into one block.
                    match entry.outputs.last_mut() {
                        Some(Output::Text {
                            text: last,
                            stderr: last_err,
                        }) if *last_err == stderr => last.push_str(&text),
                        _ => entry.outputs.push(Output::Text { text, stderr }),
                    }
                }
            }
            Event::Display {
                id,
                count,
                text,
                png,
                ..
            } => {
                let output = match png {
                    Some(png) => {
                        let uid = self.next_plot;
                        self.next_plot += 1;
                        let shown = self.entry(id).and_then(|entry| entry.count).or(count);
                        self.plots.push(Plot {
                            uid,
                            png,
                            count: shown,
                            texture: None,
                        });
                        self.plot_selected = self.plots.len() - 1;
                        applied.plot = true;
                        Output::Plot(uid)
                    }
                    None => match count {
                        Some(_) => Output::Result {
                            count,
                            text: text.unwrap_or_default(),
                        },
                        None => Output::Text {
                            text: text.unwrap_or_default() + "\n",
                            stderr: false,
                        },
                    },
                };
                if let Some(entry) = self.entry(id) {
                    entry.outputs.push(output);
                }
            }
            Event::Exception {
                id,
                name,
                value,
                traceback,
            } => {
                let text = if traceback.is_empty() {
                    format!("{name}: {value}")
                } else {
                    strip_ansi(&traceback.join("\n"))
                };
                if let Some(entry) = self.entry(id) {
                    entry.outputs.push(Output::Error(text));
                }
            }
            Event::Clear(id) => {
                if let Some(entry) = self.entry(id) {
                    entry.outputs.clear();
                }
            }
            Event::Done { id, status, count } => {
                self.stdin = None;
                if let Some(entry) = self.entry(id) {
                    entry.running = false;
                    entry.count = entry.count.or(count);
                    if status == "aborted" {
                        entry.outputs.push(Output::Text {
                            text: "Не выполнено: предыдущая команда завершилась ошибкой.\n".into(),
                            stderr: true,
                        });
                    }
                }
                applied.finished = true;
            }
            Event::Stdin { prompt, password } => {
                self.stdin = Some((prompt, password));
                self.stdin_value.clear();
                self.focus_input = true;
            }
            Event::Variables(items) => self.variables = items,
            // Routed to the table tabs before the console sees events.
            Event::Table(_) => {}
            Event::Complete {
                request,
                start,
                end,
                items,
            } => {
                self.scroll_down = false;
                let Some((asked, explicit)) = self.asked else {
                    return applied;
                };
                if asked != request {
                    return applied;
                }
                self.asked = None;
                self.completion = None;
                if items.len() == 1 && explicit {
                    self.insert_completion(start, end, &items[0].0);
                } else if !items.is_empty() {
                    self.completion = Some(Popup {
                        items,
                        selected: 0,
                        start,
                        end,
                    });
                }
            }
            Event::Died => {
                self.status = KernelStatus::Starting;
                for entry in &mut self.entries {
                    if entry.running {
                        entry.running = false;
                        entry.outputs.push(Output::Error(
                            "Ядро упало (например, нехватка памяти) и перезапускается.".into(),
                        ));
                    }
                }
            }
            Event::Fatal { message, missing } => {
                let status = if missing {
                    KernelStatus::Missing(message)
                } else {
                    KernelStatus::Failed(message)
                };
                self.stop(status);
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
                    self.stop(KernelStatus::Failed(why));
                }
            }
        }
        applied
    }

    /// The answer typed for `input()`, to send to the kernel.
    fn answer_stdin(&mut self) -> Option<String> {
        let (prompt, password) = self.stdin.take()?;
        let value = std::mem::take(&mut self.stdin_value);
        let shown = if password {
            "•".repeat(value.chars().count())
        } else {
            value.clone()
        };
        if let Some(entry) = self.entries.iter_mut().rev().find(|entry| entry.running) {
            entry.outputs.push(Output::Text {
                text: format!("{prompt}{shown}\n"),
                stderr: false,
            });
        }
        Some(value)
    }

    /// Asks the kernel what may follow the caret. `explicit`: Tab asked.
    fn ask_completion(&mut self, explicit: bool) {
        let (Some(kernel), KernelStatus::Ready) = (self.kernel.as_mut(), &self.status) else {
            return;
        };
        let request = kernel.complete(&self.input, self.caret);
        self.asked = Some((request, explicit));
    }

    /// The open list keeps what still fits the letters typed since it
    /// opened, at once; the kernel's fresh answer replaces it after.
    fn narrow_completion(&mut self) {
        let Some(popup) = self.completion.as_mut() else {
            return;
        };
        if self.caret < popup.start {
            self.completion = None;
            return;
        }
        let typed: String = self
            .input
            .chars()
            .skip(popup.start)
            .take(self.caret - popup.start)
            .collect::<String>()
            .to_lowercase();
        popup
            .items
            .retain(|(text, _)| text.to_lowercase().starts_with(&typed));
        popup.end = self.caret;
        popup.selected = 0;
        if popup.items.is_empty() {
            self.completion = None;
        }
    }

    /// Puts `text` in place of characters `start..end` of the input.
    fn insert_completion(&mut self, start: usize, end: usize, text: &str) {
        let byte = |at: usize| {
            self.input
                .char_indices()
                .nth(at)
                .map_or(self.input.len(), |(byte, _)| byte)
        };
        let (from, to) = (byte(start), byte(end.max(start)));
        self.input.replace_range(from..to, text);
        let caret = start + text.chars().count();
        self.caret = caret;
        self.set_caret = Some(caret);
        self.last_input = self.input.clone();
        self.completion = None;
    }

    fn entry(&mut self, id: u64) -> Option<&mut Entry> {
        self.entries.iter_mut().rev().find(|entry| entry.id == id)
    }

    fn plot_index(&self, uid: u64) -> Option<usize> {
        self.plots.iter().position(|plot| plot.uid == uid)
    }
}

/// The «Консоль Python» tab: toolbar, the runs, the input line.
/// The «Консоль Python» tab. It always fills the panel: a resizable panel
/// takes the height of what is drawn in it, so a console shorter than its
/// panel would pull the panel's edge back after every drag.
pub fn show_console(ui: &mut egui::Ui, console: &mut Console) -> ConsoleAction {
    let full = ui.available_height();
    let top = ui.cursor().top();
    let action = show_console_inner(ui, console);
    let used = ui.cursor().top() - top;
    if used < full {
        ui.add_space(full - used);
    }
    action
}

fn show_console_inner(ui: &mut egui::Ui, console: &mut Console) -> ConsoleAction {
    let mut action = ConsoleAction::None;
    ui.horizontal(|ui| {
        let (text, color) = match &console.status {
            KernelStatus::Off => ("ядро не запущено".to_string(), DIM),
            KernelStatus::Starting => ("ядро запускается…".to_string(), DIM),
            KernelStatus::Ready if console.busy() => (
                format!("Python {} — выполняется…", console.python),
                Color32::from_rgb(110, 160, 240),
            ),
            KernelStatus::Ready => (format!("Python {} — готово", console.python), PROMPT_IN),
            KernelStatus::Missing(_) => ("нет ipykernel".to_string(), ERROR),
            KernelStatus::Failed(_) => ("ядро остановлено".to_string(), ERROR),
        };
        ui.label(RichText::new(text).color(color));
        ui.separator();
        let ready = console.status == KernelStatus::Ready;
        if ui
            .add_enabled(
                ready && console.busy(),
                egui::Button::new("■ Прервать").small(),
            )
            .on_hover_text("KeyboardInterrupt в выполняемом коде")
            .clicked()
        {
            action = ConsoleAction::Interrupt;
        }
        if ui
            .add_enabled(ready, egui::Button::new("⟳ Перезапустить ядро").small())
            .on_hover_text("Новое ядро: все переменные пропадут")
            .clicked()
        {
            action = ConsoleAction::Restart;
        }
        if ui.small_button("Очистить").clicked() {
            console.clear();
        }
    });
    match &console.status {
        KernelStatus::Missing(message) => {
            ui.colored_label(ERROR, message);
            ui.label("Консоли нужен пакет ipykernel в выбранном интерпретаторе.");
            if ui.button("Установить ipykernel (pip)").clicked() {
                action = ConsoleAction::Install;
            }
            if ui.small_button("Проверить снова").clicked() {
                action = ConsoleAction::Start;
            }
            return action;
        }
        KernelStatus::Failed(message) => {
            ui.colored_label(ERROR, message);
            if ui.button("Запустить ядро снова").clicked() {
                action = ConsoleAction::Start;
            }
        }
        _ => {}
    }
    ui.separator();

    // The runs take what the input part (measured last frame) leaves.
    let input_height = if console.input_height > 0.0 {
        console.input_height
    } else {
        60.0
    };
    let runs_height = (ui.available_height() - input_height).max(40.0);
    let scroll_down = std::mem::take(&mut console.scroll_down);
    ScrollArea::vertical()
        .id_salt("console-scroll")
        .auto_shrink([false, false])
        .min_scrolled_height(runs_height)
        .max_height(runs_height)
        .stick_to_bottom(true)
        .show(ui, |ui| {
            if console.entries.is_empty() && console.pending.is_empty() {
                ui.label(
                    RichText::new(
                        "Пишите код Python ниже, Enter — выполнить. Из редактора: F9 — \
                         выделенное или строка, Ctrl+Enter — ячейка # %%, F5 — файл.",
                    )
                    .color(DIM),
                );
            }
            for entry in &console.entries {
                show_entry(ui, entry, &console.plots, &mut action);
            }
            for code in &console.pending {
                ui.horizontal_top(|ui| {
                    ui.label(RichText::new("In [ ]:").monospace().color(DIM));
                    ui.label(RichText::new(code).monospace().color(DIM));
                });
            }
            if scroll_down {
                ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
            }
        });
    let input_top = ui.cursor().top();
    let action = show_input(ui, console, action);
    console.input_height = ui.cursor().top() - input_top;
    action
}

/// The input part under the runs: the `input()` answer, or the code line.
fn show_input(
    ui: &mut egui::Ui,
    console: &mut Console,
    mut action: ConsoleAction,
) -> ConsoleAction {
    ui.separator();

    if let Some((prompt, password)) = console.stdin.clone() {
        let mut send = false;
        ui.horizontal(|ui| {
            ui.label(RichText::new("input()").monospace().color(PROMPT_IN));
            ui.label(RichText::new(&prompt).monospace());
            let field = ui.add(
                egui::TextEdit::singleline(&mut console.stdin_value)
                    .password(password)
                    .desired_width(f32::INFINITY)
                    .font(egui::TextStyle::Monospace),
            );
            if std::mem::take(&mut console.focus_input) {
                field.request_focus();
            }
            send = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        });
        if send {
            if let (Some(value), Some(kernel)) = (console.answer_stdin(), console.kernel.as_mut()) {
                kernel.input(&value);
            }
            // Back to the code line, so typing goes on there.
            console.focus_input = true;
        }
        return action;
    }

    let id = ui.make_persistent_id("console-input");
    let focused = ui.memory(|memory| memory.has_focus(id));
    // The completion list takes ↑ ↓, Enter, Tab and Esc while it is open.
    let mut list_keys = false;
    if focused && console.completion.is_some() {
        list_keys = true;
        let pressed =
            |ui: &mut egui::Ui, key| ui.input_mut(|input| input.consume_key(Modifiers::NONE, key));
        if pressed(ui, Key::Escape) {
            // egui drops the focus on Esc: the input takes it back.
            console.completion = None;
            console.focus_input = true;
            console.set_caret = Some(console.caret);
        } else if pressed(ui, Key::ArrowDown) {
            if let Some(popup) = console.completion.as_mut() {
                popup.selected = (popup.selected + 1).min(popup.items.len() - 1);
            }
        } else if pressed(ui, Key::ArrowUp) {
            if let Some(popup) = console.completion.as_mut() {
                popup.selected = popup.selected.saturating_sub(1);
            }
        } else if pressed(ui, Key::Enter) || pressed(ui, Key::Tab) {
            if let Some(popup) = console.completion.take() {
                let text = popup.items[popup.selected].0.clone();
                console.insert_completion(popup.start, popup.end, &text);
            }
        }
    }
    // Tab completes; at the start of a line it indents.
    if focused && !list_keys && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Tab)) {
        let before: String = console.input.chars().take(console.caret).collect();
        let line = before.rsplit('\n').next().unwrap_or("");
        if line.trim().is_empty() {
            console.insert_completion(console.caret, console.caret, "    ");
        } else {
            console.ask_completion(true);
        }
    }
    // Enter runs; Shift+Enter is a new line. ↑ / ↓ walk the history while
    // the input is one line.
    if focused && !list_keys {
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter)) {
            action = ConsoleAction::Execute(std::mem::take(&mut console.input));
        } else if !console.input.contains('\n') && !console.history.is_empty() {
            let up = ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowUp));
            let down = ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowDown));
            if up || down {
                let last = console.history.len() - 1;
                let at = match (console.history_at, up) {
                    (None, true) => Some(last),
                    (None, false) => None,
                    (Some(at), true) => Some(at.saturating_sub(1)),
                    (Some(at), false) if at < last => Some(at + 1),
                    (Some(_), false) => None,
                };
                console.history_at = at;
                console.input = at.map(|at| console.history[at].clone()).unwrap_or_default();
            }
        }
    }
    // A completion moved the caret: tell the text field before it draws.
    if let Some(caret) = console.set_caret.take() {
        if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
            let at = egui::text::CCursor::new(caret);
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::one(at)));
            state.store(ui.ctx(), id);
        }
    }
    let mut edit_rect = egui::Rect::NOTHING;
    ui.horizontal_top(|ui| {
        ui.label(RichText::new("In [ ]:").monospace().color(PROMPT_IN));
        let output = egui::TextEdit::multiline(&mut console.input)
            .id(id)
            .code_editor()
            .desired_rows(2)
            .desired_width(f32::INFINITY)
            .hint_text(
                "Код Python — Enter: выполнить, Shift+Enter: новая строка, ↑ ↓: история, Tab: дополнить",
            )
            .show(ui);
        edit_rect = output.response.rect;
        if let Some(range) = output.cursor_range {
            console.caret = range.primary.ccursor.index;
        }
        if std::mem::take(&mut console.focus_input) {
            output.response.request_focus();
        }
    });
    if let ConsoleAction::Execute(_) = action {
        console.focus_input = true;
        console.completion = None;
        console.asked = None;
    }
    // Typing: a dot asks for completions; with the list open each key asks
    // again (the list follows the typed letters); other characters close it.
    if console.input != console.last_input {
        console.last_input = console.input.clone();
        let before = console.input.chars().take(console.caret).last();
        match before {
            Some('.') => {
                console.completion = None;
                console.ask_completion(false);
            }
            Some(ch) if is_name_char(ch) && console.completion.is_some() => {
                console.narrow_completion();
                console.ask_completion(false);
            }
            _ => {
                console.completion = None;
                console.asked = None;
            }
        }
    }
    show_completion(ui, console, edit_rect);
    action
}

fn is_name_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// The completion list above the input (the console sits at the bottom).
fn show_completion(ui: &mut egui::Ui, console: &mut Console, under: egui::Rect) {
    let Some(popup) = console.completion.as_ref() else {
        return;
    };
    let mut picked = None;
    let selected = popup.selected;
    egui::Area::new(ui.make_persistent_id("console-completion"))
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::LEFT_BOTTOM)
        .fixed_pos(under.left_top())
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_min_width(260.0);
                ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                    for (index, (text, kind)) in popup.items.iter().enumerate() {
                        let row = ui.horizontal(|ui| {
                            let label = ui.selectable_label(
                                index == selected,
                                RichText::new(text).monospace(),
                            );
                            if !kind.is_empty() && kind != "<unknown>" {
                                ui.label(RichText::new(kind).small().color(DIM));
                            }
                            label
                        });
                        if index == selected {
                            row.inner.scroll_to_me(None);
                        }
                        if row.inner.clicked() {
                            picked = Some(index);
                        }
                    }
                });
            });
        });
    if let Some(index) = picked {
        if let Some(popup) = console.completion.take() {
            let text = popup.items[index].0.clone();
            console.insert_completion(popup.start, popup.end, &text);
            console.focus_input = true;
        }
    }
}

fn show_entry(ui: &mut egui::Ui, entry: &Entry, plots: &[Plot], action: &mut ConsoleAction) {
    let number = entry
        .count
        .map(|count| count.to_string())
        .unwrap_or_else(|| {
            if entry.running {
                "*".into()
            } else {
                " ".into()
            }
        });
    ui.horizontal_top(|ui| {
        ui.label(
            RichText::new(format!("In [{number}]:"))
                .monospace()
                .color(PROMPT_IN),
        );
        ui.label(RichText::new(&entry.code).monospace());
    });
    for output in &entry.outputs {
        match output {
            Output::Text { text, stderr } => {
                let text = text.strip_suffix('\n').unwrap_or(text);
                let color = if *stderr {
                    ERROR
                } else {
                    ui.visuals().text_color()
                };
                ui.label(RichText::new(text).monospace().color(color));
            }
            Output::Result { count, text } => {
                ui.horizontal_top(|ui| {
                    let number = count.map(|count| count.to_string()).unwrap_or_default();
                    ui.label(
                        RichText::new(format!("Out[{number}]:"))
                            .monospace()
                            .color(PROMPT_OUT),
                    );
                    ui.label(RichText::new(text).monospace());
                });
            }
            Output::Plot(uid) => {
                let found = plots.iter().position(|plot| plot.uid == *uid);
                match found {
                    Some(index) => {
                        let link = ui.link(format!("📈 График {} — показать", index + 1));
                        if link.clicked() {
                            *action = ConsoleAction::ShowPlot(*uid);
                        }
                    }
                    None => {
                        ui.label(RichText::new("📈 (график удалён)").color(DIM));
                    }
                }
            }
            Output::Error(text) => {
                ui.label(RichText::new(text).monospace().color(ERROR));
            }
        }
    }
    ui.add_space(4.0);
}

/// The right-hand panel: «Переменные» or «Графики».
/// `detached`: the plots are in their own window, the pane only says so.
pub fn show_side(
    ui: &mut egui::Ui,
    console: &mut Console,
    tab: &mut SideTab,
    detached: bool,
) -> SideAction {
    let mut action = SideAction::None;
    ui.horizontal(|ui| {
        ui.selectable_value(tab, SideTab::Variables, "Переменные");
        let plots = format!("Графики ({})", console.plots.len());
        ui.selectable_value(tab, SideTab::Plots, plots);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .small_button("Скрыть")
                .on_hover_text("Переменные и графики открываются снова из меню «Вид»")
                .clicked()
            {
                action = SideAction::Close;
            }
        });
    });
    ui.separator();
    match tab {
        SideTab::Variables => show_variables(ui, console, &mut action),
        SideTab::Plots if detached => {
            ui.label(RichText::new("Графики открыты в отдельном окне.").color(DIM));
            ui.horizontal(|ui| {
                if ui.button("Показать окно").clicked() {
                    action = SideAction::FocusWindow;
                }
                if ui.button("Вернуть в панель").clicked() {
                    action = SideAction::Attach;
                }
            });
        }
        SideTab::Plots => show_plots(ui, console, &mut action, false),
    }
    action
}

/// The plots window: the same pane, a bigger picture.
pub fn show_plots_window(ui: &mut egui::Ui, console: &mut Console) -> SideAction {
    let mut action = SideAction::None;
    show_plots(ui, console, &mut action, true);
    action
}

fn show_variables(ui: &mut egui::Ui, console: &Console, action: &mut SideAction) {
    if console.variables.is_empty() {
        let note = match console.status {
            KernelStatus::Ready => "Переменных пока нет: выполните код в консоли.",
            _ => "Переменные появятся, когда заработает консоль Python.",
        };
        ui.label(RichText::new(note).color(DIM));
        return;
    }
    ScrollArea::both()
        .id_salt("variables")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Grid::new("variables-grid")
                .striped(true)
                .num_columns(4)
                .spacing([12.0, 4.0])
                .show(ui, |ui| {
                    for title in ["Имя", "Тип", "Размер", "Значение"] {
                        ui.label(RichText::new(title).strong());
                    }
                    ui.end_row();
                    for variable in &console.variables {
                        let name = ui.add(
                            egui::Label::new(RichText::new(&variable.name).monospace())
                                .selectable(false)
                                .sense(egui::Sense::click()),
                        );
                        ui.label(RichText::new(&variable.kind).color(DIM));
                        ui.label(&variable.size);
                        let shown: String = variable.value.chars().take(80).collect();
                        let value = ui
                            .add(
                                egui::Label::new(RichText::new(shown).monospace())
                                    .selectable(false)
                                    .sense(egui::Sense::click()),
                            )
                            .on_hover_text(if variable.table {
                                format!("{}\n\nДвойной щелчок — открыть таблицей", variable.value)
                            } else {
                                variable.value.clone()
                            });
                        if variable.table && (value.double_clicked() || name.double_clicked()) {
                            *action = SideAction::ShowVariable(variable.name.clone());
                        }
                        ui.end_row();
                    }
                });
        });
}

fn show_plots(ui: &mut egui::Ui, console: &mut Console, action: &mut SideAction, window: bool) {
    if console.plots.is_empty() {
        ui.label(
            RichText::new(
                "Графики matplotlib появятся здесь: например, plt.plot([1, 3, 2]) в консоли.",
            )
            .color(DIM),
        );
        return;
    }
    console.plot_selected = console.plot_selected.min(console.plots.len() - 1);
    let selected = console.plot_selected;
    ui.horizontal(|ui| {
        if ui
            .add_enabled(selected > 0, egui::Button::new("◀").small())
            .clicked()
        {
            console.plot_selected -= 1;
        }
        let from = console.plots[selected]
            .count
            .map(|count| format!(" · In [{count}]"))
            .unwrap_or_default();
        ui.label(format!("{} из {}{from}", selected + 1, console.plots.len()));
        if ui
            .add_enabled(
                selected + 1 < console.plots.len(),
                egui::Button::new("▶").small(),
            )
            .clicked()
        {
            console.plot_selected += 1;
        }
        ui.separator();
        if ui.small_button("Сохранить…").clicked() {
            *action = SideAction::SavePlot(selected);
        }
        if ui.small_button("Удалить").clicked() {
            *action = SideAction::RemovePlot(selected);
        }
        if ui.small_button("Удалить все").clicked() {
            *action = SideAction::ClearPlots;
        }
        ui.separator();
        if window {
            if ui
                .small_button("Вернуть в панель")
                .on_hover_text("Графики снова справа, в панели")
                .clicked()
            {
                *action = SideAction::Attach;
            }
        } else if ui
            .small_button("В отдельное окно")
            .on_hover_text("Окно можно двигать и вынести на второй монитор")
            .clicked()
        {
            *action = SideAction::Detach;
        }
    });
    ui.separator();
    // The picture fills the pane, keeping its proportions; thumbnails below.
    let thumbs_height = if console.plots.len() > 1 { 78.0 } else { 0.0 };
    let area = egui::vec2(
        ui.available_width(),
        (ui.available_height() - thumbs_height).max(80.0),
    );
    let ctx = ui.ctx().clone();
    if let Some(texture) = texture(&ctx, &mut console.plots[selected]) {
        let size = texture.size_vec2();
        // A window may be big: there the picture grows up to three times.
        let most = if window { 3.0 } else { 1.5 };
        let scale = (area.x / size.x).min(area.y / size.y).min(most);
        ui.add(egui::Image::new((texture.id(), size * scale)));
    } else {
        ui.colored_label(ERROR, "Картинку не удалось прочитать.");
    }
    if console.plots.len() > 1 {
        ui.separator();
        ScrollArea::horizontal()
            .id_salt("plot-thumbs")
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for index in 0..console.plots.len() {
                        let Some(texture) = texture(&ctx, &mut console.plots[index]) else {
                            continue;
                        };
                        let size = texture.size_vec2();
                        let scale = 60.0 / size.y;
                        let mut button = egui::ImageButton::new((texture.id(), size * scale));
                        if index == selected {
                            button = button.selected(true);
                        }
                        if ui.add(button).clicked() {
                            console.plot_selected = index;
                        }
                    }
                });
            });
    }
}

/// The plot's texture, decoded from its PNG on first use.
fn texture<'a>(ctx: &egui::Context, plot: &'a mut Plot) -> Option<&'a TextureHandle> {
    plot.texture
        .get_or_insert_with(|| {
            let image = image::load_from_memory_with_format(&plot.png, image::ImageFormat::Png)
                .ok()?
                .to_rgba8();
            let size = [image.width() as usize, image.height() as usize];
            let color = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
            Some(ctx.load_texture(
                format!("plot-{}", plot.uid),
                color,
                egui::TextureOptions::LINEAR,
            ))
        })
        .as_ref()
}

impl Console {
    /// The PNG bytes of plot `index`, to save.
    pub fn plot_png(&self, index: usize) -> Option<&[u8]> {
        self.plots.get(index).map(|plot| plot.png.as_slice())
    }

    pub fn remove_plot(&mut self, index: usize) {
        if index < self.plots.len() {
            self.plots.remove(index);
            self.plot_selected = self.plot_selected.min(self.plots.len().saturating_sub(1));
        }
    }

    pub fn show_plot(&mut self, uid: u64) {
        if let Some(index) = self.plot_index(uid) {
            self.plot_selected = index;
        }
    }
}

// ---- Code from the editor -------------------------------------------------

/// A line that starts a cell, as Spyder and VS Code mark them:
/// `# %%`, `#%%`, `# <codecell>`, `# In[3]:`.
pub fn is_cell_marker(line: &str) -> bool {
    let line = line.trim_start();
    let Some(rest) = line.strip_prefix('#') else {
        return false;
    };
    let rest = rest.trim_start();
    rest.starts_with("%%") || rest.starts_with("<codecell>") || rest.starts_with("In[")
}

/// The cell around `line` (from 0): `(first, end)` lines, `end` excluded.
/// The marker line belongs to the cell it opens. Without markers the cell
/// is the whole file.
pub fn cell_at(lines: &[&str], line: usize) -> (usize, usize) {
    let line = line.min(lines.len().saturating_sub(1));
    let first = (0..=line)
        .rev()
        .find(|&at| is_cell_marker(lines[at]))
        .unwrap_or(0);
    let end = (line + 1..lines.len())
        .find(|&at| is_cell_marker(lines[at]))
        .unwrap_or(lines.len());
    (first, end)
}

/// Selected lines lose the indentation they share, so a block taken from
/// inside a function runs at the top level.
pub fn dedent(code: &str) -> String {
    let common = code
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.len() - line.trim_start().len())
        .min()
        .unwrap_or(0);
    code.lines()
        .map(|line| line.get(common..).unwrap_or(line.trim_start()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `%run` of a file, with `/` (IPython reads `\` as an escape).
pub fn run_file_code(path: &std::path::Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    format!("%run \"{path}\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_are_found_between_markers() {
        let text = "import os\n# %% Load\nx = 1\ny = 2\n#%%\nprint(x)\n# In[3]:\nz\n";
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(cell_at(&lines, 0), (0, 1));
        assert_eq!(cell_at(&lines, 2), (1, 4));
        assert_eq!(cell_at(&lines, 1), (1, 4), "the marker opens its cell");
        assert_eq!(cell_at(&lines, 5), (4, 6));
        assert_eq!(cell_at(&lines, 7), (6, 8));
        let plain: Vec<&str> = "a = 1\nb = 2".lines().collect();
        assert_eq!(cell_at(&plain, 1), (0, 2));
        assert!(!is_cell_marker("x = 1  # %%"));
        assert!(!is_cell_marker("# comment"));
    }

    #[test]
    fn a_selection_from_inside_a_block_is_dedented() {
        assert_eq!(
            dedent("    x = 1\n    if x:\n        y = 2\n"),
            "x = 1\nif x:\n    y = 2"
        );
        assert_eq!(dedent("a\n\n  b"), "a\n\n  b");
        assert_eq!(
            run_file_code(std::path::Path::new(r"D:\bot\main.py")),
            "%run \"D:/bot/main.py\""
        );
    }

    #[test]
    fn the_completion_list_follows_typing() {
        let mut console = Console {
            input: "big.so".into(),
            caret: 6,
            ..Console::default()
        };
        console.completion = Some(Popup {
            items: vec![
                ("abs".into(), String::new()),
                ("sort_index".into(), String::new()),
                ("sort_values".into(), String::new()),
            ],
            selected: 2,
            start: 4,
            end: 4,
        });
        console.narrow_completion();
        let popup = console.completion.as_ref().unwrap();
        assert_eq!(popup.items.len(), 2);
        assert_eq!((popup.start, popup.end, popup.selected), (4, 6, 0));
        console.insert_completion(4, 6, "sort_values");
        assert_eq!(console.input, "big.sort_values");
        assert_eq!(console.set_caret, Some(15));
        console.input = "x.zz".into();
        console.caret = 4;
        console.completion = Some(Popup {
            items: vec![("abs".into(), String::new())],
            selected: 0,
            start: 2,
            end: 2,
        });
        console.narrow_completion();
        assert!(console.completion.is_none(), "nothing fits");
        // Characters, not bytes: Cyrillic before the caret.
        console.input = "привет.x".into();
        console.insert_completion(7, 8, "upper");
        assert_eq!(console.input, "привет.upper");
    }

    #[test]
    fn kernel_events_fill_the_console() {
        let mut console = Console::default();
        console.submit("print(1)".into());
        assert_eq!(console.pending.len(), 1, "kept until the kernel is ready");
        let applied = console.apply(Event::Ready {
            python: "3.12.1".into(),
            restarted: false,
        });
        assert!(applied.ready && console.status == KernelStatus::Ready);
        // Without a kernel process the pending code stays.
        console.flush_pending();
        assert_eq!(console.pending.len(), 1);

        console.entries.push(Entry {
            id: 7,
            count: None,
            code: "plt.plot([1])".into(),
            outputs: Vec::new(),
            running: true,
        });
        console.apply(Event::Echo {
            id: 7,
            count: Some(3),
        });
        console.apply(Event::Stream {
            id: 7,
            stderr: false,
            text: "a".into(),
        });
        console.apply(Event::Stream {
            id: 7,
            stderr: false,
            text: "b\n".into(),
        });
        let plot = console.apply(Event::Display {
            id: 7,
            count: None,
            text: Some("<Figure>".into()),
            png: Some(vec![1, 2, 3]),
            html: None,
            data: Default::default(),
            metadata: serde_json::Value::Null,
            result: false,
        });
        assert!(plot.plot);
        assert_eq!(console.plots.len(), 1);
        assert_eq!(console.plots[0].count, Some(3));
        let done = console.apply(Event::Done {
            id: 7,
            status: "ok".into(),
            count: Some(3),
        });
        assert!(done.finished && !console.busy());
        let entry = &console.entries[0];
        assert_eq!(entry.outputs.len(), 2, "prints joined, then the plot link");
        assert!(matches!(&entry.outputs[0], Output::Text { text, .. } if text == "ab\n"));

        console.apply(Event::Fatal {
            message: "нет ipykernel".into(),
            missing: true,
        });
        assert!(matches!(console.status, KernelStatus::Missing(_)));
        assert_eq!(console.plots.len(), 1, "plots stay");
    }
}
