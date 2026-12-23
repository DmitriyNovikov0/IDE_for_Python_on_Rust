//! The «Git» tab of the left panel: the branch and the changed files, as
//! PhpStorm's Commit tool window lists them. A click opens the file.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use egui::{Color32, RichText, ScrollArea, Sense, Vec2};

use super::icons::{self, ICON_SIZE};
use crate::git::{Branches, Change, GitStatus};

const DIM: Color32 = Color32::from_rgb(140, 140, 148);
const HOVER: Color32 = Color32::from_rgb(44, 46, 54);

pub enum GitAction {
    /// Show what changed in the file.
    Diff(PathBuf),
    Open(PathBuf),
    Refresh,
    /// `git config --global --add safe.directory <folder>`: Git refuses a
    /// folder owned by another Windows user until it is trusted.
    TrustFolder(String),
    /// Read the branch list (the branch menu opened).
    LoadBranches,
    Checkout(String),
    CreateBranch(String),
    Pull,
    Fetch,
    /// `git init` in the project folder.
    Init {
        gitignore: bool,
        commit: bool,
    },
    /// Merge a branch (or commit) into the current branch.
    Merge(String),
    FinishMerge,
    AbortMerge,
    /// Open a confirmation dialog.
    Ask(Ask),
    DeleteBranch {
        name: String,
        force: bool,
    },
    /// Send the current branch, linking it to origin the first time.
    Push,
    /// Copy a commit onto the current branch.
    CherryPick(String),
    /// Delete `origin/name` on the server.
    DeleteRemote(String),
    /// `git stash` with this message (may be empty).
    Stash(String),
    /// Bring a stash back; `keep` leaves it in the list.
    StashApply {
        id: String,
        keep: bool,
    },
    DropStash(String),
    /// Commit these files (a rename brings its old name too), then push
    /// when `push`.
    Commit {
        paths: Vec<PathBuf>,
        message: String,
        amend: bool,
        push: bool,
    },
}

/// What the commit part of the panel remembers between frames.
#[derive(Default)]
pub struct CommitForm {
    pub message: String,
    /// Files the user unticked; every other changed file is committed.
    pub unchecked: HashSet<PathBuf>,
    pub amend: bool,
    /// A commit or push is running.
    pub busy: bool,
    /// The last result, shown under the buttons.
    pub result: Option<Result<String, String>>,
    /// The branch menu's list, read when the menu opens.
    pub branches: Option<Result<Branches, String>>,
    /// Name typed for a new branch.
    pub new_branch: String,
    /// «git init» choices: no .gitignore (off by default, so one is made),
    /// and a first commit of every file.
    pub init_no_ignore: bool,
    pub init_commit: bool,
    /// The open confirmation dialog.
    pub ask: Option<Ask>,
    /// `git stash list`, read with the branches.
    pub stashes: Option<Result<Vec<crate::git::Stash>, String>>,
    /// Message typed for a new stash.
    pub stash_message: String,
}

/// What a confirmation dialog asks about.
#[derive(Clone, Debug)]
pub enum Ask {
    /// A local branch, and the «даже если не слита» tick.
    Branch(String, bool),
    /// A branch on the server (`origin/feature`).
    Remote(String),
    Stash(crate::git::Stash),
}

