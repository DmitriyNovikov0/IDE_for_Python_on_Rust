//! The «Журнал Git» tab: every branch's commits with the graph that joins
//! them, as PhpStorm's Git Log. A commit's files open in the changes
//! window; the context menu makes a branch from it or checks it out.

use std::path::PathBuf;
use std::sync::mpsc::Receiver;

use egui::{Color32, Pos2, RichText, Sense, Stroke, TextEdit};
use egui_extras::{Column, TableBuilder};

use crate::git::log::{Commit, CommitFile, GitRef, GraphRow};
use crate::Waker;

const ROW_H: f32 = 22.0;
const LANE_W: f32 = 14.0;
/// The graph column is never wider than this; wider graphs are clipped.
const GRAPH_MAX: f32 = 220.0;

/// Lane colors, as PhpStorm's: distinct on a dark background.
const COLORS: [Color32; 8] = [
    Color32::from_rgb(90, 160, 240),
    Color32::from_rgb(120, 200, 120),
    Color32::from_rgb(230, 150, 70),
    Color32::from_rgb(200, 110, 210),
    Color32::from_rgb(90, 200, 200),
    Color32::from_rgb(230, 200, 80),
    Color32::from_rgb(230, 100, 110),
    Color32::from_rgb(160, 160, 240),
];

fn lane_color(index: usize) -> Color32 {
    COLORS[index % COLORS.len()]
}

/// The chosen commit's message and files.
pub struct Detail {
    pub index: usize,
    pub message: String,
    pub files: Result<Vec<CommitFile>, String>,
}

/// What the loader sends: `None` when branches and HEAD did not move,
/// else the new tips and commits.
type LogResult = Result<Option<(String, Vec<Commit>)>, String>;

#[derive(Default)]
pub struct GitLogPanel {
    pub commits: Vec<Commit>,
    pub graph: Vec<GraphRow>,
    loader: Option<Receiver<LogResult>>,
    /// [`crate::git::log::tips`] of the log shown.
    tips: Option<String>,
    /// «Обновить»: read the log even when nothing seems to have moved.
    pub force: bool,
    pub error: Option<String>,
    /// Read the log again: first show, a commit, a checkout, a fetch.
    pub dirty: bool,
    /// Commits whose subject, author or hash has this text.
    pub filter: String,
    pub selected: Option<usize>,
    pub detail: Option<Detail>,
    /// «Новая ветка» from a commit: its index and the name being typed.
    pub new_branch: Option<(usize, String)>,
    /// What the last branch operation said.
    pub status: Option<Result<String, String>>,
}

pub enum GitLogAction {
    /// Show `file` as `hash` changed it against `parent`.
    Diff {
        hash: String,
        parent: Option<String>,
        file: CommitFile,
    },
    CreateBranch {
        hash: String,
        name: String,
    },
    Checkout(String),
    /// A branch operation, as the Git tab's branch menu sends it.
    Git(super::git_view::GitAction),
}

impl GitLogPanel {
    pub fn new() -> Self {
        Self {
            dirty: true,
            ..Self::default()
        }
    }

    pub fn loading(&self) -> bool {
        self.loader.is_some()
    }

    /// Starts reading the log when it is wanted, and takes the result.
    pub fn update(&mut self, root: &std::path::Path, wake: &Waker) {
        if let Some(result) = self
            .loader
            .as_ref()
            .and_then(|loader| loader.try_recv().ok())
        {
            self.loader = None;
            match result {
                Ok(None) => {}
                Ok(Some((tips, commits))) => {
                    self.tips = Some(tips);
                    // Keep the chosen commit chosen when it is still there.
                    let chosen = self
                        .selected
                        .and_then(|index| self.commits.get(index))
                        .map(|commit| commit.hash.clone());
                    self.graph = crate::git::log::graph(&commits);
                    self.commits = commits;
                    self.selected = chosen.and_then(|hash| {
                        self.commits.iter().position(|commit| commit.hash == hash)
                    });
                    if self.selected.is_none() {
                        self.detail = None;
                    }
                    self.error = None;
                }
                Err(err) => self.error = Some(err),
            }
        }
        if self.dirty && self.loader.is_none() {
            self.dirty = false;
            let known = if std::mem::take(&mut self.force) {
                None
            } else {
                self.tips.clone()
            };
            let (sender, receiver) = std::sync::mpsc::channel();
            let root = root.to_path_buf();
            let wake = wake.clone();
            std::thread::spawn(move || {
                let tips = crate::git::log::tips(&root);
                let result = if known.as_ref() == Some(&tips) {
                    Ok(None)
                } else {
                    crate::git::log::log(&root).map(|commits| Some((tips, commits)))
                };
                let _ = sender.send(result);
                wake();
            });
            self.loader = Some(receiver);
        }
    }

