use std::sync::Arc;

use egui::text::{CCursor, LayoutJob};
use egui::{
    Color32, Event, FontId, Galley, Key, Pos2, Rect, RichText, ScrollArea, Sense, Stroke,
    TextFormat, Vec2,
};

use super::commands::{Command, Keymap, Scope};
use crate::editor::{Buffer, Folding, Motion};
use crate::git::diff::{LineMark, Marks};
use crate::highlight::{Kind, Span};

/// Indent guides: barely there, and a little brighter for the caret's block.
const GUIDE: Color32 = Color32::from_rgb(52, 54, 61);
const GUIDE_ACTIVE: Color32 = Color32::from_rgb(98, 101, 112);
const FONT_SIZE: f32 = 14.0;

/// How serious an underlined range is. Colors follow PhpStorm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    /// Unused code and similar remarks: a faint grey line.
    Hint,
}

/// A range to underline, in UTF-8 bytes of the buffer's text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Underline {
    pub start: usize,
    pub end: usize,
    pub severity: Severity,
}
const SELECTION: Color32 = Color32::from_rgb(46, 74, 114);
/// Width of the fold-marker column between line numbers and text.
const FOLD_W: f32 = 14.0;
/// Breakpoint dot, its line's background, and the dot under the pointer.
const BREAKPOINT: Color32 = Color32::from_rgb(219, 88, 96);
const BREAKPOINT_LINE: Color32 = Color32::from_rgba_premultiplied(58, 26, 30, 110);
const BREAKPOINT_HINT: Color32 = Color32::from_rgba_premultiplied(110, 44, 50, 150);

/// Where the paused script stands, set by the window each frame.
const EXEC_LINE: &str = "debug-exec-line";
const EXEC_BACKGROUND: Color32 = Color32::from_rgb(33, 66, 110);
const EXEC_ARROW: Color32 = Color32::from_rgb(110, 175, 255);

pub fn set_exec_line(ctx: &egui::Context, at: Option<(std::path::PathBuf, usize)>) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::new(EXEC_LINE), at));
}

/// The debugger stops in Python code.
pub fn can_break(path: &std::path::Path) -> bool {
    path.extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
        .is_some_and(|ext| ext == "py" || ext == "pyw")
}

/// Where a row's line number is drawn; a breakpoint dot covers it.
fn numbers_rect(left: f32, m: &Metrics, top: f32) -> Rect {
    Rect::from_min_size(
        Pos2::new(left + 2.0, top),
        Vec2::new(m.digits as f32 * m.char_w + 8.0, m.row_h),
    )
}
/// Behind a bracket and its partner.
const BRACKET_PAIR: Color32 = Color32::from_rgb(58, 72, 96);
/// Ctrl+hover link underline.
const LINK: Color32 = Color32::from_rgb(110, 160, 240);

/// Where the editor leaves the caret's screen rectangle each frame.
const CARET_RECT: &str = "editor-caret-rect";

/// The caret's rectangle on screen in the last drawn frame.
pub fn caret_rect(ctx: &egui::Context) -> Option<Rect> {
    ctx.data(|data| data.get_temp(egui::Id::new(CARET_RECT)))
}

/// Where the editor keeps the word under a resting pointer.
const HOVER_WORD: &str = "editor-hover-word";
/// Where the pointer was when a key hid the popup.
const HOVER_QUIET: &str = "editor-hover-quiet";
/// How long the pointer rests on a word before its info is asked for.
const HOVER_DELAY: f64 = 0.5;

/// The word the pointer has rested on for [`HOVER_DELAY`]: its first
/// character index and the pointer position. `None` while the pointer
/// moves, a button is held, or it is off the text.
pub fn hover_word(ctx: &egui::Context) -> Option<(usize, Pos2)> {
    let (start, _, pos, since) =
        ctx.data(|data| data.get_temp::<(usize, usize, Pos2, f64)>(egui::Id::new(HOVER_WORD)))?;
    let now = ctx.input(|input| input.time);
    (now - since >= HOVER_DELAY).then_some((start, pos))
}

/// Starts the wait over: after a key or a scroll the popup goes away and
/// comes back only when the pointer rests again.
pub fn reset_hover(ctx: &egui::Context) {
    let pointer = ctx.input(|input| input.pointer.latest_pos());
    ctx.data_mut(|data| {
        data.remove::<(usize, usize, Pos2, f64)>(egui::Id::new(HOVER_WORD));
        // Until the pointer moves away from here, nothing pops up again.
        if let Some(pos) = pointer {
            data.insert_temp(egui::Id::new(HOVER_QUIET), pos);
        }
    });
}

/// Remembers which word is under the pointer and since when, and wakes
/// the window when the delay runs out.
fn track_hover(
    ui: &egui::Ui,
    buffer: &Buffer,
    folds: &Folding,
    m: &Metrics,
    origin: Pos2,
    pointer: Option<Pos2>,
) {
    let id = egui::Id::new(HOVER_WORD);
    let (now, busy) = ui.input(|input| (input.time, input.pointer.any_down()));
    let quiet_id = egui::Id::new(HOVER_QUIET);
    if let Some(quiet) = ui.data(|data| data.get_temp::<Pos2>(quiet_id)) {
        match pointer {
            Some(pos) if pos.distance(quiet) < 8.0 => {
                ui.data_mut(|data| data.remove::<(usize, usize, Pos2, f64)>(id));
                return;
            }
            _ => ui.data_mut(|data| data.remove::<Pos2>(quiet_id)),
        }
    }
    let word = pointer.filter(|_| !busy).and_then(|pos| {
        Some((
            word_at(buffer, caret_at(ui, buffer, folds, m, pos - origin))?,
            pos,
        ))
    });
    let Some(((start, end), pos)) = word else {
        ui.data_mut(|data| data.remove::<(usize, usize, Pos2, f64)>(id));
        return;
    };
    let held = ui.data(|data| data.get_temp::<(usize, usize, Pos2, f64)>(id));
    let since = match held {
        Some((held_start, held_end, held_pos, since))
            if (held_start, held_end) == (start, end) && held_pos.distance(pos) < 8.0 =>
        {
            since
        }
        _ => now,
    };
    let anchor = match held {
        Some((_, _, held_pos, _)) if since != now => held_pos,
        _ => pos,
    };
    ui.data_mut(|data| data.insert_temp(id, (start, end, anchor, since)));
    let left = HOVER_DELAY - (now - since);
    if left > 0.0 {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(left + 0.01));
    }
}

/// Where [`focus_editor`] leaves its request for the next editor frame.
const FOCUS_REQUEST: &str = "editor-focus-request";

/// Gives the keyboard to the editor the next time it is drawn, for jumps
/// from other panels (a click in «Ошибки»): the caret shows and typing
/// goes to the code at once.
pub fn focus_editor(ctx: &egui::Context) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::new(FOCUS_REQUEST), true));
}

/// Draws the buffer and applies keyboard and pointer input when it is focused.
///
/// Only the lines inside the visible area are laid out and painted, so a
/// frame costs the same for a 50-line file and a 50 000-line one. egui
/// caches each line's layout, so lines that did not change are nearly free.
///
/// `spans`, `underlines`, and `marks` are UTF-8 byte ranges into the
/// buffer's text: colors, problem underlines, and search-hit backgrounds.
///
/// Editing commands (undo, select all) run here. Any other command bound
/// in the editor scope (save, find, close) is returned for the window.
// One frame of the editor needs its text and every layer drawn over it.
#[allow(clippy::too_many_arguments)]
pub fn show_editor(
    ui: &mut egui::Ui,
    buffer: &mut Buffer,
    spans: &[Span],
    underlines: &[Underline],
    marks: &[(usize, usize)],
    keymap: &Keymap,
    folds: &mut Folding,
    changes: &Marks,
) -> Option<Command> {
    let mut action = None;
    ScrollArea::both()
        .id_salt(buffer.path().map(|path| path.to_path_buf()))
        .auto_shrink([false, false])
        .show_viewport(ui, |ui, viewport| {
            action = show_editor_inner(
                ui, viewport, buffer, spans, underlines, marks, keymap, folds, changes,
            );
        });
    action
}

