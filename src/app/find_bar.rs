//! Find and Replace bar for the open editor tab (Ctrl+F, Ctrl+R).
//! It floats over the code, like PhpStorm.

use egui::{Color32, Key, Pos2, Rect, RichText};

use crate::editor::Buffer;
use crate::fs::match_ranges;
use crate::text::{byte_to_char, char_to_byte};

/// The query and which hit is current. One bar is shared by every tab.
#[derive(Default)]
pub struct FindBar {
    open: bool,
    query: String,
    /// Query already applied to the caret. A difference means "jump once".
    applied: String,
    current: Option<usize>,
    /// Character index to search from when the query changes.
    origin: usize,
    /// Caret this bar last set. A different caret means the user moved it.
    placed_caret: Option<usize>,
    focus_query: bool,
    /// Ctrl+R: a second row with the replacement and its buttons.
    replace_mode: bool,
    replacement: String,
    /// Short result of the last Replace All, shown until the query changes.
    note: Option<String>,
}

impl FindBar {
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Byte ranges of the query in `text`. Empty when the bar is closed.
    ///
    /// The ranges are bytes because the editor paints UTF-8 slices.
    /// `text` is only borrowed for the scan.
    pub fn marks(&self, text: &str) -> Vec<(usize, usize)> {
        if !self.open || self.query.is_empty() {
            Vec::new()
        } else {
            match_ranges(text, &self.query)
        }
    }

    /// Opens the bar. A single-line selection becomes the query.
    ///
    /// `buffer` is borrowed, not taken. The bar copies the selected text.
    pub fn open_from(&mut self, buffer: &Buffer) {
        if let Some(selected) = buffer.selected_text() {
            if !selected.is_empty() && !selected.contains('\n') && selected.len() <= 512 {
                self.query = selected;
            }
        }
        self.open = true;
        self.focus_query = true;
        self.replace_mode = false;
        self.note = None;
        self.origin = buffer.selection().0;
        self.placed_caret = Some(buffer.cursor());
    }

    /// Ctrl+R: the find bar with the Replace row.
    pub fn open_replace_from(&mut self, buffer: &Buffer) {
        self.open_from(buffer);
        self.replace_mode = true;
    }

    /// Replaces the current hit and moves to the next one, as PhpStorm's
    /// «Заменить». With no current hit it only selects the next one, so
    /// nothing changes that the user has not seen highlighted.
    pub fn replace_current(&mut self, buffer: &mut Buffer) {
        if self.query.is_empty() {
            return;
        }
        let on_hit = {
            let text = buffer.text_ref();
            let marks = match_ranges(text, &self.query);
            let (start, end) = buffer.selection();
            let selected = (char_to_byte(text, start), char_to_byte(text, end));
            self.current
                .and_then(|index| marks.get(index))
                .is_some_and(|hit| *hit == selected)
        };
        if on_hit {
            buffer.replace_selection(&self.replacement);
            self.origin = buffer.cursor();
            self.current = None;
        }
        self.step(buffer, true);
    }

    /// Replaces every hit in one undo step. Returns how many.
    pub fn replace_all(&mut self, buffer: &mut Buffer) -> usize {
        if self.query.is_empty() {
            return 0;
        }
        let marks = match_ranges(buffer.text_ref(), &self.query);
        let count = buffer.replace_byte_ranges(&marks, &self.replacement);
        self.current = None;
        self.placed_caret = Some(buffer.cursor());
        self.note = Some(format!("Заменено: {count}"));
        count
    }

    /// Remembers a caret the user moved. Jumps once when the query changes.
    pub fn follow(&mut self, buffer: &mut Buffer) {
        if self.placed_caret != Some(buffer.cursor()) {
            self.origin = buffer.cursor();
            self.placed_caret = Some(buffer.cursor());
            self.current = None;
        }
        if self.query == self.applied {
            return;
        }
        self.applied = self.query.clone();
        self.note = None;
        if self.query.is_empty() {
            self.current = None;
            return;
        }
        let text = buffer.text();
        let marks = match_ranges(&text, &self.query);
        let Some(idx) = match_index_at(&marks, char_to_byte(&text, self.origin)) else {
            self.current = None;
            return;
        };
        self.select_at(buffer, &text, &marks, idx);
    }

