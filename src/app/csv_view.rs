//! A `.csv` / `.tsv` file as a table, as PyCharm's «Table» view of CSV:
//! the separator found by itself, the first row as headers, sorting by a
//! click on a header, a filter over all columns, a cell picked with the
//! mouse or the arrows and copied with Ctrl+C. The file is read again when
//! it changes on disk (a bot writing its log keeps the table current).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use egui::{Color32, Key, Modifiers, RichText, Sense};
use egui_extras::{Column, TableBuilder};

/// Files bigger than this are read only up to it.
const MAX_BYTES: usize = 200 * 1024 * 1024;
/// Longest text shown in a cell; all of it is in the tooltip.
const CELL_CHARS: usize = 80;
const DIM: Color32 = Color32::from_rgb(140, 140, 148);
const ERROR: Color32 = Color32::from_rgb(235, 110, 100);
const PICKED: Color32 = Color32::from_rgb(38, 79, 120);

pub struct CsvView {
    pub path: PathBuf,
    delimiter: char,
    pub has_header: bool,
    /// The file's rows as read (the first one too).
    records: Vec<Vec<String>>,
    /// The encoding it was read in, when not UTF-8.
    encoding: Option<&'static str>,
    truncated: bool,
    error: Option<String>,
    /// A column and «descending».
    order: Option<(usize, bool)>,
    filter: String,
    /// Data rows (indices into `records`) as shown: filtered, sorted.
    shown: Vec<usize>,
    /// The picked cell: a place in `shown`, a column.
    picked: Option<(usize, usize)>,
    /// Scroll the table to the picked row.
    scroll_to_pick: bool,
    modified: Option<SystemTime>,
    checked: Instant,
}

pub enum CsvAction {
    None,
    OpenAsText,
}

impl CsvView {
    pub fn open(path: PathBuf) -> Self {
        let mut view = Self {
            path,
            delimiter: ',',
            has_header: true,
            records: Vec::new(),
            encoding: None,
            truncated: false,
            error: None,
            order: None,
            filter: String::new(),
            shown: Vec::new(),
            picked: None,
            scroll_to_pick: false,
            modified: None,
            checked: Instant::now(),
        };
        view.load(None);
        view
    }

    /// Reads the file; `delimiter` forced, or found from the first lines.
    fn load(&mut self, delimiter: Option<char>) {
        self.modified = std::fs::metadata(&self.path)
            .and_then(|meta| meta.modified())
            .ok();
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(err) => {
                self.error = Some(format!("Не удалось прочитать файл: {err}"));
                self.records.clear();
                self.shown.clear();
                return;
            }
        };
        self.truncated = bytes.len() > MAX_BYTES;
        let bytes = &bytes[..bytes.len().min(MAX_BYTES)];
        let (text, encoding) = decode(bytes);
        self.encoding = encoding;
        self.delimiter = delimiter.unwrap_or_else(|| {
            if self
                .path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("tsv"))
            {
                '\t'
            } else {
                guess_delimiter(&text)
            }
        });
        self.records = parse(&text, self.delimiter);
        if self.truncated {
            // The last row may be cut in the middle.
            self.records.pop();
        }
        self.error = None;
        self.update_shown();
    }

    /// Reads the file again if it changed on disk (checked once a second).
    pub fn poll(&mut self) {
        if self.checked.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.checked = Instant::now();
        let now = std::fs::metadata(&self.path)
            .and_then(|meta| meta.modified())
            .ok();
        if now.is_some() && now != self.modified {
            let delimiter = self.delimiter;
            self.load(Some(delimiter));
        }
    }

    pub fn title(&self) -> String {
        self.path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    fn header(&self) -> Vec<String> {
        let width = self.columns();
        match self.records.first().filter(|_| self.has_header) {
            Some(first) => (0..width)
                .map(|column| {
                    first
                        .get(column)
                        .filter(|name| !name.trim().is_empty())
                        .cloned()
                        .unwrap_or_else(|| format!("#{}", column + 1))
                })
                .collect(),
            None => (0..width)
                .map(|column| format!("#{}", column + 1))
                .collect(),
        }
    }

    fn columns(&self) -> usize {
        self.records.iter().map(Vec::len).max().unwrap_or(0)
    }

    fn data_start(&self) -> usize {
        usize::from(self.has_header && !self.records.is_empty())
    }

    /// Filters and sorts the data rows again.
    fn update_shown(&mut self) {
        let needle = self.filter.trim().to_lowercase();
        let start = self.data_start();
        self.shown = (start..self.records.len())
            .filter(|&row| {
                needle.is_empty()
                    || self.records[row]
                        .iter()
                        .any(|value| value.to_lowercase().contains(&needle))
            })
            .collect();
        if let Some((column, descending)) = self.order {
            let records = &self.records;
            let cell = |row: usize| records[row].get(column).map(String::as_str).unwrap_or("");
            self.shown.sort_by(|&a, &b| {
                let ordering = compare(cell(a), cell(b));
                if descending {
                    ordering.reverse()
                } else {
                    ordering
                }
            });
        }
        if let Some((row, column)) = self.picked {
            if row >= self.shown.len() {
                self.picked = self.shown.len().checked_sub(1).map(|row| (row, column));
            }
        }
    }

    /// Ascending, then descending, then as in the file.
    fn sort_by(&mut self, column: usize) {
        self.order = match self.order {
            Some((current, false)) if current == column => Some((column, true)),
            Some((current, true)) if current == column => None,
            _ => Some((column, false)),
        };
        self.update_shown();
    }

    fn value(&self, shown_row: usize, column: usize) -> &str {
        self.shown
            .get(shown_row)
            .and_then(|&row| self.records[row].get(column))
            .map(String::as_str)
            .unwrap_or("")
    }
}