    fn select(&mut self, index: usize, root: &std::path::Path) {
        self.selected = Some(index);
        let commit = &self.commits[index];
        // A few git calls; quick enough to make here.
        let message =
            crate::git::log::message(root, &commit.hash).unwrap_or_else(|_| commit.subject.clone());
        let files = crate::git::log::commit_files(
            root,
            &commit.hash,
            commit.parents.first().map(String::as_str),
        );
        self.detail = Some(Detail {
            index,
            message,
            files,
        });
    }

    /// The rows shown: all, or those the filter finds.
    fn shown(&self) -> Vec<usize> {
        let needle = self.filter.trim().to_lowercase();
        if needle.is_empty() {
            return (0..self.commits.len()).collect();
        }
        self.commits
            .iter()
            .enumerate()
            .filter(|(_, commit)| {
                commit.subject.to_lowercase().contains(&needle)
                    || commit.author.to_lowercase().contains(&needle)
                    || commit.hash.starts_with(&needle)
                    || commit
                        .refs
                        .iter()
                        .any(|name| name.name().to_lowercase().contains(&needle))
            })
            .map(|(index, _)| index)
            .collect()
    }
}

pub fn show_git_log(
    ui: &mut egui::Ui,
    panel: &mut GitLogPanel,
    root: &std::path::Path,
) -> Option<GitLogAction> {
    let mut action = None;
    ui.set_min_height(ui.available_height());
    ui.horizontal(|ui| {
        ui.add(
            TextEdit::singleline(&mut panel.filter)
                .hint_text("Поиск: сообщение, автор, хеш, ветка")
                .desired_width(280.0),
        );
        if ui.small_button("Обновить").clicked() {
            panel.dirty = true;
            panel.force = true;
        }
        if ui
            .small_button("Fetch")
            .on_hover_text("Получить новые коммиты и ветки с сервера, не меняя файлы")
            .clicked()
        {
            action = Some(GitLogAction::Git(super::git_view::GitAction::Fetch));
        }
        if panel.loading() {
            ui.spinner();
        }
        ui.label(
            RichText::new(format!("коммитов: {}", panel.commits.len()))
                .color(Color32::GRAY)
                .small(),
        );
        match &panel.status {
            Some(Ok(text)) => {
                ui.label(RichText::new(text).color(Color32::from_rgb(120, 200, 140)));
            }
            Some(Err(text)) => {
                ui.label(RichText::new(text).color(Color32::from_rgb(230, 120, 110)));
            }
            None => {}
        }
    });
    ui.separator();
    if let Some(err) = &panel.error {
        ui.colored_label(Color32::from_rgb(230, 120, 110), err);
        return None;
    }
    if panel.commits.is_empty() {
        ui.label(
            // Only the first read: a check after a save is no news.
            RichText::new(if panel.tips.is_none() {
                "Чтение журнала…"
            } else {
                "Коммитов пока нет"
            })
            .color(Color32::GRAY),
        );
        return None;
    }
    let height = ui.available_height();
    let width = ui.available_width();
    let column = egui::Layout::top_down(egui::Align::LEFT);
    ui.horizontal_top(|ui| {
        let left = width * 0.62;
        ui.allocate_ui_with_layout(egui::vec2(left, height), column, |ui| {
            ui.set_min_size(egui::vec2(left, height));
            ui.set_max_width(left);
            commit_table(ui, panel, root, &mut action);
        });
        ui.separator();
        let right = ui.available_width();
        ui.allocate_ui_with_layout(egui::vec2(right, height), column, |ui| {
            ui.set_min_size(egui::vec2(right, height));
            details(ui, panel, &mut action);
        });
    });
    branch_dialog(ui.ctx(), panel, &mut action);
    action
}

