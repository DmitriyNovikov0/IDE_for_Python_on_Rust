//! The «Использования» tab of the bottom panel: the places a language
//! server found for Ctrl+click or Alt+F7, grouped by file, each with the
//! text of its line. A click opens the place.

use std::path::PathBuf;

use egui::{Color32, RichText, ScrollArea, Sense, Vec2};

use crate::lsp::Encoding;

/// One place, with what is needed to jump there.
pub struct UsageRow {
    /// LSP position of the start: (line, character).
    pub position: (u32, u32),
    /// The line's text, trimmed; shown after the line number.
    pub preview: String,
}

pub struct UsageFile {
    pub path: PathBuf,
    pub name: String,
    pub folder: String,
    pub rows: Vec<UsageRow>,
}

/// The last list, and how its positions are counted.
pub struct Usages {
    /// «Использования «total»» or «Объявления «User»».
    pub title: String,
    pub encoding: Encoding,
    pub files: Vec<UsageFile>,
}

impl Usages {
    pub fn count(&self) -> usize {
        self.files.iter().map(|file| file.rows.len()).sum()
    }
}

const DIM: Color32 = Color32::from_rgb(140, 140, 148);
const HOVER: Color32 = Color32::from_rgb(44, 46, 54);
const TEXT: Color32 = Color32::from_rgb(208, 208, 214);

/// Draws the list. Returns the place that was clicked.
pub fn show_usages(ui: &mut egui::Ui, usages: &Usages) -> Option<(PathBuf, (u32, u32))> {
    let mut picked = None;
    ui.label(RichText::new(&usages.title).strong());
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for file in &usages.files {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&file.name).strong());
                    if !file.folder.is_empty() {
                        ui.label(RichText::new(&file.folder).color(DIM));
                    }
                    ui.label(RichText::new(file.rows.len().to_string()).color(DIM));
                });
                for row in &file.rows {
                    if usage_row(ui, row) {
                        picked = Some((file.path.clone(), row.position));
                    }
                }
                ui.add_space(4.0);
            }
        });
    picked
}

fn usage_row(ui: &mut egui::Ui, row: &UsageRow) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 20.0), Sense::click());
    if response.hovered() {
        ui.painter().rect_filled(rect, 2.0, HOVER);
    }
    let mono = egui::FontId::monospace(13.0);
    let number =
        ui.painter()
            .layout_no_wrap(format!("{:>5}", row.position.0 + 1), mono.clone(), DIM);
    let number_width = number.size().x;
    let top = rect.center().y - number.size().y / 2.0;
    ui.painter()
        .galley(egui::pos2(rect.left() + 14.0, top), number, DIM);
    let room = rect.width() - number_width - 34.0;
    let max_chars = (room / 8.0).max(10.0) as usize;
    let preview: String = if row.preview.chars().count() > max_chars {
        let mut cut: String = row.preview.chars().take(max_chars - 1).collect();
        cut.push('…');
        cut
    } else {
        row.preview.clone()
    };
    let text = ui.painter().layout_no_wrap(preview, mono, TEXT);
    ui.painter().galley(
        egui::pos2(rect.left() + 24.0 + number_width, top),
        text,
        TEXT,
    );
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}
