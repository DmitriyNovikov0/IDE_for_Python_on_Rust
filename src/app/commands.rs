//! Every user action as a named [`Command`], and one [`Keymap`] that binds
//! keys to them. The menu, the editor, and Find Action all go through here,
//! so a shortcut is defined once and shows the same everywhere.

use egui::{Event, Key, KeyboardShortcut, Modifiers};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Command {
    OpenFile,
    OpenFolder,
    CloseTab,
    Save,
    SaveAll,
    Settings,
    Exit,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    Find,
    ToggleComment,
    NextTab,
    PrevTab,
    FindAction,
    GoToFile,
    RecentFiles,
    NewFile,
    NewFolder,
    RenameFile,
    Replace,
    FindInFiles,
    ReplaceInFiles,
    GoToDeclaration,
    FindUsages,
    Back,
    Forward,
    Complete,
    Fold,
    Unfold,
    FoldAll,
    UnfoldAll,
    SelectNextMatch,
    UnselectMatch,
    SelectAllMatches,
    RunFile,
    RunFileInConsole,
    RunSelection,
    RunCell,
    RunCellAdvance,
    RestartKernel,
    ShowConsole,
    ShowVariables,
    ShowPlots,
    PlotsWindow,
    ToggleBreakpoint,
    FormatCode,
    DebugFile,
    DebugResume,
    DebugStepOver,
    DebugStepInto,
    DebugStepOut,
    DebugRunToCursor,
    DebugStop,
    EditRunConfigs,
}

