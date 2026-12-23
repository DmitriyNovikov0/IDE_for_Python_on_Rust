//! The row (or rows) of open files above the editor, styled after PhpStorm.
//!
//! Two layouts, chosen in Settings: one scrolling strip with ◀ ▶ buttons,
//! or several wrapped rows. Both end with a ⋮ button listing every tab.

use std::path::Path;

use egui::{Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, Vec2};

use super::icons::{self, ICON_SIZE};
use crate::settings::TabLayout;

const TAB_HEIGHT: f32 = 30.0;
const PAD: f32 = 10.0;
const GAP: f32 = 6.0;
const CLOSE_SIZE: f32 = 16.0;
const BUTTON_WIDTH: f32 = 22.0;
/// How far one press of ◀ or ▶ moves the strip.
const SCROLL_STEP: f32 = 240.0;

const TEXT: Color32 = Color32::from_rgb(200, 200, 206);
const ACTIVE_TEXT: Color32 = Color32::from_rgb(235, 235, 240);
const ACTIVE_BG: Color32 = Color32::from_rgb(43, 45, 52);
const HOVER_BG: Color32 = Color32::from_rgb(38, 40, 46);
const ACCENT: Color32 = Color32::from_rgb(53, 116, 240);
const DIRTY: Color32 = Color32::from_rgb(110, 160, 240);
const MUTED: Color32 = Color32::from_rgb(140, 140, 150);
const DISABLED: Color32 = Color32::from_rgb(80, 80, 88);

/// What the bar needs to know about one tab.
pub struct TabInfo<'a> {
    pub name: &'a str,
    pub path: Option<&'a Path>,
    pub dirty: bool,
    /// A database table, not a file.
    pub table: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabBarAction {
    None,
    Select(usize),
    Close(usize),
}

/// Scroll position of the strip. Lives in the workspace, so it survives
/// between frames and is dropped with the folder.
#[derive(Default)]
pub struct TabStrip {
    offset: f32,
    /// The active index last brought into view. A change scrolls again.
    revealed: Option<usize>,
}

/// Draws the bar and reports at most one click.
pub fn show_tab_bar(
    ui: &mut egui::Ui,
    tabs: &[TabInfo<'_>],
    active: usize,
    layout: TabLayout,
    strip: &mut TabStrip,
) -> TabBarAction {
    let mut action = TabBarAction::None;
    match layout {
        TabLayout::Wrap => {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(2.0, 2.0);
                for (index, info) in tabs.iter().enumerate() {
                    take(&mut action, tab(ui, index, info, index == active).0);
                }
                take(&mut action, all_tabs_menu(ui, tabs, active));
            });
        }
        TabLayout::Scroll => {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(2.0, 0.0);
                action = scroll_strip(ui, tabs, active, strip);
            });
        }
    }
    let (line, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter()
        .rect_filled(line, 0.0, Color32::from_rgb(50, 52, 60));
    action
}