/// Sizes that stay the same for the whole frame.
struct Metrics {
    font: FontId,
    row_h: f32,
    char_w: f32,
    digits: usize,
    gutter: f32,
}

// The editor's inputs, passed straight through from `show_editor`.
#[allow(clippy::too_many_arguments)]
fn show_editor_inner(
    ui: &mut egui::Ui,
    viewport: Rect,
    buffer: &mut Buffer,
    spans: &[Span],
    underlines: &[Underline],
    marks: &[(usize, usize)],
    keymap: &Keymap,
    folds: &mut Folding,
    changes: &Marks,
) -> Option<Command> {
    folds.refresh(buffer);
    // The caret never stays inside a fold (a search hit, a jump).
    folds.reveal(buffer.line_of(buffer.cursor()));
    let font = FontId::monospace(FONT_SIZE);
    let row_h = ui.fonts(|fonts| fonts.row_height(&font));
    let char_w = ui.fonts(|fonts| fonts.glyph_width(&font, '0')).max(7.0);
    let line_count = buffer.line_count();
    let digits = line_count.max(1).to_string().len().max(3);
    let m = Metrics {
        gutter: 16.0 + digits as f32 * char_w + FOLD_W,
        font,
        row_h,
        char_w,
        digits,
    };

    let row_count = folds.row_count(line_count);
    let first = ((viewport.min.y / m.row_h).floor().max(0.0) as usize).min(row_count);
    let last = ((viewport.max.y / m.row_h).ceil().max(0.0) as usize + 1).min(row_count);
    let rows_per_page = ((viewport.height() / m.row_h).floor() as usize).max(1);

    // Every caret's selection, as byte ranges.
    let selections: Vec<(usize, usize)> = buffer
        .selections()
        .into_iter()
        .filter(|(start, end)| start < end)
        .map(|(start, end)| (buffer.char_to_byte(start), buffer.char_to_byte(end)))
        .collect();

    // Lay out the visible lines, plus the caret's line, which may be off screen
    // when the caret has just moved and the view must scroll to it.
    let caret_line = buffer.line_of(buffer.cursor());
    let text = buffer.text_ref();
    let layout = |line: usize| {
        let (start, end) = buffer.line_bytes(line);
        let job = line_job(text, start, end, spans, &selections, marks);
        ui.fonts(|fonts| fonts.layout_job(job))
    };
    let rows: Vec<(usize, Arc<Galley>)> = (first..last)
        .map(|row| folds.line_at(row))
        .filter(|line| *line < line_count)
        .map(|line| (line, layout(line)))
        .collect();
    let caret_galley = rows
        .iter()
        .find(|(line, _)| *line == caret_line)
        .map(|(_, galley)| Arc::clone(galley))
        .unwrap_or_else(|| layout(caret_line));

    let widest_row = rows.iter().map(|(_, g)| g.size().x).fold(0.0, f32::max);
    let text_w = (buffer.longest_line() as f32 * m.char_w).max(widest_row);
    let height = (row_count as f32 * m.row_h).max(FONT_SIZE * 8.0);
    let width = (m.gutter + text_w + 32.0).max(ui.available_width());
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(width, height), Sense::click_and_drag());
    let origin = Pos2::new(rect.min.x + m.gutter, rect.min.y);
    let row_top = |line: usize| origin.y + folds.row_of(line) as f32 * m.row_h;

    let exec_line = ui
        .ctx()
        .data(|data| data.get_temp::<Option<(std::path::PathBuf, usize)>>(egui::Id::new(EXEC_LINE)))
        .flatten()
        .filter(|(path, _)| buffer.path() == Some(path.as_path()))
        .map(|(_, line)| line);
    // Breakpoints go in Python files: a click on a line number sets one.
    let breakable = buffer.path().is_some_and(can_break);
    let hover_numbers = ui
        .input(|input| input.pointer.hover_pos())
        .filter(|pos| rect.contains(*pos) && pos.x < origin.x - FOLD_W - 9.0);
    if breakable && hover_numbers.is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let painter = ui.painter_at(rect);
    // Behind the text, so the brackets stay readable.
    if response.has_focus() {
        paint_bracket_pair(
            &painter, buffer, &rows, origin.x, &row_top, m.row_h, m.char_w,
        );
    }
    paint_indent_guides(ui, &painter, buffer, &rows, origin.x, &row_top, &m);
    for (line, galley) in &rows {
        // A selected line break shows as one extra cell, like PhpStorm.
        let (_, end) = buffer.line_bytes(*line);
        let break_selected = selections.iter().any(|sel| end >= sel.0 && end < sel.1);
        if *line + 1 < line_count && break_selected {
            painter.rect_filled(
                Rect::from_min_size(
                    Pos2::new(origin.x + galley.size().x, row_top(*line)),
                    Vec2::new(m.char_w * 0.6, m.row_h),
                ),
                0.0,
                SELECTION,
            );
        }
        let breakpoint = buffer.breakpoints().contains(line);
        let executing = exec_line == Some(*line);
        if executing {
            painter.rect_filled(
                Rect::from_min_size(
                    Pos2::new(origin.x, row_top(*line)),
                    Vec2::new(rect.max.x - origin.x, m.row_h),
                ),
                0.0,
                EXEC_BACKGROUND,
            );
        } else if breakpoint {
            painter.rect_filled(
                Rect::from_min_size(
                    Pos2::new(origin.x, row_top(*line)),
                    Vec2::new(rect.max.x - origin.x, m.row_h),
                ),
                0.0,
                BREAKPOINT_LINE,
            );
        }
        painter.galley(
            Pos2::new(origin.x, row_top(*line)),
            Arc::clone(galley),
            Color32::TRANSPARENT,
        );
        let numbers = numbers_rect(rect.min.x, &m, row_top(*line));
        if breakpoint {
            painter.circle_filled(numbers.center(), m.row_h * 0.36, BREAKPOINT);
            if buffer.condition(*line).is_some() {
                // A conditional one: a question mark on the dot, as PyCharm.
                painter.text(
                    numbers.center(),
                    egui::Align2::CENTER_CENTER,
                    "?",
                    egui::FontId::monospace(m.row_h * 0.55),
                    Color32::WHITE,
                );
            }
        }
        if executing {
            // An arrow at the right of the number, as PhpStorm draws it.
            let tip = Pos2::new(numbers.right() + 1.0, numbers.center().y);
            let size = m.row_h * 0.3;
            painter.add(egui::Shape::convex_polygon(
                vec![
                    tip,
                    Pos2::new(tip.x - size * 1.4, tip.y - size),
                    Pos2::new(tip.x - size * 1.4, tip.y + size),
                ],
                EXEC_ARROW,
                egui::Stroke::NONE,
            ));
        }
        let hinted = breakable && hover_numbers.is_some_and(|pos| numbers.contains(pos));
        if !breakpoint && hinted {
            // A faint point where a click would set one.
            painter.circle_filled(numbers.center(), m.row_h * 0.36, BREAKPOINT_HINT);
        } else if !breakpoint {
            painter.text(
                Pos2::new(rect.min.x + 6.0, row_top(*line)),
                egui::Align2::LEFT_TOP,
                format!("{:>width$}", line + 1, width = m.digits),
                m.font.clone(),
                Color32::from_rgb(110, 110, 122),
            );
        }
    }
    paint_underlines(
        &painter, buffer, &rows, origin.x, &row_top, m.row_h, underlines,
    );
    paint_folds(ui, &painter, folds, &rows, origin, &row_top, &m);
    paint_change_marks(
        &painter, changes, &rows, origin.x, &row_top, m.row_h, line_count,
    );

    // Ctrl over a word: it turns into a link, as in PhpStorm. A click on
    // it goes to the declaration (or the usages, on a declaration).
    let ctrl = ui.input(|input| input.modifiers.command);
    // The pointer over the visible text area (the gutter excluded), read
    // from the pointer itself:
    // `hover_pos` can drop out for a frame when only a key changes.
    let pointer = ui
        .input(|input| input.pointer.latest_pos())
        .filter(|pos| ui.clip_rect().contains(*pos) && pos.x >= origin.x - 4.0)
        // Not under a menu, popup or dialog drawn on top of the editor.
        .filter(|pos| ui.ctx().layer_id_at(*pos) == Some(ui.layer_id()));
    track_hover(
        ui,
        buffer,
        folds,
        &m,
        origin,
        pointer.filter(|pos| !ctrl && rect.contains(*pos)),
    );
    let mut over_link = false;
    if let Some(pointer) = pointer.filter(|pos| ctrl && rect.contains(*pos)) {
        let index = caret_at(ui, buffer, folds, &m, pointer - origin);
        if let Some((start, end)) = word_at(buffer, index) {
            let link = Underline {
                start: buffer.char_to_byte(start),
                end: buffer.char_to_byte(end),
                severity: Severity::Hint,
            };
            paint_link(&painter, buffer, &rows, origin.x, &row_top, m.row_h, &link);
            over_link = true;
        }
    }

    let caret_col = buffer.cursor() - buffer.line_start(caret_line);
    let caret_x = caret_galley
        .pos_from_ccursor(CCursor {
            index: caret_col,
            prefer_next_row: false,
        })
        .min
        .x;
    let cursor_pos = Pos2::new(origin.x + caret_x, row_top(caret_line));
    let caret_h = m.row_h;
    // For popups that open at the caret (completion).
    ui.data_mut(|data| {
        data.insert_temp(
            egui::Id::new(CARET_RECT),
            Rect::from_min_size(cursor_pos, Vec2::new(2.0, caret_h)),
        )
    });
    if response.has_focus() {
        // The other carets: thin lines on their visible rows.
        for &index in buffer.carets().iter().skip(1) {
            let line = buffer.line_of(index);
            let Some((_, galley)) = rows.iter().find(|(row, _)| *row == line) else {
                continue;
            };
            let x = galley
                .pos_from_ccursor(CCursor {
                    index: index - buffer.line_start(line),
                    prefer_next_row: false,
                })
                .min
                .x;
            let top = Pos2::new(origin.x + x, row_top(line));
            painter.line_segment(
                [top, top + Vec2::new(0.0, caret_h)],
                Stroke::new(1.5_f32, Color32::from_rgb(230, 230, 235)),
            );
        }
        if buffer.overwrite() {
            // Overwrite is a block as wide as the character under the caret.
            // Insert mode stays a thin line.
            let (start, end) = buffer.line_bytes(caret_line);
            let under = buffer.text_ref()[start..end]
                .chars()
                .nth(caret_col)
                .unwrap_or(' ');
            let caret_w = ui
                .fonts(|fonts| fonts.glyph_width(&m.font, under))
                .max(m.char_w);
            painter.rect_filled(
                Rect::from_min_size(cursor_pos, Vec2::new(caret_w, caret_h)),
                0.0,
                Color32::from_rgba_unmultiplied(220, 224, 235, 110),
            );
        } else {
            painter.line_segment(
                [cursor_pos, cursor_pos + Vec2::new(0.0, caret_h)],
                Stroke::new(1.5_f32, Color32::from_rgb(230, 230, 235)),
            );
        }
    }
    // Scroll even when the find bar holds focus, so Next can bring the match on screen.
    let visible = Rect::from_min_size(cursor_pos, Vec2::new(2.0, caret_h));
    let caret_id = response.id.with("caret");
    let previous = ui.data(|data| data.get_temp::<usize>(caret_id));
    if previous != Some(buffer.cursor()) && !response.dragged() {
        ui.scroll_to_rect(visible, None);
        ui.data_mut(|data| data.insert_temp(caret_id, buffer.cursor()));
    }

    // I-beam over the text; a hand over a Ctrl+click link. Other windows
    // on top (popups, dialogs) set their own cursor after this.
    if over_link || (breakable && hover_numbers.is_some()) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    } else if pointer.is_some() || response.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
    }

    show_hunk_popup(ui.ctx(), buffer, changes);
    show_condition_popup(ui.ctx(), buffer);

    let focus_id = egui::Id::new(FOCUS_REQUEST);
    if ui
        .data_mut(|data| data.remove_temp::<bool>(focus_id))
        .unwrap_or(false)
    {
        response.request_focus();
        // The caret was painted above, before the focus: draw once more.
        ui.ctx().request_repaint();
    }

    let shift = ui.input(|input| input.modifiers.shift);
    let hit = |buffer: &Buffer| {
        let pos = response.interact_pointer_pos()?;
        Some(caret_at(ui, buffer, folds, &m, pos - origin))
    };
    // A press on the fold markers between the numbers and the text.
    let on_markers = response
        .interact_pointer_pos()
        .is_some_and(|pos| pos.x >= origin.x - FOLD_W && pos.x < origin.x - 2.0);
    // A press on a Git change mark, just left of the fold markers.
    let mark_x = origin.x - FOLD_W - 5.0;
    let on_change = response
        .interact_pointer_pos()
        .is_some_and(|pos| pos.x >= mark_x - 4.0 && pos.x < mark_x + 7.0);
    let on_numbers = response
        .interact_pointer_pos()
        .is_some_and(|pos| pos.x < mark_x - 4.0);
    if breakable && on_numbers && response.secondary_clicked() {
        // Right-click: the breakpoint's condition.
        if let Some(pos) = response.interact_pointer_pos() {
            let row = ((pos.y - origin.y).max(0.0) / m.row_h) as usize;
            let line = folds.line_at(row);
            if line < line_count {
                let text = buffer.condition(line).unwrap_or_default().to_string();
                let anchor = Pos2::new(origin.x, row_top(line) + m.row_h);
                ui.ctx().data_mut(|data| {
                    data.insert_temp(egui::Id::new(CONDITION_POPUP), (line, text, anchor, true));
                });
            }
        }
    } else if breakable && on_numbers && response.clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            let row = ((pos.y - origin.y).max(0.0) / m.row_h) as usize;
            let line = folds.line_at(row);
            if line < line_count {
                buffer.toggle_breakpoint(line);
            }
        }
    } else if on_change {
        if response.clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                let row = ((pos.y - origin.y).max(0.0) / m.row_h) as usize;
                let line = folds.line_at(row);
                if let Some(hunk) = changes.hunk_at(line).or_else(|| changes.hunk_at(line + 1)) {
                    let anchor = Pos2::new(origin.x, row_top(hunk.new.start.max(line)) + m.row_h);
                    open_hunk_popup(ui.ctx(), hunk.new.start, anchor, buffer.generation());
                }
            }
        }
    } else if on_markers {
        if response.clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                let row = ((pos.y - origin.y).max(0.0) / m.row_h) as usize;
                let line = folds.line_at(row);
                if folds.regions().iter().any(|region| region.start == line) {
                    toggle_fold(buffer, folds, line);
                }
            }
        }
    } else if response.drag_started() {
        if let Some(index) = hit(buffer) {
            if shift {
                buffer.set_cursor(index, true);
            } else {
                buffer.begin_selection(index);
            }
        }
        response.request_focus();
    } else if response.dragged() {
        if let Some(index) = hit(buffer) {
            buffer.set_cursor(index, true);
        }
    } else if response.triple_clicked() {
        // Three clicks: the whole line, with its line break, as PhpStorm.
        if let Some(index) = hit(buffer) {
            let line = buffer.line_of(index);
            let start = buffer.line_start(line);
            let end = if line + 1 < buffer.line_count() {
                buffer.line_start(line + 1)
            } else {
                start + buffer.line_len(line)
            };
            buffer.select_range(start, end);
        }
        response.request_focus();
    } else if response.double_clicked() && !ui.input(|input| input.modifiers.alt) {
        // Two clicks: the word under the pointer.
        if let Some((start, end)) = hit(buffer).and_then(|index| word_at(buffer, index)) {
            buffer.select_range(start, end);
        }
        response.request_focus();
    } else if response.clicked() && ui.input(|input| input.modifiers.alt) {
        // Alt+click: one more caret (or one less, on an existing caret).
        if let Some(index) = hit(buffer) {
            buffer.toggle_caret(index);
        }
        response.request_focus();
    } else if response.clicked() {
        if let Some(index) = hit(buffer) {
            buffer.set_cursor(index, shift && !ctrl);
            if ctrl && word_at(buffer, index).is_some() {
                response.request_focus();
                return Some(Command::GoToDeclaration);
            }
        }
        response.request_focus();
    }

    if response.has_focus() {
        // egui uses arrows to jump between panels unless the focused widget claims them.
        // The claim is stored for the next frame, so a fresh click asks for one more frame.
        ui.memory_mut(|mem| {
            mem.set_focus_lock_filter(
                response.id,
                egui::EventFilter {
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    tab: true,
                    // With several carets, Esc goes back to one; it does
                    // not leave the editor.
                    escape: buffer.has_extra_carets(),
                },
            );
        });
        if response.gained_focus() {
            ui.ctx().request_repaint();
        }
        apply_keys(ui, buffer, folds, rows_per_page, keymap)
    } else {
        None
    }
}