impl Command {
    /// Every command, in the order Find Action lists them.
    pub const ALL: &'static [Command] = &[
        Command::GoToFile,
        Command::GoToDeclaration,
        Command::FindUsages,
        Command::Back,
        Command::Forward,
        Command::RecentFiles,
        Command::Save,
        Command::SaveAll,
        Command::NewFile,
        Command::NewFolder,
        Command::RenameFile,
        Command::OpenFile,
        Command::OpenFolder,
        Command::CloseTab,
        Command::Find,
        Command::Replace,
        Command::FindInFiles,
        Command::ReplaceInFiles,
        Command::ToggleComment,
        Command::FormatCode,
        Command::Complete,
        Command::Fold,
        Command::Unfold,
        Command::FoldAll,
        Command::UnfoldAll,
        Command::Undo,
        Command::Redo,
        Command::Cut,
        Command::Copy,
        Command::Paste,
        Command::SelectAll,
        Command::SelectNextMatch,
        Command::UnselectMatch,
        Command::SelectAllMatches,
        Command::NextTab,
        Command::PrevTab,
        Command::Settings,
        Command::RunFileInConsole,
        Command::RunSelection,
        Command::RunCell,
        Command::RunCellAdvance,
        Command::RunFile,
        Command::RestartKernel,
        Command::ShowConsole,
        Command::ShowVariables,
        Command::ShowPlots,
        Command::PlotsWindow,
        Command::ToggleBreakpoint,
        Command::DebugFile,
        Command::DebugResume,
        Command::DebugStepOver,
        Command::DebugStepInto,
        Command::DebugStepOut,
        Command::DebugRunToCursor,
        Command::DebugStop,
        Command::EditRunConfigs,
        Command::FindAction,
        Command::Exit,
    ];

    /// Name shown in menus and in Find Action.
    pub fn title(self) -> &'static str {
        match self {
            Command::OpenFile => "Открыть…",
            Command::OpenFolder => "Открыть папку",
            Command::CloseTab => "Закрыть вкладку",
            Command::Save => "Сохранить",
            Command::SaveAll => "Сохранить всё",
            Command::Settings => "Настройки…",
            Command::Exit => "Выход",
            Command::Undo => "Отменить",
            Command::Redo => "Повторить",
            Command::Cut => "Вырезать",
            Command::Copy => "Копировать",
            Command::Paste => "Вставить",
            Command::SelectAll => "Выделить всё",
            Command::Find => "Найти…",
            Command::ToggleComment => "Закомментировать строку",
            Command::FormatCode => "Переформатировать код",
            Command::NextTab => "Следующая вкладка",
            Command::PrevTab => "Предыдущая вкладка",
            Command::FindAction => "Найти действие…",
            Command::GoToFile => "Перейти к файлу…",
            Command::RecentFiles => "Последние файлы",
            Command::NewFile => "Создать файл…",
            Command::NewFolder => "Создать папку…",
            Command::RenameFile => "Переименовать файл…",
            Command::Replace => "Заменить…",
            Command::FindInFiles => "Найти в файлах…",
            Command::ReplaceInFiles => "Заменить в файлах…",
            Command::GoToDeclaration => "Перейти к объявлению или использованиям",
            Command::FindUsages => "Найти использования",
            Command::Back => "Назад",
            Command::Forward => "Вперёд",
            Command::Complete => "Автодополнение",
            Command::Fold => "Свернуть блок",
            Command::Unfold => "Развернуть блок",
            Command::FoldAll => "Свернуть всё",
            Command::UnfoldAll => "Развернуть всё",
            Command::SelectNextMatch => "Добавить следующее совпадение",
            Command::UnselectMatch => "Убрать последнее совпадение",
            Command::SelectAllMatches => "Выделить все совпадения",
            Command::RunFile => "Запустить файл в терминале",
            Command::RunFileInConsole => "Запустить файл в консоли",
            Command::RunSelection => "Выполнить выделенное или строку",
            Command::RunCell => "Выполнить ячейку",
            Command::RunCellAdvance => "Выполнить ячейку и перейти к следующей",
            Command::RestartKernel => "Перезапустить ядро Python",
            Command::ShowConsole => "Консоль Python",
            Command::ShowVariables => "Переменные",
            Command::ShowPlots => "Графики",
            Command::PlotsWindow => "Графики в отдельном окне",
            Command::ToggleBreakpoint => "Точка останова",
            Command::DebugFile => "Отладка файла",
            Command::DebugResume => "Продолжить",
            Command::DebugStepOver => "Шаг через",
            Command::DebugStepInto => "Шаг внутрь",
            Command::DebugStepOut => "Выйти из функции",
            Command::DebugRunToCursor => "Выполнить до курсора",
            Command::DebugStop => "Остановить",
            Command::EditRunConfigs => "Изменить конфигурации…",
        }
    }

    /// PhpStorm's English name. Find Action matches it too, so "save" works
    /// with the keyboard still on the Latin layout.
    pub fn english(self) -> &'static str {
        match self {
            Command::OpenFile => "Open File",
            Command::OpenFolder => "Open Folder",
            Command::CloseTab => "Close Tab",
            Command::Save => "Save",
            Command::SaveAll => "Save All",
            Command::Settings => "Settings",
            Command::Exit => "Exit",
            Command::Undo => "Undo",
            Command::Redo => "Redo",
            Command::Cut => "Cut",
            Command::Copy => "Copy",
            Command::Paste => "Paste",
            Command::SelectAll => "Select All",
            Command::Find => "Find",
            Command::ToggleComment => "Comment with Line Comment",
            Command::FormatCode => "Reformat Code",
            Command::NextTab => "Next Tab",
            Command::PrevTab => "Previous Tab",
            Command::FindAction => "Find Action",
            Command::GoToFile => "Go to File",
            Command::RecentFiles => "Recent Files",
            Command::NewFile => "New File",
            Command::NewFolder => "New Folder",
            Command::RenameFile => "Rename File",
            Command::Replace => "Replace",
            Command::FindInFiles => "Find in Files",
            Command::ReplaceInFiles => "Replace in Files",
            Command::GoToDeclaration => "Go to Declaration or Usages",
            Command::FindUsages => "Find Usages",
            Command::Back => "Back",
            Command::Forward => "Forward",
            Command::Complete => "Basic Completion",
            Command::Fold => "Collapse",
            Command::Unfold => "Expand",
            Command::FoldAll => "Collapse All",
            Command::UnfoldAll => "Expand All",
            Command::SelectNextMatch => "Add Selection for Next Occurrence",
            Command::UnselectMatch => "Unselect Occurrence",
            Command::SelectAllMatches => "Select All Occurrences",
            Command::RunFile => "Run File in Terminal",
            Command::RunFileInConsole => "Run File in Console",
            Command::RunSelection => "Run Selection or Current Line",
            Command::RunCell => "Run Cell",
            Command::RunCellAdvance => "Run Cell and Advance",
            Command::RestartKernel => "Restart Kernel",
            Command::ShowConsole => "Python Console",
            Command::ShowVariables => "Variable Explorer",
            Command::ShowPlots => "Plots",
            Command::PlotsWindow => "Plots in a Window",
            Command::ToggleBreakpoint => "Toggle Line Breakpoint",
            Command::DebugFile => "Debug",
            Command::DebugResume => "Resume Program",
            Command::DebugStepOver => "Step Over",
            Command::DebugStepInto => "Step Into",
            Command::DebugStepOut => "Step Out",
            Command::DebugRunToCursor => "Run to Cursor",
            Command::DebugStop => "Stop",
            Command::EditRunConfigs => "Edit Configurations",
        }
    }

    /// Menu the command lives in, shown as a grey hint in Find Action.
    pub fn group(self) -> &'static str {
        match self {
            Command::OpenFile
            | Command::OpenFolder
            | Command::CloseTab
            | Command::Save
            | Command::SaveAll
            | Command::Settings
            | Command::NewFile
            | Command::NewFolder
            | Command::RenameFile
            | Command::Exit => "Файл",
            Command::Undo
            | Command::Redo
            | Command::Cut
            | Command::Copy
            | Command::Paste
            | Command::SelectAll
            | Command::SelectNextMatch
            | Command::UnselectMatch
            | Command::SelectAllMatches
            | Command::Find
            | Command::Replace
            | Command::FindInFiles
            | Command::ReplaceInFiles => "Правка",
            Command::ToggleComment
            | Command::FormatCode
            | Command::Complete
            | Command::Fold
            | Command::Unfold
            | Command::FoldAll
            | Command::UnfoldAll => "Код",
            Command::NextTab | Command::PrevTab => "Окно",
            Command::GoToFile
            | Command::RecentFiles
            | Command::GoToDeclaration
            | Command::FindUsages
            | Command::Back
            | Command::Forward => "Навигация",
            Command::FindAction => "Справка",
            Command::RunFile
            | Command::RunFileInConsole
            | Command::RunSelection
            | Command::RunCell
            | Command::RunCellAdvance
            | Command::RestartKernel
            | Command::ToggleBreakpoint
            | Command::DebugFile
            | Command::DebugResume
            | Command::DebugStepOver
            | Command::DebugStepInto
            | Command::DebugStepOut
            | Command::DebugRunToCursor
            | Command::DebugStop
            | Command::EditRunConfigs => "Запуск",
            Command::ShowConsole
            | Command::ShowVariables
            | Command::ShowPlots
            | Command::PlotsWindow => "Вид",
        }
    }
}

