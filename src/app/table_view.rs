//! A database table opened as an editor tab: its rows page by page,
//! sorted by a column and filtered by a WHERE condition, and edited in
//! place — changed cells, new rows and deleted rows wait until «Сохранить»
//! writes them in one transaction, by the primary key.

use std::collections::{BTreeSet, HashMap};

use egui::{Color32, RichText, Sense};
use egui_extras::{Column, TableBuilder};

use crate::db::{literal, quote, Column as DbColumn, DbConfig, Kind, QueryRunner};
use crate::Waker;

/// Rows on one page.
pub const PAGE: usize = 200;
/// Longest value shown in a cell; the rest is in the tooltip.
const CELL_CHARS: usize = 120;

const DIM: Color32 = Color32::from_rgb(140, 140, 148);
const KEY: Color32 = Color32::from_rgb(220, 180, 80);
const ERROR: Color32 = Color32::from_rgb(235, 110, 100);
const GOOD: Color32 = Color32::from_rgb(120, 200, 120);
const CHANGED_BG: Color32 = Color32::from_rgb(40, 62, 92);
const ADDED_BG: Color32 = Color32::from_rgb(34, 70, 44);
const DELETED: Color32 = Color32::from_rgb(200, 90, 90);

/// A row of the page, or a row added below it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum RowId {
    Page(usize),
    New(usize),
}

/// The cell being typed into.
struct Editing {
    row: RowId,
    column: usize,
    text: String,
    focus: bool,
}

/// A long or many-line value in a window of its own.
struct BigEdit {
    row: RowId,
    column: usize,
    text: String,
    /// The value as it was when the window opened.
    before: String,
    /// A deleted row, or a table without a key: look, copy, no change.
    read_only: bool,
    focus: bool,
    /// «Это не JSON: …» after a failed format.
    note: Option<String>,
}

/// Values longer than this open in the window, not in the cell.
const LONG: usize = 200;

/// A cell of a new row: left to the column's DEFAULT, or a value.
type NewCell = Option<Option<String>>;

pub struct TableView {
    pub name: String,
    kind: Kind,
    /// From the schema: types and the primary key. May be empty.
    columns: Vec<DbColumn>,
    page: usize,
    /// A column, and «descending».
    order: Option<(String, bool)>,
    /// The WHERE condition being typed, and the one the page shows.
    filter: String,
    applied: String,
    runner: QueryRunner,
    /// Read the page again on the next frame.
    wanted: bool,
    /// What the last read brought: columns, rows, whether a next page
    /// exists, and how long it took.
    shown: Vec<String>,
    rows: Vec<Vec<Option<String>>>,
    more: bool,
    millis: u128,
    error: Option<String>,
    selected: Option<RowId>,
    /// Changed cells of page rows: `(row, column)` → the new value.
    edits: HashMap<(usize, usize), Option<String>>,
    added: Vec<Vec<NewCell>>,
    deleted: BTreeSet<usize>,
    editing: Option<Editing>,
    big: Option<BigEdit>,
    /// The cell whose right-click menu is open.
    menu_cell: Option<(RowId, usize)>,
    /// Writes the changes; its own runner, so a read does not take it.
    saver: QueryRunner,
    /// How the last save ended.
    saved: Option<Result<String, String>>,
}

impl TableView {
    pub fn new(name: String, kind: Kind, columns: Vec<DbColumn>) -> Self {
        Self {
            name,
            kind,
            columns,
            page: 0,
            order: None,
            filter: String::new(),
            applied: String::new(),
            runner: QueryRunner::default(),
            wanted: true,
            shown: Vec::new(),
            rows: Vec::new(),
            more: false,
            millis: 0,
            error: None,
            selected: None,
            edits: HashMap::new(),
            added: Vec::new(),
            deleted: BTreeSet::new(),
            editing: None,
            menu_cell: None,
            big: None,
            saver: QueryRunner::default(),
            saved: None,
        }
    }

    /// The query of the page shown: one row more than a page, to know
    /// whether a next page exists.
    pub fn sql(&self) -> String {
        crate::db::page_sql(
            self.kind,
            &self.name,
            &self.applied,
            self.order
                .as_ref()
                .map(|(column, descending)| (column.as_str(), *descending)),
            PAGE + 1,
            self.page * PAGE,
        )
    }

    /// Takes a finished read or save, and starts a read when the view
    /// asked for one.
    pub fn update(&mut self, config: Option<&DbConfig>, wake: &Waker) {
        if self.runner.poll() {
            match self.runner.result.take() {
                Some(Ok(mut result)) => {
                    self.more = result.rows.len() > PAGE;
                    result.rows.truncate(PAGE);
                    self.shown = result.columns;
                    self.rows = result.rows;
                    self.millis = result.millis;
                    self.error = None;
                    self.selected = None;
                }
                Some(Err(err)) => self.error = Some(err),
                None => {}
            }
        }
        if self.saver.poll() {
            match self.saver.result.take() {
                Some(Ok(_)) => {
                    let count = self.pending();
                    self.discard();
                    self.saved = Some(Ok(format!("Сохранено изменений: {count}.")));
                    self.wanted = true;
                }
                Some(Err(err)) => self.saved = Some(Err(err)),
                None => {}
            }
        }
        if self.wanted && !self.runner.running() {
            self.wanted = false;
            match config {
                Some(config) => self.runner.run(config.clone(), self.sql(), wake.clone()),
                None => {
                    self.error = Some("Нет подключения к базе: настройте его на панели БД.".into())
                }
            }
        }
    }