/// UTF-8 (with or without BOM), else Windows-1251 as Excel saves it here.
fn decode(bytes: &[u8]) -> (String, Option<&'static str>) {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(text) => (text.to_string(), None),
        // Cut inside a character at the size limit: keep what is whole.
        Err(err) if err.error_len().is_none() => (
            String::from_utf8_lossy(&bytes[..err.valid_up_to()]).into_owned(),
            None,
        ),
        Err(_) => {
            let (text, _, _) = encoding_rs::WINDOWS_1251.decode(bytes);
            (text.into_owned(), Some("Windows-1251"))
        }
    }
}

/// The separator used most, outside quotes, in the first lines.
pub fn guess_delimiter(text: &str) -> char {
    const CANDIDATES: [char; 4] = [',', ';', '\t', '|'];
    let sample: String = text.lines().take(20).collect::<Vec<_>>().join("\n");
    let mut best = (',', 0usize);
    for candidate in CANDIDATES {
        // Rows split alike by this separator: the count must agree.
        let counts: Vec<usize> = parse(&sample, candidate)
            .iter()
            .filter(|row| !(row.len() == 1 && row[0].is_empty()))
            .map(Vec::len)
            .collect();
        let Some(&first) = counts.first() else {
            continue;
        };
        let alike = counts.iter().filter(|&&count| count == first).count();
        let score = if first > 1 { alike * first } else { 0 };
        if score > best.1 {
            best = (candidate, score);
        }
    }
    best.0
}

/// RFC 4180: quotes around a field keep separators and line breaks, and
/// `""` inside them is one quote. An empty last line is no row.
pub fn parse(text: &str, delimiter: char) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    let mut any = false;
    while let Some(ch) = chars.next() {
        any = true;
        if quoted {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    field.push('"');
                    chars.next();
                } else {
                    quoted = false;
                }
            } else {
                field.push(ch);
            }
            continue;
        }
        match ch {
            '"' if field.is_empty() => quoted = true,
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' | '\r' => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
                any = false;
            }
            _ if ch == delimiter => row.push(std::mem::take(&mut field)),
            _ => field.push(ch),
        }
    }
    if any {
        row.push(field);
        rows.push(row);
    }
    rows
}