/// One row: ◀ [tabs, clipped and offset] ▶ ⋮.
fn scroll_strip(
    ui: &mut egui::Ui,
    tabs: &[TabInfo<'_>],
    active: usize,
    strip: &mut TabStrip,
) -> TabBarAction {
    let mut action = TabBarAction::None;
    let viewport_width = (ui.available_width() - 3.0 * (BUTTON_WIDTH + 2.0)).max(60.0);

    // Widths first, so the buttons know whether there is anything to scroll.
    let widths: Vec<f32> = tabs.iter().map(|info| tab_width(ui, info)).collect();
    let content_width: f32 =
        widths.iter().sum::<f32>() + 2.0 * widths.len().saturating_sub(1) as f32;
    let max_offset = (content_width - viewport_width).max(0.0);

    if strip.revealed != Some(active) {
        let left: f32 = widths[..active.min(widths.len())]
            .iter()
            .map(|w| w + 2.0)
            .sum();
        let right = left + widths.get(active).copied().unwrap_or(0.0);
        if left < strip.offset {
            strip.offset = left;
        } else if right > strip.offset + viewport_width {
            strip.offset = right - viewport_width;
        }
        strip.revealed = Some(active);
    }
    strip.offset = strip.offset.clamp(0.0, max_offset);

    if arrow_button(ui, false, strip.offset > 0.5).clicked() {
        strip.offset = (strip.offset - SCROLL_STEP).max(0.0);
    }

    let (viewport, _) =
        ui.allocate_exact_size(Vec2::new(viewport_width, TAB_HEIGHT), Sense::hover());
    // The mouse wheel over the strip scrolls it sideways, as in PhpStorm.
    if ui.rect_contains_pointer(viewport) {
        let delta = ui.input(|input| input.smooth_scroll_delta);
        let step = if delta.x.abs() > delta.y.abs() {
            delta.x
        } else {
            delta.y
        };
        if step != 0.0 {
            strip.offset = (strip.offset - step).clamp(0.0, max_offset);
        }
    }
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(Rect::from_min_size(
                viewport.min - Vec2::new(strip.offset, 0.0),
                Vec2::new(content_width.max(viewport_width), TAB_HEIGHT),
            ))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    child.set_clip_rect(viewport.intersect(ui.clip_rect()));
    child.spacing_mut().item_spacing = Vec2::new(2.0, 0.0);
    for (index, info) in tabs.iter().enumerate() {
        let (result, rect) = tab(&mut child, index, info, index == active);
        // A tab scrolled out of view must not take clicks meant for the buttons.
        if rect.intersects(viewport) {
            take(&mut action, result);
        }
    }

    if arrow_button(ui, true, strip.offset < max_offset - 0.5).clicked() {
        strip.offset = (strip.offset + SCROLL_STEP).min(max_offset);
    }
    take(&mut action, all_tabs_menu(ui, tabs, active));
    action
}

fn take(action: &mut TabBarAction, next: TabBarAction) {
    if next != TabBarAction::None {
        *action = next;
    }
}

fn tab_width(ui: &egui::Ui, info: &TabInfo<'_>) -> f32 {
    let text = ui
        .painter()
        .layout_no_wrap(info.name.to_string(), FontId::proportional(13.5), TEXT)
        .size()
        .x;
    PAD + ICON_SIZE + GAP + text + GAP + CLOSE_SIZE + PAD * 0.6
}

/// One tab: icon, name, and a close slot. Returns the click and the tab's rect.
///
/// The close slot shows a dot for unsaved files and turns into × on hover.
/// A middle click anywhere on the tab closes it, as in PhpStorm.
fn tab(ui: &mut egui::Ui, index: usize, info: &TabInfo<'_>, active: bool) -> (TabBarAction, Rect) {
    let width = tab_width(ui, info);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, TAB_HEIGHT), Sense::click());
    let close_rect = Rect::from_center_size(
        Pos2::new(rect.right() - PAD * 0.6 - CLOSE_SIZE / 2.0, rect.center().y),
        Vec2::splat(CLOSE_SIZE),
    );
    let close = ui.interact(close_rect, response.id.with("close"), Sense::click());

    if ui.is_rect_visible(rect) {
        let painter = ui.painter_at(rect);
        let hovered = response.hovered() || close.hovered();
        if active {
            painter.rect_filled(rect, 4.0, ACTIVE_BG);
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(rect.left() + 2.0, rect.bottom() - 2.5),
                    Pos2::new(rect.right() - 2.0, rect.bottom()),
                ),
                1.0,
                ACCENT,
            );
        } else if hovered {
            painter.rect_filled(rect, 4.0, HOVER_BG);
        }
        let icon = Rect::from_min_size(
            Pos2::new(rect.left() + PAD, rect.center().y - ICON_SIZE / 2.0),
            Vec2::splat(ICON_SIZE),
        );
        if info.table {
            icons::table(&painter, icon);
        } else {
            icons::file(&painter, icon, info.name);
        }
        painter.text(
            Pos2::new(icon.right() + GAP, rect.center().y),
            egui::Align2::LEFT_CENTER,
            info.name,
            FontId::proportional(13.5),
            if active { ACTIVE_TEXT } else { TEXT },
        );
        if close.hovered() {
            painter.rect_filled(close_rect, 3.0, Color32::from_rgb(64, 66, 74));
        }
        if hovered || (active && !info.dirty) {
            cross(
                &painter,
                close_rect,
                if close.hovered() { ACTIVE_TEXT } else { MUTED },
            );
        } else if info.dirty {
            painter.circle_filled(close_rect.center(), 3.5, DIRTY);
        }
    }

    let response = match info.path {
        Some(path) => response.on_hover_text(path.display().to_string()),
        None => response,
    };
    let action = if close.clicked() || response.middle_clicked() {
        TabBarAction::Close(index)
    } else if response.clicked() {
        TabBarAction::Select(index)
    } else {
        TabBarAction::None
    };
    (action, rect)
}