    pub fn loading(&self) -> bool {
        self.runner.running()
    }

    /// Changes waiting for «Сохранить».
    pub fn pending(&self) -> usize {
        let changed_rows: BTreeSet<usize> = self
            .edits
            .keys()
            .map(|(row, _)| *row)
            .filter(|row| !self.deleted.contains(row))
            .collect();
        changed_rows.len() + self.added.len() + self.deleted.len()
    }

    pub fn discard(&mut self) {
        self.edits.clear();
        self.added.clear();
        self.deleted.clear();
        self.editing = None;
    }

    fn column(&self, name: &str) -> Option<&DbColumn> {
        self.columns.iter().find(|column| column.name == name)
    }

    /// Indices (in `shown`) of the primary key's columns; empty when the
    /// table has none, and then rows cannot be told apart to change them.
    fn key(&self) -> Vec<usize> {
        self.shown
            .iter()
            .enumerate()
            .filter(|(_, name)| self.column(name).is_some_and(|column| column.primary))
            .map(|(index, _)| index)
            .collect()
    }

    /// What a cell shows now: the edit, or what the database has.
    fn value(&self, row: RowId, column: usize) -> NewCell {
        match row {
            RowId::Page(row) => Some(
                self.edits
                    .get(&(row, column))
                    .cloned()
                    .unwrap_or_else(|| self.rows[row].get(column).cloned().flatten()),
            ),
            RowId::New(row) => self.added[row][column].clone(),
        }
    }

    fn set(&mut self, row: RowId, column: usize, value: Option<String>) {
        match row {
            RowId::Page(row) => {
                if self.rows[row].get(column) == Some(&value) {
                    self.edits.remove(&(row, column));
                } else {
                    self.edits.insert((row, column), value);
                }
            }
            RowId::New(row) => self.added[row][column] = Some(value),
        }
    }

    fn start_edit(&mut self, row: RowId, column: usize) {
        let text = self.value(row, column).flatten().unwrap_or_default();
        self.editing = Some(Editing {
            row,
            column,
            text,
            focus: true,
        });
    }

    fn add_row(&mut self) {
        self.added.push(vec![None; self.shown.len()]);
        let row = RowId::New(self.added.len() - 1);
        self.selected = Some(row);
        // Type into the first column that is not the (usually automatic) key.
        let key = self.key();
        let first = (0..self.shown.len())
            .find(|column| !key.contains(column))
            .unwrap_or(0);
        self.start_edit(row, first);
    }

    /// Marks a page row for deletion, or forgets a new one; again on a
    /// marked row takes the mark back.
    fn delete_row(&mut self, row: RowId) {
        match row {
            RowId::Page(row) => {
                if !self.deleted.remove(&row) {
                    self.deleted.insert(row);
                }
            }
            RowId::New(row) => {
                self.added.remove(row);
                self.selected = None;
            }
        }
        self.editing = None;
    }