/// Draws the panel. `status` is the last answer: the status, or why there
/// is none; `None` while the first `git status` runs.
pub fn show_git(
    ui: &mut egui::Ui,
    root: &Path,
    status: Option<&Result<GitStatus, String>>,
    form: &mut CommitForm,
) -> Option<GitAction> {
    let mut action = None;
    ui.horizontal(|ui| {
        ui.label(RichText::new("Git").strong());
        if let Some(Ok(status)) = status {
            if let Some(picked) = branch_menu(ui, &status.branch, form) {
                action = Some(picked);
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .small_button("Обновить")
                .on_hover_text("Перечитать git status")
                .clicked()
            {
                action = Some(GitAction::Refresh);
            }
        });
    });
    ui.separator();
    let status = match status {
        None => {
            ui.label(RichText::new("Читаю git status…").color(DIM));
            return action;
        }
        Some(Err(err)) if err == crate::git::NOT_A_REPO => {
            if let Some(picked) = init_offer(ui, root, form) {
                action = Some(picked);
            }
            return action;
        }
        Some(Err(err)) if err.contains("dubious ownership") => {
            if let Some(picked) = trust_offer(ui, root, err) {
                action = Some(picked);
            }
            return action;
        }
        Some(Err(err)) => {
            ui.label(RichText::new(err).color(DIM));
            return action;
        }
        Some(Ok(status)) => status,
    };
    if status.merging {
        // A partial commit is refused during a merge: the merge is
        // finished as a whole instead.
        egui::TopBottomPanel::bottom("merge-bar")
            .resizable(false)
            .show_inside(ui, |ui| {
                if let Some(picked) = merge_bar(ui, status, form) {
                    action = Some(picked);
                }
            });
    }
    let (changed, new): (Vec<_>, Vec<_>) = status
        .files
        .iter()
        .partition(|file| file.change != Change::Untracked);
    if changed.is_empty() && new.is_empty() {
        ui.label(RichText::new("Изменений нет: всё закоммичено.").color(DIM));
        show_result(ui, form);
        return action;
    }
    // Ticks of files that are no longer changed are forgotten.
    form.unchecked
        .retain(|path| status.files.iter().any(|file| &file.path == path));
    if !status.merging {
        egui::TopBottomPanel::bottom("commit-form")
            .resizable(false)
            .show_inside(ui, |ui| {
                if let Some(commit) = commit_form(ui, status, form) {
                    action = Some(commit);
                }
            });
    }
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (title, files) in [("Изменения", &changed), ("Новые файлы", &new)]
            {
                if files.is_empty() {
                    continue;
                }
                ui.add_space(4.0);
                // The group's box ticks or unticks all of its files.
                let ticked = files
                    .iter()
                    .filter(|file| !form.unchecked.contains(&file.path))
                    .count();
                let mut all = ticked == files.len();
                ui.horizontal(|ui| {
                    let label = RichText::new(format!("{title}  {}", files.len())).strong();
                    if ui
                        .add(
                            egui::Checkbox::new(&mut all, label)
                                .indeterminate(ticked > 0 && ticked < files.len()),
                        )
                        .changed()
                    {
                        for file in files.iter() {
                            if all {
                                form.unchecked.remove(&file.path);
                            } else {
                                form.unchecked.insert(file.path.clone());
                            }
                        }
                    }
                });
                ui.add_space(2.0);
                for file in files.iter() {
                    let mut ticked = !form.unchecked.contains(&file.path);
                    let picked = ui
                        .horizontal(|ui| {
                            if ui.checkbox(&mut ticked, "").changed() {
                                if ticked {
                                    form.unchecked.remove(&file.path);
                                } else {
                                    form.unchecked.insert(file.path.clone());
                                }
                            }
                            file_row(ui, root, &file.path, file.change)
                        })
                        .inner;
                    if let Some(picked) = picked {
                        action = Some(picked);
                    }
                }
            }
        });
    action
}

