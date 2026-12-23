//! Side-by-side changes of one file: the last commit on the left, the
//! text now on the right, as PhpStorm's diff viewer. Both columns scroll
//! together; F7 and Shift+F7 (or the arrows) jump between changes.

use std::path::{Path, PathBuf};

use egui::{Color32, FontId, Pos2, Rect, RichText, Sense, Vec2};

use crate::git::diff::line_marks;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    Same,
    /// Both sides have a line, and they differ.
    Changed,
    /// Only the left side: the line was deleted.
    Removed,
    /// Only the right side: the line was added.
    Added,
}

/// One row: a line of each side (number, text), either may be missing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub left: Option<(usize, String)>,
    pub right: Option<(usize, String)>,
    pub kind: RowKind,
}

/// Lines of `old` and `new` side by side, changed parts aligned. Also
/// the first row of every change, for the jumps.
pub fn build_rows(old: &str, new: &str) -> (Vec<Row>, Vec<usize>) {
    let (old_lines, new_lines) = (text_lines(old), text_lines(new));
    let marks = match (old_lines.is_empty(), new_lines.is_empty()) {
        // One whole side added or removed: a single change.
        (true, _) | (_, true) => crate::git::diff::Marks {
            hunks: vec![crate::git::diff::Hunk {
                old: 0..old_lines.len(),
                new: 0..new_lines.len(),
                old_text: old.to_string(),
            }],
            ..Default::default()
        },
        _ => line_marks(old, new),
    };
    let mut rows = Vec::with_capacity(new_lines.len().max(old_lines.len()));
    let mut starts = Vec::new();
    let (mut i, mut j) = (0, 0);
    let same = |rows: &mut Vec<Row>, i: usize, j: usize| {
        rows.push(Row {
            left: Some((i + 1, old_lines[i].to_string())),
            right: Some((j + 1, new_lines[j].to_string())),
            kind: RowKind::Same,
        });
    };
    for hunk in &marks.hunks {
        while i < hunk.old.start && j < hunk.new.start {
            same(&mut rows, i, j);
            i += 1;
            j += 1;
        }
        starts.push(rows.len());
        let (removed, added) = (hunk.old.len(), hunk.new.len());
        for k in 0..removed.max(added) {
            let left = (k < removed).then(|| {
                (
                    hunk.old.start + k + 1,
                    old_lines[hunk.old.start + k].to_string(),
                )
            });
            let right = (k < added).then(|| {
                (
                    hunk.new.start + k + 1,
                    new_lines[hunk.new.start + k].to_string(),
                )
            });
            let kind = match (&left, &right) {
                (Some(_), Some(_)) => RowKind::Changed,
                (Some(_), None) => RowKind::Removed,
                _ => RowKind::Added,
            };
            rows.push(Row { left, right, kind });
        }
        i = hunk.old.end;
        j = hunk.new.end;
    }
    while i < old_lines.len() && j < new_lines.len() {
        same(&mut rows, i, j);
        i += 1;
        j += 1;
    }
    (rows, starts)
}

// No text is no lines (not one empty line): a new file has nothing on the
// left, a deleted one nothing on the right.
fn text_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        Vec::new()
    } else {
        text.split('\n').collect()
    }
}

/// An open diff.
pub struct DiffView {
    pub path: PathBuf,
    title: String,
    rows: Vec<Row>,
    /// First row of each change.
    starts: Vec<usize>,
    /// The change shown last by a jump.
    current: Option<usize>,
    /// Why a side is empty: the file is new, or deleted.
    notes: [Option<&'static str>; 2],
    /// The column titles: the last commit and now, or a commit's parent
    /// and the commit.
    sides: [String; 2],
    /// Width of the longest line of each side, for its horizontal scroll.
    widths: [f32; 2],
    /// Scroll both sides together.
    sync: bool,
    /// Where each side was scrolled to in the last frame.
    offsets: [Vec2; 2],
    /// Offsets to set on the next frame (a jump, or the other side moved).
    pending: [Option<Vec2>; 2],
}

impl DiffView {
    /// `old`: the file in the last commit, `None` when it was not there;
    /// `new`: the text now, `None` when the file is deleted.
    pub fn new(path: PathBuf, root: &Path, old: Option<&str>, new: Option<&str>) -> Self {
        let notes = [
            old.is_none()
                .then_some("Файла не было в последнем коммите: он новый."),
            new.is_none().then_some("Файл удалён."),
        ];
        let (rows, starts) = build_rows(old.unwrap_or_default(), new.unwrap_or_default());
        let title =
            crate::fs::relative_path(root, &path).unwrap_or_else(|| crate::fs::pretty_path(&path));
        let longest = |pick: fn(&Row) -> Option<&(usize, String)>| {
            rows.iter()
                .filter_map(pick)
                .map(|(_, text)| text.replace('\t', "    ").chars().count())
                .max()
                .unwrap_or(0)
        };
        let widths = [
            NUMBER_W + longest(|row| row.left.as_ref()) as f32 * CHAR_W + 24.0,
            NUMBER_W + longest(|row| row.right.as_ref()) as f32 * CHAR_W + 24.0,
        ];
        let mut view = Self {
            path,
            title,
            rows,
            starts,
            current: None,
            notes,
            sides: ["Последний коммит (HEAD)".to_string(), "Сейчас".to_string()],
            widths,
            sync: true,
            offsets: [Vec2::ZERO; 2],
            pending: [None, None],
        };
        view.jump(true);
        view
    }

