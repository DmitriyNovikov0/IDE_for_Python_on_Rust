use egui::{Color32, Event, FontId, Key, Modifiers, Pos2, Rect, Sense, Vec2};

use crate::pty::PtySession;

const FONT_SIZE: f32 = 13.0;
const TERM_BG: Color32 = Color32::from_rgb(18, 18, 20);

/// What the terminal pane wants the shell owner to do after this frame.
pub enum TermAction {
    None,
    Restart,
    /// Use this interpreter (its binary) for the open project, or
    /// everywhere when no project is open, and restart the shell with it.
    UsePython(std::path::PathBuf),
    /// Pick an interpreter by hand: a file dialog for `python.exe` or a venv.
    BrowsePython,
    /// Drop the project's own choice: back to its venv or the default.
    ForgetProjectPython,
    /// Make this interpreter the IDE-wide default.
    DefaultPython(std::path::PathBuf),
    /// `python -m venv .venv` in the project, with the interpreter in use.
    CreateVenv,
    /// `pip install -r requirements.txt` (or the project itself) in the terminal.
    InstallRequirements,
    /// Look through `tools` and the computer again.
    Rescan,
    /// Create the `tools` folder and show it.
    CreateTools,
    /// Show the `tools` folder.
    OpenTools,
    /// A console window of its own (ConEmu or cmd), with the same PATH.
    ExternalConsole,
    /// Show the file with what went between the IDE and the shell.
    ShowLog,
}

/// Where the terminal records its widget id each frame, so the window can
/// tell when keys belong to the shell (see [`terminal_has_focus`]).
const TERMINAL_ID: &str = "terminal-widget-id";

/// `true` while the terminal pane has keyboard focus. IDE shortcuts that
/// the shell also uses (Ctrl+E: end of line) are left to the shell then.
pub fn terminal_has_focus(ctx: &egui::Context) -> bool {
    let id = ctx.data(|data| data.get_temp::<egui::Id>(egui::Id::new(TERMINAL_ID)));
    id.is_some_and(|id| ctx.memory(|memory| memory.has_focus(id)))
}

/// Asks for the keyboard to go to the terminal when it is next drawn
/// (it may be on another bottom tab this frame).
pub fn focus_terminal(ctx: &egui::Context) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::new(FOCUS_WANTED), true));
    ctx.request_repaint();
}

const FOCUS_WANTED: &str = "terminal-focus-wanted";

/// What the interpreter menu shows.
pub struct PythonMenu<'a> {
    pub tools: &'a crate::tools::Tools,
    pub pick: &'a crate::tools::PythonPick,
    /// Every interpreter to offer: the project's venvs, `tools`, the system.
    pub all: &'a [crate::tools::Python],
    /// A project folder is open (not loose files): choices are per project.
    pub project: bool,
    /// The project has a `requirements.txt` or a `pyproject.toml`.
    pub has_requirements: bool,
    /// The IDE-wide choice.
    pub default: Option<&'a std::path::Path>,
    /// A venv is being created.
    pub busy: bool,
}

/// The terminal's part of the bottom panel's tab row: Restart, the
/// interpreter menu and the shell's state. Drawn inside the caller's
/// horizontal row.
pub fn terminal_header(
    ui: &mut egui::Ui,
    session: Option<&mut PtySession>,
    error: Option<&str>,
    python: &PythonMenu,
) -> TermAction {
    let mut action = TermAction::None;
    if ui.small_button("Перезапустить").clicked() {
        action = TermAction::Restart;
    }
    if let Some(picked) = python_menu(ui, python) {
        action = picked;
    }
    let exited = session.map(|pty| pty.has_exited()).unwrap_or(false);
    if let Some(message) = error {
        ui.colored_label(Color32::from_rgb(240, 140, 140), message);
    } else if exited {
        ui.label("оболочка завершилась");
    }
    action
}