/// The current branch as a button; its menu switches, creates and pulls.
fn branch_menu(ui: &mut egui::Ui, current: &str, form: &mut CommitForm) -> Option<GitAction> {
    let mut action = None;
    let button = ui
        .add_enabled(
            !form.busy,
            egui::Button::new(format!("ветка {current}")).small(),
        )
        .on_hover_text("Ветки: переключить, создать, обновить");
    let popup = ui.make_persistent_id("branch-menu");
    if button.clicked() {
        ui.memory_mut(|memory| memory.toggle_popup(popup));
        action = Some(GitAction::LoadBranches);
    }
    egui::popup_below_widget(
        ui,
        popup,
        &button,
        egui::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            ui.set_min_width(240.0);
            let mut close = false;
            if ui.button("Обновить проект (pull)").clicked() {
                action = Some(GitAction::Pull);
                close = true;
            }
            if ui
                .button("Получить изменения (fetch)")
                .on_hover_text("Скачать новые коммиты и ветки с сервера, не меняя файлы")
                .clicked()
            {
                action = Some(GitAction::Fetch);
                close = true;
            }
            if ui
                .button(format!("Отправить {current} (push)"))
                .on_hover_text("Новая ветка в первый раз связывается с origin")
                .clicked()
            {
                action = Some(GitAction::Push);
                close = true;
            }
            ui.separator();
            if let Some(picked) = stash_section(ui, form) {
                action = Some(picked);
                close = true;
            }
            ui.separator();
            ui.label(RichText::new("Новая ветка от текущей").color(DIM));
            ui.horizontal(|ui| {
                let field = ui.add(
                    egui::TextEdit::singleline(&mut form.new_branch)
                        .hint_text("feature/имя")
                        .desired_width(150.0),
                );
                let enter =
                    field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                let ready = !form.new_branch.trim().is_empty();
                if (ui
                    .add_enabled(ready, egui::Button::new("Создать"))
                    .clicked()
                    || enter)
                    && ready
                {
                    action = Some(GitAction::CreateBranch(form.new_branch.trim().to_string()));
                    close = true;
                }
            });
            ui.separator();
            match &form.branches {
                None => {
                    ui.label(RichText::new("Читаю ветки…").color(DIM));
                }
                Some(Err(err)) => {
                    ui.label(RichText::new(err).color(DIM));
                }
                Some(Ok(branches)) => {
                    let rows = branches.local.len() + branches.remote.len();
                    egui::ScrollArea::vertical()
                        .max_height(320.0)
                        .min_scrolled_height((rows as f32 * 22.0 + 50.0).min(320.0))
                        .show(ui, |ui| {
                            for (title, names) in [
                                ("Локальные", &branches.local),
                                ("Удалённые", &branches.remote),
                            ] {
                                if names.is_empty() {
                                    continue;
                                }
                                ui.label(RichText::new(title).color(DIM));
                                let local = title == "Локальные";
                                for name in names {
                                    let text = if name == current {
                                        RichText::new(format!("{name}  (текущая)")).strong()
                                    } else {
                                        RichText::new(name)
                                    };
                                    let row = ui.add_enabled(
                                        name != current,
                                        egui::Button::new(text).frame(false),
                                    );
                                    if row.clicked() {
                                        action = Some(GitAction::Checkout(name.clone()));
                                        close = true;
                                    }
                                    if name != current {
                                        let row = row.on_hover_text(
                                            "Щелчок — перейти; правая кнопка — слить, удалить",
                                        );
                                        if let Some(picked) =
                                            branch_row_menu(&row, name, current, local)
                                        {
                                            action = Some(picked);
                                            close = true;
                                        }
                                    }
                                }
                            }
                        });
                }
            }
            if close {
                ui.memory_mut(|memory| memory.close_popup());
            }
        },
    );
    action
}

/// A folder without a repository: make one, with a .gitignore that keeps
/// dependencies and `.env` out, and maybe a first commit.
fn init_offer(ui: &mut egui::Ui, root: &Path, form: &mut CommitForm) -> Option<GitAction> {
    let mut action = None;
    ui.label("Эта папка ещё не под Git.");
    ui.add_space(6.0);
    let has_ignore = root.join(".gitignore").exists();
    if has_ignore {
        ui.label(RichText::new(".gitignore уже есть — он и будет действовать.").color(DIM));
    } else {
        let mut make = !form.init_no_ignore;
        ui.checkbox(&mut make, "Создать .gitignore")
            .on_hover_text(crate::git::gitignore_for(root));
        form.init_no_ignore = !make;
        if make {
            ui.label(
                RichText::new("vendor, node_modules, .env, сборки — по тому, что есть в папке")
                    .color(DIM)
                    .small(),
            );
        } else {
            ui.label(
                RichText::new("Без него в коммит попадут и зависимости, и .env с паролями.")
                    .color(Color32::from_rgb(230, 160, 90))
                    .small(),
            );
        }
    }
    ui.checkbox(
        &mut form.init_commit,
        "Сразу первый коммит со всеми файлами",
    );
    ui.add_space(6.0);
    if ui
        .add_enabled(
            !form.busy,
            egui::Button::new(RichText::new("Создать репозиторий").strong()),
        )
        .on_hover_text("git init в папке проекта")
        .clicked()
    {
        action = Some(GitAction::Init {
            gitignore: !form.init_no_ignore,
            commit: form.init_commit,
        });
    }
    if form.busy {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new("Выполняется…").color(DIM));
        });
    }
    show_result(ui, form);
    action
}