/// Where a binding is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Taken before any panel sees the key, wherever the focus is.
    Global,
    /// Like `Global`, but left to the terminal while it has focus, for keys
    /// the shell uses too (Ctrl+E is end of line in bash and PowerShell).
    Workbench,
    /// Only while the code editor has focus. Keeps Ctrl+Z in a search box
    /// and Ctrl+W in the terminal working for those widgets.
    Editor,
    /// The OS turns these keys into Copy/Cut/Paste events; the binding is
    /// only there so menus can show the key.
    Clipboard,
    /// Only while the debugger is paused (F7, F8, F9 mean other things
    /// otherwise); read with [`Keymap::take_scope`].
    Debug,
}

pub struct Binding {
    pub shortcut: KeyboardShortcut,
    pub command: Command,
    pub scope: Scope,
}

pub struct Keymap {
    bindings: Vec<Binding>,
}

impl Default for Keymap {
    /// PhpStorm's Windows keymap for the commands that exist so far.
    fn default() -> Self {
        use Command::*;
        use Scope::*;
        let ctrl = Modifiers::COMMAND;
        let ctrl_shift = Modifiers::COMMAND.plus(Modifiers::SHIFT);
        let ctrl_alt = Modifiers::COMMAND.plus(Modifiers::ALT);
        let bind = |modifiers, key, command, scope| Binding {
            shortcut: KeyboardShortcut::new(modifiers, key),
            command,
            scope,
        };
        Self {
            bindings: vec![
                bind(ctrl_shift, Key::A, FindAction, Global),
                bind(ctrl_shift, Key::N, GoToFile, Global),
                // PhpStorm's «New…».
                bind(Modifiers::ALT, Key::Insert, NewFile, Global),
                bind(ctrl, Key::E, RecentFiles, Workbench),
                bind(ctrl_shift, Key::F, FindInFiles, Global),
                bind(ctrl_shift, Key::R, ReplaceInFiles, Global),
                bind(ctrl_shift, Key::S, SaveAll, Global),
                bind(ctrl_alt, Key::S, Settings, Global),
                bind(ctrl, Key::PageDown, NextTab, Global),
                bind(ctrl, Key::PageUp, PrevTab, Global),
                bind(ctrl_alt, Key::ArrowLeft, Back, Global),
                bind(ctrl_alt, Key::ArrowRight, Forward, Global),
                bind(ctrl, Key::S, Save, Editor),
                bind(ctrl, Key::W, CloseTab, Editor),
                bind(ctrl, Key::F4, CloseTab, Editor),
                bind(ctrl, Key::F, Find, Editor),
                bind(ctrl, Key::R, Replace, Editor),
                bind(ctrl, Key::Slash, ToggleComment, Editor),
                bind(ctrl_alt, Key::L, FormatCode, Editor),
                bind(ctrl, Key::Z, Undo, Editor),
                bind(ctrl, Key::Y, Redo, Editor),
                bind(ctrl_shift, Key::Z, Redo, Editor),
                bind(ctrl, Key::A, SelectAll, Editor),
                bind(Modifiers::ALT, Key::J, SelectNextMatch, Editor),
                bind(
                    Modifiers::ALT.plus(Modifiers::SHIFT),
                    Key::J,
                    UnselectMatch,
                    Editor,
                ),
                bind(
                    ctrl_alt.plus(Modifiers::SHIFT),
                    Key::J,
                    SelectAllMatches,
                    Editor,
                ),
                bind(ctrl, Key::B, GoToDeclaration, Editor),
                bind(ctrl, Key::Space, Complete, Editor),
                bind(ctrl, Key::Minus, Fold, Editor),
                bind(ctrl, Key::Equals, Unfold, Editor),
                bind(ctrl, Key::Plus, Unfold, Editor),
                bind(ctrl_shift, Key::Minus, FoldAll, Editor),
                bind(ctrl_shift, Key::Equals, UnfoldAll, Editor),
                bind(ctrl_shift, Key::Plus, UnfoldAll, Editor),
                bind(Modifiers::ALT, Key::F7, FindUsages, Editor),
                bind(ctrl, Key::F8, ToggleBreakpoint, Editor),
                // PyCharm's Run (terminal), and Spyder's keys (console).
                bind(Modifiers::SHIFT, Key::F10, RunFile, Global),
                bind(Modifiers::NONE, Key::F5, RunFileInConsole, Global),
                bind(Modifiers::NONE, Key::F9, RunSelection, Editor),
                bind(ctrl, Key::Enter, RunCell, Editor),
                bind(Modifiers::SHIFT, Key::Enter, RunCellAdvance, Editor),
                // PyCharm's debugger keys.
                bind(Modifiers::SHIFT, Key::F9, DebugFile, Global),
                bind(ctrl, Key::F2, DebugStop, Global),
                bind(Modifiers::NONE, Key::F9, DebugResume, Debug),
                bind(Modifiers::NONE, Key::F8, DebugStepOver, Debug),
                bind(Modifiers::NONE, Key::F7, DebugStepInto, Debug),
                bind(Modifiers::SHIFT, Key::F8, DebugStepOut, Debug),
                bind(Modifiers::ALT, Key::F9, DebugRunToCursor, Debug),
                bind(ctrl, Key::X, Cut, Clipboard),
                bind(ctrl, Key::C, Copy, Clipboard),
                bind(ctrl, Key::V, Paste, Clipboard),
            ],
        }
    }
}

