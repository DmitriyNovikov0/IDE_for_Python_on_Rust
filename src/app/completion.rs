//! Code completion: the list of suggestions under the caret, filled by the
//! file's language server. It opens by itself while a word is typed (and
//! after `.`, `->`, `::` and the server's other trigger characters), or on
//! Ctrl+Space. ↑/↓ choose, Enter or Tab insert, Esc closes.

use std::path::PathBuf;

use egui::{Color32, Pos2, Sense, Vec2};

use crate::fuzzy::fuzzy_score;
use crate::lsp::{Encoding, LspCompletion};

/// Rows shown at once; the rest scroll.
const VISIBLE: usize = 10;
const ROW_H: f32 = 22.0;
const WIDTH: f32 = 460.0;
/// At most this many rows are kept after filtering.
const LIMIT: usize = 200;

/// An open list.
pub struct Completion {
    /// Server key and file the list belongs to.
    pub server: String,
    pub path: PathBuf,
    /// The request whose answer is awaited (or was shown).
    pub id: i64,
    pub encoding: Encoding,
    /// Character index where the typed word starts: the text from here to
    /// the caret filters the list and is replaced on insert.
    pub start: usize,
    pub items: Vec<LspCompletion>,
    /// The server's list depends on the prefix: ask again on each key.
    pub incomplete: bool,
    /// No answer yet for `id`.
    pub waiting: bool,
    /// Opened with Ctrl+Space: an empty answer is reported, not hidden.
    pub manual: bool,
    /// Indices into `items`, best first.
    pub shown: Vec<usize>,
    pub selected: usize,
    /// The selection moved by key: scroll it into view once.
    scroll_to_selected: bool,
}

impl Completion {
    pub fn new(
        server: String,
        path: PathBuf,
        id: i64,
        encoding: Encoding,
        start: usize,
        manual: bool,
    ) -> Self {
        Self {
            server,
            path,
            id,
            encoding,
            start,
            items: Vec::new(),
            incomplete: false,
            waiting: true,
            manual,
            shown: Vec::new(),
            selected: 0,
            scroll_to_selected: false,
        }
    }

    /// Takes the server's answer and filters it by `prefix`.
    pub fn fill(&mut self, items: Vec<LspCompletion>, incomplete: bool, prefix: &str) {
        self.items = items;
        self.incomplete = incomplete;
        self.waiting = false;
        self.refilter(prefix);
    }

    /// Keeps the items that match what is typed, best first: a match at
    /// the start of the name before one inside it, then the server's order.
    pub fn refilter(&mut self, prefix: &str) {
        let wanted = prefix.trim_start_matches('$').to_lowercase();
        let mut scored: Vec<(i32, usize)> = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(index, item)| {
                let name = item.filter.trim_start_matches('$');
                let score = fuzzy_score(name, &wanted)?;
                let starts = name.to_lowercase().starts_with(&wanted);
                Some((score + if starts { 1000 } else { 0 }, index))
            })
            .collect();
        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| self.items[a.1].sort.cmp(&self.items[b.1].sort))
        });
        self.shown = scored.into_iter().take(LIMIT).map(|(_, i)| i).collect();
        self.selected = 0;
        self.scroll_to_selected = true;
    }

    pub fn current(&self) -> Option<&LspCompletion> {
        self.items.get(*self.shown.get(self.selected)?)
    }

    fn step(&mut self, by: isize) {
        if self.shown.is_empty() {
            return;
        }
        let last = self.shown.len() as isize - 1;
        let next = self.selected as isize + by;
        // Arrows wrap around at the ends; pages stop there.
        self.selected = if by.abs() == 1 {
            next.rem_euclid(last + 1) as usize
        } else {
            next.clamp(0, last) as usize
        };
        self.scroll_to_selected = true;
    }
}

/// What the list wants after the keys or clicks of this frame.
#[derive(Debug, PartialEq, Eq)]
pub enum PopupAction {
    None,
    /// Insert the selected item.
    Accept,
    Close,
}

