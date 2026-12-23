//! The «База данных» tab of the left panel: the connection (from `.env`,
//! or typed in the form) and the tables with their columns, as PhpStorm's
//! Database tool window.

use std::path::Path;
use std::sync::mpsc::Receiver;

use egui::{Color32, RichText};

use crate::db::{DbConfig, Kind, SchemaLoader, Table};
use crate::Waker;

const GOOD: Color32 = Color32::from_rgb(120, 200, 140);
const BAD: Color32 = Color32::from_rgb(230, 120, 110);

/// The connection form: the settings as typed, and the last test.
pub struct DbForm {
    pub open: bool,
    pub kind: Kind,
    pub host: String,
    pub port: String,
    /// The database name, or the SQLite file (relative to the project).
    pub database: String,
    pub user: String,
    pub password: String,
    pub show_password: bool,
    test: Option<Receiver<Result<String, String>>>,
    /// The last test or save: what happened.
    pub result: Option<Result<String, String>>,
}

impl DbForm {
    pub fn from_config(config: &DbConfig, root: &Path) -> Self {
        // An SQLite file inside the project is shown relative to it.
        let database = match config.kind {
            Kind::Sqlite => Path::new(&config.database)
                .strip_prefix(root)
                .map(|relative| relative.to_string_lossy().into_owned())
                .unwrap_or_else(|_| config.database.clone()),
            _ => config.database.clone(),
        };
        Self {
            open: false,
            kind: config.kind,
            host: config.host.clone(),
            port: config.port.to_string(),
            database,
            user: config.user.clone(),
            password: config.password.clone(),
            show_password: false,
            test: None,
            result: None,
        }
    }

    /// Defaults for a local MySQL, when nothing is known yet.
    pub fn blank() -> Self {
        Self {
            open: true,
            kind: Kind::MySql,
            host: "127.0.0.1".into(),
            port: "3306".into(),
            database: String::new(),
            user: "root".into(),
            password: String::new(),
            show_password: false,
            test: None,
            result: None,
        }
    }

    /// The typed settings, checked.
    pub fn config(&self, root: &Path) -> Result<DbConfig, String> {
        let database = self.database.trim();
        if database.is_empty() {
            return Err(if self.kind == Kind::Sqlite {
                "Укажите файл базы SQLite.".into()
            } else {
                "Укажите имя базы данных.".into()
            });
        }
        let port = if self.kind == Kind::Sqlite {
            self.kind.default_port()
        } else {
            self.port
                .trim()
                .parse()
                .map_err(|_| format!("Порт «{}» — не число от 1 до 65535.", self.port.trim()))?
        };
        let database = if self.kind == Kind::Sqlite && Path::new(database).is_relative() {
            root.join(database).to_string_lossy().into_owned()
        } else {
            database.to_string()
        };
        Ok(DbConfig {
            kind: self.kind,
            host: Some(self.host.trim().to_string())
                .filter(|host| !host.is_empty())
                .unwrap_or_else(|| "127.0.0.1".into()),
            port,
            database,
            user: self.user.trim().to_string(),
            password: self.password.clone(),
        })
    }

    pub fn testing(&self) -> bool {
        self.test.is_some()
    }

    /// Connects in the background with the typed settings.
    pub fn start_test(&mut self, root: &Path, wake: Waker) {
        match self.config(root) {
            Ok(config) => {
                let (sender, receiver) = std::sync::mpsc::channel();
                std::thread::spawn(move || {
                    let _ = sender.send(crate::db::test_connection(&config));
                    wake();
                });
                self.test = Some(receiver);
                self.result = None;
            }
            Err(why) => self.result = Some(Err(why)),
        }
    }

    pub fn poll(&mut self) {
        if let Some(result) = self.test.as_ref().and_then(|test| test.try_recv().ok()) {
            self.result = Some(result.map(|version| format!("Подключение работает: {version}")));
            self.test = None;
        }
    }
}

const DIM: Color32 = Color32::from_rgb(140, 140, 148);
const KEY: Color32 = Color32::from_rgb(220, 180, 80);

