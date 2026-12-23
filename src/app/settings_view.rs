//! «Файл → Настройки…»: a PhpStorm-style window with OK / Отмена / Применить.
//!
//! The window edits a draft copy. «Применить» and «ОК» copy the draft into
//! the live settings and save them to disk; «Отмена» drops the draft.

use std::path::PathBuf;

use egui::{Color32, RichText};

use super::servers::LanguageRow;
use crate::settings::{Settings, TabLayout};

/// The page on the right of the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum Page {
    #[default]
    Tabs,
    Languages,
}

const DIM: Color32 = Color32::from_rgb(140, 140, 150);
const OK: Color32 = Color32::from_rgb(110, 190, 120);
const MISSING: Color32 = Color32::from_rgb(220, 180, 80);
const BROKEN: Color32 = Color32::from_rgb(235, 100, 100);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsAction {
    None,
    /// Use the draft now and keep the window open.
    Apply,
    /// Use the draft and close.
    Ok,
    /// Close without using the draft.
    Cancel,
}

/// Draws the window around `draft`. `current` is what is in effect now,
/// used to enable «Применить» only when something changed.
/// `languages` and `roots` fill the «Языки» page, which only shows them.
pub fn show_settings(
    ctx: &egui::Context,
    draft: &mut Settings,
    current: &Settings,
    languages: &[LanguageRow],
    roots: &[PathBuf],
) -> SettingsAction {
    let mut action = SettingsAction::None;
    let page_id = egui::Id::new("settings-page");
    let mut page: Page = ctx.data(|data| data.get_temp(page_id)).unwrap_or_default();
    let mut open = true;
    egui::Window::new("Настройки")
        .id(egui::Id::new("settings-window"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(720.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.horizontal_top(|ui| {
                // Fixed height: a vertical separator otherwise takes all the
                // height it can get and pushes the buttons out of the window.
                ui.set_height(380.0);
                ui.vertical(|ui| {
                    ui.set_width(150.0);
                    ui.label(RichText::new("Редактор").color(Color32::from_rgb(150, 150, 160)));
                    ui.selectable_value(&mut page, Page::Tabs, "   Вкладки редактора");
                    ui.selectable_value(&mut page, Page::Languages, "   Языки");
                });
                ui.separator();
                ui.vertical(|ui| {
                    ui.set_width(540.0);
                    match page {
                        Page::Tabs => tabs_page(ui, draft),
                        Page::Languages => languages_page(ui, languages, roots),
                    }
                });
            });
            ui.add_space(12.0);
            ui.separator();
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let changed = draft != current;
                    if ui
                        .add_enabled(changed, egui::Button::new("Применить"))
                        .clicked()
                    {
                        action = SettingsAction::Apply;
                    }
                    if ui.button("Отмена").clicked() {
                        action = SettingsAction::Cancel;
                    }
                    if ui.button("ОК").clicked() {
                        action = SettingsAction::Ok;
                    }
                });
            });
        });
    ctx.data_mut(|data| data.insert_temp(page_id, page));
    if !open || ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        action = SettingsAction::Cancel;
    }
    action
}

fn tabs_page(ui: &mut egui::Ui, draft: &mut Settings) {
    ui.heading("Вкладки редактора");
    ui.add_space(6.0);
    ui.label("Когда вкладки не помещаются в одну строку:");
    ui.add_space(4.0);
    ui.radio_value(
        &mut draft.tab_layout,
        TabLayout::Scroll,
        "Одна строка с прокруткой (стрелки по краям и колесо мыши)",
    );
    ui.radio_value(
        &mut draft.tab_layout,
        TabLayout::Wrap,
        "Несколько строк, как в PhpStorm",
    );
    ui.add_space(4.0);
    ui.label(
        RichText::new("Кнопка с тремя точками в конце полосы открывает список всех вкладок.")
            .color(DIM),
    );
}

/// Every language, its files, its grammar and its server. Read-only: a
/// package is added by putting its folder into one of `roots`.
fn languages_page(ui: &mut egui::Ui, languages: &[LanguageRow], roots: &[PathBuf]) {
    ui.heading("Языки");
    ui.add_space(4.0);
    ui.label(
        RichText::new(
            "Язык файла выбирается по расширению; сменить его можно щелчком по названию языка в строке состояния.",
        )
        .color(DIM),
    );
    ui.add_space(6.0);
    egui::ScrollArea::vertical()
        .max_height(270.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            egui::Grid::new("languages-grid")
                .num_columns(3)
                .spacing([14.0, 6.0])
                .striped(true)
                .show(ui, |ui| {
                    ui.label(RichText::new("Язык").strong());
                    ui.label(RichText::new("Файлы").strong());
                    ui.label(RichText::new("Языковой сервер").strong());
                    ui.end_row();
                    for row in languages {
                        language_row(ui, row);
                        ui.end_row();
                    }
                });
        });
    ui.add_space(6.0);
    let folders = roots
        .iter()
        .map(|root| crate::fs::pretty_path(root))
        .collect::<Vec<_>>()
        .join(";  ");
    ui.label(
        RichText::new(format!("Папки пакетов: {folders}"))
            .color(DIM)
            .small(),
    );
    ui.label(
        RichText::new("Новый пакет: папка с package.json, grammar.dll и highlights.scm; затем перезапуск IDE.")
            .color(DIM)
            .small(),
    );
}

fn language_row(ui: &mut egui::Ui, row: &LanguageRow) {
    match &row.grammar {
        Ok(()) => ui.label(&row.name),
        Err(err) => ui
            .label(RichText::new(format!("{} (без подсветки)", row.name)).color(BROKEN))
            .on_hover_text(format!("Грамматика не загружена: {err}")),
    };
    ui.label(RichText::new(&row.files).color(DIM));
    match &row.server {
        None => {
            ui.label(RichText::new("—").color(DIM));
        }
        Some(server) => match &server.found {
            Some(path) => {
                ui.label(RichText::new(format!("{} — найден", server.name)).color(OK))
                    .on_hover_text(crate::fs::pretty_path(path));
            }
            None => {
                let hint = match &server.install {
                    Some(install) => format!("Нет «{}». Установка: {install}", server.command),
                    None => format!("Нет «{}» в servers\\ и в PATH.", server.command),
                };
                ui.label(RichText::new(format!("{} — не установлен", server.name)).color(MISSING))
                    .on_hover_text(hint);
            }
        },
    }
}
