//! Folder search window: query, hit list, and an editable slice of the match.

use std::path::{Path, PathBuf};

use egui::{Color32, RichText, ScrollArea, Vec2};

use crate::editor::{Buffer, Folding};
use crate::fs::{
    context_around, first_match, line_of, match_ranges, pretty_path, FileHit, CONTEXT_LINES,
};
use crate::git::diff::Marks;
use crate::text::LineEnding;

use super::commands::{Command, Keymap};
use super::editor_view::show_editor;

/// What the search window wants the shell to do after this frame.
///
/// An enum is a single request. `Open` carries its own `PathBuf`, so the
/// window borrow can end before the shell loads that file.
#[derive(Clone, Debug)]
pub enum SearchAction {
    None,
    Find,
    Save,
    Select(usize),
    Open(PathBuf),
    Close,
    /// Replace every hit in every listed file (after the user confirmed).
    ReplaceAll,
}

/// Full file text with the edited snippet written back in.
#[derive(Clone, Debug)]
pub struct PreviewSave {
    pub path: PathBuf,
    pub text: String,
    pub ending: LineEnding,
}

/// One open «Искать в папке» window.
pub struct FolderSearch {
    folder: PathBuf,
    query: String,
    apply_changes: bool,
    hits: Vec<FileHit>,
    selected: Option<usize>,
    preview: Option<Preview>,
    message: String,
    open: bool,
    focus_query: bool,
    /// Pinned, as in PhpStorm: stays open after a file is opened from it
    /// and when another window takes the focus.
    pub pinned: bool,
    /// The window had the focus once: losing it after that closes an
    /// unpinned window, but not before it ever got it.
    had_focus: bool,
    /// Ctrl+Shift+R: show the replacement field and «Заменить все».
    replace_mode: bool,
    replacement: String,
    /// «Заменить все» was pressed; the window asks before it writes.
    confirming: bool,
}

struct Preview {
    path: PathBuf,
    /// Whole file the snippet was cut from. The editor only holds the slice.
    full: String,
    /// Line ending of the file on disk, kept on save.
    ending: LineEnding,
    /// Character range of `full` that `buffer` is showing.
    start: usize,
    end: usize,
    buffer: Buffer,
    folding: Folding,
    line: usize,
}

impl FolderSearch {
    /// A new window for `folder`. The checkbox starts checked.
    ///
    /// `folder` moves in here. The caller no longer owns that `PathBuf`.
    pub fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            query: String::new(),
            apply_changes: true,
            hits: Vec::new(),
            selected: None,
            preview: None,
            message: "Введите текст и нажмите «Искать».".to_string(),
            open: true,
            focus_query: true,
            pinned: false,
            had_focus: false,
            replace_mode: false,
            replacement: String::new(),
            confirming: false,
        }
    }

    /// Shows or hides the Replace row and puts the caret in the query.
    pub fn set_replace_mode(&mut self, on: bool) {
        self.replace_mode = on;
        self.confirming = false;
        self.focus_query = true;
    }

    pub fn replacement(&self) -> &str {
        &self.replacement
    }

    /// Every file in the hit list.
    pub fn hit_paths(&self) -> Vec<PathBuf> {
        self.hits.iter().map(|hit| hit.path.clone()).collect()
    }

    /// Replaces the status line under the query.
    pub fn set_message(&mut self, message: impl Into<String>) {
        self.message = message.into();
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    /// `true` when leaving this file should write the snippet back.
    pub fn apply_changes(&self) -> bool {
        self.apply_changes
    }

    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    pub fn hit_index(&self, path: &Path) -> Option<usize> {
        self.hits.iter().position(|hit| hit.path == path)
    }

    pub fn hit_path(&self, index: usize) -> Option<&Path> {
        self.hits.get(index).map(|hit| hit.path.as_path())
    }

    /// The edited file, or `None` when the snippet was not changed.
    ///
    /// This clones the text. The preview stays dirty until `note_saved`.
    pub fn pending_save(&self) -> Option<PreviewSave> {
        let preview = self.preview.as_ref()?;
        if !preview.buffer.is_dirty() {
            return None;
        }
        let edited = preview.buffer.text();
        let text = crate::fs::splice_chars(&preview.full, preview.start, preview.end, &edited);
        Some(PreviewSave {
            path: preview.path.clone(),
            text,
            ending: preview.ending,
        })
    }

    /// Marks the snippet clean after the shell wrote `full` to disk.
    pub fn note_saved(&mut self, full: &str) {
        let Some(preview) = self.preview.as_mut() else {
            return;
        };
        let edited_len = preview.buffer.text().chars().count();
        preview.end = preview.start + edited_len;
        preview.full = full.to_string();
        preview.buffer.mark_saved();
    }

    pub fn clear_hits(&mut self, message: impl Into<String>) {
        self.hits.clear();
        self.selected = None;
        self.preview = None;
        self.message = message.into();
    }

    pub fn set_hits(&mut self, hits: Vec<FileHit>, message: impl Into<String>) {
        self.hits = hits;
        self.selected = None;
        self.preview = None;
        self.message = message.into();
    }

    /// Loads a snippet of `full` around the first match of the current query.
    ///
    /// `full` is copied into the preview. The editor buffer owns only the
    /// slice, so a save must splice that slice back into the file.
    pub fn show_hit(&mut self, index: usize, full: String, ending: LineEnding) {
        let Some(hit) = self.hits.get(index) else {
            return;
        };
        let path = hit.path.clone();
        let fallback = hit.first;
        let at = first_match(&full, &self.query).unwrap_or(fallback.min(full.chars().count()));
        let (snippet, start, end) = context_around(&full, at, CONTEXT_LINES);
        let mut buffer = Buffer::open(path.clone(), snippet);
        buffer.set_cursor(at.saturating_sub(start), false);
        let line = line_of(&full, at);
        self.preview = Some(Preview {
            path,
            full,
            ending,
            start,
            end,
            buffer,
            folding: Folding::default(),
            line,
        });
        self.selected = Some(index);
    }
}