/// Character range of the identifier at `index` (or just before it, so the
/// end of a word counts): letters, digits, `_` and `$`. `None` off a word.
pub fn word_at(buffer: &Buffer, index: usize) -> Option<(usize, usize)> {
    let line = buffer.line_of(index);
    let start = buffer.line_start(line);
    let chars: Vec<char> = {
        let (from, to) = buffer.line_bytes(line);
        buffer.text_ref()[from..to].chars().collect()
    };
    let is_word = |ch: char| ch.is_alphanumeric() || ch == '_' || ch == '$';
    let col = index - start;
    let at = if chars.get(col).is_some_and(|&ch| is_word(ch)) {
        col
    } else if col > 0 && chars.get(col - 1).is_some_and(|&ch| is_word(ch)) {
        col - 1
    } else {
        return None;
    };
    let left = chars[..at]
        .iter()
        .rev()
        .take_while(|&&ch| is_word(ch))
        .count();
    let right = chars[at..].iter().take_while(|&&ch| is_word(ch)).count();
    Some((start + at - left, start + at + right))
}

/// A frame around the bracket at the caret and around its partner.
fn paint_bracket_pair(
    painter: &egui::Painter,
    buffer: &Buffer,
    rows: &[(usize, Arc<Galley>)],
    left: f32,
    top: &dyn Fn(usize) -> f32,
    row_h: f32,
    char_w: f32,
) {
    let Some((open, close)) = buffer.matching_brackets() else {
        return;
    };
    for index in [open, close] {
        let line = buffer.line_of(index);
        let Some((_, galley)) = rows.iter().find(|(row, _)| *row == line) else {
            continue;
        };
        let x = galley
            .pos_from_ccursor(CCursor {
                index: index - buffer.line_start(line),
                prefer_next_row: false,
            })
            .min
            .x;
        let rect = Rect::from_min_size(Pos2::new(left + x, top(line)), Vec2::new(char_w, row_h));
        painter.rect_filled(rect, 2.0, BRACKET_PAIR);
    }
}

