//! Find Action (Ctrl+Shift+A): type part of a command's name, press Enter.

use super::commands::{Command, Keymap};
use super::picker::{show_picker, PickerResult, PickerRow, PickerState};
use crate::fuzzy::fuzzy_score;

pub enum PaletteAction {
    None,
    Run(Command),
    Close,
}

/// Commands matching `query`, best match first. Find Action itself is left
/// out: running it from its own list would only reopen the list.
fn matches(query: &str) -> Vec<Command> {
    let mut scored: Vec<(i32, usize, Command)> = Command::ALL
        .iter()
        .enumerate()
        .filter(|(_, command)| **command != Command::FindAction)
        .filter_map(|(order, command)| {
            let russian = fuzzy_score(command.title(), query);
            let english = fuzzy_score(command.english(), query);
            russian.max(english).map(|score| (score, order, *command))
        })
        .collect();
    // Higher score first; equal scores keep the order of `Command::ALL`.
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, command)| command).collect()
}

pub fn show_palette(
    ctx: &egui::Context,
    state: &mut PickerState,
    keymap: &Keymap,
) -> PaletteAction {
    let found = matches(&state.query);
    let rows: Vec<PickerRow<'_>> = found
        .iter()
        .map(|command| PickerRow {
            title: command.title(),
            detail: command.group(),
            right: keymap.label(ctx, *command),
            icon: None,
        })
        .collect();
    let result = show_picker(
        ctx,
        "find-action",
        "Найти действие",
        "Имя команды, например «сохр»",
        "Ничего не найдено",
        state,
        &rows,
    );
    match result {
        PickerResult::None => PaletteAction::None,
        PickerResult::Close => PaletteAction::Close,
        PickerResult::Pick(index) => PaletteAction::Run(found[index]),
    }
}

#[cfg(test)]
mod tests {
    use super::matches;
    use crate::app::commands::Command;

    #[test]
    fn best_match_comes_first_and_find_action_is_hidden() {
        assert_eq!(matches("сохр").first(), Some(&Command::Save));
        assert_eq!(matches("всё").first(), Some(&Command::SaveAll));
        assert!(!matches("").contains(&Command::FindAction));
        assert!(matches("zzz").is_empty());
        assert_eq!(matches("save").first(), Some(&Command::Save));
        assert_eq!(matches("gtf").first(), Some(&Command::GoToFile));
        assert_eq!(matches("comment").first(), Some(&Command::ToggleComment));
    }
}