/// The right-click menu of a branch that is not the current one.
fn branch_row_menu(
    row: &egui::Response,
    name: &str,
    current: &str,
    local: bool,
) -> Option<GitAction> {
    let mut action = None;
    row.context_menu(|ui| {
        if ui.button("Перейти на ветку").clicked() {
            action = Some(GitAction::Checkout(name.to_string()));
            ui.close_menu();
        }
        if ui
            .button(format!("Слить {name} в {current}"))
            .on_hover_text("git merge")
            .clicked()
        {
            action = Some(GitAction::Merge(name.to_string()));
            ui.close_menu();
        }
        if local && ui.button("Удалить ветку…").clicked() {
            action = Some(GitAction::Ask(Ask::Branch(name.to_string(), false)));
            ui.close_menu();
        }
        if !local && ui.button("Удалить на сервере…").clicked() {
            action = Some(GitAction::Ask(Ask::Remote(name.to_string())));
            ui.close_menu();
        }
    });
    action
}

/// Shown while a merge waits: what is left, and the two ways out.
fn merge_bar(ui: &mut egui::Ui, status: &GitStatus, form: &CommitForm) -> Option<GitAction> {
    let mut action = None;
    let conflicts = status
        .files
        .iter()
        .filter(|file| file.change == Change::Conflict)
        .count();
    ui.add_space(4.0);
    egui::Frame::none()
        .fill(Color32::from_rgb(70, 52, 28))
        .rounding(4.0)
        .inner_margin(6.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(if status.picking {
                    "Идёт перенос коммита (cherry-pick)"
                } else {
                    "Идёт слияние"
                })
                .strong(),
            );
            ui.label(if conflicts > 0 {
                format!(
                    "Конфликтов: {conflicts}. Откройте файл (красный), уберите метки \
                     <<<<<<< ======= >>>>>>>, оставив нужный код, и сохраните."
                )
            } else {
                "Конфликты решены — можно завершить.".to_string()
            });
        });
    ui.horizontal(|ui| {
        if ui
            .add_enabled(
                !form.busy,
                egui::Button::new(if status.picking {
                    "Завершить перенос"
                } else {
                    "Завершить слияние"
                }),
            )
            .on_hover_text("Отметить файлы решёнными и закоммитить слияние")
            .clicked()
        {
            action = Some(GitAction::FinishMerge);
        }
        if ui
            .add_enabled(
                !form.busy,
                egui::Button::new(if status.picking {
                    "Прервать перенос"
                } else {
                    "Прервать слияние"
                }),
            )
            .on_hover_text("git merge --abort: вернуть всё как было до слияния")
            .clicked()
        {
            action = Some(GitAction::AbortMerge);
        }
    });
    if form.busy {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new("Выполняется…").color(DIM));
        });
    }
    show_result(ui, form);
    action
}

/// «Спрятать изменения»: a message, the button, and the stash list.
fn stash_section(ui: &mut egui::Ui, form: &mut CommitForm) -> Option<GitAction> {
    let mut action = None;
    ui.label(RichText::new("Спрятать изменения (stash)").color(DIM))
        .on_hover_text("Убрать все изменения, и новые файлы тоже, чтобы вернуть их потом");
    ui.horizontal(|ui| {
        let field = ui.add(
            egui::TextEdit::singleline(&mut form.stash_message)
                .hint_text("что это (можно пусто)")
                .desired_width(150.0),
        );
        let enter = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        if ui.button("Спрятать").clicked() || enter {
            action = Some(GitAction::Stash(form.stash_message.trim().to_string()));
        }
    });
    if let Some(Ok(stashes)) = &form.stashes {
        for stash in stashes {
            ui.horizontal(|ui| {
                if ui
                    .small_button("Вернуть")
                    .on_hover_text("git stash pop: вернуть и убрать из списка")
                    .clicked()
                {
                    action = Some(GitAction::StashApply {
                        id: stash.id.clone(),
                        keep: false,
                    });
                }
                let row = ui
                    .add(
                        egui::Label::new(stash_title(stash))
                            .truncate()
                            .sense(egui::Sense::click()),
                    )
                    .on_hover_text(format!(
                        "{}\n{} — правая кнопка: ещё",
                        stash_title(stash),
                        stash.id
                    ));
                row.context_menu(|ui| {
                    if ui.button("Вернуть и убрать из списка (pop)").clicked()
                    {
                        action = Some(GitAction::StashApply {
                            id: stash.id.clone(),
                            keep: false,
                        });
                        ui.close_menu();
                    }
                    if ui.button("Применить, оставив в списке (apply)").clicked()
                    {
                        action = Some(GitAction::StashApply {
                            id: stash.id.clone(),
                            keep: true,
                        });
                        ui.close_menu();
                    }
                    if ui.button("Удалить…").clicked() {
                        action = Some(GitAction::Ask(Ask::Stash(stash.clone())));
                        ui.close_menu();
                    }
                });
            });
        }
    }
    action
}