/// A link underline under one word, in the link color.
fn paint_link(
    painter: &egui::Painter,
    buffer: &Buffer,
    rows: &[(usize, Arc<Galley>)],
    left: f32,
    top: &dyn Fn(usize) -> f32,
    row_h: f32,
    link: &Underline,
) {
    let start = buffer.byte_to_char(link.start);
    let end = buffer.byte_to_char(link.end);
    let line = buffer.line_of(start);
    let Some((_, galley)) = rows.iter().find(|(row, _)| *row == line) else {
        return;
    };
    let line_start = buffer.line_start(line);
    let x = |col: usize| {
        galley
            .pos_from_ccursor(CCursor {
                index: col,
                prefer_next_row: false,
            })
            .min
            .x
    };
    let bottom = top(line) + row_h - 1.0;
    painter.line_segment(
        [
            Pos2::new(left + x(start - line_start), bottom),
            Pos2::new(left + x(end - line_start), bottom),
        ],
        Stroke::new(1.0_f32, LINK),
    );
}

/// Character index under a point given relative to the text origin.
/// Only the line under the point is laid out.
fn caret_at(ui: &egui::Ui, buffer: &Buffer, folds: &Folding, m: &Metrics, relative: Vec2) -> usize {
    let line_count = buffer.line_count();
    let row = (relative.y.max(0.0) / m.row_h) as usize;
    let line = folds.line_at(row).min(line_count.saturating_sub(1));
    let (start, end) = buffer.line_bytes(line);
    let plain = &buffer.text_ref()[start..end];
    let job = LayoutJob::simple_singleline(plain.to_string(), m.font.clone(), Color32::WHITE);
    let galley = ui.fonts(|fonts| fonts.layout_job(job));
    let col = galley
        .cursor_from_pos(Vec2::new(relative.x.max(0.0), 0.0))
        .ccursor
        .index;
    buffer.line_start(line) + col.min(buffer.line_len(line))
}

/// Keys while there are several carets: every caret types, deletes and
/// moves. Smart pairs and indent rules apply to one caret only.
fn apply_keys_each(ui: &mut egui::Ui, buffer: &mut Buffer, keymap: &Keymap) -> Option<Command> {
    if ui.input_mut(|input| input.consume_key(egui::Modifiers::SHIFT, Key::Tab)) {
        // Several carets: Shift+Tab does nothing rather than type a Tab.
    } else if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Tab)) {
        buffer.insert_each("    ");
    }
    let mut action = None;
    let events = ui.input(|input| input.events.clone());
    // The letter of a shortcut that just ran (Alt+J) is not typed, even
    // when the modifier was released within the same frame.
    let mut shortcut_text = false;
    for event in events {
        match event {
            Event::Paste(text) => buffer.insert_each(&text),
            Event::Text(text) => {
                let mods = ui.input(|input| input.modifiers);
                let shortcut = mods.command || mods.ctrl || mods.alt;
                if !shortcut && !std::mem::take(&mut shortcut_text) {
                    buffer.insert_each(&text);
                }
            }
            Event::Copy | Event::Cut => {
                let text = buffer.selected_texts();
                if !text.is_empty() {
                    ui.output_mut(|output| output.copied_text = text);
                    if matches!(event, Event::Cut) {
                        buffer.delete_each();
                    }
                }
            }
            Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                shortcut_text = false;
                if let Some(command) = keymap.lookup(Scope::Editor, key, modifiers) {
                    shortcut_text = modifiers.alt && !modifiers.ctrl;
                    match command {
                        Command::Undo => {
                            buffer.undo();
                        }
                        Command::Redo => {
                            buffer.redo();
                        }
                        Command::SelectAll => buffer.select_all(),
                        Command::SelectNextMatch => buffer.select_next_match(),
                        Command::UnselectMatch => buffer.unselect_last_match(),
                        Command::SelectAllMatches => buffer.select_all_matches(),
                        other => action = Some(other),
                    }
                    continue;
                }
                let extend = modifiers.shift;
                match key {
                    Key::Escape => buffer.clear_extra_carets(),
                    Key::Backspace => buffer.backspace_each(),
                    Key::Delete => buffer.delete_each(),
                    Key::Enter => buffer.enter_each(),
                    Key::ArrowLeft => buffer.move_each(Motion::Left, extend),
                    Key::ArrowRight => buffer.move_each(Motion::Right, extend),
                    Key::ArrowUp => buffer.move_each(Motion::Up, extend),
                    Key::ArrowDown => buffer.move_each(Motion::Down, extend),
                    Key::Home => buffer.move_each(Motion::Home, extend),
                    Key::End => buffer.move_each(Motion::End, extend),
                    _ => {}
                }
                if !buffer.has_extra_carets() {
                    break;
                }
            }
            _ => {}
        }
    }
    action
}