fn commit_table(
    ui: &mut egui::Ui,
    panel: &mut GitLogPanel,
    root: &std::path::Path,
    action: &mut Option<GitLogAction>,
) {
    // Selectable text would take the click from the row.
    ui.style_mut().interaction.selectable_labels = false;
    let shown = panel.shown();
    let filtering = shown.len() != panel.commits.len();
    let lanes = panel.graph.iter().map(|row| row.width).max().unwrap_or(1);
    let graph_w = (lanes as f32 * LANE_W + 8.0).min(GRAPH_MAX);
    let mut clicked = None;
    let current = panel.commits.iter().find_map(|commit| {
        commit.refs.iter().find_map(|r| match r {
            GitRef::Current(name) => Some(name.clone()),
            _ => None,
        })
    });
    let room = ui.available_height();
    TableBuilder::new(ui)
        .id_salt("git-log")
        // Within the panel: egui_extras asks 200 px by default, and a
        // table taller than the panel grows it over the code.
        .min_scrolled_height(0.0)
        .max_scroll_height((room - 26.0).max(20.0))
        .striped(true)
        .sense(Sense::click())
        .column(Column::exact(graph_w).clip(true))
        .column(Column::remainder().clip(true))
        .column(Column::exact(130.0).clip(true))
        .column(Column::exact(124.0))
        .header(20.0, |mut header| {
            for title in ["", "Сообщение", "Автор", "Дата"] {
                header.col(|ui| {
                    ui.label(RichText::new(title).strong());
                });
            }
        })
        .body(|body| {
            body.rows(ROW_H, shown.len(), |mut row| {
                let index = shown[row.index()];
                let commit = &panel.commits[index];
                row.set_selected(panel.selected == Some(index));
                row.col(|ui| {
                    paint_graph(ui, &panel.graph[index], filtering);
                });
                row.col(|ui| {
                    ui.horizontal(|ui| {
                        for name in &commit.refs {
                            ref_pill(ui, name);
                        }
                        ui.add(egui::Label::new(&commit.subject).truncate());
                    });
                });
                row.col(|ui| {
                    ui.label(RichText::new(&commit.author).color(Color32::from_gray(170)));
                });
                row.col(|ui| {
                    ui.label(
                        RichText::new(&commit.date)
                            .monospace()
                            .color(Color32::from_gray(150)),
                    );
                });
                let response = row.response();
                if response.clicked() {
                    clicked = Some(index);
                }
                response.context_menu(|ui| {
                    if ui.button("Новая ветка отсюда…").clicked() {
                        panel.new_branch = Some((index, String::new()));
                        ui.close_menu();
                    }
                    if ui
                        .button("Перейти на этот коммит")
                        .on_hover_text("git switch --detach")
                        .clicked()
                    {
                        *action = Some(GitLogAction::Checkout(commit.hash.clone()));
                        ui.close_menu();
                    }
                    if ui.button("Копировать хеш").clicked() {
                        ui.ctx().copy_text(commit.hash.clone());
                        ui.close_menu();
                    }
                    branch_items(ui, commit, current.as_deref(), action);
                });
            });
        });
    if let Some(index) = clicked {
        panel.select(index, root);
    }
}