/// «On main: wip» → «wip (main)»; without a message Git writes «WIP on
/// main: 1a2b3c4 last commit» → «без подписи, после «last commit» (main)».
fn stash_title(stash: &crate::git::Stash) -> String {
    let message = &stash.message;
    if let Some((branch, text)) = message
        .strip_prefix("On ")
        .and_then(|rest| rest.split_once(": "))
    {
        return format!("{text} ({branch})");
    }
    if let Some((branch, text)) = message
        .strip_prefix("WIP on ")
        .and_then(|rest| rest.split_once(": "))
    {
        let last = text.split_once(' ').map_or(text, |(_, subject)| subject);
        return format!("без подписи, после «{last}» ({branch})");
    }
    message.clone()
}

/// The confirmation dialog for whatever [`CommitForm::ask`] holds.
pub fn delete_dialog(ctx: &egui::Context, form: &mut CommitForm) -> Option<GitAction> {
    let ask = form.ask.as_mut()?;
    let mut action = None;
    let mut close = false;
    let title = match ask {
        Ask::Branch(..) => "Удалить ветку",
        Ask::Remote(_) => "Удалить ветку на сервере",
        Ask::Stash(_) => "Удалить спрятанное",
    };
    egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            match ask {
                Ask::Branch(name, force) => {
                    ui.label(format!("Удалить локальную ветку {name}?"));
                    ui.checkbox(force, "Даже если не слита (её коммиты пропадут)");
                }
                Ask::Remote(name) => {
                    ui.label(format!("Удалить ветку {name} на сервере?"));
                    ui.label(
                        RichText::new("Её больше не увидят и другие участники. Отменить нельзя.")
                            .color(Color32::from_rgb(230, 160, 90)),
                    );
                }
                Ask::Stash(stash) => {
                    ui.label(format!("Удалить «{}»?", stash_title(stash)));
                    ui.label(
                        RichText::new("Спрятанные изменения пропадут.")
                            .color(Color32::from_rgb(230, 160, 90)),
                    );
                }
            }
            ui.horizontal(|ui| {
                if ui.button("Удалить").clicked() {
                    action = Some(match ask {
                        Ask::Branch(name, force) => GitAction::DeleteBranch {
                            name: name.clone(),
                            force: *force,
                        },
                        Ask::Remote(name) => GitAction::DeleteRemote(name.clone()),
                        Ask::Stash(stash) => GitAction::DropStash(stash.id.clone()),
                    });
                    close = true;
                }
                if ui.button("Отмена").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape))
                {
                    close = true;
                }
            });
        });
    if close {
        form.ask = None;
    }
    action
}

/// Message box, «amend», and the two commit buttons.
fn commit_form(ui: &mut egui::Ui, status: &GitStatus, form: &mut CommitForm) -> Option<GitAction> {
    let mut action = None;
    ui.add_space(4.0);
    ui.add(
        egui::TextEdit::multiline(&mut form.message)
            .hint_text("Сообщение коммита")
            .desired_rows(3)
            .desired_width(ui.available_width()),
    );
    ui.checkbox(&mut form.amend, "Исправить последний коммит (amend)");
    let paths: Vec<PathBuf> = status
        .files
        .iter()
        .filter(|file| !form.unchecked.contains(&file.path))
        .flat_map(|file| std::iter::once(file.path.clone()).chain(file.from.clone()))
        .collect();
    let ready = !form.busy && !paths.is_empty() && !form.message.trim().is_empty();
    ui.horizontal(|ui| {
        for (label, push) in [("Закоммитить", false), ("Закоммитить и отправить", true)]
        {
            if ui.add_enabled(ready, egui::Button::new(label)).clicked() {
                action = Some(GitAction::Commit {
                    paths: paths.clone(),
                    message: form.message.trim().to_string(),
                    amend: form.amend,
                    push,
                });
            }
        }
    });
    if form.busy {
        // On its own line: next to the buttons it would widen the panel.
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new("Выполняется…").color(DIM));
        });
    }
    if !form.busy && paths.is_empty() {
        ui.label(RichText::new("Отметьте файлы для коммита.").color(DIM));
    }
    show_result(ui, form);
    ui.add_space(4.0);
    action
}