    /// Moves to the next or previous hit and selects it.
    ///
    /// `forward` is Enter. `false` is Shift+Enter.
    pub fn step(&mut self, buffer: &mut Buffer, forward: bool) {
        if self.query.is_empty() {
            return;
        }
        let text = buffer.text();
        let marks = match_ranges(&text, &self.query);
        if marks.is_empty() {
            self.current = None;
            return;
        }
        let idx = match self.current {
            Some(i) if i < marks.len() && forward => (i + 1) % marks.len(),
            Some(i) if i < marks.len() => (i + marks.len() - 1) % marks.len(),
            _ => match_index_at(&marks, char_to_byte(&text, self.origin)).unwrap_or(0),
        };
        self.applied = self.query.clone();
        self.select_at(buffer, &text, &marks, idx);
    }

    fn select_at(&mut self, buffer: &mut Buffer, text: &str, marks: &[(usize, usize)], idx: usize) {
        let (start, end) = marks[idx];
        buffer.select_range(byte_to_char(text, start), byte_to_char(text, end));
        self.current = Some(idx);
        self.placed_caret = Some(buffer.cursor());
    }
}

/// First hit that still reaches past `origin_byte`, or the first hit if none do.
fn match_index_at(marks: &[(usize, usize)], origin_byte: usize) -> Option<usize> {
    if marks.is_empty() {
        return None;
    }
    Some(
        marks
            .iter()
            .position(|(_, end)| *end > origin_byte)
            .unwrap_or(0),
    )
}

fn count_label(find: &FindBar, hits: usize) -> String {
    if find.query.is_empty() {
        String::new()
    } else if hits == 0 {
        "0".to_string()
    } else if let Some(current) = find.current.filter(|index| *index < hits) {
        format!("{}/{}", current + 1, hits)
    } else {
        hits.to_string()
    }
}

/// Draws the bar over `editor_rect` and applies Enter, Shift+Enter, and Esc.
///
/// `buffer` is mutated only when the user steps to another hit.
/// `hits` is the match count the caller already computed for the marks,
/// so the text is not scanned a second time this frame.
pub fn show_find_bar(
    ctx: &egui::Context,
    find: &mut FindBar,
    buffer: &mut Buffer,
    editor_rect: Rect,
    hits: usize,
) {
    let anchor = Pos2::new(editor_rect.right() - 8.0, editor_rect.top() + 6.0);
    egui::Area::new(egui::Id::new("editor-find-bar"))
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::RIGHT_TOP)
        .fixed_pos(anchor)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut find.query)
                            .desired_width(220.0)
                            .hint_text("Найти")
                            .return_key(None),
                    );
                    if find.focus_query {
                        response.request_focus();
                        find.focus_query = false;
                    }
                    if arrow_button(ui, true)
                        .on_hover_text("Предыдущее (Shift+Enter)")
                        .clicked()
                    {
                        find.step(buffer, false);
                        ctx.request_repaint();
                    }
                    if arrow_button(ui, false)
                        .on_hover_text("Следующее (Enter)")
                        .clicked()
                    {
                        find.step(buffer, true);
                        ctx.request_repaint();
                    }
                    ui.label(
                        RichText::new(count_label(find, hits))
                            .color(Color32::from_rgb(180, 180, 190)),
                    );
                    if ui.button("×").clicked() {
                        find.open = false;
                    }
                    if response.has_focus() {
                        // Shift+Enter first: a plain Enter match also accepts Shift.
                        if ui.input_mut(|input| {
                            input.consume_key(egui::Modifiers::SHIFT, Key::Enter)
                        }) {
                            find.step(buffer, false);
                            ctx.request_repaint();
                        } else if ui
                            .input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Enter))
                        {
                            find.step(buffer, true);
                            ctx.request_repaint();
                        }
                    }
                    if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape)) {
                        find.open = false;
                    }
                });
                if find.replace_mode {
                    replace_row(ui, find, buffer);
                }
            });
        });
}

