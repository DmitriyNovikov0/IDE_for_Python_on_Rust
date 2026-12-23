//! A DataFrame, Series or array of the kernel opened as an editor tab, as
//! Spyder's variable explorer opens it: 200 rows a page, sorted by a click
//! on a column's header. The kernel cuts and sorts, so a frame of millions
//! of rows never travels whole. The tab reads its page again after every
//! run, so it shows what the variable holds now.

use egui::{Color32, RichText};
use egui_extras::{Column, TableBuilder};

use crate::kernel::TablePage;

/// Rows on one page.
pub const PAGE: usize = 200;

const DIM: Color32 = Color32::from_rgb(140, 140, 148);
const ERROR: Color32 = Color32::from_rgb(235, 110, 100);
/// Longest value shown in a cell; the rest is in the tooltip.
const CELL_CHARS: usize = 60;

/// What to ask the kernel for: rows from, how many, and the sort.
pub type PageRequest = (usize, usize, Option<(i64, bool)>);

pub struct FrameView {
    /// The variable's name in the kernel.
    pub name: String,
    page: usize,
    /// A column (`-1`: the index), and «descending».
    order: Option<(i64, bool)>,
    /// Read the page on the next frame.
    wanted: bool,
    /// The request on its way, to drop answers to older ones.
    waiting: Option<u64>,
    shown: Option<TablePage>,
}

impl FrameView {
    pub fn new(name: String) -> Self {
        Self {
            name,
            page: 0,
            order: None,
            wanted: true,
            waiting: None,
            shown: None,
        }
    }

    /// Read again: after a run, the variable may have changed.
    pub fn refresh(&mut self) {
        self.wanted = true;
    }

    /// The request to send now, if one is due: `(offset, limit, sort)`.
    pub fn due(&mut self) -> Option<PageRequest> {
        if !self.wanted || self.waiting.is_some() {
            return None;
        }
        self.wanted = false;
        Some((self.page * PAGE, PAGE, self.order))
    }

    pub fn sent(&mut self, request: u64) {
        self.waiting = Some(request);
    }

    /// Takes a page from the kernel; `false` if it is not this tab's.
    pub fn take(&mut self, page: TablePage) -> bool {
        if page.name != self.name || self.waiting != Some(page.request) {
            return false;
        }
        self.waiting = None;
        // The table got shorter than the page shown: back to its last page.
        if page.error.is_none() && self.page > 0 && page.rows.is_empty() && page.total_rows > 0 {
            self.page = (page.total_rows - 1) / PAGE;
            self.wanted = true;
        }
        self.shown = Some(page);
        true
    }

    /// The kernel went away (restart, another interpreter): ask again.
    pub fn lost_kernel(&mut self) {
        self.waiting = None;
        self.wanted = true;
    }

    /// Ascending, then descending, then unsorted.
    fn sort_by(&mut self, column: i64) {
        self.order = match self.order {
            Some((current, false)) if current == column => Some((column, true)),
            Some((current, true)) if current == column => None,
            _ => Some((column, false)),
        };
        self.page = 0;
        self.wanted = true;
    }

    /// «df · 200 × 2», for the tab.
    pub fn title(&self) -> String {
        match &self.shown {
            Some(page) if page.error.is_none() => {
                format!("{} · {} × {}", self.name, page.total_rows, page.total_cols)
            }
            _ => self.name.clone(),
        }
    }
}