    /// The statements that write every change, in one transaction.
    fn save_sql(&self) -> Result<String, String> {
        let key = self.key();
        let table = quote(self.kind, &self.name);
        let column = |index: usize| quote(self.kind, &self.shown[index]);
        let lit = |value: Option<&str>| literal(self.kind, value);
        let mut statements = vec![crate::db::begin(self.kind).to_string()];
        if (!self.edits.is_empty() || !self.deleted.is_empty()) && key.is_empty() {
            return Err("У таблицы нет первичного ключа: строки не различить, чтобы изменить или удалить их.".into());
        }
        let row_key = |row: usize| {
            key.iter()
                .map(|&index| {
                    format!(
                        "{} = {}",
                        column(index),
                        lit(self.rows[row][index].as_deref())
                    )
                })
                .collect::<Vec<_>>()
                .join(" AND ")
        };
        for &row in &self.deleted {
            statements.push(format!("DELETE FROM {table} WHERE {}", row_key(row)));
        }
        let mut changed: Vec<(usize, usize)> = self
            .edits
            .keys()
            .copied()
            .filter(|(row, _)| !self.deleted.contains(row))
            .collect();
        changed.sort_unstable();
        for row in changed.iter().map(|(row, _)| *row).collect::<BTreeSet<_>>() {
            let sets: Vec<String> = changed
                .iter()
                .filter(|(at, _)| *at == row)
                .map(|&(_, index)| {
                    format!(
                        "{} = {}",
                        column(index),
                        lit(self.edits[&(row, index)].as_deref())
                    )
                })
                .collect();
            statements.push(format!(
                "UPDATE {table} SET {} WHERE {}",
                sets.join(", "),
                row_key(row)
            ));
        }
        for row in &self.added {
            let set: Vec<(usize, &Option<String>)> = row
                .iter()
                .enumerate()
                .filter_map(|(index, cell)| cell.as_ref().map(|value| (index, value)))
                .collect();
            statements.push(if set.is_empty() {
                match self.kind {
                    Kind::MySql => format!("INSERT INTO {table} () VALUES ()"),
                    _ => format!("INSERT INTO {table} DEFAULT VALUES"),
                }
            } else {
                format!(
                    "INSERT INTO {table} ({}) VALUES ({})",
                    set.iter()
                        .map(|(index, _)| column(*index))
                        .collect::<Vec<_>>()
                        .join(", "),
                    set.iter()
                        .map(|(_, value)| lit(value.as_deref()))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            });
        }
        statements.push("COMMIT".into());
        Ok(statements.join(";\n"))
    }

    /// Writes the changes. A failure rolls everything back: the
    /// connection closes without COMMIT.
    pub fn save(&mut self, config: Option<&DbConfig>, wake: &Waker) {
        self.commit_editing();
        self.apply_big();
        if self.pending() == 0 || self.saver.running() {
            return;
        }
        let Some(config) = config else {
            self.saved = Some(Err("Нет подключения к базе.".into()));
            return;
        };
        match self.save_sql() {
            Ok(sql) => {
                self.saved = None;
                self.saver.run(config.clone(), sql, wake.clone());
            }
            Err(err) => self.saved = Some(Err(err)),
        }
    }

    pub fn saving(&self) -> bool {
        self.saver.running()
    }

    /// Keeps what is typed in the open cell.
    /// Opens the value in the window; `read_only` only shows it.
    fn open_big(&mut self, row: RowId, column: usize, read_only: bool) {
        self.commit_editing();
        let text = self.value(row, column).flatten().unwrap_or_default();
        self.big = Some(BigEdit {
            row,
            column,
            before: text.clone(),
            text,
            read_only,
            focus: true,
            note: None,
        });
    }

    /// Keeps the window's text, if it changed.
    fn apply_big(&mut self) {
        if let Some(big) = self.big.take() {
            if !big.read_only && big.text != big.before {
                self.set(big.row, big.column, Some(big.text));
            }
        }
    }

    /// Opening a cell and leaving it as it was changes nothing: NULL and
    /// DEFAULT do not turn into empty text.
    fn commit_editing(&mut self) {
        if let Some(editing) = self.editing.take() {
            let before = self
                .value(editing.row, editing.column)
                .flatten()
                .unwrap_or_default();
            if editing.text != before {
                self.set(editing.row, editing.column, Some(editing.text));
            }
        }
    }

    /// A click on a header: ascending, then descending, then unsorted.
    fn sort_by(&mut self, name: &str) {
        self.order = match self.order.take() {
            Some((column, false)) if column == name => Some((column, true)),
            Some((column, true)) if column == name => None,
            _ => Some((name.to_string(), false)),
        };
        self.page = 0;
        self.wanted = true;
    }
}

/// What the tab asks of the app.
pub enum TableAction {
    /// Put this query into the SQL console.
    ToConsole(String),
    /// Write the changes (the button, or Ctrl+S).
    Save,
}

pub fn show_table(ui: &mut egui::Ui, view: &mut TableView) -> Option<TableAction> {
    let mut action = None;
    // Ctrl+S of the keymap belongs to the code editor, which is not shown.
    if ui.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::S)) {
        action = Some(TableAction::Save);
    }
    // Paging, sorting and filtering would load other rows: not while
    // changes of these wait.
    let free = view.pending() == 0 && view.editing.is_none();
    ui.horizontal(|ui| {
        if ui
            .add_enabled(free, egui::Button::new("⟳"))
            .on_hover_text("Перечитать (данные могли измениться)")
            .clicked()
        {
            view.wanted = true;
        }
        ui.label(RichText::new("WHERE").monospace().color(DIM));
        let field = ui.add_enabled(
            free,
            egui::TextEdit::singleline(&mut view.filter)
                .font(egui::TextStyle::Monospace)
                .hint_text("id > 10 AND email LIKE '%@mail.ru'")
                .desired_width(280.0),
        );
        let enter = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        if ui
            .add_enabled(free, egui::Button::new("Применить"))
            .clicked()
            || (free && enter)
        {
            view.applied = view.filter.trim().to_string();
            view.page = 0;
            view.wanted = true;
        }
        if !view.applied.is_empty()
            && ui
                .add_enabled(free, egui::Button::new("Сбросить").small())
                .on_hover_text("Без фильтра")
                .clicked()
        {
            view.filter.clear();
            view.applied.clear();
            view.page = 0;
            view.wanted = true;
        }
        ui.separator();
        let first = view.page * PAGE;
        if ui
            .add_enabled(free && view.page > 0, egui::Button::new("◀"))
            .on_hover_text("Предыдущая страница")
            .clicked()
        {
            view.page -= 1;
            view.wanted = true;
        }
        ui.label(if view.rows.is_empty() {
            "нет строк".to_string()
        } else {
            format!("{}–{}", first + 1, first + view.rows.len())
        });
        if ui
            .add_enabled(free && view.more, egui::Button::new("▶"))
            .on_hover_text("Следующая страница")
            .clicked()
        {
            view.page += 1;
            view.wanted = true;
        }
        if view.loading() || view.saving() {
            ui.spinner();
        } else if view.error.is_none() && !view.shown.is_empty() {
            ui.label(
                RichText::new(format!("{} мс", view.millis))
                    .color(DIM)
                    .small(),
            );
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .button("В SQL-консоль")
                .on_hover_text("Открыть этот запрос в консоли SQL")
                .clicked()
            {
                action = Some(TableAction::ToConsole(
                    view.sql()
                        .replace(&format!("LIMIT {} ", PAGE + 1), &format!("LIMIT {PAGE} ")),
                ));
            }
        });
    });
    if let Some(picked) = edit_bar(ui, view) {
        action = Some(picked);
    }
    if let Some(err) = &view.error {
        ui.add(egui::Label::new(RichText::new(err).color(ERROR)).wrap());
    }
    ui.separator();
    if view.shown.is_empty() {
        if !view.loading() && view.error.is_none() {
            ui.label(RichText::new("В таблице нет столбцов.").color(DIM));
        }
        return action;
    }
    let height = ui.available_height();
    egui::ScrollArea::horizontal()
        .id_salt(("table-tab", &view.name))
        .max_height(height)
        .show(ui, |ui| rows(ui, view, height));
    big_window(ui.ctx(), view);
    action
}