/// Up or down chevron, painted: the UI font has no arrow glyphs, and
/// "↑"/"↓" used to show as empty boxes.
fn arrow_button(ui: &mut egui::Ui, up: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(22.0, 20.0), egui::Sense::click());
    let painter = ui.painter_at(rect);
    if response.hovered() {
        painter.rect_filled(rect, 3.0, Color32::from_rgb(60, 62, 70));
    }
    let c = rect.center();
    let (dx, dy) = (4.5, if up { -2.2 } else { 2.2 });
    painter.add(egui::Shape::line(
        vec![
            Pos2::new(c.x - dx, c.y - dy),
            Pos2::new(c.x, c.y + dy),
            Pos2::new(c.x + dx, c.y - dy),
        ],
        egui::Stroke::new(1.6_f32, Color32::from_rgb(210, 210, 218)),
    ));
    response
}

/// Second row of the bar: the replacement and its two buttons.
/// Enter in the field replaces the current hit, as in PhpStorm.
fn replace_row(ui: &mut egui::Ui, find: &mut FindBar, buffer: &mut Buffer) {
    ui.horizontal(|ui| {
        let field = ui.add(
            egui::TextEdit::singleline(&mut find.replacement)
                .desired_width(220.0)
                .hint_text("Заменить на")
                .return_key(None),
        );
        let enter = field.has_focus()
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Enter));
        if ui.button("Заменить").clicked() || enter {
            find.replace_current(buffer);
            ui.ctx().request_repaint();
        }
        if ui.button("Заменить все").clicked() {
            find.replace_all(buffer);
            ui.ctx().request_repaint();
        }
        if let Some(note) = &find.note {
            ui.label(RichText::new(note).color(Color32::from_rgb(150, 200, 150)));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{match_index_at, FindBar};
    use crate::editor::Buffer;

    fn bar(query: &str, replacement: &str) -> FindBar {
        FindBar {
            open: true,
            query: query.to_string(),
            replace_mode: true,
            replacement: replacement.to_string(),
            ..FindBar::default()
        }
    }

    #[test]
    fn replace_first_selects_then_replaces_then_moves_on() {
        let mut buffer = Buffer::new();
        buffer.insert("$a + $a + $a");
        buffer.set_cursor(0, false);
        let mut find = bar("$a", "$b");
        find.follow(&mut buffer);
        // The first hit is selected by typing the query, not replaced yet.
        assert_eq!(buffer.selected_text().as_deref(), Some("$a"));
        find.replace_current(&mut buffer);
        assert_eq!(buffer.text(), "$b + $a + $a");
        // ...and the next hit is now selected.
        assert_eq!(buffer.selection(), (5, 7));
        assert_eq!(find.replace_all(&mut buffer), 2);
        assert_eq!(buffer.text(), "$b + $b + $b");
        buffer.undo();
        assert_eq!(buffer.text(), "$b + $a + $a");
    }

    #[test]
    fn replace_without_a_selected_hit_only_selects() {
        let mut buffer = Buffer::new();
        buffer.insert("x foo");
        buffer.set_cursor(0, false);
        let mut find = bar("foo", "bar");
        find.applied = find.query.clone();
        find.replace_current(&mut buffer);
        assert_eq!(buffer.text(), "x foo");
        assert_eq!(buffer.selected_text().as_deref(), Some("foo"));
    }

    #[test]
    fn match_index_starts_at_the_caret_and_wraps() {
        let marks = [(0, 3), (10, 13), (20, 23)];
        assert_eq!(match_index_at(&marks, 0), Some(0));
        assert_eq!(match_index_at(&marks, 10), Some(1));
        assert_eq!(match_index_at(&marks, 13), Some(2));
        assert_eq!(match_index_at(&marks, 23), Some(0));
        assert_eq!(match_index_at(&[], 0), None);
    }
}