impl Keymap {
    /// First shortcut bound to `command`, formatted for this platform
    /// ("Ctrl+Shift+S"). `None` when the command has no key.
    pub fn label(&self, ctx: &egui::Context, command: Command) -> Option<String> {
        self.bindings
            .iter()
            .find(|binding| binding.command == command)
            .map(|binding| pretty(&ctx.format_shortcut(&binding.shortcut)))
    }

    /// The command for a key press in `scope`. Modifiers must match exactly,
    /// so Ctrl+Shift+Z is not read as Ctrl+Z.
    pub fn lookup(&self, scope: Scope, key: Key, modifiers: Modifiers) -> Option<Command> {
        self.bindings
            .iter()
            .find(|binding| {
                binding.scope == scope
                    && binding.shortcut.logical_key == key
                    && modifiers.matches_exact(binding.shortcut.modifiers)
            })
            .map(|binding| binding.command)
    }

    /// Removes the key presses bound in `scope` and returns their commands.
    pub fn take_scope(&self, ctx: &egui::Context, scope: Scope) -> Vec<Command> {
        let mut commands = Vec::new();
        ctx.input_mut(|input| {
            input.events.retain(|event| {
                let Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = event
                else {
                    return true;
                };
                match self.lookup(scope, *key, *modifiers) {
                    Some(command) => {
                        commands.push(command);
                        false
                    }
                    None => true,
                }
            });
        });
        commands
    }