pub enum DbAction {
    Refresh,
    /// Open a table's data in a tab of the editor.
    OpenTable(String),
    /// Show the first rows of a table in the SQL console.
    TableToConsole(String),
    /// Bring the SQL console up.
    OpenConsole,
    /// Open `.env` to fix the settings.
    OpenEnv,
    /// Fill the form from `.env`.
    FormFromEnv,
    FormTest,
    /// Keep the typed settings and connect with them.
    FormSave,
    /// Forget the typed settings: back to `.env`.
    FormReset,
}

fn connection_form(
    ui: &mut egui::Ui,
    form: &mut DbForm,
    manual: bool,
    action: &mut Option<DbAction>,
) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.label(RichText::new("Подключение").strong());
        egui::Grid::new("db-form")
            .num_columns(2)
            .spacing([6.0, 4.0])
            .show(ui, |ui| {
                ui.label("Тип");
                egui::ComboBox::from_id_salt("db-kind")
                    .selected_text(form.kind.title())
                    .show_ui(ui, |ui| {
                        for kind in Kind::ALL {
                            if ui
                                .selectable_label(form.kind == kind, kind.title())
                                .clicked()
                                && form.kind != kind
                            {
                                // The usual port of the new server, unless one was typed.
                                if form.port.trim() == form.kind.default_port().to_string() {
                                    form.port = kind.default_port().to_string();
                                }
                                form.kind = kind;
                            }
                        }
                    });
                ui.end_row();
                let width = ui.available_width().max(120.0);
                if form.kind == Kind::Sqlite {
                    ui.label("Файл");
                    ui.add(
                        egui::TextEdit::singleline(&mut form.database)
                            .hint_text("database/database.sqlite")
                            .desired_width(width),
                    );
                    ui.end_row();
                } else {
                    ui.label("Хост");
                    ui.add(
                        egui::TextEdit::singleline(&mut form.host)
                            .hint_text("127.0.0.1")
                            .desired_width(width),
                    );
                    ui.end_row();
                    ui.label("Порт");
                    ui.add(egui::TextEdit::singleline(&mut form.port).desired_width(60.0));
                    ui.end_row();
                    ui.label("База");
                    ui.add(
                        egui::TextEdit::singleline(&mut form.database)
                            .hint_text("app")
                            .desired_width(width),
                    );
                    ui.end_row();
                    ui.label("Пользователь");
                    ui.add(
                        egui::TextEdit::singleline(&mut form.user)
                            .hint_text("root")
                            .desired_width(width),
                    );
                    ui.end_row();
                    ui.label("Пароль");
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut form.password)
                                .password(!form.show_password)
                                .desired_width((width - 30.0).max(80.0)),
                        );
                        let eye = if form.show_password {
                            "скрыть"
                        } else {
                            "показать"
                        };
                        if ui.small_button("👁").on_hover_text(eye).clicked() {
                            form.show_password = !form.show_password;
                        }
                    });
                    ui.end_row();
                }
            });
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("Из .env")
                .on_hover_text("Заполнить поля из .env проекта")
                .clicked()
            {
                *action = Some(DbAction::FormFromEnv);
            }
            if ui
                .add_enabled(!form.testing(), egui::Button::new("Проверить подключение"))
                .clicked()
            {
                *action = Some(DbAction::FormTest);
            }
            if ui
                .button("Сохранить")
                .on_hover_text("Подключаться с этими настройками; .env не меняется")
                .clicked()
            {
                *action = Some(DbAction::FormSave);
            }
            if manual && ui.button("Сбросить на .env").clicked() {
                *action = Some(DbAction::FormReset);
            }
            if form.testing() {
                ui.spinner();
            }
        });
        match &form.result {
            Some(Ok(text)) => {
                ui.add(egui::Label::new(RichText::new(text).color(GOOD)).wrap());
            }
            Some(Err(text)) => {
                ui.add(egui::Label::new(RichText::new(text).color(BAD)).wrap());
            }
            None => {}
        }
    });
}