/// Up or down by `rows` screen rows: a folded block counts as one.
fn move_rows(buffer: &mut Buffer, folds: &Folding, motion: Motion, rows: usize, extend: bool) {
    for _ in 0..rows {
        let before = buffer.line_of(buffer.cursor());
        buffer.move_caret(motion, extend);
        // Through the hidden lines of a fold, keeping the column.
        loop {
            let line = buffer.line_of(buffer.cursor());
            if !folds.is_hidden(line) {
                break;
            }
            let at = buffer.cursor();
            buffer.move_caret(motion, extend);
            if buffer.cursor() == at {
                break;
            }
        }
        if buffer.line_of(buffer.cursor()) == before {
            break;
        }
    }
}

/// Folds or unfolds the block on `line`. A caret left inside a new fold
/// moves to the end of the fold's first line.
pub fn toggle_fold(buffer: &mut Buffer, folds: &mut Folding, line: usize) {
    folds.toggle(buffer, line);
    keep_caret_visible(buffer, folds, line);
}

/// After a fold: the caret goes to the end of line `start` if it is hidden.
pub fn keep_caret_visible(buffer: &mut Buffer, folds: &Folding, start: usize) {
    if folds.is_hidden(buffer.line_of(buffer.cursor())) {
        let end = buffer.line_start(start) + buffer.line_len(start);
        buffer.set_cursor(end, false);
    }
}

/// Where the change popup is kept: first new line of its change, where it
/// opens, and the edit count it was opened at (an edit closes it).
const HUNK_POPUP: &str = "editor-hunk-popup";
/// The breakpoint condition being edited: line, text, where, first frame.
const CONDITION_POPUP: &str = "editor-condition-popup";

/// PyCharm's breakpoint box: «Условие», Enter keeps it, Esc drops it.
/// An empty condition leaves a plain breakpoint.
fn show_condition_popup(ctx: &egui::Context, buffer: &mut Buffer) {
    let id = egui::Id::new(CONDITION_POPUP);
    let Some((line, mut text, anchor, first)) =
        ctx.data(|data| data.get_temp::<(usize, String, Pos2, bool)>(id))
    else {
        return;
    };
    let mut done = false;
    let mut keep = false;
    let mut remove = false;
    let area = egui::Area::new(egui::Id::new("condition-popup-area"))
        .order(egui::Order::Foreground)
        .fixed_pos(anchor)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style())
                .inner_margin(8.0)
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(format!("Точка останова, строка {}", line + 1)).strong(),
                    );
                    ui.label(
                        RichText::new("Условие (Python): остановится, когда оно истинно")
                            .color(Color32::from_rgb(170, 170, 180)),
                    );
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut text)
                            .hint_text("i > 10 and ticker == 'AAPL'")
                            .font(egui::TextStyle::Monospace)
                            .desired_width(360.0),
                    );
                    if first {
                        edit.request_focus();
                    }
                    if edit.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                        keep = true;
                    }
                    ui.horizontal(|ui| {
                        if ui.button("Готово").clicked() {
                            keep = true;
                        }
                        if ui.button("Удалить точку").clicked() {
                            remove = true;
                        }
                        if ui.button("Отмена").clicked() {
                            done = true;
                        }
                    });
                });
        });
    if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
        done = true;
    }
    let outside = ctx.input(|input| input.pointer.any_pressed())
        && !first
        && ctx
            .pointer_latest_pos()
            .is_some_and(|pos| !area.response.rect.contains(pos));
    if keep {
        buffer.set_condition(line, &text);
        done = true;
    } else if remove {
        if buffer.breakpoints().contains(&line) {
            buffer.toggle_breakpoint(line);
        }
        done = true;
    }
    if done || outside {
        ctx.data_mut(|data| data.remove::<(usize, String, Pos2, bool)>(id));
    } else {
        ctx.data_mut(|data| data.insert_temp(id, (line, text, anchor, false)));
    }
}

fn open_hunk_popup(ctx: &egui::Context, start: usize, anchor: Pos2, generation: u64) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::new(HUNK_POPUP), (start, anchor, generation)));
}

/// The popup of a clicked change mark: the lines as the last commit had
/// them, and «Откатить» to put them back.
fn show_hunk_popup(ctx: &egui::Context, buffer: &mut Buffer, changes: &Marks) {
    let id = egui::Id::new(HUNK_POPUP);
    let Some((start, anchor, generation)) =
        ctx.data(|data| data.get_temp::<(usize, Pos2, u64)>(id))
    else {
        return;
    };
    let close = || ctx.data_mut(|data| data.remove::<(usize, Pos2, u64)>(id));
    let hunk = changes
        .hunks
        .iter()
        .find(|hunk| hunk.new.start == start)
        .cloned();
    let Some(hunk) = hunk.filter(|_| buffer.generation() == generation) else {
        close();
        return;
    };
    let mut revert = false;
    let mut dismiss = ctx.input(|input| input.key_pressed(egui::Key::Escape));
    let area = egui::Area::new(egui::Id::new("hunk-popup-area"))
        .order(egui::Order::Foreground)
        .fixed_pos(anchor)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style())
                .inner_margin(8.0)
                .show(ui, |ui| {
                    ui.set_max_width(640.0);
                    ui.horizontal(|ui| {
                        let title = match (hunk.old.is_empty(), hunk.new.is_empty()) {
                            (true, _) => "Строки добавлены (в коммите их не было)",
                            (_, true) => "Удалённые строки:",
                            _ => "Было в коммите:",
                        };
                        ui.label(RichText::new(title).color(Color32::from_rgb(170, 170, 180)));
                    });
                    if !hunk.old.is_empty() {
                        egui::Frame::none()
                            .fill(Color32::from_rgb(58, 36, 38))
                            .inner_margin(6.0)
                            .show(ui, |ui| {
                                egui::ScrollArea::vertical()
                                    .max_height(260.0)
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(&hunk.old_text)
                                                .monospace()
                                                .color(Color32::from_rgb(220, 205, 205)),
                                        );
                                    });
                            });
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui
                            .button("Откатить")
                            .on_hover_text("Вернуть как в последнем коммите")
                            .clicked()
                        {
                            revert = true;
                        }
                        if ui.button("Закрыть").clicked() {
                            dismiss = true;
                        }
                    });
                });
        });
    // A click anywhere else closes it.
    let clicked_outside = ctx.input(|input| input.pointer.any_pressed())
        && ctx
            .input(|input| input.pointer.interact_pos())
            .is_some_and(|pos| !area.response.rect.contains(pos));
    if revert {
        revert_hunk(buffer, &hunk);
        close();
        // Back to the code, so Ctrl+Z can take the rollback back.
        focus_editor(ctx);
    } else if dismiss || clicked_outside {
        close();
    }
}

/// Puts the lines of `hunk` back as one edit (one Ctrl+Z).
fn revert_hunk(buffer: &mut Buffer, hunk: &crate::git::diff::Hunk) {
    let current = buffer.text_ref();
    let restored = crate::git::diff::revert(current, hunk);
    // One edit over the part that differs.
    let prefix = current
        .char_indices()
        .zip(restored.chars())
        .take_while(|((_, a), b)| a == b)
        .last()
        .map_or(0, |((at, ch), _)| at + ch.len_utf8());
    let max_suffix = (current.len() - prefix).min(restored.len() - prefix);
    let mut suffix = 0;
    for (a, b) in current[prefix..]
        .chars()
        .rev()
        .zip(restored[prefix..].chars().rev())
    {
        if a != b || suffix + a.len_utf8() > max_suffix {
            break;
        }
        suffix += a.len_utf8();
    }
    let text = restored[prefix..restored.len() - suffix].to_string();
    buffer.apply_edits(&[(prefix, current.len() - suffix, text)], 0);
    let line_start = buffer.line_start(hunk.new.start.min(buffer.line_count().saturating_sub(1)));
    buffer.set_cursor(line_start, false);
}

