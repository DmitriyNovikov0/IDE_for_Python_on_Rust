//! PhpStorm-style menu bar. Live rows are [`Command`]s and show their key
//! from the [`Keymap`]. Every other row is a placeholder: drawn, disabled,
//! and not wired.

use super::commands::{Command, Keymap};

/// Draws the bar and returns the command that was clicked.
///
/// `ui` is borrowed for this call only. Returning a `Command` (instead
/// of taking `&mut IdeApp`) keeps that borrow from overlapping the app.
/// `running`: «Запустить» or «Отладка» has a program going (Stop is live,
/// Run becomes Rerun); `debugging`: it is the debugger's.
///
/// `configs`: the run list beside the buttons; a pick changes `selected`
/// in place and sets `picked`.
pub fn show_menu_bar(
    ui: &mut egui::Ui,
    keymap: &Keymap,
    running: bool,
    debugging: bool,
    configs: Option<&mut crate::runconfig::RunConfigs>,
    picked: &mut bool,
) -> Option<Command> {
    let mut action = None;
    egui::menu::bar(ui, |ui| {
        ui.style_mut().spacing.button_padding = egui::vec2(8.0, 2.0);
        ui.menu_button("Файл", |ui| {
            // «New» first, as in PhpStorm.
            item(ui, keymap, Command::NewFile, &mut action);
            item(ui, keymap, Command::NewFolder, &mut action);
            ui.separator();
            item(ui, keymap, Command::OpenFile, &mut action);
            item(ui, keymap, Command::OpenFolder, &mut action);
            item(ui, keymap, Command::CloseTab, &mut action);
            ui.separator();
            item(ui, keymap, Command::Save, &mut action);
            item(ui, keymap, Command::SaveAll, &mut action);
            ui.separator();
            item(ui, keymap, Command::RenameFile, &mut action);
            // Placeholders: visible PhpStorm rows, disabled, no command yet.
            placeholder(ui, "Открыть недавние");
            placeholder(ui, "Перезагрузить всё с диска");
            item(ui, keymap, Command::Settings, &mut action);
            ui.separator();
            item(ui, keymap, Command::Exit, &mut action);
        });
        ui.menu_button("Правка", |ui| {
            item(ui, keymap, Command::Undo, &mut action);
            item(ui, keymap, Command::Redo, &mut action);
            ui.separator();
            item(ui, keymap, Command::Cut, &mut action);
            item(ui, keymap, Command::Copy, &mut action);
            item(ui, keymap, Command::Paste, &mut action);
            item(ui, keymap, Command::SelectAll, &mut action);
            item(ui, keymap, Command::SelectNextMatch, &mut action);
            item(ui, keymap, Command::UnselectMatch, &mut action);
            item(ui, keymap, Command::SelectAllMatches, &mut action);
            ui.separator();
            item(ui, keymap, Command::Find, &mut action);
            item(ui, keymap, Command::Replace, &mut action);
            item(ui, keymap, Command::FindInFiles, &mut action);
            item(ui, keymap, Command::ReplaceInFiles, &mut action);
            ui.separator();
            item(ui, keymap, Command::ToggleComment, &mut action);
            item(ui, keymap, Command::FormatCode, &mut action);
        });
        ui.menu_button("Вид", |ui| {
            item(ui, keymap, Command::ShowConsole, &mut action);
            item(ui, keymap, Command::ShowVariables, &mut action);
            item(ui, keymap, Command::ShowPlots, &mut action);
            item(ui, keymap, Command::PlotsWindow, &mut action);
            ui.separator();
            // Placeholders: visible PhpStorm rows, disabled, no command yet.
            placeholder(ui, "Окна инструментов");
            placeholder(ui, "Внешний вид");
            ui.separator();
            placeholder(ui, "Увеличить");
            placeholder(ui, "Уменьшить");
            ui.separator();
            placeholder(ui, "Строка состояния");
        });
        ui.menu_button("Навигация", |ui| {
            // Placeholders: visible PhpStorm rows, disabled, no command yet.
            item(ui, keymap, Command::Back, &mut action);
            item(ui, keymap, Command::Forward, &mut action);
            ui.separator();
            placeholder(ui, "Перейти к классу…");
            item(ui, keymap, Command::GoToFile, &mut action);
            placeholder(ui, "Перейти к символу…");
            ui.separator();
            item(ui, keymap, Command::GoToDeclaration, &mut action);
            item(ui, keymap, Command::FindUsages, &mut action);
            ui.separator();
            item(ui, keymap, Command::RecentFiles, &mut action);
        });
        ui.menu_button("Код", |ui| {
            item(ui, keymap, Command::Complete, &mut action);
            ui.separator();
            ui.menu_button("Свёртка", |ui| {
                item(ui, keymap, Command::Fold, &mut action);
                item(ui, keymap, Command::Unfold, &mut action);
                ui.separator();
                item(ui, keymap, Command::FoldAll, &mut action);
                item(ui, keymap, Command::UnfoldAll, &mut action);
            });
            ui.separator();
            // Placeholders: visible PhpStorm rows, disabled, no command yet.
            placeholder(ui, "Сгенерировать…");
            placeholder(ui, "Переопределить методы…");
            placeholder(ui, "Реализовать методы…");
            ui.separator();
            placeholder(ui, "Окружить с помощью…");
            placeholder(ui, "Переформатировать код");
        });
        ui.menu_button("Рефакторинг", |ui| {
            // Placeholders: visible PhpStorm rows, disabled, no command yet.
            placeholder(ui, "Переименовать…");
            placeholder(ui, "Изменить сигнатуру…");
            placeholder(ui, "Переместить…");
            placeholder(ui, "Копировать…");
            placeholder(ui, "Безопасное удаление…");
            placeholder(ui, "Извлечь метод…");
        });
        ui.menu_button("Запуск", |ui| {
            // Placeholders: visible PhpStorm rows, disabled, no command yet.
            item(ui, keymap, Command::RunFileInConsole, &mut action);
            item(ui, keymap, Command::RunSelection, &mut action);
            item(ui, keymap, Command::RunCell, &mut action);
            item(ui, keymap, Command::RunCellAdvance, &mut action);
            item(ui, keymap, Command::RunFile, &mut action);
            item(ui, keymap, Command::RestartKernel, &mut action);
            ui.separator();
            item(ui, keymap, Command::DebugFile, &mut action);
            item(ui, keymap, Command::ToggleBreakpoint, &mut action);
            ui.separator();
            item(ui, keymap, Command::DebugResume, &mut action);
            item(ui, keymap, Command::DebugStepOver, &mut action);
            item(ui, keymap, Command::DebugStepInto, &mut action);
            item(ui, keymap, Command::DebugStepOut, &mut action);
            item(ui, keymap, Command::DebugRunToCursor, &mut action);
            item(ui, keymap, Command::DebugStop, &mut action);
            ui.separator();
            item(ui, keymap, Command::EditRunConfigs, &mut action);
        });
        ui.menu_button("Инструменты", |ui| {
            // Placeholders: visible PhpStorm rows, disabled, no command yet.
            placeholder(ui, "Задачи и контексты");
            placeholder(ui, "Создать команду…");
            placeholder(ui, "Сохранить файл как шаблон…");
        });
        ui.menu_button("VCS", |ui| {
            // Placeholders: visible PhpStorm rows, disabled, no command yet.
            placeholder(ui, "Включить интеграцию с системой контроля версий…");
            placeholder(ui, "Фиксация…");
            placeholder(ui, "Обновить проект…");
            placeholder(ui, "Отправить…");
            placeholder(ui, "Ветки…");
        });
        ui.menu_button("Окно", |ui| {
            item(ui, keymap, Command::NextTab, &mut action);
            item(ui, keymap, Command::PrevTab, &mut action);
            ui.separator();
            // Placeholders: visible PhpStorm rows, disabled, no command yet.
            placeholder(ui, "Сохранить раскладку как…");
            placeholder(ui, "Восстановить раскладку по умолчанию");
        });
        ui.menu_button("Справка", |ui| {
            // Placeholders: visible PhpStorm rows, disabled, no command yet.
            item(ui, keymap, Command::FindAction, &mut action);
            placeholder(ui, "Справка");
            ui.separator();
            placeholder(ui, "О программе");
        });
        // PyCharm's buttons at the right: Run, Debug, and Stop while debugging.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(6.0);
            let ctx = ui.ctx().clone();
            let tip = |command: Command, title: &str| match keymap.label(&ctx, command) {
                Some(key) => format!("{title} ({key})"),
                None => title.to_string(),
            };
            let text = tip(Command::DebugStop, "Остановить");
            if icon_button(ui, Icon::Stop, running, running)
                .on_hover_text(text)
                .clicked()
            {
                action = Some(Command::DebugStop);
            }
            let text = tip(Command::DebugFile, "Отладка текущего файла");
            if icon_button(ui, Icon::Debug, true, debugging)
                .on_hover_text(text)
                .clicked()
            {
                action = Some(Command::DebugFile);
            }
            let (icon, title) = if running && !debugging {
                (Icon::Rerun, "Перезапустить текущий файл")
            } else {
                (Icon::Run, "Запустить текущий файл")
            };
            let text = tip(Command::RunFile, title);
            if icon_button(ui, icon, true, running && !debugging)
                .on_hover_text(text)
                .clicked()
            {
                action = Some(Command::RunFile);
            }
            if let Some(configs) = configs {
                ui.add_space(4.0);
                let before = configs.selected;
                egui::ComboBox::from_id_salt("run-configs")
                    .selected_text(configs.label())
                    .width(150.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut configs.selected, None, "Текущий файл");
                        for index in 0..configs.list.len() {
                            let name = configs.list[index].name.clone();
                            ui.selectable_value(&mut configs.selected, Some(index), name);
                        }
                        ui.separator();
                        if ui.button("Изменить конфигурации…").clicked() {
                            action = Some(Command::EditRunConfigs);
                            ui.close_menu();
                        }
                    })
                    .response
                    .on_hover_text("Что запускают «Запустить» и «Отладка»");
                *picked |= configs.selected != before;
            }
        });
    });
    action
}

