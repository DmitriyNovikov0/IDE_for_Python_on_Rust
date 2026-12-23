//! The commit log with its branch graph (the «Журнал Git» tab), as
//! PhpStorm's Git Log: each commit on a lane, lines to its parents.

use std::path::Path;

use super::git;

/// Commits read at most; older history is not shown.
pub const LIMIT: usize = 3000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub hash: String,
    pub parents: Vec<String>,
    pub author: String,
    /// Local time, as git writes it: `2026-12-17 11:38`.
    pub date: String,
    /// Branches and tags on the commit.
    pub refs: Vec<GitRef>,
    pub subject: String,
}

/// A name on a commit, as the log shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitRef {
    /// The branch the work tree is on (`HEAD -> master`).
    Current(String),
    /// The work tree is on this commit with no branch.
    Detached,
    Local(String),
    /// `origin/master`.
    Remote(String),
    Tag(String),
}

impl GitRef {
    pub fn name(&self) -> &str {
        match self {
            GitRef::Current(name)
            | GitRef::Local(name)
            | GitRef::Remote(name)
            | GitRef::Tag(name) => name,
            GitRef::Detached => "HEAD",
        }
    }

    /// `HEAD -> master`, `origin/master`, `tag: v1`, …; `remotes` tells
    /// `origin/master` from a local `feature/login`.
    fn parse(text: &str, remotes: &[String]) -> Option<Self> {
        let text = text.trim();
        if text.is_empty() || text.ends_with("/HEAD") {
            return None;
        }
        Some(if let Some(branch) = text.strip_prefix("HEAD -> ") {
            GitRef::Current(branch.to_string())
        } else if text == "HEAD" {
            GitRef::Detached
        } else if let Some(tag) = text.strip_prefix("tag: ") {
            GitRef::Tag(tag.to_string())
        } else if text
            .split_once('/')
            .is_some_and(|(remote, _)| remotes.iter().any(|name| name == remote))
        {
            GitRef::Remote(text.to_string())
        } else {
            GitRef::Local(text.to_string())
        })
    }
}

impl Commit {
    pub fn short(&self) -> &str {
        &self.hash[..self.hash.len().min(8)]
    }
}

/// All branches, newest first, children before parents.
/// Where every branch, tag and HEAD point: the log is the same while
/// this is. Empty in a repository without commits.
pub fn tips(dir: &Path) -> String {
    let refs = git(
        dir,
        &[
            "for-each-ref",
            "--format=%(objectname) %(refname)",
            "refs/heads",
            "refs/remotes",
            "refs/tags",
        ],
    )
    .map(|out| String::from_utf8_lossy(&out).into_owned())
    .unwrap_or_default();
    let head = git(dir, &["rev-parse", "-q", "--verify", "HEAD"])
        .map(|out| String::from_utf8_lossy(&out).into_owned())
        .unwrap_or_default();
    format!("{head}{refs}")
}

pub fn log(dir: &Path) -> Result<Vec<Commit>, String> {
    let limit = format!("-n{LIMIT}");
    let out = git(
        dir,
        &[
            "log",
            // A stash is three commits of its own: not history.
            "--exclude=refs/stash",
            "--all",
            "--date-order",
            "--date=format-local:%Y-%m-%d %H:%M",
            &limit,
            "--format=%H%x1f%P%x1f%an%x1f%ad%x1f%D%x1f%s%x1e",
        ],
    );
    let remotes: Vec<String> = git(dir, &["remote"])
        .map(|out| {
            String::from_utf8_lossy(&out)
                .lines()
                .map(|name| name.trim().to_string())
                .collect()
        })
        .unwrap_or_default();
    match out {
        Ok(out) => Ok(parse_log(&String::from_utf8_lossy(&out), &remotes)),
        // A repository without commits yet.
        Err(err) if err.contains("does not have any commits") => Ok(Vec::new()),
        Err(err) => Err(err),
    }
}