/// «Python 3.12 (.venv)»: the interpreter of the terminal, Pyright and
/// «Запустить», and the choice of another one.
fn python_menu(ui: &mut egui::Ui, menu: &PythonMenu) -> Option<TermAction> {
    use crate::tools::{PythonKind, PythonSource};
    let tools = menu.tools;
    let current = menu.pick.python.as_ref();
    let label = match current {
        Some(python) => format!("Python {} ({})", python.version, python.name),
        None => "Python не найден".to_string(),
    };
    let mut action = None;
    let mut pick = |ui: &mut egui::Ui, value: TermAction| {
        action = Some(value);
        ui.close_menu();
    };
    let response = ui.menu_button(label, |ui| {
        ui.set_min_width(320.0);
        let title = if menu.project {
            "Интерпретатор проекта: терминал, Pyright, «Запустить»"
        } else {
            "Интерпретатор для терминала и «Запустить»"
        };
        ui.label(egui::RichText::new(title).small().color(Color32::GRAY));
        if menu.all.is_empty() {
            ui.colored_label(
                Color32::from_rgb(230, 170, 90),
                "Python не найден: установите его с python.org или положите                  портативный Python в папку tools.",
            );
        }
        let mut group = None;
        for option in menu.all {
            if group != Some(option.kind) {
                group = Some(option.kind);
                ui.label(
                    egui::RichText::new(option.kind.label())
                        .small()
                        .color(Color32::GRAY),
                );
            }
            let on = current.is_some_and(|python| python.binary == option.binary);
            let text = format!("{}  ({})", option.version, option.name);
            let row = ui
                .radio(on, text)
                .on_hover_text(option.binary.display().to_string());
            if row.clicked() && !on {
                pick(ui, TermAction::UsePython(option.binary.clone()));
            }
        }
        if let Some(python) = current.filter(|python| python.kind == PythonKind::Custom) {
            ui.radio(true, format!("{}  ({})", python.version, python.name))
                .on_hover_text(python.binary.display().to_string());
        }
        if ui
            .button("Указать путь…")
            .on_hover_text("python.exe или папка виртуального окружения")
            .clicked()
        {
            pick(ui, TermAction::BrowsePython);
        }
        let why = match &menu.pick.source {
            PythonSource::Project => "выбран для проекта",
            PythonSource::Venv => "виртуальное окружение проекта",
            PythonSource::Default => "интерпретатор по умолчанию",
            PythonSource::Newest => "самый новый найденный",
        };
        if current.is_some() {
            ui.label(egui::RichText::new(why).small().color(Color32::GRAY));
        }
        if menu.project
            && menu.pick.source == PythonSource::Project
            && ui
                .button("Не выбирать для проекта")
                .on_hover_text("Снова venv проекта, а без него — по умолчанию")
                .clicked()
        {
            pick(ui, TermAction::ForgetProjectPython);
        }
        if let Some(python) = current.filter(|python| {
            menu.project
                && python.kind != PythonKind::Venv
                && menu.default != Some(python.binary.as_path())
        }) {
            if ui
                .button(format!("Сделать Python {} по умолчанию", python.version))
                .on_hover_text("Для проектов без своего выбора и без venv")
                .clicked()
            {
                pick(ui, TermAction::DefaultPython(python.binary.clone()));
            }
        }
        ui.separator();
        if menu.project {
            let has_venv = menu.all.iter().any(|python| python.kind == PythonKind::Venv);
            if menu.busy {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Создаю .venv…");
                });
            } else if !has_venv
                && current.is_some()
                && ui
                    .button("Создать виртуальное окружение (.venv)")
                    .on_hover_text("python -m venv .venv выбранным интерпретатором")
                    .clicked()
            {
                pick(ui, TermAction::CreateVenv);
            }
            if menu.has_requirements
                && current.is_some()
                && ui
                    .button("Установить зависимости (pip)")
                    .on_hover_text("pip install -r requirements.txt, или pip install -e . для pyproject.toml")
                    .clicked()
            {
                pick(ui, TermAction::InstallRequirements);
            }
            ui.separator();
        }
        let external = match crate::tools::conemu(tools) {
            Some(_) => "Открыть в ConEmu",
            None => "Открыть внешнюю консоль",
        };
        if ui
            .button(external)
            .on_hover_text("Отдельное окно в папке проекта, с тем же Python")
            .clicked()
        {
            pick(ui, TermAction::ExternalConsole);
        }
        if ui
            .button("Журнал терминала")
            .on_hover_text(
                "Что ConPTY присылал и что набиралось — для разбора, если терминал рисует криво",
            )
            .clicked()
        {
            pick(ui, TermAction::ShowLog);
        }
        ui.separator();
        match &tools.dir {
            Some(dir) => {
                if !tools.others.is_empty() {
                    let names: Vec<&str> =
                        tools.others.iter().map(|(name, _)| name.as_str()).collect();
                    ui.label(format!("Ещё в PATH из tools: {}", names.join(", ")));
                }
                if ui
                    .button("Открыть папку tools")
                    .on_hover_text(dir.display().to_string())
                    .clicked()
                {
                    pick(ui, TermAction::OpenTools);
                }
            }
            None => {
                if ui
                    .button("Создать папку tools")
                    .on_hover_text(
                        "Для портативного Python (tools/Python-3.12 с python.exe), node, git…",
                    )
                    .clicked()
                {
                    pick(ui, TermAction::CreateTools);
                }
            }
        }
        if ui
            .button("Найти заново")
            .on_hover_text("После установки Python или создания venv")
            .clicked()
        {
            pick(ui, TermAction::Rescan);
        }
    });
    response
        .response
        .on_hover_text("Интерпретатор Python и программы из папки tools");
    action
}

