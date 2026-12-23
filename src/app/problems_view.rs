//! The «Ошибки» tab of the bottom panel: problems of every open file,
//! grouped by file, as in PhpStorm's Problems tool window. A click on a row
//! opens that file at the problem.

use egui::{Color32, RichText, ScrollArea, Sense, Vec2};

use super::editor_view::Severity;

/// One problem, ready to draw.
pub struct ProblemRow {
    /// Character index in the file's text, where the caret goes on click.
    pub at: usize,
    /// 1-based.
    pub line: usize,
    pub severity: Severity,
    pub message: String,
}

/// The problems of one open tab.
pub struct FileProblems {
    pub tab: usize,
    pub name: String,
    /// Folder shown dimmed after the name.
    pub folder: String,
    pub rows: Vec<ProblemRow>,
}

/// Errors and warnings across all files, for the tab title.
pub fn counts(files: &[FileProblems]) -> (usize, usize) {
    let rows = files.iter().flat_map(|file| &file.rows);
    let errors = rows
        .clone()
        .filter(|row| row.severity == Severity::Error)
        .count();
    let warnings = rows.filter(|row| row.severity == Severity::Warning).count();
    (errors, warnings)
}

/// Title of the tab: «Ошибки», with the count when there are any.
pub fn tab_title(files: &[FileProblems]) -> RichText {
    let (errors, warnings) = counts(files);
    match errors + warnings {
        0 => RichText::new("Ошибки"),
        total if errors > 0 => RichText::new(format!("Ошибки ({total})")).color(ERROR),
        total => RichText::new(format!("Ошибки ({total})")).color(WARNING),
    }
}

const ERROR: Color32 = Color32::from_rgb(235, 90, 90);
const WARNING: Color32 = Color32::from_rgb(230, 180, 70);
const DIM: Color32 = Color32::from_rgb(140, 140, 148);
const HOVER: Color32 = Color32::from_rgb(44, 46, 54);

/// Draws the list. Returns `(tab, character index)` of the clicked row.
pub fn show_problems(ui: &mut egui::Ui, files: &[FileProblems]) -> Option<(usize, usize)> {
    if files.iter().all(|file| file.rows.is_empty()) {
        ui.add_space(6.0);
        ui.label(RichText::new("В открытых файлах ошибок нет.").color(DIM));
        return None;
    }
    let mut picked = None;
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for file in files.iter().filter(|file| !file.rows.is_empty()) {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&file.name).strong());
                    if !file.folder.is_empty() {
                        ui.label(RichText::new(&file.folder).color(DIM));
                    }
                    ui.label(RichText::new(format!("{}", file.rows.len())).color(DIM));
                });
                for row in &file.rows {
                    if problem_row(ui, row) {
                        picked = Some((file.tab, row.at));
                    }
                }
                ui.add_space(4.0);
            }
        });
    picked
}

/// One clickable row: a colored dot, the message, the line number.
fn problem_row(ui: &mut egui::Ui, row: &ProblemRow) -> bool {
    let height = 20.0;
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    if response.hovered() {
        ui.painter().rect_filled(rect, 2.0, HOVER);
    }
    let color = match row.severity {
        Severity::Error => ERROR,
        Severity::Warning => WARNING,
        Severity::Hint => DIM,
    };
    let dot = rect.left_center() + Vec2::new(22.0, 0.0);
    ui.painter().circle_filled(dot, 4.0, color);
    // One line only: the full text is in the tooltip.
    let message = row.message.lines().next().unwrap_or_default();
    let font = egui::FontId::proportional(13.0);
    let text_pos = rect.left_center() + Vec2::new(34.0, 0.0);
    let line = format!("  :{}", row.line);
    let line_galley = ui.painter().layout_no_wrap(line, font.clone(), DIM);
    let room = (rect.right() - text_pos.x - line_galley.size().x - 8.0).max(20.0);
    let galley = ui.painter().layout(
        message.to_string(),
        font,
        Color32::from_rgb(208, 208, 214),
        f32::INFINITY,
    );
    let shown = if galley.size().x > room {
        ui.painter().layout_no_wrap(
            truncate(message, room, galley.size().x),
            egui::FontId::proportional(13.0),
            Color32::from_rgb(208, 208, 214),
        )
    } else {
        galley
    };
    let text_width = shown.size().x;
    ui.painter().galley(
        text_pos - Vec2::new(0.0, shown.size().y / 2.0),
        shown,
        Color32::WHITE,
    );
    let line_pos = text_pos + Vec2::new(text_width, -line_galley.size().y / 2.0);
    ui.painter().galley(line_pos, line_galley, DIM);
    response
        .on_hover_text(&row.message)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

/// Cuts `text` to about `room` points wide, by its share of `full` width.
fn truncate(text: &str, room: f32, full: f32) -> String {
    let keep = ((text.chars().count() as f32) * room / full).floor() as usize;
    let mut cut: String = text.chars().take(keep.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

#[cfg(test)]
mod tests {
    use super::{counts, truncate, FileProblems, ProblemRow};
    use crate::app::editor_view::Severity;

    fn row(severity: Severity) -> ProblemRow {
        ProblemRow {
            at: 0,
            line: 1,
            severity,
            message: "m".into(),
        }
    }

    #[test]
    fn counts_errors_and_warnings_but_not_hints() {
        let files = vec![FileProblems {
            tab: 0,
            name: "a.php".into(),
            folder: String::new(),
            rows: vec![
                row(Severity::Error),
                row(Severity::Warning),
                row(Severity::Warning),
                row(Severity::Hint),
            ],
        }];
        assert_eq!(counts(&files), (1, 2));
    }

    #[test]
    fn long_messages_end_with_an_ellipsis() {
        let cut = truncate("abcdefghij", 50.0, 100.0);
        assert_eq!(cut, "abcd…");
    }
}