fn show_result(ui: &mut egui::Ui, form: &CommitForm) {
    match &form.result {
        // Wrapped to the panel: a long git message must not widen it.
        Some(Ok(done)) => {
            ui.add(
                egui::Label::new(RichText::new(done).color(Color32::from_rgb(120, 190, 120)))
                    .wrap(),
            );
        }
        Some(Err(err)) => {
            ui.add(
                egui::Label::new(RichText::new(err).color(Color32::from_rgb(230, 120, 110))).wrap(),
            );
        }
        None => {}
    }
}

/// Git's «dubious ownership»: the folder belongs to another Windows user
/// (often one from an old Windows, or the folder was copied). Said in plain
/// words, with the fix Git itself suggests on a button.
fn trust_offer(ui: &mut egui::Ui, root: &Path, err: &str) -> Option<GitAction> {
    let folder = safe_directory(err).unwrap_or_else(|| {
        crate::tools::plain(root)
            .display()
            .to_string()
            .replace('\\', "/")
    });
    let mut action = None;
    ui.add(
        egui::Label::new(
            RichText::new("Git не доверяет этой папке")
                .strong()
                .color(Color32::from_rgb(230, 170, 90)),
        )
        .wrap(),
    );
    ui.add(
        egui::Label::new(
            "Папка принадлежит другому пользователю Windows (часто — со старой \
             установки Windows или после копирования с другого диска), поэтому Git \
             отказывается с ней работать.",
        )
        .wrap(),
    );
    ui.add_space(4.0);
    ui.add(
        egui::Label::new(
            RichText::new(format!("git config --global --add safe.directory {folder}"))
                .monospace()
                .color(DIM),
        )
        .wrap(),
    );
    ui.add_space(4.0);
    if ui
        .button("Доверять этой папке")
        .on_hover_text("Выполнить команду выше: папка добавится в список доверенных Git")
        .clicked()
    {
        action = Some(GitAction::TrustFolder(folder));
    }
    ui.collapsing("Сообщение Git", |ui| {
        ui.add(egui::Label::new(RichText::new(err).small().color(DIM)).wrap());
    });
    action
}

/// The folder in Git's own suggestion (`… safe.directory D:/x/y`).
pub fn safe_directory(err: &str) -> Option<String> {
    err.lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("git config --global --add safe.directory ")
        })
        .map(|folder| folder.trim().to_string())
        .filter(|folder| !folder.is_empty())
}

/// Icon, colored name, dim folder. A click shows the changes; the right
/// button also offers to open the file (not a deleted one).
fn file_row(ui: &mut egui::Ui, root: &Path, path: &Path, change: Change) -> Option<GitAction> {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 22.0), Sense::click());
    if !ui.is_rect_visible(rect) {
        return None;
    }
    let painter = ui.painter_at(rect);
    let openable = change != Change::Deleted;
    if response.hovered() {
        painter.rect_filled(rect, 3.0, HOVER);
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mid = rect.center().y;
    let icon = egui::Rect::from_min_size(
        egui::pos2(rect.left() + 2.0, mid - ICON_SIZE / 2.0),
        Vec2::splat(ICON_SIZE),
    );
    icons::file(&painter, icon, &name);
    let name_rect = painter.text(
        egui::pos2(icon.right() + 6.0, mid),
        egui::Align2::LEFT_CENTER,
        &name,
        egui::FontId::proportional(13.5),
        change.color(),
    );
    let folder = path
        .parent()
        .and_then(|dir| {
            crate::fs::relative_path(root, dir).or_else(|| Some(crate::fs::pretty_path(dir)))
        })
        .unwrap_or_default();
    painter.text(
        egui::pos2(name_rect.right() + 8.0, mid),
        egui::Align2::LEFT_CENTER,
        folder,
        egui::FontId::proportional(12.0),
        DIM,
    );
    let response = response
        .on_hover_text(format!("{}: щелчок — изменения", change.label()))
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let mut action = None;
    response.context_menu(|ui| {
        if ui.button("Показать изменения").clicked() {
            action = Some(GitAction::Diff(path.to_path_buf()));
            ui.close_menu();
        }
        if ui
            .add_enabled(openable, egui::Button::new("Открыть файл"))
            .clicked()
        {
            action = Some(GitAction::Open(path.to_path_buf()));
            ui.close_menu();
        }
    });
    if response.clicked() {
        action = Some(GitAction::Diff(path.to_path_buf()));
    }
    action
}