/// Numbers as numbers (`1,5` too), the rest as text, ignoring case.
fn compare(a: &str, b: &str) -> std::cmp::Ordering {
    let number = |text: &str| text.trim().replace(',', ".").parse::<f64>().ok();
    match (number(a), number(b)) {
        (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.to_lowercase().cmp(&b.to_lowercase()),
    }
}

fn delimiter_name(delimiter: char) -> &'static str {
    match delimiter {
        ',' => "запятая  ,",
        ';' => "точка с запятой  ;",
        '\t' => "табуляция",
        '|' => "черта  |",
        _ => "?",
    }
}

pub fn show_csv(ui: &mut egui::Ui, view: &mut CsvView) -> CsvAction {
    let mut action = CsvAction::None;
    view.poll();
    // A changed file is noticed without a click.
    ui.ctx().request_repaint_after(Duration::from_secs(1));
    ui.horizontal(|ui| {
        let rows = view.records.len().saturating_sub(view.data_start());
        let summary = if view.shown.len() == rows {
            format!("{rows} строк × {} столбцов", view.columns())
        } else {
            format!(
                "{} из {rows} строк × {} столбцов",
                view.shown.len(),
                view.columns()
            )
        };
        ui.label(RichText::new(summary).color(DIM));
        ui.separator();
        let mut delimiter = view.delimiter;
        egui::ComboBox::from_id_salt(("csv-delimiter", &view.path))
            .selected_text(delimiter_name(delimiter))
            .show_ui(ui, |ui| {
                for candidate in [',', ';', '\t', '|'] {
                    ui.selectable_value(&mut delimiter, candidate, delimiter_name(candidate));
                }
            })
            .response
            .on_hover_text("Разделитель столбцов");
        if delimiter != view.delimiter {
            view.load(Some(delimiter));
        }
        if ui
            .checkbox(&mut view.has_header, "Заголовки")
            .on_hover_text("Первая строка — названия столбцов")
            .changed()
        {
            view.order = None;
            view.update_shown();
        }
        ui.separator();
        let filter = ui.add(
            egui::TextEdit::singleline(&mut view.filter)
                .hint_text("Фильтр по всем столбцам")
                .desired_width(180.0),
        );
        if filter.changed() {
            view.update_shown();
        }
        ui.separator();
        if ui
            .button("Обновить")
            .on_hover_text("Прочитать файл заново")
            .clicked()
        {
            let delimiter = view.delimiter;
            view.load(Some(delimiter));
        }
        if ui
            .button("Как текст")
            .on_hover_text("Открыть в редакторе")
            .clicked()
        {
            action = CsvAction::OpenAsText;
        }
        if let Some(encoding) = view.encoding {
            ui.label(RichText::new(encoding).color(DIM))
                .on_hover_text("Файл не в UTF-8: прочитан в этой кодировке");
        }
    });
    if view.truncated {
        ui.colored_label(
            ERROR,
            format!(
                "Файл больше {} МБ: показано начало.",
                MAX_BYTES / 1024 / 1024
            ),
        );
    }
    if let Some(error) = &view.error {
        ui.colored_label(ERROR, error);
        return action;
    }
    if view.records.is_empty() {
        ui.label(RichText::new("Файл пуст.").color(DIM));
        return action;
    }
    keys(ui, view);
    table(ui, view);
    action
}