    /// The same window for a file a commit changed: before and after it.
    pub fn for_commit(mut self, short: &str) -> Self {
        self.title = format!("{} @ {short}", self.title);
        self.sides = ["До коммита".to_string(), format!("Коммит {short}")];
        self.notes = [
            self.notes[0].map(|_| "Файл добавлен в этом коммите."),
            self.notes[1].map(|_| "Файл удалён в этом коммите."),
        ];
        self
    }

    fn jump(&mut self, forward: bool) {
        if self.starts.is_empty() {
            return;
        }
        let last = self.starts.len() - 1;
        let next = match (self.current, forward) {
            (None, _) => 0,
            (Some(at), true) => (at + 1).min(last),
            (Some(at), false) => at.saturating_sub(1),
        };
        self.current = Some(next);
        // A few rows of context above the change, on both sides.
        let y = self.starts[next].saturating_sub(3) as f32 * ROW_H;
        for side in 0..2 {
            self.pending[side] = Some(Vec2::new(self.offsets[side].x, y));
        }
    }
}

pub enum DiffAction {
    None,
    Close,
    OpenFile(PathBuf),
}

const ROW_H: f32 = 19.0;
const NUMBER_W: f32 = 44.0;
/// Width of one character of the 13-point editor font.
const CHAR_W: f32 = 7.8;
const CHANGED: Color32 = Color32::from_rgb(34, 52, 80);
const REMOVED: Color32 = Color32::from_rgb(70, 40, 42);
const ADDED: Color32 = Color32::from_rgb(36, 64, 44);
const EMPTY: Color32 = Color32::from_rgb(38, 38, 42);
const TEXT: Color32 = Color32::from_rgb(214, 214, 220);
const DIM: Color32 = Color32::from_rgb(120, 120, 130);

/// Shows the diff in a window of its own: it can be dragged outside the
/// IDE, onto another monitor. Where the system cannot open a second window,
/// it is drawn inside the IDE instead.
pub fn show_diff(ctx: &egui::Context, view: &mut DiffView) -> DiffAction {
    let mut action = DiffAction::None;
    let title = format!("Изменения: {}", view.title);
    let viewport = egui::ViewportId::from_hash_of("diff-viewport");
    let builder = egui::ViewportBuilder::default()
        .with_title(title.clone())
        .with_inner_size([1100.0, 700.0])
        .with_min_inner_size([500.0, 300.0]);
    ctx.show_viewport_immediate(viewport, builder, |ctx, class| {
        if class == egui::ViewportClass::Embedded {
            let mut open = true;
            egui::Window::new(&title)
                .id(egui::Id::new("diff-window"))
                .open(&mut open)
                .default_size([1000.0, 640.0])
                .show(ctx, |ui| action = diff_contents(ui, view));
            if !open {
                action = DiffAction::Close;
            }
        } else {
            egui::CentralPanel::default().show(ctx, |ui| action = diff_contents(ui, view));
            if ctx.input(|input| input.viewport().close_requested()) {
                action = DiffAction::Close;
            }
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::F7)) {
            view.jump(true);
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::SHIFT, egui::Key::F7)) {
            view.jump(false);
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            action = DiffAction::Close;
        }
    });
    action
}