/// Git change marks between the line numbers and the fold markers: a green
/// bar for added lines, blue for changed ones, a grey wedge where lines
/// were deleted.
fn paint_change_marks(
    painter: &egui::Painter,
    changes: &Marks,
    rows: &[(usize, Arc<Galley>)],
    text_left: f32,
    top: &dyn Fn(usize) -> f32,
    row_h: f32,
    line_count: usize,
) {
    if changes.is_empty() {
        return;
    }
    let x = text_left - FOLD_W - 5.0;
    for (line, _) in rows {
        let color = match changes.lines.get(*line).copied().flatten() {
            Some(LineMark::Added) => Color32::from_rgb(98, 160, 95),
            Some(LineMark::Modified) => Color32::from_rgb(80, 120, 190),
            None => continue,
        };
        let y = top(*line);
        painter.rect_filled(
            Rect::from_min_size(Pos2::new(x, y), Vec2::new(3.0, row_h)),
            0.0,
            color,
        );
    }
    for &before in &changes.deleted_before {
        // At the top of the next line, or under the last one.
        let (line, y_of) = if before < line_count {
            (before, top(before))
        } else {
            let last = line_count.saturating_sub(1);
            (last, top(last) + row_h)
        };
        if !rows.iter().any(|(row, _)| *row == line) {
            continue;
        }
        let wedge = vec![
            Pos2::new(x - 1.0, y_of - 4.0),
            Pos2::new(x + 5.0, y_of),
            Pos2::new(x - 1.0, y_of + 4.0),
        ];
        painter.add(egui::Shape::convex_polygon(
            wedge,
            Color32::from_rgb(140, 140, 148),
            Stroke::NONE,
        ));
    }
}

/// The ▾/▸ markers of foldable blocks, and `…` after a folded line.
/// Leading spaces and tabs of a line.
fn indent_of(line: &str) -> &str {
    let end = line
        .find(|ch: char| ch != ' ' && ch != '\t')
        .unwrap_or(line.len());
    &line[..end]
}

/// Where a block's guide runs: the line that opens it, that line's indent
/// width, and one line the guide passes beside.
#[derive(Clone, Copy, Debug, PartialEq)]
struct GuideCell {
    start: usize,
    indent: f32,
    line: usize,
}

/// How far up or down a blank line, or the caret's block, is looked for.
const GUIDE_SCAN: usize = 2_000;

/// Indent guides by indentation, as PhpStorm and VS Code draw them, for
/// any language — HTML tags too: a line opens a block when the
/// lines after it are indented deeper, and its guide runs at its indent
/// down to the line that comes back to it. `indent(line)` is `None` for a
/// blank line. Returns the cells beside `visible` lines, and the start of
/// the block around `caret`.
fn indent_guides(
    indent: &mut dyn FnMut(usize) -> Option<f32>,
    visible: &[usize],
    line_count: usize,
    caret: usize,
) -> (Vec<GuideCell>, Option<usize>) {
    let mut cells = Vec::new();
    let Some(&first) = visible.first() else {
        return (cells, None);
    };
    let near = |indent: &mut dyn FnMut(usize) -> Option<f32>, from: usize, up: bool| {
        let mut line = from;
        for _ in 0..GUIDE_SCAN {
            if up {
                line = line.checked_sub(1)?;
            } else {
                line += 1;
                if line >= line_count {
                    return None;
                }
            }
            if let Some(width) = indent(line) {
                return Some((line, width));
            }
        }
        None
    };
    // The blocks open above the first visible line: its nearest non-blank
    // line above, and that line's ancestors (each less indented).
    let mut stack: Vec<(usize, f32)> = Vec::new();
    if let Some((above, width)) = near(indent, first, true) {
        stack.push((above, width));
        let mut limit = width;
        let mut line = above;
        while limit > 0.0 {
            let Some((up, up_width)) = near(indent, line, true) else {
                break;
            };
            line = up;
            if up_width < limit {
                stack.push((up, up_width));
                limit = up_width;
            }
        }
        stack.reverse();
    }
    for &line in visible {
        match indent(line) {
            Some(width) => {
                while stack.last().is_some_and(|(_, at)| *at >= width) {
                    stack.pop();
                }
                cells.extend(stack.iter().map(|&(start, indent)| GuideCell {
                    start,
                    indent,
                    line,
                }));
                stack.push((line, width));
            }
            None => {
                // A blank line keeps the guides of the deeper of its
                // neighbours, so a block does not break at an empty line.
                let before = near(indent, line, true).map_or(0.0, |(_, width)| width);
                let after = near(indent, line, false).map_or(0.0, |(_, width)| width);
                let deeper = before.max(after);
                cells.extend(stack.iter().filter(|(_, at)| *at < deeper).map(
                    |&(start, indent)| GuideCell {
                        start,
                        indent,
                        line,
                    },
                ));
            }
        }
    }
    // The caret's block: the one it opens, the one it closes, or the one
    // it is inside.
    let caret_width =
        indent(caret).unwrap_or_else(|| near(indent, caret, false).map_or(0.0, |(_, width)| width));
    let next = near(indent, caret, false).map(|(_, width)| width);
    let prev = near(indent, caret, true).map(|(_, width)| width);
    let active = if indent(caret).is_some() && next.is_some_and(|width| width > caret_width) {
        Some(caret)
    } else {
        let closing = prev.is_some_and(|width| width > caret_width);
        let mut line = caret;
        let mut found = None;
        while let Some((up, width)) = near(indent, line, true) {
            line = up;
            if closing && width <= caret_width {
                found = (width == caret_width).then_some(up);
                break;
            }
            if !closing && width < caret_width {
                found = Some(up);
                break;
            }
        }
        found
    };
    (cells, active)
}

/// Thin lines down a block, from its opening line to its closing one.
#[allow(clippy::too_many_arguments)]
fn paint_indent_guides(
    ui: &egui::Ui,
    painter: &egui::Painter,
    buffer: &Buffer,
    rows: &[(usize, Arc<Galley>)],
    origin_x: f32,
    top: &dyn Fn(usize) -> f32,
    m: &Metrics,
) {
    let text = buffer.text_ref();
    // Indent widths by their text: tabs measured as the editor draws them.
    let mut widths: std::collections::HashMap<String, f32> = std::collections::HashMap::new();
    let mut indent = |line: usize| -> Option<f32> {
        let (start, end) = buffer.line_bytes(line);
        let body = &text[start..end];
        if body.trim().is_empty() {
            return None;
        }
        let lead = indent_of(body);
        if let Some(width) = widths.get(lead) {
            return Some(*width);
        }
        let width = ui.fonts(|fonts| {
            fonts
                .layout_no_wrap(lead.to_string(), m.font.clone(), Color32::WHITE)
                .size()
                .x
        });
        widths.insert(lead.to_string(), width);
        Some(width)
    };
    let visible: Vec<usize> = rows.iter().map(|(line, _)| *line).collect();
    let caret = buffer.line_of(buffer.cursor());
    let (cells, active) = indent_guides(&mut indent, &visible, buffer.line_count(), caret);
    // Rows of one block next to each other become one line.
    let mut runs: Vec<(usize, f32, f32, f32)> = Vec::new();
    for cell in cells {
        let (y0, y1) = (top(cell.line), top(cell.line) + m.row_h);
        match runs
            .iter_mut()
            .find(|(start, _, _, end)| *start == cell.start && (end - y0).abs() < 0.5)
        {
            Some(run) => run.3 = y1,
            None => runs.push((cell.start, cell.indent, y0, y1)),
        }
    }
    for (start, indent, y0, y1) in runs {
        // Just left of the opening line's first character.
        let x = (origin_x + indent - m.char_w * 0.3).round() + 0.5;
        let color = if active == Some(start) {
            GUIDE_ACTIVE
        } else {
            GUIDE
        };
        painter.line_segment(
            [Pos2::new(x, y0), Pos2::new(x, y1)],
            Stroke::new(1.0_f32, color),
        );
    }
}

