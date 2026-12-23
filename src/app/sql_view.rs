//! The «SQL» tab of the bottom panel: a query box and the result as a
//! table, as PhpStorm's database console. Ctrl+Enter runs the query.

use egui::{Color32, RichText};
use egui_extras::{Column, TableBuilder};

use crate::db::{QueryResult, QueryRunner, ROW_LIMIT};

/// What the console keeps between frames.
#[derive(Default)]
pub struct SqlConsole {
    pub text: String,
    pub runner: QueryRunner,
}

const DIM: Color32 = Color32::from_rgb(140, 140, 148);
const ERROR: Color32 = Color32::from_rgb(230, 120, 110);
/// Characters shown in a cell; the rest is in its tooltip.
const CELL_CHARS: usize = 80;

/// Draws the console. Returns the query to run (Ctrl+Enter or the button).
pub fn show_sql(
    ui: &mut egui::Ui,
    console: &mut SqlConsole,
    connection: Option<&str>,
) -> Option<String> {
    let mut run = None;
    let running = console.runner.running();
    ui.horizontal(|ui| {
        let can_run = connection.is_some() && !running && !console.text.trim().is_empty();
        if ui
            .add_enabled(can_run, egui::Button::new("Выполнить"))
            .on_hover_text("Ctrl+Enter")
            .clicked()
        {
            run = Some(console.text.clone());
        }
        if running {
            ui.spinner();
        }
        match connection {
            Some(label) => {
                ui.label(RichText::new(label).color(DIM).small());
            }
            None => {
                ui.label(
                    RichText::new(
                        "Нет подключения: настройте .env и откройте вкладку «База данных».",
                    )
                    .color(DIM),
                );
            }
        }
        if let Some(Ok(result)) = &console.runner.result {
            ui.label(RichText::new(summary(result)).color(DIM));
        }
    });
    let editor_id = ui.make_persistent_id("sql-console-text");
    // Ctrl+Enter runs instead of adding a line.
    let focused = ui.memory(|memory| memory.has_focus(editor_id));
    if focused && connection.is_some() && !running {
        let pressed =
            ui.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));
        if pressed && !console.text.trim().is_empty() {
            run = Some(console.text.clone());
        }
    }
    // A long query scrolls in its own box: the panel does not grow with
    // it and push the code up.
    let editor_height = (ui.available_height() * 0.4).clamp(60.0, 160.0);
    egui::ScrollArea::vertical()
        .id_salt("sql-text")
        .max_height(editor_height)
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::multiline(&mut console.text)
                    .id(editor_id)
                    .font(egui::TextStyle::Monospace)
                    .hint_text("SELECT * FROM users WHERE id = 1")
                    .desired_rows(4)
                    .desired_width(f32::INFINITY),
            );
        });
    ui.add_space(4.0);
    match &console.runner.result {
        None => {}
        Some(Err(err)) => {
            ui.add(egui::Label::new(RichText::new(err).color(ERROR)).wrap());
        }
        Some(Ok(result)) if result.columns.is_empty() => {}
        Some(Ok(result)) => {
            // Wide results scroll sideways; tall ones scroll inside the
            // table, within the panel's height.
            // Less the sideways scroll bar and spacing: content even a few
            // pixels taller than the room grows the panel, every frame.
            let bar = ui.spacing().scroll.bar_width + ui.spacing().item_spacing.y * 2.0 + 4.0;
            let height = (ui.available_height() - bar).max(40.0);
            egui::ScrollArea::horizontal()
                .id_salt("sql-result")
                .max_height(height)
                .show(ui, |ui| result_table(ui, result, height));
        }
    }
    // Keep the panel's height when the result is short or gone.
    ui.allocate_space(ui.available_size());
    run
}

/// «строк: 3 за 12 мс», «изменено строк: 2».
pub fn summary(result: &QueryResult) -> String {
    let time = format!("за {} мс", result.millis);
    match result.affected {
        Some(count) if result.columns.is_empty() => format!("изменено строк: {count} {time}"),
        _ if result.truncated => format!("показаны первые {ROW_LIMIT} строк {time}"),
        _ => format!("строк: {} {time}", result.rows.len()),
    }
}

/// `height`: what the panel has left. An unbounded table grew the bottom
/// panel with every row and covered the code.
fn result_table(ui: &mut egui::Ui, result: &QueryResult, height: f32) {
    let char_w = 7.5;
    let header = 20.0;
    let mut table = TableBuilder::new(ui)
        .striped(true)
        .resizable(true)
        .auto_shrink([false, false])
        .max_scroll_height((height - header - 6.0).max(36.0))
        // egui_extras asks 200 px by default, more than a low panel has.
        .min_scrolled_height(36.0);
    for (index, name) in result.columns.iter().enumerate() {
        // Wide enough for the header and the first rows, within limits.
        let longest = result
            .rows
            .iter()
            .take(200)
            .filter_map(|row| row.get(index).and_then(Option::as_ref))
            .map(|value| value.chars().count().min(CELL_CHARS))
            .chain([name.chars().count(), 4])
            .max()
            .unwrap_or(4);
        let width = (longest.min(40) as f32 * char_w + 16.0).max(48.0);
        table = table.column(Column::initial(width).at_least(32.0).clip(true));
    }
    table
        .header(20.0, |mut header| {
            for name in &result.columns {
                header.col(|ui| {
                    ui.label(RichText::new(name).strong().monospace());
                });
            }
        })
        .body(|body| {
            body.rows(18.0, result.rows.len(), |mut row| {
                let values = &result.rows[row.index()];
                for value in values {
                    row.col(|ui| match value {
                        None => {
                            ui.label(RichText::new("NULL").italics().color(DIM).monospace());
                        }
                        Some(text) => {
                            let line = text.lines().next().unwrap_or_default();
                            let shown: String = line.chars().take(CELL_CHARS).collect();
                            let cut = shown.len() < text.len();
                            let label = ui.label(
                                RichText::new(if cut { format!("{shown}…") } else { shown })
                                    .monospace(),
                            );
                            if cut {
                                label.on_hover_text(text);
                            }
                        }
                    });
                }
            });
        });
}

#[cfg(test)]
mod tests {
    use super::summary;
    use crate::db::QueryResult;

    #[test]
    fn summaries_say_rows_or_changes() {
        let rows = QueryResult {
            columns: vec!["id".into()],
            rows: vec![vec![Some("1".into())]],
            millis: 3,
            ..QueryResult::default()
        };
        assert_eq!(summary(&rows), "строк: 1 за 3 мс");
        let change = QueryResult {
            affected: Some(2),
            millis: 1,
            ..QueryResult::default()
        };
        assert_eq!(summary(&change), "изменено строк: 2 за 1 мс");
    }
}