pub fn parse_log(text: &str, remotes: &[String]) -> Vec<Commit> {
    text.split('\u{1e}')
        .filter_map(|record| {
            let mut fields = record.trim_start_matches(['\n', '\r']).split('\u{1f}');
            let hash = fields.next()?.trim().to_string();
            if hash.is_empty() {
                return None;
            }
            let parents = fields
                .next()?
                .split_whitespace()
                .map(str::to_string)
                .collect();
            let author = fields.next()?.to_string();
            let date = fields.next()?.trim().to_string();
            let refs = fields
                .next()?
                .split(", ")
                .filter_map(|name| GitRef::parse(name, remotes))
                .collect();
            let subject = fields.next().unwrap_or_default().trim_end().to_string();
            Some(Commit {
                hash,
                parents,
                author,
                date,
                refs,
                subject,
            })
        })
        .collect()
}

/// A line of the graph inside one row: from lane `from` to lane `to`.
/// In the upper half it runs from the row's top to its middle, in the
/// lower half from the middle to the bottom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edge {
    pub from: usize,
    pub to: usize,
    pub color: usize,
}

/// How one commit's row of the graph is drawn.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GraphRow {
    /// The commit's lane.
    pub lane: usize,
    pub color: usize,
    pub upper: Vec<Edge>,
    pub lower: Vec<Edge>,
    /// Lanes in use on this row, for the column's width.
    pub width: usize,
}

/// Puts each commit on a lane. Lanes keep their place while they run,
/// so lines stay straight; a freed lane is taken by the next branch.
pub fn graph(commits: &[Commit]) -> Vec<GraphRow> {
    // Each lane waits for one commit (by hash) and has a color.
    let mut lanes: Vec<Option<(String, usize)>> = Vec::new();
    let mut next_color = 0;
    let mut rows = Vec::with_capacity(commits.len());
    let mut new_color = || {
        next_color += 1;
        next_color - 1
    };
    for commit in commits {
        let waiting: Vec<usize> = lanes
            .iter()
            .enumerate()
            .filter(|(_, lane)| lane.as_ref().is_some_and(|(hash, _)| *hash == commit.hash))
            .map(|(index, _)| index)
            .collect();
        let (lane, color) = match waiting.first() {
            Some(&lane) => (lane, lanes[lane].as_ref().map_or(0, |(_, color)| *color)),
            // A branch tip nobody waits for: the first free lane.
            None => {
                let free = lanes
                    .iter()
                    .position(Option::is_none)
                    .unwrap_or(lanes.len());
                (free, new_color())
            }
        };
        let mut row = GraphRow {
            lane,
            color,
            ..GraphRow::default()
        };
        for (index, slot) in lanes.iter().enumerate() {
            if let Some((_, lane_color)) = slot {
                let to = if waiting.contains(&index) {
                    lane
                } else {
                    index
                };
                row.upper.push(Edge {
                    from: index,
                    to,
                    color: *lane_color,
                });
            }
        }
        // The lanes that met here are free now; the commit's lane goes on
        // to its first parent, other parents get a lane of their own.
        for &index in &waiting {
            lanes[index] = None;
        }
        if lane >= lanes.len() {
            lanes.resize(lane + 1, None);
        }
        let mut targets = Vec::new();
        for (number, parent) in commit.parents.iter().enumerate() {
            let existing = lanes
                .iter()
                .position(|slot| slot.as_ref().is_some_and(|(hash, _)| hash == parent));
            let target = match (number, existing) {
                // The commit's own lane goes on to the first parent even
                // when another lane waits for it too: they meet there.
                (0, _) => {
                    lanes[lane] = Some((parent.clone(), color));
                    lane
                }
                (_, Some(existing)) => existing,
                (_, None) => {
                    let free = lanes
                        .iter()
                        .position(Option::is_none)
                        .unwrap_or(lanes.len());
                    if free == lanes.len() {
                        lanes.push(None);
                    }
                    lanes[free] = Some((parent.clone(), new_color()));
                    free
                }
            };
            let target_color = lanes[target].as_ref().map_or(color, |(_, color)| *color);
            targets.push(Edge {
                from: lane,
                to: target,
                color: if target == lane { color } else { target_color },
            });
        }
        for (index, slot) in lanes.iter().enumerate() {
            if let Some((_, lane_color)) = slot {
                if !targets.iter().any(|edge| edge.to == index) {
                    row.lower.push(Edge {
                        from: index,
                        to: index,
                        color: *lane_color,
                    });
                }
            }
        }
        row.lower.extend(targets);
        while lanes.last().is_some_and(Option::is_none) {
            lanes.pop();
        }
        row.width = row
            .upper
            .iter()
            .chain(&row.lower)
            .map(|edge| edge.from.max(edge.to) + 1)
            .max()
            .unwrap_or(0)
            .max(lane + 1);
        rows.push(row);
    }
    rows
}