/// Which tab of the left panel is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeftTab {
    Project,
    Git,
    Database,
}

/// The narrow strip of tool buttons at the left edge, as PhpStorm's: one
/// click opens a tab, a click on the open one hides the panel.
pub fn tool_strip(ui: &mut egui::Ui, open: &mut Option<LeftTab>) {
    ui.add_space(6.0);
    let tabs = [
        (LeftTab::Project, "Проект"),
        (LeftTab::Git, "Git"),
        (LeftTab::Database, "База данных"),
    ];
    for (tab, hint) in tabs {
        let (rect, response) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
        let active = *open == Some(tab);
        let fill = if active {
            Color32::from_rgb(53, 116, 240)
        } else if response.hovered() {
            Color32::from_rgb(60, 62, 70)
        } else {
            Color32::TRANSPARENT
        };
        ui.painter().rect_filled(rect, 6.0, fill);
        let color = if active {
            Color32::WHITE
        } else {
            Color32::from_rgb(190, 190, 198)
        };
        match tab {
            LeftTab::Project => paint_folder(ui.painter(), rect, color),
            LeftTab::Git => paint_commit(ui.painter(), rect, color),
            LeftTab::Database => super::db_view::paint_database(ui.painter(), rect, color),
        }
        let response = response.on_hover_text(hint);
        if response.clicked() {
            *open = if active { None } else { Some(tab) };
        }
        ui.add_space(6.0);
    }
}

/// An outlined folder, like PhpStorm's Project button.
fn paint_folder(painter: &egui::Painter, rect: egui::Rect, color: Color32) {
    let stroke = egui::Stroke::new(1.6_f32, color);
    let c = rect.center();
    let body = egui::Rect::from_center_size(c + Vec2::new(0.0, 1.5), Vec2::new(18.0, 12.0));
    painter.rect_stroke(body, 2.0, stroke);
    let tab = [
        body.left_top() + Vec2::new(0.0, 0.0),
        body.left_top() + Vec2::new(0.0, -3.0),
        body.left_top() + Vec2::new(7.0, -3.0),
        body.left_top() + Vec2::new(9.0, 0.0),
    ];
    painter.add(egui::Shape::line(tab.to_vec(), stroke));
}

/// A commit: a circle on a line, like PhpStorm's Commit button.
fn paint_commit(painter: &egui::Painter, rect: egui::Rect, color: Color32) {
    let stroke = egui::Stroke::new(1.6_f32, color);
    let c = rect.center();
    painter.circle_stroke(c, 4.5, stroke);
    painter.line_segment([c - Vec2::new(10.0, 0.0), c - Vec2::new(4.5, 0.0)], stroke);
    painter.line_segment([c + Vec2::new(4.5, 0.0), c + Vec2::new(10.0, 0.0)], stroke);
}

#[cfg(test)]
mod tests {
    use crate::git::Stash;

    #[test]
    fn stash_titles_read_well() {
        let title = |message: &str| {
            super::stash_title(&Stash {
                id: "stash@{0}".to_string(),
                message: message.to_string(),
            })
        };
        assert_eq!(title("On main: wip"), "wip (main)");
        assert_eq!(
            title("WIP on feature/x: 1a2b3c4 New price"),
            "без подписи, после «New price» (feature/x)"
        );
        assert_eq!(title("odd"), "odd");
    }
}

#[cfg(test)]
mod trust_tests {
    #[test]
    fn the_folder_is_taken_from_gits_advice() {
        let err = "git rev-parse --show-toplevel: fatal: detected dubious ownership in repository at 'D:/P/start_bot'\nTo add an exception for this directory, call:\n\n\tgit config --global --add safe.directory D:/P/start_bot";
        assert_eq!(super::safe_directory(err).as_deref(), Some("D:/P/start_bot"));
        assert_eq!(super::safe_directory("other"), None);
    }
}