/// Draws the search in a window of its own: it can be moved outside the
/// IDE, onto another monitor. Where the system cannot open a second window,
/// it is drawn inside the IDE instead.
///
/// `search` is borrowed for this frame only. The returned `SearchAction`
/// is plain data the shell can run after the borrow ends.
pub fn show_search(
    ctx: &egui::Context,
    search: &mut FolderSearch,
    keymap: &Keymap,
) -> SearchAction {
    // The pin is remembered between searches and runs of the IDE.
    let pin_id = egui::Id::new("folder-search-pinned");
    search.pinned = ctx.data_mut(|data| *data.get_persisted_mut_or_default::<bool>(pin_id));
    let pinned_before = search.pinned;
    let mut action = SearchAction::None;
    let title = if search.replace_mode {
        "Заменить в файлах"
    } else {
        "Искать в папке"
    };
    let viewport = egui::ViewportId::from_hash_of("folder-search-viewport");
    let level = if search.pinned {
        egui::WindowLevel::AlwaysOnTop
    } else {
        egui::WindowLevel::Normal
    };
    let builder = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size([820.0, 620.0])
        .with_min_inner_size([480.0, 320.0])
        .with_window_level(level);
    ctx.show_viewport_immediate(viewport, builder, |ctx, class| {
        if class == egui::ViewportClass::Embedded {
            let mut open = true;
            egui::Window::new(title)
                .id(egui::Id::new("folder-search"))
                .open(&mut open)
                .resizable(true)
                .collapsible(false)
                .default_width(680.0)
                .min_width(460.0)
                .show(ctx, |ui| action = show_search_ui(ui, search, keymap));
            if !open {
                action = SearchAction::Close;
            }
            return;
        }
        egui::CentralPanel::default().show(ctx, |ui| action = show_search_ui(ui, search, keymap));
        let (close, focused) =
            ctx.input(|input| (input.viewport().close_requested(), input.viewport().focused));
        if close {
            action = SearchAction::Close;
        }
        // Unpinned, it goes away like PhpStorm's when another window —
        // the editor — is clicked.
        match focused {
            Some(true) => search.had_focus = true,
            Some(false) if search.had_focus && !search.pinned => {
                if matches!(action, SearchAction::None) {
                    action = SearchAction::Close;
                }
            }
            _ => {}
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            && !search.confirming
        {
            action = SearchAction::Close;
        }
    });
    if search.pinned != pinned_before {
        ctx.data_mut(|data| data.insert_persisted(pin_id, search.pinned));
    }
    action
}

/// PhpStorm's pin: an outline when off, filled and blue when on.
fn pin_button(ui: &mut egui::Ui, pinned: &mut bool) {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(22.0), egui::Sense::click());
    let response = response.on_hover_text(if *pinned {
        "Окно закреплено: остаётся открытым и поверх IDE. Щелчок — открепить"
    } else {
        "Закрепить окно: не закрывать после перехода к файлу и при щелчке в редакторе"
    });
    if response.clicked() {
        *pinned = !*pinned;
    }
    let painter = ui.painter();
    if response.hovered() || *pinned {
        let fill = if *pinned {
            Color32::from_rgb(45, 70, 110)
        } else {
            Color32::from_rgb(60, 62, 70)
        };
        painter.rect_filled(rect, 4.0, fill);
    }
    let color = if *pinned {
        Color32::from_rgb(140, 190, 255)
    } else {
        Color32::from_rgb(170, 172, 182)
    };
    let stroke = egui::Stroke::new(1.4_f32, color);
    let c = rect.center();
    // The head: a short wide bar on a narrower body, then the needle.
    let head = egui::Rect::from_center_size(c + Vec2::new(0.0, -5.0), Vec2::new(8.0, 3.0));
    let body = egui::Rect::from_min_max(
        egui::pos2(c.x - 2.5, head.max.y),
        egui::pos2(c.x + 2.5, c.y + 1.5),
    );
    let base = egui::Rect::from_center_size(egui::pos2(c.x, c.y + 2.5), Vec2::new(10.0, 2.0));
    if *pinned {
        painter.rect_filled(head, 1.0, color);
        painter.rect_filled(body, 0.0, color);
        painter.rect_filled(base, 1.0, color);
    } else {
        painter.rect_stroke(head, 1.0, stroke);
        painter.rect_stroke(body, 0.0, stroke);
        painter.rect_stroke(base, 1.0, stroke);
    }
    painter.line_segment(
        [egui::pos2(c.x, base.max.y), egui::pos2(c.x, c.y + 8.5)],
        stroke,
    );
}