fn paint_folds(
    ui: &egui::Ui,
    painter: &egui::Painter,
    folds: &Folding,
    rows: &[(usize, Arc<Galley>)],
    origin: Pos2,
    top: &dyn Fn(usize) -> f32,
    m: &Metrics,
) {
    let hover_row = ui
        .input(|input| input.pointer.latest_pos())
        .filter(|pos| pos.x >= origin.x - FOLD_W && pos.x < origin.x)
        .map(|pos| ((pos.y - origin.y).max(0.0) / m.row_h) as usize);
    for (line, galley) in rows {
        if !folds.regions().iter().any(|region| region.start == *line) {
            continue;
        }
        let folded = folds.is_folded(*line);
        let y = top(*line);
        let hovered = hover_row.is_some_and(|row| folds.line_at(row) == *line);
        let color = if hovered {
            Color32::from_rgb(200, 200, 210)
        } else if folded {
            Color32::from_rgb(150, 150, 160)
        } else {
            Color32::from_rgb(95, 95, 105)
        };
        let center = Pos2::new(origin.x - FOLD_W / 2.0 - 1.0, y + m.row_h / 2.0);
        let s = 3.5;
        let points = if folded {
            vec![
                center + Vec2::new(-s * 0.6, -s),
                center + Vec2::new(s * 0.8, 0.0),
                center + Vec2::new(-s * 0.6, s),
            ]
        } else {
            vec![
                center + Vec2::new(-s, -s * 0.6),
                center + Vec2::new(s, -s * 0.6),
                center + Vec2::new(0.0, s * 0.8),
            ]
        };
        painter.add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
        if folded {
            let rect = Rect::from_min_size(
                Pos2::new(origin.x + galley.size().x + 6.0, y + 2.0),
                Vec2::new(m.char_w * 3.0 + 6.0, m.row_h - 4.0),
            );
            painter.rect_filled(rect, 3.0, Color32::from_rgb(55, 58, 68));
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "...",
                m.font.clone(),
                Color32::from_rgb(160, 160, 170),
            );
        }
    }
}