/// Draws the PTY screen and forwards keys to the shell when the pane is focused.
pub fn show_terminal(
    ui: &mut egui::Ui,
    session: Option<&mut PtySession>,
    parser: &mut vt100::Parser,
    scroll: &mut usize,
) {
    let font = FontId::monospace(FONT_SIZE);
    let char_w = ui.fonts(|fonts| fonts.glyph_width(&font, 'm')).max(7.0);
    let char_h = ui
        .fonts(|fonts| fonts.row_height(&font))
        .max(FONT_SIZE + 2.0);
    let available = ui.available_size();
    let cols = ((available.x / char_w).floor() as u16).clamp(20, 400);
    let rows = ((available.y / char_h).floor() as u16).clamp(4, 80);
    let (current_rows, current_cols) = parser.screen().size();
    if current_cols != cols || current_rows != rows {
        parser.set_size(rows, cols);
        if let Some(pty) = session.as_ref() {
            let _ = pty.resize(cols, rows);
        }
    }
    parser.set_scrollback(*scroll);

    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(available.x.max(1.0), available.y.max(char_h)),
        Sense::click_and_drag(),
    );
    ui.ctx()
        .data_mut(|data| data.insert_temp(egui::Id::new(TERMINAL_ID), response.id));
    let wanted = ui
        .ctx()
        .data_mut(|data| data.remove_temp::<bool>(egui::Id::new(FOCUS_WANTED)))
        .unwrap_or(false);
    if response.clicked() || wanted {
        response.request_focus();
    }
    if response.hovered() {
        let wheel = ui.input(|input| input.smooth_scroll_delta.y);
        if wheel > 8.0 {
            *scroll = scroll.saturating_add(2);
        } else if wheel < -8.0 {
            *scroll = scroll.saturating_sub(2);
        }
        parser.set_scrollback(*scroll);
    }

    paint_screen(
        ui,
        rect,
        parser,
        &font,
        char_w,
        char_h,
        response.has_focus() && *scroll == 0,
    );

    if response.has_focus() {
        // The shell owns arrows (history, the line), Tab (completion) and
        // Esc (clear the line); without this claim egui moves the focus to
        // the next button (the Python menu) on an arrow key.
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                response.id,
                egui::EventFilter {
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    tab: true,
                    escape: true,
                },
            );
        });
        if let Some(pty) = session {
            send_keys(ui, pty);
        }
    }
}