/// The window for a long value: many lines, JSON formatting, NULL.
fn big_window(ctx: &egui::Context, view: &mut TableView) {
    let Some(big) = view.big.as_mut() else {
        return;
    };
    let column = view.shown.get(big.column).cloned().unwrap_or_default();
    let title = format!("{}.{}", view.name, column);
    let mut open = true;
    // Ok(text): apply; Err(()): close without applying.
    let mut done: Option<Result<Option<String>, ()>> = None;
    let (apply_keys, escape) = ctx.input_mut(|input| {
        (
            input.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter),
            input.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
        )
    });
    egui::Window::new(RichText::new(&title).monospace())
        .id(egui::Id::new(("cell-window", &view.name)))
        .default_size([640.0, 420.0])
        .min_size([360.0, 200.0])
        .collapsible(false)
        .resizable(true)
        .open(&mut open)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                if big.read_only {
                    ui.label(RichText::new("Только просмотр").color(DIM));
                } else {
                    if ui
                        .button(RichText::new("Применить").strong())
                        .on_hover_text("Ctrl+Enter; в базу — по «Сохранить»")
                        .clicked()
                    {
                        done = Some(Ok(Some(big.text.clone())));
                    }
                    if ui.button("NULL").on_hover_text("Поставить NULL").clicked() {
                        done = Some(Ok(None));
                    }
                }
                let trimmed = big.text.trim_start();
                if trimmed.starts_with('{') || trimmed.starts_with('[') {
                    ui.separator();
                    let parsed = serde_json::from_str::<serde_json::Value>(&big.text);
                    let format =
                        ui.add_enabled(!big.read_only, egui::Button::new("Форматировать JSON"));
                    let compact =
                        ui.add_enabled(!big.read_only, egui::Button::new("В одну строку"));
                    if format.clicked() || compact.clicked() {
                        match parsed {
                            Ok(value) => {
                                big.text = if format.clicked() {
                                    serde_json::to_string_pretty(&value).unwrap_or_default()
                                } else {
                                    value.to_string()
                                };
                                big.note = None;
                            }
                            Err(err) => big.note = Some(format!("Это не JSON: {err}")),
                        }
                    }
                }
                ui.separator();
                if ui.button("Копировать").clicked() {
                    ui.ctx().copy_text(big.text.clone());
                }
                if ui.button("Отмена").on_hover_text("Esc").clicked() {
                    done = Some(Err(()));
                }
            });
            ui.horizontal(|ui| {
                let lines = big.text.lines().count().max(1);
                ui.label(
                    RichText::new(format!(
                        "символов: {}, строк: {lines}",
                        big.text.chars().count()
                    ))
                    .color(DIM)
                    .small(),
                );
                if big.text != big.before {
                    ui.label(RichText::new("изменено").color(GOOD).small());
                }
                if let Some(note) = &big.note {
                    ui.label(RichText::new(note).color(ERROR).small());
                }
            });
            egui::ScrollArea::both()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let field = ui.add_sized(
                        ui.available_size(),
                        egui::TextEdit::multiline(&mut big.text)
                            .code_editor()
                            .interactive(!big.read_only)
                            .desired_width(f32::INFINITY),
                    );
                    if std::mem::take(&mut big.focus) {
                        field.request_focus();
                    }
                });
        });
    if apply_keys && !big.read_only {
        done = Some(Ok(Some(big.text.clone())));
    }
    if escape || !open {
        done = done.or(Some(Err(())));
    }
    match done {
        Some(Ok(Some(_))) => view.apply_big(),
        Some(Ok(None)) => {
            let (row, column) = (big.row, big.column);
            view.big = None;
            view.set(row, column, None);
        }
        Some(Err(())) => view.big = None,
        None => {}
    }
}