/// `page` is how many lines PageUp and PageDown move: one screenful.
fn apply_keys(
    ui: &mut egui::Ui,
    buffer: &mut Buffer,
    folds: &Folding,
    page: usize,
    keymap: &Keymap,
) -> Option<Command> {
    if buffer.has_extra_carets() {
        return apply_keys_each(ui, buffer, keymap);
    }
    // Tab over a selection moves its lines, as PhpStorm; Shift+Tab moves
    // them (or the caret's line) back.
    // Shift+Tab first: a plain-Tab check would take it too (egui matches
    // keys ignoring Shift).
    if ui.input_mut(|input| input.consume_key(egui::Modifiers::SHIFT, Key::Tab)) {
        buffer.outdent_lines();
    } else if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Tab)) {
        let (start, end) = buffer.selection();
        if start == end {
            buffer.insert("    ");
        } else {
            buffer.indent_lines();
        }
    }
    let mut action = None;
    let events = ui.input(|input| input.events.clone());
    // The letter of a shortcut that just ran (Alt+J) is not typed, even
    // when the modifier was released within the same frame.
    let mut shortcut_text = false;
    for event in events {
        match event {
            Event::Paste(text) => buffer.insert(&text),
            Event::Text(text) => {
                let mods = ui.input(|input| input.modifiers);
                // Alt+letter is a shortcut (Alt+J), not typing.
                let shortcut = mods.command || mods.ctrl || mods.alt;
                if !shortcut && !std::mem::take(&mut shortcut_text) && !buffer.smart_type(&text) {
                    buffer.insert(&text);
                }
            }
            Event::Copy => {
                if let Some(text) = buffer.selected_text() {
                    ui.output_mut(|output| output.copied_text = text);
                }
            }
            Event::Cut => {
                if let Some(text) = buffer.selected_text() {
                    ui.output_mut(|output| output.copied_text = text);
                    buffer.backspace();
                }
            }
            Event::Key {
                key,
                pressed: true,
                repeat,
                modifiers,
                ..
            } => {
                shortcut_text = false;
                if let Some(command) = keymap.lookup(Scope::Editor, key, modifiers) {
                    shortcut_text = modifiers.alt && !modifiers.ctrl;
                    match command {
                        Command::Undo => {
                            buffer.undo();
                        }
                        Command::Redo => {
                            buffer.redo();
                        }
                        Command::SelectAll => buffer.select_all(),
                        Command::SelectNextMatch => buffer.select_next_match(),
                        Command::UnselectMatch => buffer.unselect_last_match(),
                        Command::SelectAllMatches => buffer.select_all_matches(),
                        // A held Ctrl+/ would flip the comment on every repeat.
                        Command::ToggleComment if repeat => {}
                        other => action = Some(other),
                    }
                    continue;
                }
                let extend = modifiers.shift;
                match key {
                    Key::Backspace => buffer.smart_backspace(),
                    Key::Delete => buffer.delete_forward(),
                    Key::Enter => buffer.smart_enter(),
                    // A held Insert would flip the mode on every repeat.
                    Key::Insert if !repeat && !modifiers.any() => buffer.toggle_overwrite(),
                    Key::ArrowLeft => buffer.move_caret(Motion::Left, extend),
                    Key::ArrowRight => buffer.move_caret(Motion::Right, extend),
                    Key::ArrowUp => move_rows(buffer, folds, Motion::Up, 1, extend),
                    Key::ArrowDown => move_rows(buffer, folds, Motion::Down, 1, extend),
                    Key::PageUp => move_rows(buffer, folds, Motion::Up, page, extend),
                    Key::PageDown => move_rows(buffer, folds, Motion::Down, page, extend),
                    Key::Home if modifiers.command => {
                        buffer.move_caret(Motion::BufferStart, extend);
                    }
                    Key::End if modifiers.command => {
                        buffer.move_caret(Motion::BufferEnd, extend);
                    }
                    Key::Home => buffer.move_caret(Motion::Home, extend),
                    Key::End => buffer.move_caret(Motion::End, extend),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    action
}

/// A line under each problem, drawn only on visible lines.
///
/// An issue's byte range is mapped to lines through the rope, so an issue
/// far outside the view costs two O(log n) lookups and nothing else.
fn paint_underlines(
    painter: &egui::Painter,
    buffer: &Buffer,
    rows: &[(usize, Arc<Galley>)],
    left: f32,
    top: &dyn Fn(usize) -> f32,
    row_h: f32,
    underlines: &[Underline],
) {
    let (Some(first), Some(last)) = (rows.first(), rows.last()) else {
        return;
    };
    for issue in underlines {
        let stroke = match issue.severity {
            Severity::Error => Stroke::new(1.5_f32, Color32::from_rgb(235, 90, 90)),
            Severity::Warning => Stroke::new(1.5_f32, Color32::from_rgb(220, 180, 70)),
            Severity::Hint => Stroke::new(1.0_f32, Color32::from_rgb(110, 110, 120)),
        };
        let start = buffer.byte_to_char(issue.start);
        let end = buffer.byte_to_char(issue.end).max(start);
        let (start_line, end_line) = (buffer.line_of(start), buffer.line_of(end));
        if end_line < first.0 || start_line > last.0 {
            continue;
        }
        for (line, galley) in rows {
            if *line < start_line || *line > end_line {
                continue;
            }
            let line_start = buffer.line_start(*line);
            let from = start.saturating_sub(line_start).min(buffer.line_len(*line));
            let to = if *line == end_line {
                end - line_start
            } else {
                buffer.line_len(*line)
            };
            let x = |col: usize| {
                galley
                    .pos_from_ccursor(CCursor {
                        index: col,
                        prefer_next_row: false,
                    })
                    .min
                    .x
            };
            let start_x = left + x(from);
            // An empty range still gets a short mark, so it can be seen.
            let right = (left + x(to)).max(start_x + 6.0);
            let bottom = top(*line) + row_h - 1.0;
            painter.line_segment(
                [Pos2::new(start_x, bottom), Pos2::new(right, bottom)],
                stroke,
            );
        }
    }
}

/// Layout for one line: bytes `start..end` of `text`, split at every span,
/// selection, and search-mark boundary inside it.
///
/// `spans` and `marks` must be sorted by start and must not overlap; the
/// highlighter's `resolve` and `match_ranges` both guarantee that. The first
/// span that reaches this line is found by binary search, so the cost is
/// that of the line, not of the file.
fn line_job(
    text: &str,
    start: usize,
    end: usize,
    spans: &[Span],
    selections: &[(usize, usize)],
    marks: &[(usize, usize)],
) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    if start >= end {
        return job;
    }
    let spans = &spans[spans.partition_point(|span| span.end <= start)..];
    let marks = &marks[marks.partition_point(|&(_, mark_end)| mark_end <= start)..];
    let clip = |at: usize| at.clamp(start, end);

    let mut points = vec![start, end];
    for &(from, to) in selections {
        points.extend([clip(from), clip(to)]);
    }
    for span in spans.iter().take_while(|span| span.start < end) {
        points.extend([clip(span.start), clip(span.end)]);
    }
    for &(mark_start, mark_end) in marks
        .iter()
        .take_while(|&&(mark_start, _)| mark_start < end)
    {
        points.extend([clip(mark_start), clip(mark_end)]);
    }
    points.sort_unstable();
    points.dedup();

    let mut span_at = 0;
    let mut mark_at = 0;
    for pair in points.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        if !text.is_char_boundary(from) || !text.is_char_boundary(to) {
            continue;
        }
        while span_at < spans.len() && spans[span_at].end <= from {
            span_at += 1;
        }
        while mark_at < marks.len() && marks[mark_at].1 <= from {
            mark_at += 1;
        }
        let kind = spans
            .get(span_at)
            .filter(|span| span.start <= from)
            .map(|span| span.kind);
        let marked = marks
            .get(mark_at)
            .is_some_and(|&(mark_start, _)| mark_start <= from);
        let in_selection = selections.iter().any(|sel| from >= sel.0 && from < sel.1);
        job.append(
            &text[from..to],
            0.0,
            text_format(kind, in_selection, marked),
        );
    }
    job
}

fn text_format(kind: Option<Kind>, selected: bool, marked: bool) -> TextFormat {
    let background = if selected {
        SELECTION
    } else if marked {
        // Search hits sit on a gold band. A selection still paints blue.
        Color32::from_rgb(168, 124, 40)
    } else {
        Color32::TRANSPARENT
    };
    TextFormat {
        font_id: FontId::monospace(FONT_SIZE),
        color: kind
            .map(kind_color)
            .unwrap_or(Color32::from_rgb(212, 212, 216)),
        background,
        ..Default::default()
    }
}

pub fn kind_color(kind: Kind) -> Color32 {
    match kind {
        Kind::Keyword | Kind::Directive => Color32::from_rgb(197, 134, 192),
        Kind::String => Color32::from_rgb(206, 145, 120),
        Kind::Comment => Color32::from_rgb(106, 153, 85),
        Kind::Number | Kind::Constant => Color32::from_rgb(181, 206, 168),
        Kind::Function => Color32::from_rgb(220, 220, 170),
        Kind::Type => Color32::from_rgb(78, 201, 176),
        // HTML tag names, as VS Code's Dark+ paints them.
        Kind::Tag => Color32::from_rgb(86, 156, 214),
        Kind::Variable | Kind::Property => Color32::from_rgb(156, 220, 254),
        Kind::Operator | Kind::Punctuation => Color32::from_rgb(180, 180, 180),
    }
}

#[cfg(test)]
mod tests {

    /// Guides of `text` with every line visible: `(start, indent, line)`.
    fn guides_of(text: &str, caret: usize) -> (Vec<(usize, usize, usize)>, Option<usize>) {
        let lines: Vec<&str> = text.split('\n').collect();
        let mut indent = |line: usize| {
            let body = lines[line];
            (!body.trim().is_empty()).then(|| super::indent_of(body).len() as f32)
        };
        let visible: Vec<usize> = (0..lines.len()).collect();
        let (cells, active) = super::indent_guides(&mut indent, &visible, lines.len(), caret);
        let cells = cells
            .into_iter()
            .map(|cell| (cell.start, cell.indent as usize, cell.line))
            .collect();
        (cells, active)
    }

    #[test]
    fn guides_follow_html_tags_by_indent() {
        let text = "<div>\n    <div class=\"mt-4\">\n        {{ $links }}\n\n        <p>x</p>\n    </div>\n</div>";
        let (cells, active) = guides_of(text, 5);
        assert_eq!(
            cells,
            vec![
                (0, 0, 1),
                (0, 0, 2),
                (1, 4, 2),
                (0, 0, 3), // a blank line inside keeps both guides
                (1, 4, 3),
                (0, 0, 4),
                (1, 4, 4),
                (0, 0, 5), // </div> closes block 1: its guide stops above
            ]
        );
        assert_eq!(
            active,
            Some(1),
            "the caret on a closing line lights its block"
        );
        assert_eq!(guides_of(text, 1).1, Some(1), "on an opening line, too");
        assert_eq!(guides_of(text, 2).1, Some(1), "inside: the block around");
    }

    #[test]
    fn guides_start_from_blocks_above_the_screen() {
        let text = "fn a() {\n    if x {\n        one();\n        two();\n    }\n}";
        let lines: Vec<&str> = text.split('\n').collect();
        let mut indent = |line: usize| {
            let body = lines[line];
            (!body.trim().is_empty()).then(|| super::indent_of(body).len() as f32)
        };
        // Only lines 3..=4 on screen: the blocks opened on 0 and 1 go on.
        let (cells, _) = super::indent_guides(&mut indent, &[3, 4], lines.len(), 3);
        let cells: Vec<(usize, usize)> = cells.iter().map(|c| (c.start, c.line)).collect();
        assert_eq!(cells, vec![(0, 3), (1, 3), (0, 4)]);
    }

    use super::line_job;
    use crate::highlight::{Kind, Span};

    fn pieces(job: &egui::text::LayoutJob) -> Vec<String> {
        job.sections
            .iter()
            .map(|section| job.text[section.byte_range.clone()].to_string())
            .collect()
    }

    #[test]
    fn a_line_only_takes_its_own_slice_of_spans() {
        let text = "$a = 1;\necho $a;\n";
        let spans = [
            Span {
                start: 0,
                end: 2,
                kind: Kind::Variable,
            },
            Span {
                start: 8,
                end: 12,
                kind: Kind::Keyword,
            },
            Span {
                start: 13,
                end: 15,
                kind: Kind::Variable,
            },
        ];
        let job = line_job(text, 8, 16, &spans, &[], &[]);
        assert_eq!(job.text, "echo $a;");
        assert_eq!(pieces(&job), ["echo", " ", "$a", ";"]);
    }

    #[test]
    fn selection_and_marks_split_inside_the_line() {
        let text = "abcdef";
        let job = line_job(text, 0, 6, &[], &[(1, 3)], &[(4, 5)]);
        assert_eq!(pieces(&job), ["a", "bc", "d", "e", "f"]);
    }
}