/// Takes ↑ ↓ PageUp PageDown Enter Tab Esc before the editor sees them.
pub fn handle_keys(ctx: &egui::Context, completion: &mut Completion) -> PopupAction {
    let none = egui::Modifiers::NONE;
    let consume = |key| ctx.input_mut(|input| input.consume_key(none, key));
    if consume(egui::Key::Escape) {
        return PopupAction::Close;
    }
    if completion.shown.is_empty() {
        return PopupAction::None;
    }
    if consume(egui::Key::ArrowDown) {
        completion.step(1);
    }
    if consume(egui::Key::ArrowUp) {
        completion.step(-1);
    }
    if consume(egui::Key::PageDown) {
        completion.step(VISIBLE as isize);
    }
    if consume(egui::Key::PageUp) {
        completion.step(-(VISIBLE as isize));
    }
    if consume(egui::Key::Enter) || consume(egui::Key::Tab) {
        return PopupAction::Accept;
    }
    PopupAction::None
}

/// Draws the list with its top-left corner at `anchor` (under the caret).
pub fn show_popup(ctx: &egui::Context, completion: &mut Completion, anchor: Pos2) -> PopupAction {
    if completion.shown.is_empty() {
        return PopupAction::None;
    }
    let mut action = PopupAction::None;
    let rows = completion.shown.len().min(VISIBLE);
    // Below the caret, or above it when the screen ends first.
    let screen = ctx.screen_rect();
    let height = rows as f32 * ROW_H + 8.0;
    let mut pos = anchor;
    if pos.y + height > screen.bottom() {
        pos.y = (anchor.y - height - 20.0).max(screen.top());
    }
    pos.x = pos.x.min(screen.right() - WIDTH - 4.0).max(screen.left());
    // The area keeps its last size and would cut a longer list: one id
    // per row count lets it measure the new size.
    egui::Area::new(egui::Id::new(("completion-popup", rows)))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style())
                .inner_margin(4.0)
                .show(ui, |ui| {
                    ui.set_width(WIDTH);
                    let gap = ui.spacing().item_spacing.y;
                    let list_height = rows as f32 * ROW_H + rows.saturating_sub(1) as f32 * gap;
                    // A fixed height: shrinking to the content would keep
                    // the size of the last, shorter list when it grows.
                    egui::ScrollArea::vertical()
                        .max_height(list_height)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let scroll = std::mem::take(&mut completion.scroll_to_selected);
                            for (row, &index) in completion.shown.iter().enumerate() {
                                let item = &completion.items[index];
                                let chosen = row == completion.selected;
                                let response = item_row(ui, item, chosen);
                                if chosen && scroll {
                                    response.scroll_to_me(None);
                                }
                                if response.clicked() {
                                    completion.selected = row;
                                    action = PopupAction::Accept;
                                }
                            }
                        });
                });
        });
    action
}