fn paint_screen(
    ui: &mut egui::Ui,
    rect: Rect,
    parser: &vt100::Parser,
    font: &FontId,
    char_w: f32,
    char_h: f32,
    show_cursor: bool,
) {
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, TERM_BG);
    let screen = parser.screen();
    let cursor = screen.cursor_position();
    let (rows, cols) = screen.size();
    for row in 0..rows {
        let mut col = 0u16;
        while col < cols {
            let Some(cell) = screen.cell(row, col) else {
                break;
            };
            if cell.is_wide_continuation() {
                col += 1;
                continue;
            }
            let mut end = col + 1;
            let fg = cell_fg(cell);
            let bg = cell_bg(cell);
            if cell.is_wide() {
                end += 1;
            }
            while end < cols {
                let Some(next) = screen.cell(row, end) else {
                    break;
                };
                if next.is_wide() || next.is_wide_continuation() {
                    break;
                }
                if cell_fg(next) != fg || cell_bg(next) != bg {
                    break;
                }
                end += 1;
            }
            let x = rect.min.x + col as f32 * char_w;
            let y = rect.min.y + row as f32 * char_h;
            let run = Rect::from_min_size(
                Pos2::new(x, y),
                Vec2::new((end - col) as f32 * char_w, char_h),
            );
            if bg != TERM_BG {
                painter.rect_filled(run, 0.0, bg);
            }
            // Each character in its own cell: drawn as one string, the
            // font's own advances (rounded to pixels, wider Cyrillic) drift
            // from the grid the cursor and ConPTY count in.
            let mut at = col;
            while at < end {
                let Some(cell) = screen.cell(row, at) else {
                    break;
                };
                let width = if cell.is_wide() { 2 } else { 1 };
                let glyph = cell.contents();
                if !glyph.is_empty() && glyph != " " {
                    let cell_x = rect.min.x + at as f32 * char_w;
                    painter.text(
                        Pos2::new(cell_x, y),
                        egui::Align2::LEFT_TOP,
                        glyph,
                        font.clone(),
                        fg,
                    );
                }
                at += width;
            }
            col = end;
        }
    }
    if show_cursor {
        let (row, col) = cursor;
        let cursor_rect = Rect::from_min_size(
            Pos2::new(
                rect.min.x + col as f32 * char_w,
                rect.min.y + row as f32 * char_h,
            ),
            Vec2::new(char_w, char_h),
        );
        painter.rect_filled(
            cursor_rect,
            0.0,
            Color32::from_rgba_unmultiplied(230, 230, 235, 70),
        );
    }
}

fn send_keys(ui: &mut egui::Ui, pty: &mut PtySession) {
    let events = ui.input(|input| input.events.clone());
    for event in events {
        match event {
            Event::Text(text) => {
                let mods = ui.input(|input| input.modifiers);
                if !mods.ctrl && !mods.command {
                    let _ = pty.send(text.as_bytes());
                }
            }
            Event::Paste(text) => {
                let _ = pty.send(text.as_bytes());
            }
            Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                if let Some(bytes) = key_bytes(key, modifiers) {
                    let _ = pty.send(&bytes);
                }
            }
            _ => {}
        }
    }
}

fn key_bytes(key: Key, modifiers: Modifiers) -> Option<Vec<u8>> {
    if modifiers.ctrl || modifiers.command {
        if let Some(letter) = ascii_letter(key) {
            // Ctrl+A..Ctrl+Z are the control codes 0x01..0x1A.
            return Some(vec![letter & 0x1f]);
        }
    }
    special_key(key)
}

