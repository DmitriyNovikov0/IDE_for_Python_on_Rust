use std::path::{Path, PathBuf};

use egui::{Color32, FontId, Rect, ScrollArea, Sense, Vec2};

use super::icons::{self, ICON_SIZE};
use crate::fs::{pretty_path, FileTree, Node};
use crate::git::GitStatus;

/// Row height and indent per nesting level, close to PhpStorm's project view.
const ROW_HEIGHT: f32 = 22.0;
const INDENT: f32 = 16.0;
const CHEVRON_WIDTH: f32 = 14.0;

const TEXT: Color32 = Color32::from_rgb(208, 208, 214);
const DIM_TEXT: Color32 = Color32::from_rgb(140, 140, 148);
const HOVER: Color32 = Color32::from_rgb(44, 46, 54);
const SELECTED: Color32 = Color32::from_rgb(38, 62, 99);

/// What the tree wants the shell to do after this frame.
///
/// An enum is one request. The `PathBuf` is cloned so the tree borrow
/// can end before the shell opens that path.
#[derive(Clone, Debug)]
pub enum TreeAction {
    OpenFile(PathBuf),
    SearchFolder(PathBuf),
    /// New file in this folder.
    NewFile(PathBuf),
    /// New folder in this folder.
    NewFolder(PathBuf),
    Rename(PathBuf),
    Delete(PathBuf),
    CopyPath(PathBuf),
    CopyRelativePath(PathBuf),
    Reveal(PathBuf),
}

/// Which rows of the context menu make sense for a row.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuFor {
    Root,
    Folder,
    File,
}

/// What one row shows. Folders get a chevron; files leave that slot empty.
enum RowKind<'a> {
    Folder { open: bool, excluded: bool },
    File { name: &'a str },
}

/// Click results collected while the rows are drawn.
#[derive(Default)]
struct Clicks {
    opened: Option<PathBuf>,
    toggle: Option<PathBuf>,
    /// A context-menu row picked this frame.
    menu: Option<TreeAction>,
}

/// Draws the folder. Returns a click the shell should handle, if any.
///
/// `tree` is mutated only to expand a row. `active` is the file in the
/// focused tab; its row is highlighted. A click on a folder row toggles it,
/// a click on a file opens it, and a right click on a folder offers a search.
pub fn show_tree(
    ui: &mut egui::Ui,
    tree: &mut FileTree,
    active: Option<&Path>,
    git: Option<&GitStatus>,
) -> Option<TreeAction> {
    let mut clicks = Clicks::default();
    let root = tree.root().to_path_buf();
    let root_name = root
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| root.display().to_string());
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let response = row(
                ui,
                0,
                RowKind::Folder {
                    open: true,
                    excluded: false,
                },
                &root_name,
                Some(&pretty_path(&root)),
                false,
                None,
            );
            context_menu(&response, &root, MenuFor::Root, &mut clicks.menu);
            if tree.children().is_empty() {
                empty_row(ui, 1, "This folder is empty.");
            }
            show_nodes(ui, tree.children_mut(), 1, active, git, &mut clicks);
        });
    if let Some(path) = clicks.toggle {
        if let Err(err) = tree.toggle(&path) {
            ui.colored_label(Color32::LIGHT_RED, err.to_string());
        }
    }
    if let Some(action) = clicks.menu {
        return Some(action);
    }
    clicks.opened.map(TreeAction::OpenFile)
}

fn show_nodes(
    ui: &mut egui::Ui,
    nodes: &mut [Node],
    depth: usize,
    active: Option<&Path>,
    git: Option<&GitStatus>,
    clicks: &mut Clicks,
) {
    for node in nodes {
        if node.is_dir() {
            let kind = RowKind::Folder {
                open: node.is_open(),
                excluded: node.is_skipped(),
            };
            let color = git.and_then(|git| git.change_of(node.path()));
            let response = row(ui, depth, kind, node.name(), None, false, color);
            if response.clicked() {
                clicks.toggle = Some(node.path().to_path_buf());
            }
            context_menu(&response, node.path(), MenuFor::Folder, &mut clicks.menu);
        } else {
            let selected = active == Some(node.path());
            let kind = RowKind::File { name: node.name() };
            let color = git.and_then(|git| git.change_of(node.path()));
            let response = row(ui, depth, kind, node.name(), None, selected, color);
            if response.clicked() {
                clicks.opened = Some(node.path().to_path_buf());
            }
            context_menu(&response, node.path(), MenuFor::File, &mut clicks.menu);
        }
        if let Some(err) = node.error() {
            ui.colored_label(Color32::from_rgb(240, 120, 120), err);
        }
        if node.is_open() && !node.is_skipped() {
            if node.children().is_empty() && node.error().is_none() {
                empty_row(ui, depth + 1, "empty");
            }
            show_nodes(ui, node.children_mut(), depth + 1, active, git, clicks);
        }
    }
}