pub fn show_db(
    ui: &mut egui::Ui,
    loader: &SchemaLoader,
    form: &mut DbForm,
    filter: &mut String,
) -> Option<DbAction> {
    let mut action = None;
    ui.horizontal(|ui| {
        ui.label(RichText::new("База данных").strong());
        if loader.loading() {
            ui.spinner();
        }
    });
    // The buttons get a row of their own: the panel is narrow.
    ui.horizontal_wrapped(|ui| {
        if ui
            .add(egui::Button::new("Настроить").small().selected(form.open))
            .on_hover_text("Параметры подключения")
            .clicked()
        {
            form.open = !form.open;
        }
        if ui
            .add_enabled(loader.config.is_ok(), egui::Button::new("Консоль").small())
            .on_hover_text("SQL-консоль внизу")
            .clicked()
        {
            action = Some(DbAction::OpenConsole);
        }
        if ui
            .add_enabled(!loader.loading(), egui::Button::new("Обновить").small())
            .on_hover_text("Перечитать настройки и список таблиц")
            .clicked()
        {
            action = Some(DbAction::Refresh);
        }
    });
    match &loader.config {
        Ok(config) => {
            let source = if loader.manual {
                "настроено вручную"
            } else {
                "из .env"
            };
            ui.add(
                egui::Label::new(
                    RichText::new(format!("{} • {source}", config.label()))
                        .color(DIM)
                        .small(),
                )
                .truncate(),
            )
            .on_hover_text(config.label());
        }
        Err(err) => {
            ui.add(egui::Label::new(RichText::new(err).color(DIM)).wrap());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Заполните поля ниже или").color(DIM).small());
                if ui.small_button("откройте .env").clicked() {
                    action = Some(DbAction::OpenEnv);
                }
            });
            form.open = true;
        }
    }
    if form.open {
        connection_form(ui, form, loader.manual, &mut action);
    }
    if loader.config.is_err() {
        return action;
    }
    ui.separator();
    let tables = match &loader.schema {
        None if loader.loading() => {
            ui.label(RichText::new("Подключаюсь…").color(DIM));
            return action;
        }
        None => return action,
        Some(Err(err)) => {
            ui.add(egui::Label::new(RichText::new(err).color(BAD)).wrap());
            ui.add_space(4.0);
            if !form.open && ui.button("Настроить подключение").clicked() {
                form.open = true;
            }
            return action;
        }
        Some(Ok(tables)) => tables,
    };
    ui.add(
        egui::TextEdit::singleline(filter)
            .hint_text("Найти таблицу")
            .desired_width(ui.available_width()),
    );
    let wanted = filter.trim().to_lowercase();
    let shown: Vec<&Table> = tables
        .iter()
        .filter(|table| wanted.is_empty() || table.name.to_lowercase().contains(&wanted))
        .collect();
    ui.label(
        RichText::new(format!("таблиц: {}", shown.len()))
            .color(DIM)
            .small(),
    );
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for table in shown {
                let shown = egui::CollapsingHeader::new(RichText::new(&table.name).monospace())
                    .id_salt(("db-table", &table.name))
                    .show(ui, |ui| {
                        for column in &table.columns {
                            ui.horizontal(|ui| {
                                let name = if column.primary {
                                    RichText::new(&column.name).monospace().color(KEY)
                                } else {
                                    RichText::new(&column.name).monospace()
                                };
                                let label = ui.label(name);
                                if column.primary {
                                    label.on_hover_text("первичный ключ");
                                }
                                let mut kind = column.kind.clone();
                                if column.nullable {
                                    kind.push_str(", null");
                                }
                                ui.label(RichText::new(kind).color(DIM).small());
                            });
                        }
                    });
                let header = shown
                    .header_response
                    .on_hover_text("Двойной щелчок: открыть данные; правая кнопка: ещё");
                if header.double_clicked() {
                    action = Some(DbAction::OpenTable(table.name.clone()));
                }
                header.context_menu(|ui| {
                    if ui.button("Открыть данные").clicked() {
                        action = Some(DbAction::OpenTable(table.name.clone()));
                        ui.close_menu();
                    }
                    if ui.button("Показать в SQL-консоли").clicked() {
                        action = Some(DbAction::TableToConsole(table.name.clone()));
                        ui.close_menu();
                    }
                });
            }
        });
    action
}