/// `b'a'..=b'z'` for a letter key. egui names letter keys `"A"`..`"Z"`.
fn ascii_letter(key: Key) -> Option<u8> {
    match key.name().as_bytes() {
        [letter] if letter.is_ascii_uppercase() => Some(letter.to_ascii_lowercase()),
        _ => None,
    }
}

fn special_key(key: Key) -> Option<Vec<u8>> {
    Some(match key {
        Key::Enter => vec![b'\r'],
        Key::Backspace => vec![0x7f],
        Key::Tab => vec![b'\t'],
        Key::ArrowUp => b"\x1b[A".to_vec(),
        Key::ArrowDown => b"\x1b[B".to_vec(),
        Key::ArrowRight => b"\x1b[C".to_vec(),
        Key::ArrowLeft => b"\x1b[D".to_vec(),
        Key::Home => b"\x1b[H".to_vec(),
        Key::End => b"\x1b[F".to_vec(),
        Key::Delete => b"\x1b[3~".to_vec(),
        Key::PageUp => b"\x1b[5~".to_vec(),
        Key::PageDown => b"\x1b[6~".to_vec(),
        _ => return None,
    })
}

/// Foreground and background of a cell, with reverse video applied.
fn cell_colors(cell: &vt100::Cell) -> (vt100::Color, vt100::Color) {
    if cell.inverse() {
        (cell.bgcolor(), cell.fgcolor())
    } else {
        (cell.fgcolor(), cell.bgcolor())
    }
}

fn cell_fg(cell: &vt100::Cell) -> Color32 {
    map_color(cell_colors(cell).0, Color32::from_rgb(220, 220, 220))
}

fn cell_bg(cell: &vt100::Cell) -> Color32 {
    map_color(cell_colors(cell).1, TERM_BG)
}

fn map_color(color: vt100::Color, default: Color32) -> Color32 {
    match color {
        vt100::Color::Default => default,
        vt100::Color::Idx(index) => ansi(index),
        vt100::Color::Rgb(red, green, blue) => Color32::from_rgb(red, green, blue),
    }
}

fn ansi(index: u8) -> Color32 {
    const PALETTE: [[u8; 3]; 16] = [
        [0, 0, 0],
        [205, 49, 49],
        [13, 188, 121],
        [229, 229, 16],
        [36, 114, 200],
        [188, 63, 188],
        [17, 168, 205],
        [229, 229, 229],
        [128, 128, 128],
        [241, 76, 76],
        [35, 209, 139],
        [245, 245, 67],
        [59, 142, 234],
        [214, 112, 214],
        [41, 184, 219],
        [255, 255, 255],
    ];
    if index < 16 {
        let rgb = PALETTE[index as usize];
        return Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
    }
    if (16..232).contains(&index) {
        let offset = index - 16;
        let red = offset / 36;
        let green = (offset % 36) / 6;
        let blue = offset % 6;
        let level = |value: u8| if value == 0 { 0 } else { 55 + 40 * value };
        return Color32::from_rgb(level(red), level(green), level(blue));
    }
    let gray = 8 + 10 * (index.saturating_sub(232));
    Color32::from_rgb(gray, gray, gray)
}

#[cfg(test)]
mod tests {
    use super::key_bytes;
    use egui::{Key, Modifiers};

    #[test]
    fn ctrl_letters_become_control_codes() {
        assert_eq!(key_bytes(Key::C, Modifiers::CTRL), Some(vec![0x03]));
        assert_eq!(key_bytes(Key::A, Modifiers::CTRL), Some(vec![0x01]));
        assert_eq!(key_bytes(Key::Z, Modifiers::CTRL), Some(vec![0x1a]));
        assert_eq!(key_bytes(Key::Enter, Modifiers::CTRL), Some(vec![b'\r']));
        assert_eq!(key_bytes(Key::C, Modifiers::NONE), None);
        assert_eq!(key_bytes(Key::Num1, Modifiers::CTRL), None);
    }
}