/// One full-width row: indent, chevron, icon, name, and an optional dim note.
///
/// The whole row is the click target, as in PhpStorm, not just the text.
fn row(
    ui: &mut egui::Ui,
    depth: usize,
    kind: RowKind<'_>,
    name: &str,
    note: Option<&str>,
    selected: bool,
    change: Option<crate::git::Change>,
) -> egui::Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, ROW_HEIGHT), Sense::click());
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let painter = ui.painter_at(rect);
    if selected {
        painter.rect_filled(rect, 3.0, SELECTED);
    } else if response.hovered() {
        painter.rect_filled(rect, 3.0, HOVER);
    }

    let mut x = rect.left() + 4.0 + depth as f32 * INDENT;
    let mid = rect.center().y;
    let slot = |x: f32, w: f32| {
        Rect::from_min_size(
            egui::pos2(x, mid - ICON_SIZE / 2.0),
            Vec2::new(w, ICON_SIZE),
        )
    };

    let text_color = match kind {
        RowKind::Folder { open, excluded } => {
            icons::chevron(&painter, slot(x, CHEVRON_WIDTH), open, DIM_TEXT);
            x += CHEVRON_WIDTH;
            icons::folder(&painter, slot(x, ICON_SIZE), open, excluded);
            if excluded {
                DIM_TEXT
            } else {
                TEXT
            }
        }
        RowKind::File { name } => {
            x += CHEVRON_WIDTH;
            icons::file(&painter, slot(x, ICON_SIZE), name);
            TEXT
        }
    };
    x += ICON_SIZE + 6.0;
    // Git colors the name: changed, new, ignored.
    let text_color = change.map_or(text_color, crate::git::Change::color);

    let font = FontId::proportional(13.5);
    let name_rect = painter.text(
        egui::pos2(x, mid),
        egui::Align2::LEFT_CENTER,
        name,
        font.clone(),
        text_color,
    );
    if let Some(note) = note {
        painter.text(
            egui::pos2(name_rect.right() + 8.0, mid),
            egui::Align2::LEFT_CENTER,
            note,
            FontId::proportional(12.0),
            DIM_TEXT,
        );
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

/// Grey placeholder row under an empty folder.
fn empty_row(ui: &mut egui::Ui, depth: usize, text: &str) {
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_HEIGHT), Sense::hover());
    let x = rect.left() + 4.0 + depth as f32 * INDENT + CHEVRON_WIDTH;
    ui.painter_at(rect).text(
        egui::pos2(x, rect.center().y),
        egui::Align2::LEFT_CENTER,
        text,
        FontId::proportional(12.5),
        DIM_TEXT,
    );
}

/// Right-click menu, as in PhpStorm's project view. The root has no
/// Rename or Delete; a file has no New or Search (they act on folders).
fn context_menu(
    response: &egui::Response,
    path: &Path,
    kind: MenuFor,
    picked: &mut Option<TreeAction>,
) {
    response.context_menu(|ui| {
        ui.set_min_width(220.0);
        let mut pick = |ui: &mut egui::Ui, label: &str, action: TreeAction| {
            if ui.button(label).clicked() {
                *picked = Some(action);
                ui.close_menu();
            }
        };
        let path = path.to_path_buf();
        if kind != MenuFor::File {
            pick(ui, "Создать файл…", TreeAction::NewFile(path.clone()));
            pick(ui, "Создать папку…", TreeAction::NewFolder(path.clone()));
            ui.separator();
        }
        if kind != MenuFor::Root {
            pick(ui, "Переименовать…", TreeAction::Rename(path.clone()));
            pick(ui, "Удалить…", TreeAction::Delete(path.clone()));
            ui.separator();
        }
        pick(ui, "Копировать путь", TreeAction::CopyPath(path.clone()));
        if kind != MenuFor::Root {
            pick(
                ui,
                "Копировать относительный путь",
                TreeAction::CopyRelativePath(path.clone()),
            );
        }
        pick(
            ui,
            "Показать в проводнике",
            TreeAction::Reveal(path.clone()),
        );
        if kind != MenuFor::File {
            ui.separator();
            pick(ui, "Искать в папке", TreeAction::SearchFolder(path));
        }
    });
}