/// Merge and delete for the branches that point at `commit`; a commit
/// with no branch can be merged by its hash.
fn branch_items(
    ui: &mut egui::Ui,
    commit: &Commit,
    current: Option<&str>,
    action: &mut Option<GitLogAction>,
) {
    use super::git_view::GitAction;
    let into = current.unwrap_or("текущую ветку");
    let branches: Vec<(&str, bool)> = commit
        .refs
        .iter()
        .filter_map(|r| match r {
            GitRef::Local(name) => Some((name.as_str(), true)),
            GitRef::Remote(name) => Some((name.as_str(), false)),
            _ => None,
        })
        .collect();
    let is_head = commit.refs.iter().any(|r| matches!(r, GitRef::Current(_)));
    if is_head && branches.is_empty() {
        return;
    }
    ui.separator();
    // A merge commit has two parents: it cannot be copied as one change.
    if !is_head
        && commit.parents.len() == 1
        && ui
            .button(format!("Перенести коммит в {into} (cherry-pick)"))
            .on_hover_text("Скопировать изменения только этого коммита в текущую ветку")
            .clicked()
    {
        *action = Some(GitLogAction::Git(GitAction::CherryPick(
            commit.hash.clone(),
        )));
        ui.close_menu();
    }
    if branches.is_empty()
        && ui
            .button(format!("Слить этот коммит в {into}"))
            .on_hover_text("git merge <хеш>")
            .clicked()
    {
        *action = Some(GitLogAction::Git(GitAction::Merge(commit.hash.clone())));
        ui.close_menu();
    }
    for (name, local) in branches {
        if ui.button(format!("Слить {name} в {into}")).clicked() {
            *action = Some(GitLogAction::Git(GitAction::Merge(name.to_string())));
            ui.close_menu();
        }
        if local && ui.button(format!("Удалить ветку {name}…")).clicked() {
            *action = Some(GitLogAction::Git(GitAction::Ask(
                super::git_view::Ask::Branch(name.to_string(), false),
            )));
            ui.close_menu();
        }
        if !local && ui.button(format!("Удалить {name} на сервере…")).clicked() {
            *action = Some(GitLogAction::Git(GitAction::Ask(
                super::git_view::Ask::Remote(name.to_string()),
            )));
            ui.close_menu();
        }
    }
}

/// The row's part of the graph: lines from the row above, to the row
/// below, and the commit's dot.
fn paint_graph(ui: &mut egui::Ui, row: &GraphRow, filtering: bool) {
    let rect = ui.max_rect();
    // Rows have a gap between them; the lines run through it, so the
    // graph is drawn unbroken.
    let gap = ui.spacing().item_spacing.y / 2.0 + 0.5;
    let painter = ui
        .painter()
        .with_clip_rect(rect.expand2(egui::vec2(0.0, gap)));
    let x = |lane: usize| rect.left() + 6.0 + lane as f32 * LANE_W;
    let (top, mid, bottom) = (rect.top() - gap, rect.center().y, rect.bottom() + gap);
    if !filtering {
        for edge in &row.upper {
            painter.line_segment(
                [Pos2::new(x(edge.from), top), Pos2::new(x(edge.to), mid)],
                Stroke::new(2.0_f32, lane_color(edge.color)),
            );
        }
        for edge in &row.lower {
            painter.line_segment(
                [Pos2::new(x(edge.from), mid), Pos2::new(x(edge.to), bottom)],
                Stroke::new(2.0_f32, lane_color(edge.color)),
            );
        }
    }
    let center = Pos2::new(x(row.lane), mid);
    let color = lane_color(row.color);
    painter.circle_filled(center, 4.5, color);
    painter.circle_stroke(center, 4.5, Stroke::new(1.5_f32, Color32::from_gray(25)));
}

/// A branch or tag as a colored label; the current branch stands out.
fn ref_pill(ui: &mut egui::Ui, name: &GitRef) {
    let (text, fill, strong) = match name {
        GitRef::Current(branch) => (format!("▶ {branch}"), Color32::from_rgb(40, 140, 70), true),
        GitRef::Detached => ("HEAD".to_string(), Color32::from_rgb(140, 60, 60), true),
        GitRef::Local(branch) => (branch.clone(), Color32::from_rgb(55, 95, 60), false),
        GitRef::Remote(branch) => (branch.clone(), Color32::from_rgb(55, 75, 115), false),
        GitRef::Tag(tag) => (tag.clone(), Color32::from_rgb(110, 95, 40), false),
    };
    let label = RichText::new(text).small().color(Color32::WHITE);
    let label = if strong { label.strong() } else { label };
    egui::Frame::none()
        .fill(fill)
        .rounding(3.0)
        .inner_margin(egui::Margin::symmetric(4.0, 0.0))
        .show(ui, |ui| {
            ui.label(label);
        });
}