#[derive(Clone, Copy)]
enum Icon {
    Run,
    Rerun,
    Debug,
    Stop,
}

/// A small square button with a drawn icon (the fonts have no bug).
/// `active` paints it on its color, as PyCharm marks a live run.
fn icon_button(ui: &mut egui::Ui, icon: Icon, enabled: bool, active: bool) -> egui::Response {
    use egui::{pos2, vec2, Color32, Stroke};
    let size = vec2(28.0, 22.0);
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let painter = ui.painter();
    let mut green = Color32::from_rgb(95, 184, 101);
    let mut red = Color32::from_rgb(219, 92, 92);
    if active {
        let fill = match icon {
            Icon::Stop => Color32::from_rgb(150, 60, 64),
            _ => Color32::from_rgb(52, 110, 64),
        };
        painter.rect_filled(rect, 5.0, fill);
        green = Color32::from_rgb(225, 245, 225);
        red = Color32::from_rgb(250, 225, 225);
    } else if response.hovered() && enabled {
        painter.rect_filled(rect, 4.0, ui.visuals().widgets.hovered.bg_fill);
    }
    if !enabled {
        red = Color32::from_rgb(110, 110, 116);
    }
    let c = rect.center();
    match icon {
        Icon::Run => {
            let points = vec![
                pos2(c.x - 5.0, c.y - 7.0),
                pos2(c.x + 7.0, c.y),
                pos2(c.x - 5.0, c.y + 7.0),
            ];
            painter.add(egui::Shape::convex_polygon(points, green, Stroke::NONE));
        }
        Icon::Rerun => {
            // A circling arrow with a small triangle inside.
            let stroke = Stroke::new(1.8_f32, green);
            let radius = 7.0;
            let points: Vec<egui::Pos2> = (0..=20)
                .map(|step| {
                    let angle = -0.6 + step as f32 / 20.0 * 5.2;
                    pos2(c.x + radius * angle.cos(), c.y + radius * angle.sin())
                })
                .collect();
            let end = points[0];
            painter.add(egui::Shape::line(points, stroke));
            painter.add(egui::Shape::convex_polygon(
                vec![
                    pos2(end.x - 3.5, end.y - 1.0),
                    pos2(end.x + 3.0, end.y - 3.5),
                    pos2(end.x + 1.5, end.y + 3.0),
                ],
                green,
                Stroke::NONE,
            ));
            painter.add(egui::Shape::convex_polygon(
                vec![
                    pos2(c.x - 2.0, c.y - 3.0),
                    pos2(c.x + 3.0, c.y),
                    pos2(c.x - 2.0, c.y + 3.0),
                ],
                green,
                Stroke::NONE,
            ));
        }
        Icon::Debug => {
            let stroke = Stroke::new(1.6_f32, green);
            // Body, head and three legs a side.
            painter.circle_stroke(pos2(c.x, c.y + 1.5), 5.0, stroke);
            painter.circle_filled(pos2(c.x, c.y - 5.5), 2.6, green);
            painter.line_segment([pos2(c.x, c.y - 3.0), pos2(c.x, c.y + 6.5)], stroke);
            for (dy, slope) in [(-1.5, -2.5), (1.5, 0.0), (4.5, 2.5)] {
                let y = c.y + dy;
                painter.line_segment([pos2(c.x - 4.5, y), pos2(c.x - 8.5, y + slope)], stroke);
                painter.line_segment([pos2(c.x + 4.5, y), pos2(c.x + 8.5, y + slope)], stroke);
            }
        }
        Icon::Stop => {
            painter.rect_filled(egui::Rect::from_center_size(c, vec2(12.0, 12.0)), 2.0, red);
        }
    }
    response
}

/// One live row: the command's title and its key from the keymap.
fn item(ui: &mut egui::Ui, keymap: &Keymap, command: Command, action: &mut Option<Command>) {
    let mut button = egui::Button::new(command.title());
    if let Some(key) = keymap.label(ui.ctx(), command) {
        button = button.shortcut_text(key);
    }
    if ui.add(button).clicked() {
        *action = Some(command);
        ui.close_menu();
    }
}

/// Grey menu row that ignores clicks.
///
/// `add_enabled(false, …)` still paints the label. `clicked()` stays false,
/// so a placeholder cannot change the editor. These rows are placeholders.
fn placeholder(ui: &mut egui::Ui, label: &str) {
    ui.add_enabled(false, egui::Button::new(label));
}