/// «+ Строка», «Удалить строку», and «Сохранить» / «Отменить» with the
/// number of changes.
fn edit_bar(ui: &mut egui::Ui, view: &mut TableView) -> Option<TableAction> {
    let mut action = None;
    let read_only = view.key().is_empty();
    ui.horizontal(|ui| {
        if ui
            .button("+ Строка")
            .on_hover_text("Новая строка; пустые ячейки получат значение по умолчанию")
            .clicked()
        {
            view.commit_editing();
            view.add_row();
        }
        let selected = view.selected;
        let can_delete = selected.is_some_and(|row| matches!(row, RowId::New(_)) || !read_only);
        if ui
            .add_enabled(can_delete, egui::Button::new("Удалить строку"))
            .on_hover_text("Пометить выбранную строку на удаление (повторно — снять)")
            .clicked()
        {
            if let Some(row) = selected {
                view.delete_row(row);
            }
        }
        let count = view.pending() + usize::from(view.editing.is_some());
        if count > 0 {
            ui.separator();
            if ui
                .add_enabled(
                    !view.saving(),
                    egui::Button::new(
                        RichText::new(format!("Сохранить ({})", view.pending().max(1))).strong(),
                    ),
                )
                .on_hover_text("Записать всё одной транзакцией (Ctrl+S)")
                .clicked()
            {
                action = Some(TableAction::Save);
            }
            if ui
                .add_enabled(!view.saving(), egui::Button::new("Отменить"))
                .on_hover_text("Забыть все изменения")
                .clicked()
            {
                view.discard();
                view.saved = None;
            }
        }
        if read_only && !view.shown.is_empty() {
            ui.label(
                RichText::new(
                    "Нет первичного ключа: менять и удалять строки нельзя, только добавлять.",
                )
                .color(DIM),
            );
        }
        match &view.saved {
            Some(Ok(text)) => {
                ui.label(RichText::new(text).color(GOOD));
            }
            Some(Err(err)) => {
                ui.add(egui::Label::new(RichText::new(err).color(ERROR)).wrap());
            }
            None => {}
        }
    });
    action
}

