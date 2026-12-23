//! Native open dialogs. `rfd` asks Windows for the Explorer picker.

use std::path::{Path, PathBuf};

/// Blocks on the folder picker. `None` means Cancel.
///
/// `FileDialog` is owned: `set_title` takes `self` and returns the builder,
/// so each setting is chained with `.` instead of mutating a field.
pub fn pick_folder(parent: &eframe::Frame, start: Option<&Path>) -> Option<PathBuf> {
    dialog(parent, "Открыть папку", start).pick_folder()
}

/// Blocks on the file picker. `None` means Cancel.
///
/// The `Option` owns the chosen path. After this returns, the caller can
/// open that path without borrowing the dialog or the window.
pub fn pick_file(parent: &eframe::Frame, start: Option<&Path>) -> Option<PathBuf> {
    dialog(parent, "Открыть", start).pick_file()
}

fn dialog(parent: &eframe::Frame, title: &str, start: Option<&Path>) -> rfd::FileDialog {
    let dialog = rfd::FileDialog::new().set_parent(parent).set_title(title);
    match start {
        Some(start) => dialog.set_directory(start),
        None => dialog,
    }
}

/// Blocks on the save picker for a PNG picture. `None` means Cancel.
pub fn save_png(parent: &eframe::Frame, start: Option<&Path>, name: &str) -> Option<PathBuf> {
    dialog(parent, "Сохранить график", start)
        .set_file_name(name)
        .add_filter("PNG", &["png"])
        .save_file()
}
