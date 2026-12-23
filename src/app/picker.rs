//! A search popup with a list under it: Find Action, Go to File, and later
//! Recent Files or Go to Class. Each caller turns its query into rows; this
//! module draws them and handles the keys.

use egui::{Color32, FontId, Key, Modifiers, Pos2, Rect, RichText, Sense, Vec2};

use super::icons::{self, ICON_SIZE};

/// Rows shown at most. Typing narrows the list; nobody scrolls past this.
pub const MAX_ROWS: usize = 50;

const ROW_HEIGHT: f32 = 24.0;
const SELECTED: Color32 = Color32::from_rgb(38, 62, 99);
const DETAIL: Color32 = Color32::from_rgb(125, 125, 135);

/// The text typed and the highlighted row. Kept while the popup is open.
#[derive(Default)]
pub struct PickerState {
    pub query: String,
    pub selected: usize,
}

/// One line of the list.
pub struct PickerRow<'a> {
    pub title: &'a str,
    /// Grey text after the title: a menu name, a folder.
    pub detail: &'a str,
    /// Right-aligned grey text: a shortcut.
    pub right: Option<String>,
    /// File name to draw a file-type icon for; `None` draws no icon.
    pub icon: Option<&'a str>,
}

pub enum PickerResult {
    None,
    /// Index into the rows passed this frame.
    Pick(usize),
    Close,
}

/// Draws the popup. `empty` is the line shown when there are no rows.
///
/// Up/Down move the highlight, Enter picks, Esc closes. They are read
/// before the text field, so it neither moves its caret nor loses focus.
pub fn show_picker(
    ctx: &egui::Context,
    id: &str,
    title: &str,
    hint: &str,
    empty: &str,
    state: &mut PickerState,
    rows: &[PickerRow<'_>],
) -> PickerResult {
    let (up, down, enter, escape) = ctx.input_mut(|input| {
        (
            input.consume_key(Modifiers::NONE, Key::ArrowUp),
            input.consume_key(Modifiers::NONE, Key::ArrowDown),
            input.consume_key(Modifiers::NONE, Key::Enter),
            input.consume_key(Modifiers::NONE, Key::Escape),
        )
    });
    if escape {
        return PickerResult::Close;
    }
    if !rows.is_empty() {
        if down {
            state.selected = (state.selected + 1) % rows.len();
        }
        if up {
            state.selected = (state.selected + rows.len() - 1) % rows.len();
        }
    }
    state.selected = state.selected.min(rows.len().saturating_sub(1));
    if enter && !rows.is_empty() {
        return PickerResult::Pick(state.selected);
    }

    let mut result = PickerResult::None;
    egui::Window::new(title)
        .id(egui::Id::new(id))
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .fixed_size([620.0, 0.0])
        .anchor(egui::Align2::CENTER_TOP, [0.0, 90.0])
        .show(ctx, |ui| {
            ui.label(RichText::new(title).strong());
            let edit = ui.add(
                egui::TextEdit::singleline(&mut state.query)
                    .hint_text(hint)
                    .desired_width(f32::INFINITY),
            );
            edit.request_focus();
            if edit.changed() {
                // The rows were built from the old query; draw again with the new one.
                state.selected = 0;
                ctx.request_repaint();
            }
            ui.add_space(4.0);
            if rows.is_empty() {
                ui.label(RichText::new(empty).color(Color32::GRAY));
                return;
            }
            // A fixed height from the row count: shrinking to the content
            // would keep the size of an earlier, shorter list.
            let height = (rows.len() as f32 * ROW_HEIGHT).min(420.0);
            egui::ScrollArea::vertical()
                .max_height(height)
                .min_scrolled_height(height)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (index, row) in rows.iter().enumerate() {
                        let response = draw_row(ui, row, index == state.selected);
                        if response.clicked() {
                            result = PickerResult::Pick(index);
                        }
                        if index == state.selected && (up || down) {
                            response.scroll_to_me(None);
                        }
                    }
                });
        });
    result
}

fn draw_row(ui: &mut egui::Ui, row: &PickerRow<'_>, selected: bool) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_HEIGHT), Sense::click());
    let painter = ui.painter_at(rect);
    if selected {
        painter.rect_filled(rect, 3.0, SELECTED);
    } else if response.hovered() {
        painter.rect_filled(rect, 3.0, Color32::from_rgb(44, 46, 54));
    }
    let mid = rect.center().y;
    let mut x = rect.left() + 6.0;
    if let Some(name) = row.icon {
        let icon = Rect::from_min_size(Pos2::new(x, mid - ICON_SIZE / 2.0), Vec2::splat(ICON_SIZE));
        icons::file(&painter, icon, name);
        x += ICON_SIZE + 6.0;
    }
    let title = painter.text(
        Pos2::new(x, mid),
        egui::Align2::LEFT_CENTER,
        row.title,
        FontId::proportional(13.5),
        Color32::from_rgb(220, 220, 226),
    );
    painter.text(
        Pos2::new(title.right() + 10.0, mid),
        egui::Align2::LEFT_CENTER,
        row.detail,
        FontId::proportional(12.5),
        DETAIL,
    );
    if let Some(right) = &row.right {
        painter.text(
            Pos2::new(rect.right() - 8.0, mid),
            egui::Align2::RIGHT_CENTER,
            right,
            FontId::proportional(12.5),
            DETAIL,
        );
    }
    response
}