/// The form for `root`: the settings in use, or what `.env` has, or blanks.
pub fn initial_form(loader: &SchemaLoader, root: &Path) -> DbForm {
    match &loader.config {
        Ok(config) => DbForm::from_config(config, root),
        Err(_) => env_form(root).unwrap_or_else(|_| DbForm::blank()),
    }
}

/// The form filled from `.env`, as much as it has; `Err` when there is no `.env`.
pub fn env_form(root: &Path) -> Result<DbForm, String> {
    let text = std::fs::read_to_string(root.join(".env"))
        .map_err(|_| "Нет файла .env в корне проекта.".to_string())?;
    let vars = crate::db::parse_env(&text);
    let mut form = DbForm::blank();
    if let Ok(config) = crate::db::config_from(&vars, root) {
        form = DbForm::from_config(&config, root);
    } else {
        // No or unknown DB_CONNECTION: take what is there.
        let get = |key: &str| vars.get(key).cloned().filter(|value| !value.is_empty());
        form.host = get("DB_HOST").unwrap_or(form.host);
        form.port = get("DB_PORT").unwrap_or(form.port);
        form.database = get("DB_DATABASE").unwrap_or_default();
        form.user = get("DB_USERNAME").unwrap_or(form.user);
        form.password = get("DB_PASSWORD").unwrap_or_default();
    }
    Ok(form)
}

/// A database cylinder for the tool strip.
pub fn paint_database(painter: &egui::Painter, rect: egui::Rect, color: Color32) {
    let stroke = egui::Stroke::new(1.6_f32, color);
    let c = rect.center();
    let (w, h) = (8.0, 2.8);
    let top = c.y - 6.0;
    let bottom = c.y + 6.0;
    for y in [top, c.y, bottom] {
        // The lower half of an ellipse for every ring; the full one on top.
        let points: Vec<egui::Pos2> = (0..=16)
            .map(|i| {
                let t = std::f32::consts::PI * i as f32 / 16.0;
                egui::pos2(c.x - w * t.cos(), y + h * t.sin())
            })
            .collect();
        painter.add(egui::Shape::line(points, stroke));
    }
    let lid: Vec<egui::Pos2> = (0..=16)
        .map(|i| {
            let t = std::f32::consts::PI * i as f32 / 16.0;
            egui::pos2(c.x - w * t.cos(), top - h * t.sin())
        })
        .collect();
    painter.add(egui::Shape::line(lid, stroke));
    painter.line_segment(
        [egui::pos2(c.x - w, top), egui::pos2(c.x - w, bottom)],
        stroke,
    );
    painter.line_segment(
        [egui::pos2(c.x + w, top), egui::pos2(c.x + w, bottom)],
        stroke,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_form_checks_and_resolves_its_settings() {
        let root = Path::new("/work/shop");
        let mut form = DbForm::blank();
        assert!(form.config(root).unwrap_err().contains("имя базы"));
        form.database = "shop".into();
        form.port = "33o6".into();
        assert!(form.config(root).unwrap_err().contains("33o6"));
        form.port = " 3307 ".into();
        form.host = " ".into();
        let config = form.config(root).unwrap();
        assert_eq!((config.port, config.host.as_str()), (3307, "127.0.0.1"));

        form.kind = Kind::Sqlite;
        form.database = "database/app.sqlite".into();
        let config = form.config(root).unwrap();
        assert_eq!(
            Path::new(&config.database),
            root.join("database/app.sqlite")
        );
        // Shown back relative to the project.
        assert_eq!(
            DbForm::from_config(&config, root).database,
            "database/app.sqlite"
        );
    }
}
