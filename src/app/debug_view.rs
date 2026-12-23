//! The «Отладка» tab of the bottom panel: step buttons, the call stack and
//! the variables of the chosen frame, opened level by level as in PyCharm.

use egui::{Color32, RichText, Sense};

use crate::debug::{Session, State, Var};

/// Longest value shown on a row; the full text is in the tooltip.
const VALUE_CHARS: usize = 160;
const INDENT: f32 = 16.0;

pub enum DebugAction {
    /// `continue`, `next`, `stepIn` or `stepOut`.
    Go(&'static str),
    Stop,
    /// Show this frame's variables and its line.
    Frame(usize),
    /// Open or close a row, by its key.
    Toggle(String),
    /// «Вычислить»: add an expression to watch.
    Evaluate(String),
    RemoveWatch(usize),
}

pub fn show_debug(ui: &mut egui::Ui, session: &Session) -> Option<DebugAction> {
    let mut action = None;
    // The panel keeps its height; a short list would shrink it.
    ui.set_min_height(ui.available_height());
    let paused = session.paused();
    ui.horizontal(|ui| {
        ui.add_enabled_ui(paused, |ui| {
            let buttons: [(&str, &str, &'static str); 4] = [
                ("▶ Продолжить", "F9", "continue"),
                ("Шаг через", "F8", "next"),
                ("Шаг внутрь", "F7", "stepIn"),
                ("Выйти из функции", "Shift+F8", "stepOut"),
            ];
            for (label, key, command) in buttons {
                if ui.button(label).on_hover_text(key).clicked() {
                    action = Some(DebugAction::Go(command));
                }
            }
        });
        if ui.button("■ Остановить").on_hover_text("Ctrl+F2").clicked() {
            action = Some(DebugAction::Stop);
        }
        let status = match session.state {
            State::Connecting => "Запуск под отладчиком…",
            State::Running => "Выполняется — остановится на точке останова",
            State::Paused => "",
            State::Ended => "Завершено",
        };
        if !status.is_empty() {
            ui.label(RichText::new(status).color(Color32::GRAY));
        }
    });
    ui.separator();
    let height = ui.available_height();
    ui.columns(2, |columns| {
        columns[0].label(RichText::new("Стек вызовов").strong());
        egui::ScrollArea::vertical()
            .id_salt("debug-frames")
            .max_height(height - 24.0)
            .auto_shrink([false, false])
            .show(&mut columns[0], |ui| {
                for (index, frame) in session.frames.iter().enumerate() {
                    let file = frame
                        .file
                        .as_ref()
                        .and_then(|file| file.file_name())
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let text = format!("{}   {}:{}", frame.function, file, frame.line + 1);
                    let full = frame
                        .file
                        .as_ref()
                        .map(|file| file.display().to_string())
                        .unwrap_or_default();
                    let row = ui
                        .selectable_label(index == session.frame, text)
                        .on_hover_text(full);
                    if row.clicked() {
                        action = Some(DebugAction::Frame(index));
                    }
                }
                if session.frames.is_empty() {
                    ui.label(RichText::new("Нет остановки").color(Color32::GRAY));
                }
            });
        columns[1].label(RichText::new("Переменные").strong());
        let id = egui::Id::new("debug-evaluate");
        let mut text = columns[1]
            .ctx()
            .data(|data| data.get_temp::<String>(id))
            .unwrap_or_default();
        let edit = columns[1].add_enabled(
            paused,
            egui::TextEdit::singleline(&mut text)
                .hint_text("Вычислить выражение: df.shape, len(items)… (Enter)")
                .font(egui::TextStyle::Monospace)
                .desired_width(f32::INFINITY),
        );
        if edit.lost_focus() && columns[1].input(|input| input.key_pressed(egui::Key::Enter)) {
            if !text.trim().is_empty() {
                action = Some(DebugAction::Evaluate(std::mem::take(&mut text)));
            }
            edit.request_focus();
        }
        columns[1].ctx().data_mut(|data| data.insert_temp(id, text));
        egui::ScrollArea::both()
            .id_salt("debug-vars")
            .max_height(height - 24.0)
            .auto_shrink([false, false])
            .show(&mut columns[1], |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                for (index, watch) in session.watches.iter().enumerate() {
                    ui.horizontal(|ui| {
                        if ui
                            .small_button("×")
                            .on_hover_text("Убрать выражение")
                            .clicked()
                        {
                            action = Some(DebugAction::RemoveWatch(index));
                        }
                        ui.vertical(|ui| var_rows(ui, session, watch, 0, &mut action));
                    });
                }
                if !session.watches.is_empty() {
                    ui.separator();
                }
                for var in &session.scopes {
                    var_rows(ui, session, var, 0, &mut action);
                }
            });
    });
    action
}

fn var_rows(
    ui: &mut egui::Ui,
    session: &Session,
    var: &Var,
    level: usize,
    action: &mut Option<DebugAction>,
) {
    let has_children = var.reference != 0;
    let open = has_children && session.expanded.contains(&var.key);
    ui.horizontal(|ui| {
        ui.add_space(level as f32 * INDENT);
        let arrow = match (has_children, open) {
            (false, _) => "  ",
            (true, false) => "▸",
            (true, true) => "▾",
        };
        let scope = var.kind == "scope";
        let name = if scope {
            RichText::new(format!("{arrow} {}", var.name))
                .monospace()
                .strong()
        } else {
            RichText::new(format!("{arrow} {}", var.name))
                .monospace()
                .color(Color32::from_rgb(200, 160, 230))
        };
        let row = ui.add(egui::Label::new(name).sense(Sense::click()));
        let mut clicked = row.clicked();
        if !scope && !(var.value.is_empty() && var.kind.is_empty()) {
            let (value, color) = preview(var);
            // A DataFrame's value is a printed table: one line here, all of
            // it in the tooltip.
            let flat = value.split_whitespace().collect::<Vec<_>>().join(" ");
            let shown: String = flat.chars().take(VALUE_CHARS).collect();
            let kind = if var.kind.is_empty() {
                String::new()
            } else {
                format!("{{{}}} ", var.kind)
            };
            let label = ui.add(
                egui::Label::new(
                    RichText::new(format!("= {kind}{shown}"))
                        .monospace()
                        .color(color),
                )
                .sense(Sense::click()),
            );
            let label = if flat.chars().count() > VALUE_CHARS || value.contains('\n') {
                label.on_hover_text(RichText::new(value).monospace())
            } else {
                label
            };
            clicked |= label.clicked();
        }
        if has_children && clicked {
            *action = Some(DebugAction::Toggle(var.key.clone()));
        }
    });
    if !open {
        return;
    }
    match session.children.get(&var.reference) {
        Some(children) => {
            for child in children {
                var_rows(ui, session, child, level + 1, action);
            }
            if children.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space((level + 1) as f32 * INDENT);
                    ui.label(RichText::new("пусто").color(Color32::GRAY));
                });
            }
        }
        None => {
            ui.horizontal(|ui| {
                ui.add_space((level + 1) as f32 * INDENT);
                ui.label(RichText::new("загрузка…").color(Color32::GRAY));
            });
        }
    }
}

/// The value with a color by its type, as PyCharm paints them.
pub fn preview(var: &Var) -> (String, Color32) {
    let string = Color32::from_rgb(220, 160, 100);
    let number = Color32::from_rgb(110, 170, 240);
    let keyword = Color32::from_rgb(200, 120, 200);
    let plain = Color32::from_rgb(200, 200, 205);
    let color = match var.kind.as_str() {
        "str" => string,
        "int" | "float" | "complex" => number,
        "bool" | "NoneType" => keyword,
        "error" => Color32::from_rgb(230, 110, 100),
        _ => plain,
    };
    (var.value.clone(), color)
}