/// The replacement field, «Заменить все», and its confirmation line.
///
/// The button is live only once there are hits for the current query, so
/// the count in the question is the count that will be replaced.
fn replace_row(ui: &mut egui::Ui, search: &mut FolderSearch) -> Option<SearchAction> {
    let total: usize = search.hits.iter().map(|hit| hit.count).sum();
    let files = search.hits.len();
    let mut action = None;
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut search.replacement)
                .desired_width(260.0)
                .hint_text("Заменить на"),
        );
        let ready = total > 0 && !search.confirming;
        if ui
            .add_enabled(ready, egui::Button::new("Заменить все"))
            .on_disabled_hover_text("Сначала найдите совпадения")
            .clicked()
        {
            search.confirming = true;
        }
    });
    if search.confirming {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!(
                    "Заменить {total} вхожд. в файлах: {files}? Открытые файлы изменятся в редакторе, остальные — на диске."
                ))
                .color(Color32::from_rgb(235, 190, 110)),
            );
        });
        ui.horizontal(|ui| {
            if ui.button("Заменить").clicked() {
                search.confirming = false;
                action = Some(SearchAction::ReplaceAll);
            }
            if ui.button("Отмена").clicked() {
                search.confirming = false;
            }
        });
    }
    action
}

fn show_search_ui(ui: &mut egui::Ui, search: &mut FolderSearch, keymap: &Keymap) -> SearchAction {
    let mut action = SearchAction::None;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(pretty_path(&search.folder)).color(Color32::from_rgb(180, 180, 186)),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            pin_button(ui, &mut search.pinned);
        });
    });
    ui.horizontal(|ui| {
        let edit = ui.add(
            egui::TextEdit::singleline(&mut search.query)
                .desired_width(260.0)
                .hint_text("Текст в файлах"),
        );
        if search.focus_query {
            edit.request_focus();
            search.focus_query = false;
        }
        let pressed = ui.button("Искать").clicked();
        let enter = edit.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        if pressed || enter {
            action = SearchAction::Find;
        }
        ui.checkbox(&mut search.apply_changes, "Применить изменения");
    });
    if search.replace_mode {
        if let Some(replace) = replace_row(ui, search) {
            action = replace;
        }
    }
    ui.label(RichText::new(&search.message).color(Color32::from_rgb(160, 160, 170)));
    ui.separator();

    let list_h = 160.0_f32.min(ui.available_height().max(80.0));
    ScrollArea::vertical()
        .id_salt("search-hits")
        .max_height(list_h)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if search.hits.is_empty() {
                ui.label("Список пуст.");
                return;
            }
            for (index, hit) in search.hits.iter().enumerate() {
                let rel = hit
                    .path
                    .strip_prefix(&search.folder)
                    .unwrap_or(hit.path.as_path());
                let label = format!("{}  ({})", rel.display(), hit.count);
                let response = ui.selectable_label(search.selected == Some(index), label);
                if response.double_clicked() {
                    action = SearchAction::Open(hit.path.clone());
                } else if response.clicked() && search.selected != Some(index) {
                    action = SearchAction::Select(index);
                }
            }
        });

    ui.separator();
    let rest = ui.available_height().clamp(180.0, 320.0);
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), rest),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            // Clone first. The preview borrow below needs `search` to itself.
            let query = search.query.clone();
            if let Some(preview) = search.preview.as_mut() {
                let name = preview
                    .path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| preview.path.display().to_string());
                ui.label(
                    RichText::new(format!("{name}  —  строка {}    Ctrl+S", preview.line))
                        .color(Color32::from_rgb(200, 200, 210)),
                );
                let marks = match_ranges(preview.buffer.text_ref(), &query);
                egui::Frame::none()
                    .fill(Color32::from_rgb(30, 30, 34))
                    .inner_margin(4.0)
                    .show(ui, |ui| {
                        let editor_action = show_editor(
                            ui,
                            &mut preview.buffer,
                            &[],
                            &[],
                            &marks,
                            keymap,
                            &mut preview.folding,
                            &Marks::default(),
                        );
                        if editor_action == Some(Command::Save) {
                            action = SearchAction::Save;
                        }
                    });
            } else {
                ui.label("Выберите файл — здесь будет фрагмент с совпадением.");
            }
        },
    );
    action
}