pub fn show_frame(ui: &mut egui::Ui, view: &mut FrameView) {
    let loading = view.waiting.is_some();
    ui.horizontal(|ui| {
        ui.label(RichText::new(&view.name).monospace().strong());
        if ui
            .add_enabled(!loading, egui::Button::new("⟳").small())
            .on_hover_text("Прочитать снова (после каждого выполнения кода — само)")
            .clicked()
        {
            view.refresh();
        }
        let Some(page) = &view.shown else {
            ui.spinner();
            return;
        };
        if page.error.is_some() {
            return;
        }
        let pages = page.total_rows.div_ceil(PAGE).max(1);
        let first = view.page * PAGE;
        let last = (first + page.rows.len()).min(page.total_rows);
        ui.separator();
        if ui
            .add_enabled(view.page > 0 && !loading, egui::Button::new("◀").small())
            .clicked()
        {
            view.page -= 1;
            view.wanted = true;
        }
        let rows = if page.total_rows == 0 {
            "пусто".to_string()
        } else {
            format!("строки {}–{} из {}", first + 1, last, page.total_rows)
        };
        ui.label(rows);
        if ui
            .add_enabled(
                view.page + 1 < pages && !loading,
                egui::Button::new("▶").small(),
            )
            .clicked()
        {
            view.page += 1;
            view.wanted = true;
        }
        ui.separator();
        let cut = if page.total_cols > page.columns.len() {
            format!(", показаны первые {}", page.columns.len())
        } else {
            String::new()
        };
        ui.label(RichText::new(format!("столбцов: {}{cut}", page.total_cols)).color(DIM));
        if view.order.is_some() && ui.small_button("Без сортировки").clicked() {
            view.order = None;
            view.page = 0;
            view.wanted = true;
        }
        if loading {
            ui.spinner();
        }
    });
    ui.separator();
    let Some(page) = view.shown.clone() else {
        return;
    };
    if let Some(error) = &page.error {
        ui.colored_label(ERROR, error);
        return;
    }
    let mut clicked = None;
    let arrow = |column: i64| match view.order {
        Some((sorted, false)) if sorted == column => " ↑",
        Some((sorted, true)) if sorted == column => " ↓",
        _ => "",
    };
    let numeric: Vec<bool> = page
        .dtypes
        .iter()
        .map(|dtype| {
            ["int", "uint", "float", "complex", "bool"]
                .iter()
                .any(|kind| dtype.starts_with(kind))
        })
        .collect();
    let height = ui.text_style_height(&egui::TextStyle::Monospace) + 6.0;
    egui::ScrollArea::horizontal()
        .id_salt("frame-scroll")
        .show(ui, |ui| {
            let mut table = TableBuilder::new(ui)
                .striped(true)
                .resizable(true)
                .vscroll(true)
                .auto_shrink([false, false])
                .column(Column::auto().at_least(40.0));
            for _ in &page.columns {
                table = table.column(Column::auto().at_least(60.0).clip(true));
            }
            table
                .header(height + 2.0, |mut header| {
                    header.col(|ui| {
                        let index = ui
                            .add(
                                egui::Label::new(
                                    RichText::new(format!("#{}", arrow(-1)))
                                        .monospace()
                                        .color(DIM),
                                )
                                .sense(egui::Sense::click()),
                            )
                            .on_hover_text("Индекс: щелчок сортирует");
                        if index.clicked() {
                            clicked = Some(-1);
                        }
                    });
                    for (at, name) in page.columns.iter().enumerate() {
                        header.col(|ui| {
                            let dtype = page.dtypes.get(at).map(String::as_str).unwrap_or("");
                            let title = ui
                                .add(
                                    egui::Label::new(
                                        RichText::new(format!("{name}{}", arrow(at as i64)))
                                            .monospace()
                                            .strong(),
                                    )
                                    .sense(egui::Sense::click()),
                                )
                                .on_hover_text(format!(
                                    "{dtype}\nЩелчок: по возрастанию, по убыванию, без сортировки"
                                ));
                            if title.clicked() {
                                clicked = Some(at as i64);
                            }
                        });
                    }
                })
                .body(|body| {
                    body.rows(height, page.rows.len(), |mut row| {
                        let at = row.index();
                        row.col(|ui| {
                            let label = page.index.get(at).map(String::as_str).unwrap_or("");
                            ui.label(RichText::new(label).monospace().color(DIM));
                        });
                        for (column, value) in page.rows[at].iter().enumerate() {
                            row.col(|ui| {
                                let missing = matches!(
                                    value.as_str(),
                                    "nan" | "NaN" | "None" | "NaT" | "<NA>"
                                );
                                let color = if missing {
                                    DIM
                                } else {
                                    ui.visuals().text_color()
                                };
                                let shown: String = value.chars().take(CELL_CHARS).collect();
                                let cut = shown.len() < value.len();
                                let text =
                                    RichText::new(if cut { format!("{shown}…") } else { shown })
                                        .monospace()
                                        .color(color);
                                let layout = if numeric.get(column).copied().unwrap_or(false) {
                                    egui::Layout::right_to_left(egui::Align::Center)
                                } else {
                                    egui::Layout::left_to_right(egui::Align::Center)
                                };
                                ui.with_layout(layout, |ui| {
                                    let cell = ui.label(text);
                                    if cut {
                                        cell.on_hover_text(value);
                                    }
                                });
                            });
                        }
                    });
                });
        });
    if let Some(column) = clicked {
        view.sort_by(column);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(request: u64, rows: usize, total: usize) -> TablePage {
        TablePage {
            request,
            name: "df".into(),
            columns: vec!["a".into()],
            dtypes: vec!["int64".into()],
            index: (0..rows).map(|i| i.to_string()).collect(),
            rows: (0..rows).map(|i| vec![i.to_string()]).collect(),
            total_rows: total,
            total_cols: 1,
            error: None,
        }
    }

    #[test]
    fn pages_are_asked_once_and_old_answers_dropped() {
        let mut view = FrameView::new("df".into());
        assert_eq!(view.due(), Some((0, PAGE, None)));
        assert_eq!(view.due(), None, "asked once");
        view.sent(1);
        view.refresh();
        assert_eq!(view.due(), None, "not while an answer is on its way");
        assert!(!view.take(page(9, 3, 3)), "another request's page");
        assert!(view.take(page(1, 3, 3)));
        assert_eq!(view.title(), "df · 3 × 1");
        assert!(view.due().is_some(), "the refresh asked meanwhile");
    }

    #[test]
    fn sorting_cycles_and_starts_from_the_first_page() {
        let mut view = FrameView::new("df".into());
        view.page = 3;
        view.sort_by(2);
        assert_eq!((view.order, view.page), (Some((2, false)), 0));
        view.sort_by(2);
        assert_eq!(view.order, Some((2, true)));
        view.sort_by(2);
        assert_eq!(view.order, None);
        view.sort_by(-1);
        assert_eq!(view.order, Some((-1, false)));
    }

    #[test]
    fn a_shorter_table_goes_back_to_its_last_page() {
        let mut view = FrameView::new("df".into());
        view.page = 5;
        let _ = view.due();
        view.sent(1);
        assert!(view.take(page(1, 0, 250)));
        assert_eq!(view.page, 1);
        assert!(view.due().is_some());
    }
}