fn details(ui: &mut egui::Ui, panel: &mut GitLogPanel, action: &mut Option<GitLogAction>) {
    let Some(detail) = panel.detail.as_ref() else {
        ui.label(RichText::new("Выберите коммит слева").color(Color32::GRAY));
        return;
    };
    let commit = &panel.commits[detail.index];
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(commit.short()).monospace().strong());
        if ui.small_button("Копировать хеш").clicked() {
            ui.ctx().copy_text(commit.hash.clone());
        }
        ui.label(
            RichText::new(format!("{} • {}", commit.author, commit.date)).color(Color32::GRAY),
        );
    });
    if !commit.refs.is_empty() {
        ui.horizontal_wrapped(|ui| {
            for name in &commit.refs {
                ref_pill(ui, name);
            }
        });
    }
    ui.add_space(4.0);
    ui.add(egui::Label::new(RichText::new(&detail.message)).wrap());
    ui.separator();
    match &detail.files {
        Err(err) => {
            ui.colored_label(Color32::from_rgb(230, 120, 110), err);
        }
        Ok(files) => {
            ui.label(RichText::new(format!("Изменённые файлы: {}", files.len())).strong());
            if commit.parents.len() > 1 {
                ui.label(
                    RichText::new("Слияние: изменения относительно первого родителя")
                        .color(Color32::GRAY)
                        .small(),
                );
            }
            egui::ScrollArea::vertical()
                .id_salt(("git-commit-files", detail.index))
                .show(ui, |ui| {
                    for file in files {
                        let (letter, color) = match file.status {
                            'A' => ("A", Color32::from_rgb(120, 200, 120)),
                            'D' => ("D", Color32::from_rgb(150, 150, 150)),
                            'R' => ("R", Color32::from_rgb(200, 140, 220)),
                            _ => ("M", Color32::from_rgb(110, 160, 240)),
                        };
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(letter).monospace().strong().color(color));
                            let shown = match &file.old_path {
                                Some(old) => format!("{old} → {}", file.path),
                                None => file.path.clone(),
                            };
                            if ui
                                .add(
                                    egui::Label::new(RichText::new(shown).color(color))
                                        .sense(Sense::click()),
                                )
                                .on_hover_text("Показать изменения")
                                .clicked()
                            {
                                *action = Some(GitLogAction::Diff {
                                    hash: commit.hash.clone(),
                                    parent: commit.parents.first().cloned(),
                                    file: file.clone(),
                                });
                            }
                        });
                    }
                });
        }
    }
}

/// «Новая ветка от …»: the name, then Enter or «Создать».
fn branch_dialog(ctx: &egui::Context, panel: &mut GitLogPanel, action: &mut Option<GitLogAction>) {
    let Some((index, name)) = panel.new_branch.as_mut() else {
        return;
    };
    let commit = &panel.commits[*index];
    let mut close = false;
    egui::Window::new("Новая ветка")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.label(format!(
                "От коммита {} «{}»",
                commit.short(),
                commit.subject
            ));
            let field = ui.add(
                TextEdit::singleline(name)
                    .hint_text("feature/login")
                    .desired_width(280.0),
            );
            field.request_focus();
            let enter = ui.input(|input| input.key_pressed(egui::Key::Enter));
            ui.horizontal(|ui| {
                if (ui.button("Создать и перейти").clicked() || enter) && !name.trim().is_empty()
                {
                    *action = Some(GitLogAction::CreateBranch {
                        hash: commit.hash.clone(),
                        name: name.trim().to_string(),
                    });
                    close = true;
                }
                if ui.button("Отмена").clicked()
                    || ui.input(|input| input.key_pressed(egui::Key::Escape))
                {
                    close = true;
                }
            });
        });
    if close {
        panel.new_branch = None;
    }
}

/// The text of a commit's file for the changes window: `(before, after)`.
pub fn diff_sides(
    root: &std::path::Path,
    hash: &str,
    parent: Option<&str>,
    file: &CommitFile,
) -> (Option<String>, Option<String>) {
    let before = match (parent, file.status) {
        (_, 'A') | (None, _) => None,
        (Some(parent), _) => {
            crate::git::log::file_at(root, parent, file.old_path.as_deref().unwrap_or(&file.path))
        }
    };
    let after = if file.status == 'D' {
        None
    } else {
        crate::git::log::file_at(root, hash, &file.path)
    };
    (before, after)
}

/// The project-relative path of a commit's file as a path on disk.
pub fn file_path(root: &std::path::Path, file: &CommitFile) -> PathBuf {
    file.path
        .split('/')
        .fold(root.to_path_buf(), |path, part| path.join(part))
}
