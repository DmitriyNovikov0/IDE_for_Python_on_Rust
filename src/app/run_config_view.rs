//! «Конфигурации запуска»: PyCharm's Run/Debug Configurations dialog. The
//! list on the left, the chosen one's fields on the right; nothing is kept
//! until «OK».

use egui::{RichText, TextEdit};

use crate::runconfig::{RunConfig, RunConfigs};

pub struct RunEditor {
    pub configs: RunConfigs,
    /// The configuration shown on the right.
    pub chosen: Option<usize>,
}

pub enum EditorResult {
    Save,
    Cancel,
}

impl RunEditor {
    pub fn new(configs: &RunConfigs) -> Self {
        let chosen = configs.selected.or((!configs.list.is_empty()).then_some(0));
        Self {
            configs: configs.clone(),
            chosen,
        }
    }

    /// Adds `config` (renamed if the name is taken) and shows it.
    pub fn add(&mut self, mut config: RunConfig) {
        config.name = self.configs.free_name(&config.name);
        self.configs.list.push(config);
        self.chosen = Some(self.configs.list.len() - 1);
    }
}

pub fn show_run_editor(
    ctx: &egui::Context,
    editor: &mut RunEditor,
    current_file: Option<RunConfig>,
) -> Option<EditorResult> {
    let mut result = None;
    let mut open = true;
    egui::Window::new("Конфигурации запуска")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(720.0)
        .show(ctx, |ui| {
            ui.horizontal_top(|ui| {
                // A fixed height: the separator between the halves would
                // otherwise take all there is and the window would grow.
                ui.set_height(330.0);
                ui.vertical(|ui| {
                    ui.set_width(200.0);
                    ui.horizontal(|ui| {
                        if ui
                            .button("+ Скрипт")
                            .on_hover_text("Новая конфигурация")
                            .clicked()
                        {
                            let config = current_file.clone().unwrap_or_else(|| RunConfig {
                                name: "main".into(),
                                target: "main.py".into(),
                                ..RunConfig::default()
                            });
                            editor.add(config);
                        }
                        let chosen = editor.chosen;
                        if ui
                            .add_enabled(chosen.is_some(), egui::Button::new("Копия"))
                            .clicked()
                        {
                            if let Some(config) =
                                chosen.and_then(|index| editor.configs.list.get(index))
                            {
                                let copy = config.clone();
                                editor.add(copy);
                            }
                        }
                        if ui
                            .add_enabled(chosen.is_some(), egui::Button::new("Удалить"))
                            .clicked()
                        {
                            if let Some(index) = chosen {
                                remove(&mut editor.configs, index);
                                let left = editor.configs.list.len();
                                editor.chosen = (left > 0).then(|| index.min(left - 1));
                            }
                        }
                    });
                    ui.separator();
                    egui::ScrollArea::vertical()
                        .id_salt("run-configs")
                        .max_height(280.0)
                        .show(ui, |ui| {
                            for (index, config) in editor.configs.list.iter().enumerate() {
                                let mark = if editor.configs.selected == Some(index) {
                                    "▶ "
                                } else {
                                    "   "
                                };
                                let text =
                                    RichText::new(format!("{mark}{}", config.name)).monospace();
                                if ui
                                    .selectable_label(editor.chosen == Some(index), text)
                                    .clicked()
                                {
                                    editor.chosen = Some(index);
                                }
                            }
                            if editor.configs.list.is_empty() {
                                ui.label(
                                    RichText::new("Пока нет: «+ Скрипт» добавит текущий файл.")
                                        .weak(),
                                );
                            }
                        });
                });
                ui.separator();
                ui.vertical(|ui| {
                    let Some(index) = editor
                        .chosen
                        .filter(|&index| index < editor.configs.list.len())
                    else {
                        ui.label(RichText::new("Выберите конфигурацию слева.").weak());
                        return;
                    };
                    let selected = editor.configs.selected == Some(index);
                    let config = &mut editor.configs.list[index];
                    fields(ui, config);
                    ui.add_space(6.0);
                    let mut use_it = selected;
                    if ui
                        .checkbox(&mut use_it, "Запускать её кнопками «Запустить» и «Отладка»")
                        .changed()
                    {
                        editor.configs.selected = use_it.then_some(index);
                    }
                });
            });
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Хранятся в .rust-ide/run.ini; пути — от папки проекта.").weak(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Отмена").clicked() {
                        result = Some(EditorResult::Cancel);
                    }
                    if ui.button("OK").clicked() {
                        result = Some(EditorResult::Save);
                    }
                });
            });
        });
    if !open || ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
        result = result.or(Some(EditorResult::Cancel));
    }
    result
}

fn fields(ui: &mut egui::Ui, config: &mut RunConfig) {
    egui::Grid::new("run-config-fields")
        .num_columns(2)
        .spacing([10.0, 6.0])
        .show(ui, |ui| {
            ui.label("Имя");
            ui.add(TextEdit::singleline(&mut config.name).desired_width(f32::INFINITY));
            ui.end_row();

            ui.label("Запускать");
            ui.horizontal(|ui| {
                ui.radio_value(&mut config.module, false, "скрипт");
                ui.radio_value(&mut config.module, true, "модуль (python -m)");
            });
            ui.end_row();

            ui.label(if config.module {
                "Модуль"
            } else {
                "Скрипт"
            });
            let hint = if config.module { "uvicorn" } else { "main.py" };
            ui.add(
                TextEdit::singleline(&mut config.target)
                    .hint_text(hint)
                    .desired_width(f32::INFINITY),
            );
            ui.end_row();

            ui.label("Параметры");
            ui.add(
                TextEdit::singleline(&mut config.args)
                    .hint_text("--live \"два слова\"")
                    .desired_width(f32::INFINITY),
            );
            ui.end_row();

            ui.label("Рабочая папка");
            ui.add(
                TextEdit::singleline(&mut config.cwd)
                    .hint_text("папка проекта")
                    .desired_width(f32::INFINITY),
            );
            ui.end_row();

            ui.label("Файл .env");
            ui.add(
                TextEdit::singleline(&mut config.env_file)
                    .hint_text(".env")
                    .desired_width(f32::INFINITY),
            );
            ui.end_row();

            ui.label("Переменные")
                .on_hover_text("По одной в строке: КЛЮЧ=значение. Перекрывают файл .env.");
            ui.add(
                TextEdit::multiline(&mut config.env)
                    .hint_text("MODE=test")
                    .desired_rows(4)
                    .font(egui::TextStyle::Monospace)
                    .desired_width(f32::INFINITY),
            );
            ui.end_row();
        });
}

/// Removes configuration `index`, keeping the selection on the same one.
fn remove(configs: &mut RunConfigs, index: usize) {
    configs.list.remove(index);
    configs.selected = match configs.selected {
        Some(selected) if selected == index => None,
        Some(selected) if selected > index => Some(selected - 1),
        other => other,
    };
}

/// Names must be there and differ, or the file could not tell them apart.
pub fn check(configs: &RunConfigs) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    for config in &configs.list {
        let name = config.name.trim();
        if name.is_empty() || name.contains(['[', ']']) || name.contains('\n') {
            return Err(format!("Недопустимое имя конфигурации: «{name}»."));
        }
        if !seen.insert(name.to_string()) {
            return Err(format!("Две конфигурации с именем «{name}»."));
        }
    }
    Ok(())
}