/// A file a commit changed: `A`, `M`, `D` or `R` and its path (the new
/// one for a rename).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitFile {
    pub status: char,
    pub path: String,
    /// The path before a rename.
    pub old_path: Option<String>,
}

/// What `hash` changed against its first parent.
pub fn commit_files(
    dir: &Path,
    hash: &str,
    first_parent: Option<&str>,
) -> Result<Vec<CommitFile>, String> {
    let out = match first_parent {
        Some(parent) => git(dir, &["diff", "--name-status", "-M", parent, hash])?,
        // The first commit: everything is new.
        None => git(dir, &["show", "--name-status", "--format=", "-M", hash])?,
    };
    Ok(parse_files(&String::from_utf8_lossy(&out)))
}

pub fn parse_files(text: &str) -> Vec<CommitFile> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split('\t');
            let status = parts.next()?.chars().next()?;
            let first = parts.next()?.to_string();
            Some(match parts.next() {
                Some(second) => CommitFile {
                    status,
                    path: second.to_string(),
                    old_path: Some(first),
                },
                None => CommitFile {
                    status,
                    path: first,
                    old_path: None,
                },
            })
        })
        .collect()
}

/// A file's text at a commit; `None` when it was not there.
pub fn file_at(dir: &Path, rev: &str, path: &str) -> Option<String> {
    let spec = format!("{rev}:{path}");
    git(dir, &["show", &spec])
        .ok()
        .map(|out| String::from_utf8_lossy(&out).into_owned())
}

/// The whole message of a commit.
pub fn message(dir: &Path, hash: &str) -> Result<String, String> {
    let out = git(dir, &["log", "-1", "--format=%B", hash])?;
    Ok(String::from_utf8_lossy(&out).trim_end().to_string())
}

/// A new branch at `hash`, switched to.
pub fn create_branch_at(dir: &Path, name: &str, hash: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() || name.contains(char::is_whitespace) {
        return Err("Имя ветки без пробелов, например feature/login.".to_string());
    }
    git(dir, &["switch", "-c", name, hash]).map_err(super::friendly_checkout_error)?;
    Ok(format!("Создана ветка {name}."))
}