/// Arrows move the picked cell, Ctrl+C copies it (not while typing).
fn keys(ui: &mut egui::Ui, view: &mut CsvView) {
    let Some((row, column)) = view.picked else {
        return;
    };
    if ui.ctx().wants_keyboard_input() {
        return;
    }
    let rows = view.shown.len();
    let columns = view.columns();
    let (up, down, left, right, page_up, page_down, home, end, copy) = ui.input_mut(|input| {
        (
            input.consume_key(Modifiers::NONE, Key::ArrowUp),
            input.consume_key(Modifiers::NONE, Key::ArrowDown),
            input.consume_key(Modifiers::NONE, Key::ArrowLeft),
            input.consume_key(Modifiers::NONE, Key::ArrowRight),
            input.consume_key(Modifiers::NONE, Key::PageUp),
            input.consume_key(Modifiers::NONE, Key::PageDown),
            input.consume_key(Modifiers::COMMAND, Key::Home),
            input.consume_key(Modifiers::COMMAND, Key::End),
            input
                .events
                .iter()
                .any(|event| matches!(event, egui::Event::Copy)),
        )
    });
    let mut at = (row, column);
    if up {
        at.0 = at.0.saturating_sub(1);
    }
    if down {
        at.0 = (at.0 + 1).min(rows.saturating_sub(1));
    }
    if page_up {
        at.0 = at.0.saturating_sub(20);
    }
    if page_down {
        at.0 = (at.0 + 20).min(rows.saturating_sub(1));
    }
    if home {
        at.0 = 0;
    }
    if end {
        at.0 = rows.saturating_sub(1);
    }
    if left {
        at.1 = at.1.saturating_sub(1);
    }
    if right {
        at.1 = (at.1 + 1).min(columns.saturating_sub(1));
    }
    if at != (row, column) {
        view.picked = Some(at);
        view.scroll_to_pick = true;
    }
    if copy {
        let value = view.value(at.0, at.1).to_string();
        ui.ctx().copy_text(value);
    }
}

fn table(ui: &mut egui::Ui, view: &mut CsvView) {
    let header = view.header();
    let columns = header.len();
    // Widths from the headers and the first rows.
    let char_w = ui.fonts(|fonts| fonts.glyph_width(&egui::FontId::monospace(13.0), 'm'));
    let widths: Vec<f32> = (0..columns)
        .map(|column| {
            let longest = std::iter::once(header[column].chars().count() + 2)
                .chain(view.shown.iter().take(200).map(|&row| {
                    view.records[row]
                        .get(column)
                        .map_or(0, |value| value.chars().count().min(CELL_CHARS))
                }))
                .max()
                .unwrap_or(4);
            (longest as f32 * char_w + 16.0).clamp(48.0, 360.0)
        })
        .collect();
    let row_h = ui.text_style_height(&egui::TextStyle::Monospace) + 6.0;
    let number_w = (view.shown.len().max(1).to_string().len() as f32 * char_w + 16.0).max(36.0);
    let mut sort = None;
    let mut pick = None;
    egui::ScrollArea::horizontal()
        .id_salt(("csv-h", &view.path))
        .show(ui, |ui| {
            let mut builder = TableBuilder::new(ui)
                .id_salt(("csv", &view.path))
                .striped(true)
                .resizable(true)
                .auto_shrink([false, false])
                .min_scrolled_height(0.0)
                .max_scroll_height(f32::INFINITY)
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                .column(Column::exact(number_w));
            for width in &widths {
                builder = builder.column(Column::initial(*width).at_least(30.0).clip(true));
            }
            if view.scroll_to_pick {
                if let Some((row, _)) = view.picked {
                    builder = builder.scroll_to_row(row, None);
                }
                view.scroll_to_pick = false;
            }
            builder
                .header(row_h + 2.0, |mut head| {
                    head.col(|ui| {
                        ui.label(RichText::new("#").color(DIM).monospace());
                    });
                    for (column, name) in header.iter().enumerate() {
                        head.col(|ui| {
                            let mark = match view.order {
                                Some((at, false)) if at == column => " ↑",
                                Some((at, true)) if at == column => " ↓",
                                _ => "",
                            };
                            let label = ui
                                .add(
                                    egui::Label::new(
                                        RichText::new(format!("{name}{mark}")).monospace().strong(),
                                    )
                                    .sense(Sense::click()),
                                )
                                .on_hover_text(
                                    "Сортировать: по возрастанию, убыванию, как в файле",
                                );
                            if label.clicked() {
                                sort = Some(column);
                            }
                        });
                    }
                })
                .body(|body| {
                    let start = view.data_start();
                    body.rows(row_h, view.shown.len(), |mut row| {
                        let shown_row = row.index();
                        let record = &view.records[view.shown[shown_row]];
                        row.col(|ui| {
                            ui.label(
                                RichText::new((view.shown[shown_row] + 1 - start).to_string())
                                    .monospace()
                                    .color(DIM),
                            );
                        });
                        for column in 0..columns {
                            let picked = view.picked == Some((shown_row, column));
                            let (_, cell) = row.col(|ui| {
                                if picked {
                                    ui.painter().rect_filled(ui.max_rect(), 0.0, PICKED);
                                }
                                let value = record.get(column).map(String::as_str).unwrap_or("");
                                let short: String = value
                                    .chars()
                                    .take(CELL_CHARS)
                                    .map(|ch| if ch == '\n' { '⏎' } else { ch })
                                    .collect();
                                let number = value.trim().replace(',', ".").parse::<f64>().is_ok();
                                let color = if number {
                                    Color32::from_rgb(110, 170, 240)
                                } else {
                                    Color32::from_rgb(212, 212, 212)
                                };
                                // Not selectable: the click picks the cell.
                                let label = ui.add(
                                    egui::Label::new(RichText::new(short).monospace().color(color))
                                        .selectable(false),
                                );
                                if value.chars().count() > CELL_CHARS || value.contains('\n') {
                                    label.on_hover_text(value);
                                }
                            });
                            if cell.interact(Sense::click()).clicked() {
                                pick = Some((shown_row, column));
                            }
                        }
                    });
                });
        });
    if let Some(column) = sort {
        view.sort_by(column);
    }
    if let Some(at) = pick {
        view.picked = Some(at);
        ui.memory_mut(|memory| memory.stop_text_input());
    }
}