fn cross(painter: &egui::Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let s = 3.5;
    let stroke = Stroke::new(1.3_f32, color);
    painter.line_segment([c + Vec2::new(-s, -s), c + Vec2::new(s, s)], stroke);
    painter.line_segment([c + Vec2::new(-s, s), c + Vec2::new(s, -s)], stroke);
}

/// ◀ or ▶, painted. Greyed out and inert at the end of the strip.
fn arrow_button(ui: &mut egui::Ui, right: bool, enabled: bool) -> egui::Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(BUTTON_WIDTH, TAB_HEIGHT), sense);
    let painter = ui.painter_at(rect);
    if enabled && response.hovered() {
        painter.rect_filled(rect.shrink(2.0), 3.0, HOVER_BG);
    }
    let c = rect.center();
    let s = 4.0;
    let (tip, back) = if right {
        (s * 0.5, -s * 0.5)
    } else {
        (-s * 0.5, s * 0.5)
    };
    let points = vec![
        Pos2::new(c.x + back, c.y - s),
        Pos2::new(c.x + tip, c.y),
        Pos2::new(c.x + back, c.y + s),
    ];
    let color = if enabled { TEXT } else { DISABLED };
    painter.add(Shape::line(points, Stroke::new(1.6_f32, color)));
    let hint = if right {
        "Прокрутить вправо"
    } else {
        "Прокрутить влево"
    };
    response.on_hover_text(hint)
}

/// ⋮ button with every open tab, so a hidden one is always one click away.
fn all_tabs_menu(ui: &mut egui::Ui, tabs: &[TabInfo<'_>], active: usize) -> TabBarAction {
    let mut action = TabBarAction::None;
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(BUTTON_WIDTH, TAB_HEIGHT), Sense::click());
    let painter = ui.painter_at(rect);
    if response.hovered() {
        painter.rect_filled(rect.shrink(2.0), 3.0, HOVER_BG);
    }
    for dy in [-5.0, 0.0, 5.0] {
        painter.circle_filled(rect.center() + Vec2::new(0.0, dy), 1.6, TEXT);
    }
    let response = response.on_hover_text("Все открытые вкладки");
    let popup = ui.make_persistent_id("all-tabs-popup");
    if response.clicked() {
        ui.memory_mut(|memory| memory.toggle_popup(popup));
    }
    egui::popup::popup_below_widget(
        ui,
        popup,
        &response,
        egui::PopupCloseBehavior::CloseOnClick,
        |ui| {
            ui.set_min_width(220.0);
            for (index, info) in tabs.iter().enumerate() {
                let marker = if info.dirty { "• " } else { "" };
                let text = egui::RichText::new(format!("{marker}{}", info.name));
                if ui.selectable_label(index == active, text).clicked() {
                    action = TabBarAction::Select(index);
                }
            }
        },
    );
    action
}