/// Puts the work tree on a commit, with no branch (detached HEAD).
pub fn checkout_commit(dir: &Path, hash: &str) -> Result<String, String> {
    git(dir, &["switch", "--detach", hash]).map_err(super::friendly_checkout_error)?;
    Ok(format!(
        "Рабочая копия на коммите {} (без ветки).",
        &hash[..hash.len().min(8)]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(hash: &str, parents: &[&str]) -> Commit {
        Commit {
            hash: hash.into(),
            parents: parents.iter().map(|parent| parent.to_string()).collect(),
            author: String::new(),
            date: String::new(),
            refs: Vec::new(),
            subject: String::new(),
        }
    }

    #[test]
    fn the_log_is_parsed() {
        let text = "aaa\u{1f}bbb ccc\u{1f}Ann\u{1f}2026-12-17 11:38\u{1f}HEAD -> master, origin/master, origin/HEAD, tag: v1, feature/login\u{1f}Merge it\u{1e}\nbbb\u{1f}\u{1f}Bob\u{1f}2026-12-16 09:05\u{1f}HEAD\u{1f}First\u{1e}\n";
        let list = parse_log(text, &["origin".to_string()]);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].parents, ["bbb", "ccc"]);
        assert_eq!(
            list[0].refs,
            [
                GitRef::Current("master".into()),
                GitRef::Remote("origin/master".into()),
                GitRef::Tag("v1".into()),
                GitRef::Local("feature/login".into()),
            ]
        );
        assert_eq!(list[0].subject, "Merge it");
        assert_eq!(list[1].date, "2026-12-16 09:05");
        assert_eq!(list[1].refs, [GitRef::Detached]);
        assert!(list[1].parents.is_empty());
    }

    #[test]
    fn a_straight_line_stays_on_one_lane() {
        let rows = graph(&[commit("c", &["b"]), commit("b", &["a"]), commit("a", &[])]);
        assert!(rows.iter().all(|row| row.lane == 0 && row.width == 1));
        assert!(rows[0].upper.is_empty());
        assert_eq!(
            rows[1].upper,
            [Edge {
                from: 0,
                to: 0,
                color: 0
            }]
        );
        assert!(rows[2].lower.is_empty());
    }

    #[test]
    fn a_branch_and_its_merge_take_a_second_lane() {
        //   m        merge of f into main
        //   | \
        //   |  f     feature commit
        //   b  |     main commit
        //   | /
        //   a
        let rows = graph(&[
            commit("m", &["b", "f"]),
            commit("f", &["a"]),
            commit("b", &["a"]),
            commit("a", &[]),
        ]);
        let lanes: Vec<usize> = rows.iter().map(|row| row.lane).collect();
        assert_eq!(lanes, [0, 1, 0, 0]);
        // The merge sends lines to both parents.
        assert!(rows[0]
            .lower
            .iter()
            .any(|edge| edge.from == 0 && edge.to == 1));
        assert!(rows[0]
            .lower
            .iter()
            .any(|edge| edge.from == 0 && edge.to == 0));
        // `a` is where the two lanes meet.
        assert!(rows[3]
            .upper
            .iter()
            .any(|edge| edge.from == 1 && edge.to == 0));
        assert_ne!(rows[1].color, rows[0].color);
        assert_eq!(rows[0].width, 2);
    }

    #[test]
    fn two_tips_get_their_own_lanes() {
        let rows = graph(&[commit("x", &["a"]), commit("y", &["a"]), commit("a", &[])]);
        assert_eq!(
            rows.iter().map(|row| row.lane).collect::<Vec<_>>(),
            [0, 1, 0]
        );
        assert!(rows[1]
            .upper
            .iter()
            .any(|edge| edge.from == 0 && edge.to == 0));
    }

    #[test]
    fn files_and_renames_are_parsed() {
        let files = parse_files("M\tsrc/a.rs\nA\tnew.txt\nR100\told.php\tnew.php\nD\tgone.md\n");
        assert_eq!(files.len(), 4);
        assert_eq!(files[0].status, 'M');
        assert_eq!(files[2].status, 'R');
        assert_eq!(files[2].old_path.as_deref(), Some("old.php"));
        assert_eq!(files[2].path, "new.php");
    }

    /// A repository without commits: the log is empty, and stays "the
    /// same" so it is not read again and again.
    #[test]
    fn an_empty_repository_has_steady_tips() {
        let dir = std::env::temp_dir().join(format!("ide-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let made = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&dir)
            .status()
            .is_ok_and(|status| status.success());
        if made {
            std::fs::write(dir.join("a.txt"), "hi").unwrap();
            assert_eq!(super::log(&dir).unwrap().len(), 0);
            let first = super::tips(&dir);
            assert_eq!(first, super::tips(&dir));
            assert!(first.is_empty());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