/// Whether `path` is shown as a table: `.csv` and `.tsv`.
pub fn is_csv(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("csv") || ext.eq_ignore_ascii_case("tsv"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_keep_separators_and_breaks() {
        let text = "name,note\r\n\"Иванов, И.\",\"две\nстроки\"\nx,\"он сказал \"\"да\"\"\"\n";
        assert_eq!(
            parse(text, ','),
            vec![
                vec!["name", "note"],
                vec!["Иванов, И.", "две\nстроки"],
                vec!["x", "он сказал \"да\""],
            ]
        );
        assert_eq!(parse("a;b\n;\n", ';'), vec![vec!["a", "b"], vec!["", ""]]);
    }

    #[test]
    fn the_separator_is_found() {
        assert_eq!(guess_delimiter("a;b;c\n1;2,5;3\n"), ';');
        assert_eq!(guess_delimiter("a,b,c\n1,2,3\n"), ',');
        assert_eq!(guess_delimiter("a\tb\n1\t2\n"), '\t');
        assert_eq!(guess_delimiter("one column\nvalue\n"), ',');
    }

    #[test]
    fn numbers_sort_as_numbers() {
        let mut values = vec!["10", "9", "1,5", "abc", "-2"];
        values.sort_by(|a, b| compare(a, b));
        assert_eq!(values, vec!["-2", "1,5", "9", "10", "abc"]);
    }

    #[test]
    fn windows_1251_is_read() {
        let (text, encoding) = decode(b"\xcf\xf0\xe8\xe2\xe5\xf2;1\n");
        assert_eq!(text, "Привет;1\n");
        assert_eq!(encoding, Some("Windows-1251"));
        let (text, encoding) = decode("\u{feff}a,b".as_bytes());
        assert_eq!((text.as_str(), encoding), ("a,b", None));
    }

    #[test]
    fn a_view_filters_and_sorts() {
        let dir = std::env::temp_dir().join(format!("ide-csv-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("q.csv");
        std::fs::write(&path, "ticker;price\nAAPL;10,5\nMSFT;9\nAMZN;100\n").unwrap();
        let mut view = CsvView::open(path);
        assert_eq!(view.delimiter, ';');
        assert_eq!(view.header(), vec!["ticker", "price"]);
        assert_eq!(view.shown.len(), 3);
        view.sort_by(1);
        assert_eq!(view.value(0, 0), "MSFT");
        assert_eq!(view.value(2, 0), "AMZN");
        view.filter = "am".into();
        view.update_shown();
        assert_eq!(view.shown.len(), 1);
        assert_eq!(view.value(0, 1), "100");
        let _ = std::fs::remove_dir_all(dir);
    }
}