fn item_row(ui: &mut egui::Ui, item: &LspCompletion, chosen: bool) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_H), Sense::click());
    let painter = ui.painter();
    if chosen {
        painter.rect_filled(rect, 3.0, Color32::from_rgb(38, 79, 120));
    } else if response.hovered() {
        painter.rect_filled(rect, 3.0, Color32::from_rgb(44, 46, 54));
    }
    let (letter, color) = badge(item.kind);
    let badge_rect =
        egui::Rect::from_center_size(rect.left_center() + Vec2::new(12.0, 0.0), Vec2::splat(16.0));
    painter.rect_filled(badge_rect, 3.0, color.gamma_multiply(0.35));
    painter.text(
        badge_rect.center(),
        egui::Align2::CENTER_CENTER,
        letter,
        egui::FontId::monospace(11.0),
        color,
    );
    let font = egui::FontId::monospace(13.0);
    let label = painter.layout_no_wrap(
        item.label.clone(),
        font.clone(),
        Color32::from_rgb(220, 222, 228),
    );
    let label_width = label.size().x;
    let top = rect.center().y - label.size().y / 2.0;
    painter.galley(Pos2::new(rect.left() + 26.0, top), label, Color32::WHITE);
    // The type or signature fills what is left, cut from the right.
    let room = rect.width() - 26.0 - label_width - 20.0;
    if !item.detail.is_empty() && room > 40.0 {
        let max = (room / 7.0) as usize;
        let detail: String = if item.detail.chars().count() > max {
            let mut cut: String = item.detail.chars().take(max.saturating_sub(1)).collect();
            cut.push('…');
            cut
        } else {
            item.detail.clone()
        };
        let galley = painter.layout_no_wrap(
            detail,
            egui::FontId::proportional(12.0),
            Color32::from_rgb(135, 135, 145),
        );
        let x = rect.right() - 8.0 - galley.size().x;
        let y = rect.center().y - galley.size().y / 2.0;
        painter.galley(Pos2::new(x, y), galley, Color32::GRAY);
    }
    response
}

/// Letter and color for an LSP CompletionItemKind, as PhpStorm's icons.
fn badge(kind: u8) -> (&'static str, Color32) {
    let purple = Color32::from_rgb(190, 140, 230);
    let blue = Color32::from_rgb(110, 160, 240);
    let orange = Color32::from_rgb(230, 160, 80);
    let green = Color32::from_rgb(120, 200, 140);
    let grey = Color32::from_rgb(160, 160, 170);
    match kind {
        2 | 4 => ("m", purple),
        3 => ("f", purple),
        5 | 10 => ("p", orange),
        6 => ("v", blue),
        7 | 22 => ("c", blue),
        8 => ("I", green),
        9 => ("n", grey),
        13 | 20 => ("e", green),
        14 => ("k", orange),
        21 => ("C", orange),
        15 => ("s", grey),
        17 => ("F", grey),
        18 => ("r", green),
        _ => ("t", grey),
    }
}

#[cfg(test)]
mod tests {
    use super::Completion;
    use crate::lsp::{Encoding, LspCompletion};

    fn item(label: &str, sort: &str) -> LspCompletion {
        LspCompletion {
            label: label.into(),
            kind: 3,
            detail: String::new(),
            filter: label.into(),
            sort: sort.into(),
            insert: label.into(),
            edit: None,
            extra: Vec::new(),
        }
    }

    fn list() -> Completion {
        Completion::new("x".into(), "a".into(), 1, Encoding::Utf16, 0, false)
    }

    #[test]
    fn names_starting_with_the_prefix_come_first() {
        let mut completion = list();
        completion.fill(
            vec![
                item("isUserName", "1"),
                item("userName", "2"),
                item("other", "0"),
            ],
            false,
            "use",
        );
        let labels: Vec<&str> = completion
            .shown
            .iter()
            .map(|&i| completion.items[i].label.as_str())
            .collect();
        assert_eq!(labels, ["userName", "isUserName"]);
        assert_eq!(completion.current().unwrap().label, "userName");
    }

    #[test]
    fn php_variables_match_with_or_without_the_dollar() {
        let mut completion = list();
        completion.fill(vec![item("$user", "1"), item("$id", "2")], false, "$us");
        assert_eq!(completion.shown.len(), 1);
        completion.refilter("us");
        assert_eq!(completion.shown.len(), 1);
    }

    #[test]
    fn arrows_wrap_and_pages_stop() {
        let mut completion = list();
        let items = (0..30)
            .map(|i| item(&format!("a{i}"), &format!("{i:02}")))
            .collect();
        completion.fill(items, false, "");
        completion.step(-1);
        assert_eq!(completion.selected, 29);
        completion.step(1);
        assert_eq!(completion.selected, 0);
        completion.step(-10);
        assert_eq!(completion.selected, 0);
    }
}