    /// Removes this frame's global key presses from the input and returns
    /// their commands, so no panel also reacts to them. Workbench keys are
    /// included unless `terminal_focused`.
    pub fn take_global(&self, ctx: &egui::Context, terminal_focused: bool) -> Vec<Command> {
        let mut commands = Vec::new();
        ctx.input_mut(|input| {
            input.events.retain(|event| {
                let Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = event
                else {
                    return true;
                };
                let workbench = (!terminal_focused)
                    .then(|| self.lookup(Scope::Workbench, *key, *modifiers))
                    .flatten();
                match self.lookup(Scope::Global, *key, *modifiers).or(workbench) {
                    Some(command) => {
                        commands.push(command);
                        false
                    }
                    None => true,
                }
            });
        });
        commands
    }
}

/// egui spells some keys by name ("Ctrl+Slash"); PhpStorm shows the symbol.
fn pretty(label: &str) -> String {
    label
        .replace("Slash", "/")
        .replace("PageDown", "PgDn")
        .replace("PageUp", "PgUp")
}

#[cfg(test)]
mod tests {
    use super::{Command, Keymap, Scope};
    use egui::{Key, Modifiers};

    #[test]
    fn exact_modifiers_tell_undo_from_redo() {
        let keymap = Keymap::default();
        let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
        let ctrl_shift = ctrl | Modifiers::SHIFT;
        assert_eq!(
            keymap.lookup(Scope::Editor, Key::Z, ctrl),
            Some(Command::Undo)
        );
        assert_eq!(
            keymap.lookup(Scope::Editor, Key::Z, ctrl_shift),
            Some(Command::Redo)
        );
        assert_eq!(
            keymap.lookup(Scope::Global, Key::S, ctrl_shift),
            Some(Command::SaveAll)
        );
        assert_eq!(keymap.lookup(Scope::Global, Key::S, ctrl), None);
        assert_eq!(
            keymap.lookup(Scope::Editor, Key::S, ctrl),
            Some(Command::Save)
        );
        assert_eq!(keymap.lookup(Scope::Editor, Key::Z, Modifiers::NONE), None);
    }

    #[test]
    fn labels_use_symbols() {
        let ctx = egui::Context::default();
        let keymap = Keymap::default();
        assert_eq!(
            keymap.label(&ctx, Command::ToggleComment).as_deref(),
            Some("Ctrl+/")
        );
        assert_eq!(
            keymap.label(&ctx, Command::NextTab).as_deref(),
            Some("Ctrl+PgDn")
        );
        assert_eq!(keymap.label(&ctx, Command::Exit), None);
    }

    #[test]
    fn every_command_is_listed_once() {
        for command in Command::ALL {
            let count = Command::ALL
                .iter()
                .filter(|other| *other == command)
                .count();
            assert_eq!(count, 1, "{command:?}");
        }
    }
}
