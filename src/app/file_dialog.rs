//! Dialogs for the tree's file operations: New File / New Folder, Rename,
//! and Delete. They only collect the answer; the window does the work and
//! puts any error back into the dialog.

use std::path::{Path, PathBuf};

use egui::text::{CCursor, CCursorRange};
use egui::{Color32, Key, Modifiers, RichText};

use crate::fs::{pretty_path, relative_path};

pub enum FileDialog {
    Create {
        /// Folder the new item goes into.
        dir: PathBuf,
        folder: bool,
        name: String,
        error: Option<String>,
        fresh: bool,
    },
    Rename {
        path: PathBuf,
        name: String,
        error: Option<String>,
        fresh: bool,
    },
    Delete {
        path: PathBuf,
        /// Open tabs inside `path` that will close.
        open_tabs: usize,
        /// Of those, tabs with unsaved edits that will be lost.
        dirty_tabs: usize,
    },
}

impl FileDialog {
    pub fn create(dir: PathBuf, folder: bool) -> Self {
        Self::Create {
            dir,
            folder,
            name: String::new(),
            error: None,
            fresh: true,
        }
    }

    pub fn rename(path: PathBuf) -> Self {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self::Rename {
            path,
            name,
            error: None,
            fresh: true,
        }
    }

    /// Shows `message` under the name field; the dialog stays open.
    pub fn set_error(&mut self, message: String) {
        match self {
            Self::Create { error, .. } | Self::Rename { error, .. } => *error = Some(message),
            Self::Delete { .. } => {}
        }
    }
}

#[derive(PartialEq, Eq)]
pub enum DialogResult {
    None,
    Confirm,
    Cancel,
}

/// Draws the dialog. Enter confirms and Esc cancels, as in PhpStorm.
pub fn show_file_dialog(ctx: &egui::Context, dialog: &mut FileDialog, root: &Path) -> DialogResult {
    let mut result = DialogResult::None;
    if ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
        return DialogResult::Cancel;
    }
    let title = match dialog {
        FileDialog::Create { folder: false, .. } => "Новый файл",
        FileDialog::Create { folder: true, .. } => "Новая папка",
        FileDialog::Rename { .. } => "Переименовать",
        FileDialog::Delete { .. } => "Удалить",
    };
    egui::Window::new(title)
        .id(egui::Id::new("file-dialog"))
        .collapsible(false)
        .resizable(false)
        .fixed_size([440.0, 0.0])
        .anchor(egui::Align2::CENTER_CENTER, [0.0, -80.0])
        .show(ctx, |ui| {
            match dialog {
                FileDialog::Create {
                    dir,
                    folder,
                    name,
                    error,
                    fresh,
                } => {
                    let place = relative_path(root, dir)
                        .filter(|relative| !relative.is_empty())
                        .unwrap_or_else(|| "корень проекта".to_string());
                    ui.label(RichText::new(format!("В папке: {place}")).color(Color32::GRAY));
                    let hint = if *folder {
                        "Имя папки, можно app/models"
                    } else {
                        "Имя файла, можно app/models/user.py"
                    };
                    if name_field(ui, name, hint, fresh, 0) {
                        result = DialogResult::Confirm;
                    }
                    show_error(ui, error);
                }
                FileDialog::Rename {
                    path,
                    name,
                    error,
                    fresh,
                } => {
                    ui.label(
                        RichText::new(format!("Переименовать {}", pretty_path(path)))
                            .color(Color32::GRAY),
                    );
                    // Select the name without its extension, so typing keeps `.py`.
                    let stem = name.rfind('.').filter(|&dot| dot > 0).unwrap_or(name.len());
                    let stem_chars = name[..stem].chars().count();
                    if name_field(ui, name, "Новое имя", fresh, stem_chars) {
                        result = DialogResult::Confirm;
                    }
                    show_error(ui, error);
                }
                FileDialog::Delete {
                    path,
                    open_tabs,
                    dirty_tabs,
                } => {
                    let what = if path.is_dir() {
                        "папку"
                    } else {
                        "файл"
                    };
                    let shown = relative_path(root, path).unwrap_or_else(|| pretty_path(path));
                    ui.label(format!("Переместить {what} «{shown}» в корзину?"));
                    if *open_tabs > 0 {
                        ui.label(
                            RichText::new(format!("Закроется открытых вкладок: {open_tabs}."))
                                .color(Color32::GRAY),
                        );
                    }
                    if *dirty_tabs > 0 {
                        ui.label(
                            RichText::new(format!(
                                "Несохранённые изменения будут потеряны (файлов: {dirty_tabs})."
                            ))
                            .color(Color32::from_rgb(235, 120, 90)),
                        );
                    }
                    if ui.input(|input| input.key_pressed(Key::Enter)) {
                        result = DialogResult::Confirm;
                    }
                }
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Отмена").clicked() {
                        result = DialogResult::Cancel;
                    }
                    let ok = if matches!(dialog, FileDialog::Delete { .. }) {
                        "В корзину"
                    } else {
                        "ОК"
                    };
                    if ui.button(ok).clicked() {
                        result = DialogResult::Confirm;
                    }
                });
            });
        });
    result
}

/// Single-line name field that keeps focus. On the first frame the first
/// `select` characters are selected (all of them when `select` is 0).
/// Returns `true` when Enter was pressed in it.
fn name_field(
    ui: &mut egui::Ui,
    name: &mut String,
    hint: &str,
    fresh: &mut bool,
    select: usize,
) -> bool {
    let id = egui::Id::new("file-dialog-name");
    let output = egui::TextEdit::singleline(name)
        .id(id)
        .hint_text(hint)
        .desired_width(f32::INFINITY)
        .show(ui);
    output.response.request_focus();
    if *fresh {
        *fresh = false;
        let end = if select == 0 {
            name.chars().count()
        } else {
            select
        };
        let mut state = output.state;
        state
            .cursor
            .set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(end))));
        state.store(ui.ctx(), id);
    }
    ui.input(|input| input.key_pressed(Key::Enter))
}

fn show_error(ui: &mut egui::Ui, error: &Option<String>) {
    if let Some(error) = error {
        ui.label(RichText::new(error).color(Color32::from_rgb(235, 100, 90)));
    }
}