fn diff_contents(ui: &mut egui::Ui, view: &mut DiffView) -> DiffAction {
    let mut action = DiffAction::None;
    ui.horizontal(|ui| {
        let count = view.starts.len();
        let place = match view.current {
            Some(at) if count > 0 => format!("изменение {} из {count}", at + 1),
            _ => format!("изменений: {count}"),
        };
        ui.label(RichText::new(place).color(DIM));
        if ui
            .small_button("Пред.")
            .on_hover_text("Предыдущее изменение (Shift+F7)")
            .clicked()
        {
            view.jump(false);
        }
        if ui
            .small_button("След.")
            .on_hover_text("Следующее изменение (F7)")
            .clicked()
        {
            view.jump(true);
        }
        ui.separator();
        if ui
            .checkbox(&mut view.sync, "Синхронизировать скролы")
            .on_hover_text("Прокрутка одной стороны двигает и другую")
            .changed()
            && view.sync
        {
            // Line the right side up with the left one.
            view.pending[1] = Some(view.offsets[0]);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Открыть файл").clicked() {
                action = DiffAction::OpenFile(view.path.clone());
            }
        });
    });
    ui.separator();
    if view.rows.is_empty() {
        ui.label(RichText::new("Файл пуст.").color(DIM));
        return action;
    }
    let before = view.offsets;
    // A side set from the other one this frame did not move by itself.
    let applied = [view.pending[0].is_some(), view.pending[1].is_some()];
    ui.columns(2, |columns| {
        let titles = view.sides.clone();
        for (side, ui) in columns.iter_mut().enumerate() {
            ui.label(RichText::new(&titles[side]).strong());
            if let Some(note) = view.notes[side] {
                ui.add_space(8.0);
                ui.label(RichText::new(note).color(DIM));
                continue;
            }
            let mut area = egui::ScrollArea::both()
                .id_salt(("diff-side", side))
                .auto_shrink([false, false]);
            if let Some(offset) = view.pending[side].take() {
                area = area.scroll_offset(offset);
            }
            let width = view.widths[side];
            let rows = &view.rows;
            let output = area.show_rows(ui, ROW_H, rows.len(), |ui, range| {
                let width = width.max(ui.available_width());
                for row in &rows[range] {
                    paint_side(ui, row, side, width);
                }
            });
            view.offsets[side] = output.state.offset;
        }
    });
    // The side that moved leads; the other follows on the next frame.
    if view.sync {
        let moved =
            |side: usize| !applied[side] && (view.offsets[side] - before[side]).length() > 0.5;
        if moved(0) && !moved(1) {
            view.pending[1] = Some(view.offsets[0]);
            ui.ctx().request_repaint();
        } else if moved(1) && !moved(0) {
            view.pending[0] = Some(view.offsets[1]);
            ui.ctx().request_repaint();
        }
    }
    action
}

/// One row of one side: its background and its line.
fn paint_side(ui: &mut egui::Ui, row: &Row, side: usize, width: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, ROW_H), Sense::hover());
    let fill = match (row.kind, side) {
        (RowKind::Same, _) => Color32::TRANSPARENT,
        (RowKind::Changed, _) => CHANGED,
        (RowKind::Removed, 0) => REMOVED,
        (RowKind::Added, 1) => ADDED,
        _ => EMPTY,
    };
    let line = if side == 0 {
        row.left.as_ref()
    } else {
        row.right.as_ref()
    };
    side_line(ui, rect, line, fill);
}

fn side_line(ui: &egui::Ui, rect: Rect, line: Option<&(usize, String)>, fill: Color32) {
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, fill);
    let Some((number, text)) = line else {
        return;
    };
    let font = FontId::monospace(13.0);
    let mid = rect.center().y;
    painter.text(
        Pos2::new(rect.left() + NUMBER_W - 8.0, mid),
        egui::Align2::RIGHT_CENTER,
        number.to_string(),
        font.clone(),
        DIM,
    );
    painter.text(
        Pos2::new(rect.left() + NUMBER_W, mid),
        egui::Align2::LEFT_CENTER,
        text.replace('\t', "    "),
        font,
        TEXT,
    );
}

#[cfg(test)]
mod tests {
    use super::{build_rows, RowKind};

    #[test]
    fn rows_line_up_both_sides() {
        let (rows, starts) = build_rows("a\nb\nc\nd", "a\nB\nc\nnew\nd");
        let kinds: Vec<RowKind> = rows.iter().map(|row| row.kind).collect();
        assert_eq!(
            kinds,
            [
                RowKind::Same,
                RowKind::Changed,
                RowKind::Same,
                RowKind::Added,
                RowKind::Same
            ]
        );
        assert_eq!(starts, [1, 3]);
        assert_eq!(rows[3].left, None);
        assert_eq!(rows[3].right, Some((4, "new".to_string())));
        assert_eq!(rows[4].left, Some((4, "d".to_string())));
    }

    #[test]
    fn a_new_file_has_no_line_on_the_left() {
        let (rows, starts) = build_rows("", "a\nb\n");
        assert!(rows.iter().all(|row| row.left.is_none()));
        assert!(rows.iter().all(|row| row.kind == RowKind::Added));
        assert_eq!(rows.len(), 3);
        assert_eq!(starts, [0]);
    }

    #[test]
    fn a_removed_line_leaves_a_gap_on_the_right() {
        let (rows, _) = build_rows("a\nb\nc", "a\nc");
        assert_eq!(rows[1].kind, RowKind::Removed);
        assert_eq!(rows[1].right, None);
        assert_eq!(rows.len(), 3);
    }
}