fn rows(ui: &mut egui::Ui, view: &mut TableView, height: f32) {
    ui.style_mut().interaction.selectable_labels = false;
    let char_w = 7.5;
    let header_h = 22.0;
    let first = view.page * PAGE;
    let number_w = format!("{}", first + view.rows.len()).len() as f32 * char_w + 12.0;
    let key = view.key();
    let read_only = key.is_empty();
    let mut table = TableBuilder::new(ui)
        .id_salt(("table-rows", &view.name))
        .striped(true)
        .resizable(true)
        .sense(Sense::click())
        .auto_shrink([false, false])
        .min_scrolled_height(0.0)
        .max_scroll_height((height - header_h - 8.0).max(20.0))
        .column(Column::exact(number_w.max(28.0)));
    for (index, name) in view.shown.iter().enumerate() {
        let longest = view
            .rows
            .iter()
            .take(100)
            .filter_map(|row| row.get(index).and_then(Option::as_ref))
            .map(|value| value.chars().count().min(CELL_CHARS))
            .chain([name.chars().count() + 2, 4])
            .max()
            .unwrap_or(4);
        let width = (longest.min(40) as f32 * char_w + 16.0).max(60.0);
        table = table.column(Column::initial(width).at_least(32.0).clip(true));
    }
    let mut sort = None;
    let mut clicked = None;
    let mut copy = None;
    let mut edit = None;
    let mut set_null = None;
    let mut revert = None;
    let mut delete = None;
    let mut finish = None;
    let mut menu_for = None;
    let mut big = None;
    let mut look = None;
    let free = view.pending() == 0 && view.editing.is_none();
    // New rows on top, where the one just added is in sight.
    let order: Vec<RowId> = (0..view.added.len())
        .rev()
        .map(RowId::New)
        .chain((0..view.rows.len()).map(RowId::Page))
        .collect();
    table
        .header(header_h, |mut header| {
            header.col(|_| {});
            for name in &view.shown {
                header.col(|ui| {
                    let arrow = match &view.order {
                        Some((column, false)) if column == name => " ▲",
                        Some((column, true)) if column == name => " ▼",
                        _ => "",
                    };
                    let info = view.column(name);
                    let primary = info.is_some_and(|column| column.primary);
                    let mut text = RichText::new(format!("{name}{arrow}")).strong().monospace();
                    if primary {
                        text = text.color(KEY);
                    }
                    let label = ui
                        .add(egui::Label::new(text).sense(Sense::click()))
                        .on_hover_ui(|ui| {
                            if let Some(info) = info {
                                ui.label(RichText::new(&info.kind).monospace());
                                if primary {
                                    ui.label("первичный ключ");
                                }
                                if info.nullable {
                                    ui.label("может быть NULL");
                                }
                            }
                            ui.label(RichText::new("Щелчок — сортировка").color(DIM));
                        });
                    if label.clicked() && free {
                        sort = Some(name.clone());
                    }
                });
            }
        })
        .body(|body| {
            body.rows(20.0, order.len(), |mut row| {
                let id = order[row.index()];
                row.set_selected(view.selected == Some(id));
                let deleted = matches!(id, RowId::Page(at) if view.deleted.contains(&at));
                row.col(|ui| {
                    let number = match id {
                        RowId::Page(at) => format!("{}", first + at + 1),
                        RowId::New(_) => "+".to_string(),
                    };
                    let color = match id {
                        _ if deleted => DELETED,
                        RowId::New(_) => GOOD,
                        RowId::Page(_) => DIM,
                    };
                    ui.label(RichText::new(number).color(color).monospace());
                });
                let mut pointed = None;
                for column in 0..view.shown.len() {
                    row.col(|ui| {
                        if let Some(editing) = view
                            .editing
                            .as_mut()
                            .filter(|editing| editing.row == id && editing.column == column)
                        {
                            let mut output = egui::TextEdit::singleline(&mut editing.text)
                                .font(egui::TextStyle::Monospace)
                                .desired_width(f32::INFINITY)
                                .margin(egui::vec2(2.0, 0.0))
                                .show(ui);
                            let field = output.response.clone();
                            if std::mem::take(&mut editing.focus) {
                                // All selected, as in PhpStorm: typing replaces
                                // the value, an arrow key keeps it.
                                field.request_focus();
                                let all = egui::text::CCursorRange::two(
                                    egui::text::CCursor::new(0),
                                    egui::text::CCursor::new(editing.text.chars().count()),
                                );
                                output.state.cursor.set_char_range(Some(all));
                                output.state.store(ui.ctx(), field.id);
                            }
                            let (enter, escape) = ui.input(|input| {
                                (
                                    input.key_pressed(egui::Key::Enter),
                                    input.key_pressed(egui::Key::Escape),
                                )
                            });
                            if escape {
                                finish = Some(false);
                            } else if field.lost_focus() || enter {
                                finish = Some(true);
                            }
                            return;
                        }
                        let changed = match id {
                            RowId::Page(at) => view.edits.contains_key(&(at, column)),
                            RowId::New(_) => true,
                        };
                        let cell_rect = ui.max_rect().expand2(egui::vec2(3.0, 1.0));
                        if changed && !deleted {
                            let fill = if matches!(id, RowId::New(_)) {
                                ADDED_BG
                            } else {
                                CHANGED_BG
                            };
                            ui.painter().rect_filled(cell_rect, 0.0, fill);
                        }
                        let value = view.value(id, column);
                        let mut text = match &value {
                            None => RichText::new("DEFAULT").italics().color(DIM),
                            Some(None) => RichText::new("NULL").italics().color(DIM),
                            Some(Some(text)) => {
                                let line = text.lines().next().unwrap_or_default();
                                let shown: String = line.chars().take(CELL_CHARS).collect();
                                let cut = shown.len() < text.len();
                                RichText::new(if cut { format!("{shown}…") } else { shown })
                            }
                        }
                        .monospace();
                        if deleted {
                            text = text.strikethrough().color(DELETED);
                        }
                        // Only hover: clicks go to the row, which knows the
                        // column from the pointer — a click on the text itself
                        // would otherwise miss the row's menu.
                        let cell = ui.add(egui::Label::new(text).sense(Sense::hover()));
                        if let Some(Some(full)) = &value {
                            if full.chars().count() > CELL_CHARS || full.contains('\n') {
                                cell.on_hover_text(full);
                            }
                        }
                        if ui.rect_contains_pointer(cell_rect) {
                            pointed = Some(column);
                        }
                    });
                }
                // The row lies over its cells and takes the right click: the
                // menu is the row's, for the cell the pointer was on.
                let response = row.response();
                if response.clicked() {
                    clicked = Some(id);
                }
                if response.secondary_clicked() {
                    clicked = Some(id);
                    menu_for = Some((id, pointed.unwrap_or(0)));
                }
                if response.double_clicked() {
                    if let Some(column) = pointed {
                        let editable = !deleted && (matches!(id, RowId::New(_)) || !read_only);
                        if editable {
                            edit = Some((id, column));
                        } else {
                            look = Some((id, column));
                        }
                    }
                }
                response.context_menu(|ui| {
                    // This frame's click is not stored yet: take it first.
                    let Some((menu_row, column)) =
                        menu_for.or(view.menu_cell).filter(|(at, _)| *at == id)
                    else {
                        ui.close_menu();
                        return;
                    };
                    let editable = !deleted && (matches!(menu_row, RowId::New(_)) || !read_only);
                    let changed = match menu_row {
                        RowId::Page(at) => view.edits.contains_key(&(at, column)),
                        RowId::New(_) => false,
                    };
                    ui.label(RichText::new(&view.shown[column]).color(DIM).monospace());
                    if editable && ui.button("Изменить").clicked() {
                        edit = Some((menu_row, column));
                        ui.close_menu();
                    }
                    let window = if editable {
                        "Открыть в окне…"
                    } else {
                        "Посмотреть в окне…"
                    };
                    if ui
                        .button(window)
                        .on_hover_text("Для длинных и многострочных значений, JSON")
                        .clicked()
                    {
                        if editable {
                            big = Some((menu_row, column));
                        } else {
                            look = Some((menu_row, column));
                        }
                        ui.close_menu();
                    }
                    if editable && ui.button("Поставить NULL").clicked() {
                        set_null = Some((menu_row, column));
                        ui.close_menu();
                    }
                    if changed && ui.button("Вернуть как было").clicked() {
                        revert = Some((menu_row, column));
                        ui.close_menu();
                    }
                    if ui.button("Копировать значение").clicked() {
                        copy = Some(
                            view.value(menu_row, column)
                                .flatten()
                                .unwrap_or_else(|| "NULL".into()),
                        );
                        ui.close_menu();
                    }
                    if matches!(menu_row, RowId::New(_)) || !read_only {
                        ui.separator();
                        let label = if deleted {
                            "Не удалять строку"
                        } else {
                            "Удалить строку"
                        };
                        if ui.button(label).clicked() {
                            delete = Some(menu_row);
                            ui.close_menu();
                        }
                    }
                });
            });
        });
    if let Some(cell) = menu_for {
        view.menu_cell = Some(cell);
    }
    if let Some(keep) = finish {
        if keep {
            view.commit_editing();
        } else {
            view.editing = None;
        }
    }
    if let Some(name) = sort {
        view.sort_by(&name);
    }
    if let Some(row) = clicked {
        view.selected = Some(row);
    }
    if let Some((row, column)) = edit {
        view.commit_editing();
        view.selected = Some(row);
        // Many lines, or too long for a cell: the window.
        let value = view.value(row, column).flatten().unwrap_or_default();
        if value.contains('\n') || value.chars().count() > LONG {
            big = Some((row, column));
        } else {
            view.start_edit(row, column);
        }
    }
    if let Some((row, column)) = big {
        view.open_big(row, column, false);
    }
    if let Some((row, column)) = look {
        view.selected = Some(row);
        view.open_big(row, column, true);
    }
    if let Some((row, column)) = set_null {
        view.commit_editing();
        view.set(row, column, None);
    }
    if let Some((RowId::Page(row), column)) = revert {
        view.edits.remove(&(row, column));
    }
    if let Some(row) = delete {
        view.delete_row(row);
    }
    if let Some(text) = copy {
        ui.ctx().copy_text(text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn users() -> TableView {
        let column = |name: &str, primary: bool| DbColumn {
            name: name.into(),
            kind: "varchar(255)".into(),
            nullable: !primary,
            primary,
        };
        let mut view = TableView::new(
            "users".into(),
            Kind::MySql,
            vec![
                column("id", true),
                column("email", false),
                column("name", false),
            ],
        );
        view.shown = vec!["id".into(), "email".into(), "name".into()];
        let row = |id: &str, email: &str| vec![Some(id.into()), Some(email.into()), None];
        view.rows = vec![row("1", "a@x"), row("2", "b@x"), row("3", "c@x")];
        view
    }

    #[test]
    fn headers_sort_up_down_and_off() {
        let mut view = TableView::new("users".into(), Kind::MySql, Vec::new());
        view.page = 3;
        view.sort_by("id");
        assert_eq!(view.order, Some(("id".to_string(), false)));
        assert_eq!(view.page, 0);
        view.sort_by("id");
        assert_eq!(view.order, Some(("id".to_string(), true)));
        view.sort_by("id");
        assert_eq!(view.order, None);
        view.sort_by("id");
        view.sort_by("email");
        assert_eq!(view.order, Some(("email".to_string(), false)));
        assert!(view
            .sql()
            .contains("ORDER BY `email` ASC LIMIT 201 OFFSET 0"));
    }

    #[test]
    fn changes_become_one_transaction() {
        let mut view = users();
        view.set(RowId::Page(0), 1, Some("O'Brien@x".into()));
        view.set(RowId::Page(0), 2, None); // already NULL: no change
        view.set(RowId::Page(1), 2, Some("Bob".into()));
        view.delete_row(RowId::Page(2));
        view.add_row();
        view.commit_editing();
        assert_eq!(view.added[0], vec![None, None, None], "left untouched");
        view.set(RowId::New(0), 1, Some("new@x".into()));
        assert_eq!(view.pending(), 4);
        assert_eq!(
            view.save_sql().unwrap(),
            "START TRANSACTION;\n\
             DELETE FROM `users` WHERE `id` = '3';\n\
             UPDATE `users` SET `email` = 'O''Brien@x' WHERE `id` = '1';\n\
             UPDATE `users` SET `name` = 'Bob' WHERE `id` = '2';\n\
             INSERT INTO `users` (`email`) VALUES ('new@x');\n\
             COMMIT"
        );
        // Opening a NULL cell and leaving it is no change either.
        view.start_edit(RowId::Page(2), 2);
        view.commit_editing();
        assert!(!view.edits.contains_key(&(2, 2)));
        // A value typed back to what it was is no change.
        view.set(RowId::Page(1), 2, None);
        assert_eq!(view.pending(), 3);
        view.discard();
        assert_eq!(view.pending(), 0);
    }

    #[test]
    fn an_empty_new_row_takes_defaults_and_no_key_means_no_updates() {
        let mut view = users();
        view.kind = Kind::Postgres;
        view.add_row();
        view.editing = None;
        assert!(view
            .save_sql()
            .unwrap()
            .contains("INSERT INTO \"users\" DEFAULT VALUES"));
        view.columns
            .iter_mut()
            .for_each(|column| column.primary = false);
        view.set(RowId::Page(0), 1, Some("x".into()));
        assert!(view.save_sql().unwrap_err().contains("первичного ключа"));
    }

    #[test]
    fn the_window_applies_only_a_change() {
        let mut view = users();
        view.rows[0][1] = Some("{\"a\":1}".into());
        view.open_big(RowId::Page(0), 1, false);
        view.apply_big();
        assert_eq!(view.pending(), 0, "unchanged: no edit");
        view.open_big(RowId::Page(0), 1, false);
        view.big.as_mut().unwrap().text = "{\n  \"a\": 2\n}".into();
        view.apply_big();
        assert_eq!(
            view.value(RowId::Page(0), 1),
            Some(Some("{\n  \"a\": 2\n}".into()))
        );
        // Looking only never changes the value.
        view.open_big(RowId::Page(1), 1, true);
        view.big.as_mut().unwrap().text = "typed".into();
        view.apply_big();
        assert_eq!(view.value(RowId::Page(1), 1), Some(Some("b@x".into())));
        // An open window is kept by Save.
        view.open_big(RowId::Page(2), 1, false);
        view.big.as_mut().unwrap().text = "c2@x".into();
        view.save(None, &(std::sync::Arc::new(|| {}) as crate::Waker));
        assert!(view.big.is_none());
        assert!(view.edits.contains_key(&(2, 1)));
    }

    /// A save on real servers, and its rollback when one statement fails.
    /// Needs `IDE_TEST_MYSQL` / `IDE_TEST_PGSQL` = host:port:db:user:password.
    #[test]
    fn saves_and_rolls_back_on_live_servers() {
        for (var, kind) in [
            ("IDE_TEST_MYSQL", Kind::MySql),
            ("IDE_TEST_PGSQL", Kind::Postgres),
        ] {
            let Ok(spec) = std::env::var(var) else {
                continue;
            };
            let parts: Vec<&str> = spec.split(':').collect();
            let config = DbConfig {
                kind,
                host: parts[0].into(),
                port: parts[1].parse().unwrap(),
                database: parts[2].into(),
                user: parts[3].into(),
                password: parts[4].into(),
            };
            let run = |sql: &str| crate::db::run_query(&config, sql);
            let read = || {
                run("SELECT id, name, note FROM ide_edit_test ORDER BY id")
                    .unwrap()
                    .rows
            };
            run("DROP TABLE IF EXISTS ide_edit_test").unwrap();
            run("CREATE TABLE ide_edit_test (id INT PRIMARY KEY, name VARCHAR(50) NOT NULL, note TEXT NULL)")
                .unwrap();
            run("INSERT INTO ide_edit_test VALUES (1, 'a', 'n1'), (2, 'b', NULL), (3, 'c', 'n3')")
                .unwrap();
            let column = |name: &str, primary: bool| DbColumn {
                name: name.into(),
                kind: String::new(),
                nullable: !primary,
                primary,
            };
            let fresh = || {
                let mut view = TableView::new(
                    "ide_edit_test".into(),
                    kind,
                    vec![
                        column("id", true),
                        column("name", false),
                        column("note", false),
                    ],
                );
                view.shown = vec!["id".into(), "name".into(), "note".into()];
                view.rows = read();
                view
            };

            let mut view = fresh();
            view.set(RowId::Page(0), 1, Some(r"O'Br\ien".into()));
            view.set(RowId::Page(0), 2, None);
            view.delete_row(RowId::Page(2));
            view.add_row();
            view.editing = None;
            view.set(RowId::New(0), 0, Some("4".into()));
            view.set(RowId::New(0), 1, Some("d".into()));
            run(&view.save_sql().unwrap()).unwrap_or_else(|err| panic!("{var}: {err}"));
            let text = |value: &str| Some(value.to_string());
            assert_eq!(
                read(),
                vec![
                    vec![text("1"), text(r"O'Br\ien"), None],
                    vec![text("2"), text("b"), None],
                    vec![text("4"), text("d"), None],
                ],
                "{var}"
            );

            // NULL in a NOT NULL column fails: the first change goes too.
            let mut view = fresh();
            view.set(RowId::Page(0), 1, Some("changed".into()));
            view.set(RowId::Page(1), 1, None);
            assert!(run(&view.save_sql().unwrap()).is_err(), "{var}");
            assert_eq!(read()[0][1], text(r"O'Br\ien"), "{var}: rolled back");
            run("DROP TABLE ide_edit_test").unwrap();
        }
    }
}
