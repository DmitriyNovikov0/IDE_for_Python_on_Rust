//! Run configurations, PyCharm's «Current File ▾» list: what «Запустить»
//! and «Отладка» start. Kept in the project, `.rust-ide/run.ini`:
//!
//! ```text
//! selected = bot
//!
//! [bot]
//! script = start_bot.py
//! args = --live "two words"
//! cwd = logs
//! env_file = .env
//! env = MODE=test
//! env = LEVEL=debug
//! ```
//!
//! `module = uvicorn` instead of `script` runs `python -m uvicorn`. Paths
//! are relative to the project; an empty `cwd` is the project folder.

use std::path::{Path, PathBuf};

pub const FILE: &str = "run";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunConfig {
    pub name: String,
    /// `true`: `target` is a module for `python -m`; else a script path.
    pub module: bool,
    pub target: String,
    /// The program's parameters, as typed (quotes group words).
    pub args: String,
    pub cwd: String,
    /// `KEY=VALUE` lines.
    pub env: String,
    pub env_file: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunConfigs {
    pub list: Vec<RunConfig>,
    /// `None`: the current file, as PyCharm's «Current File».
    pub selected: Option<usize>,
}

/// What to start: `python args…` in `cwd` with `env` added.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub title: String,
    /// The script, when there is one (for the tab and the debugger).
    pub file: Option<PathBuf>,
    /// After `python`: the script or `-m module`, then the parameters.
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
}

impl RunConfigs {
    pub fn load(root: &Path) -> Self {
        let text =
            std::fs::read_to_string(crate::session::project_file(root, FILE)).unwrap_or_default();
        parse(&text)
    }

    pub fn save(&self, root: &Path) -> Result<(), String> {
        let path = crate::session::writable_project_file(root, FILE)?;
        std::fs::write(&path, to_text(self)).map_err(|err| format!("{}: {err}", path.display()))
    }

    pub fn current(&self) -> Option<&RunConfig> {
        self.selected.and_then(|index| self.list.get(index))
    }

    /// The name shown on the list's button.
    pub fn label(&self) -> String {
        self.current()
            .map(|config| config.name.clone())
            .unwrap_or_else(|| "Текущий файл".to_string())
    }

    /// A name not taken yet: `base`, `base (2)`, …
    pub fn free_name(&self, base: &str) -> String {
        let taken = |name: &str| self.list.iter().any(|config| config.name == name);
        if !taken(base) {
            return base.to_string();
        }
        (2..)
            .map(|n| format!("{base} ({n})"))
            .find(|name| !taken(name))
            .unwrap_or_default()
    }
}

impl RunConfig {
    /// A configuration that runs `file` (inside `root`) as it is.
    pub fn for_file(root: &Path, file: &Path) -> Self {
        let name = file
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "main".into());
        Self {
            name,
            target: relative(root, file),
            ..Self::default()
        }
    }

    /// Resolves the configuration in project `root`.
    pub fn launch(&self, root: &Path) -> Result<Launch, String> {
        let target = self.target.trim();
        if target.is_empty() {
            return Err(format!(
                "В конфигурации «{}» не указан {}.",
                self.name,
                if self.module {
                    "модуль"
                } else {
                    "скрипт"
                }
            ));
        }
        let cwd = if self.cwd.trim().is_empty() {
            root.to_path_buf()
        } else {
            crate::session::resolve(root, self.cwd.trim())
        };
        if !cwd.is_dir() {
            return Err(format!("Рабочей папки {} нет.", cwd.display()));
        }
        let mut args = Vec::new();
        let file = if self.module {
            args.push("-m".to_string());
            args.push(target.to_string());
            None
        } else {
            let file = crate::session::resolve(root, target);
            if !file.is_file() {
                return Err(format!("Скрипта {} нет.", file.display()));
            }
            args.push(crate::tools::plain(&file).display().to_string());
            Some(file)
        };
        args.extend(split_args(&self.args));
        let mut env = Vec::new();
        if !self.env_file.trim().is_empty() {
            let path = crate::session::resolve(root, self.env_file.trim());
            let text = std::fs::read_to_string(&path)
                .map_err(|err| format!("Файл переменных {}: {err}", path.display()))?;
            env.extend(parse_env(&text));
        }
        // Typed variables win over the file's.
        env.extend(parse_env(&self.env));
        Ok(Launch {
            title: self.name.clone(),
            file,
            args,
            cwd: crate::tools::plain(&cwd),
            env,
        })
    }
}

/// Runs `file` as PyCharm's «Current File»: in its own folder.
pub fn current_file(file: &Path) -> Launch {
    let cwd = file
        .parent()
        .map(crate::tools::plain)
        .unwrap_or_else(|| PathBuf::from("."));
    Launch {
        title: file
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
        file: Some(file.to_path_buf()),
        args: vec![crate::tools::plain(file).display().to_string()],
        cwd,
        env: Vec::new(),
    }
}

fn relative(root: &Path, path: &Path) -> String {
    let root = crate::tools::plain(root);
    let path = crate::tools::plain(path);
    path.strip_prefix(&root)
        .map(|rest| rest.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| path.display().to_string())
}

/// Splits parameters as a shell would: spaces part them, quotes keep them.
pub fn split_args(text: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    let mut started = false;
    for ch in text.chars() {
        match (quote, ch) {
            (Some(open), _) if ch == open => quote = None,
            (Some(_), _) => current.push(ch),
            (None, '"' | '\'') => {
                quote = Some(ch);
                started = true;
            }
            (None, _) if ch.is_whitespace() => {
                if started {
                    args.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            (None, _) => {
                current.push(ch);
                started = true;
            }
        }
    }
    if started {
        args.push(current);
    }
    args
}

/// `KEY=VALUE` lines, as in a `.env` file: `#` comments, `export`,
/// quotes around the value.
pub fn parse_env(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let line = line.strip_prefix("export ").unwrap_or(line);
            let (key, value) = line.split_once('=')?;
            let key = key.trim();
            if key.is_empty() {
                return None;
            }
            let value = value.trim();
            let value = if value.len() >= 2
                && ((value.starts_with('"') && value.ends_with('"'))
                    || (value.starts_with('\'') && value.ends_with('\'')))
            {
                &value[1..value.len() - 1]
            } else {
                // `KEY=value # note`: the note is not the value.
                value.split(" #").next().unwrap_or(value).trim_end()
            };
            Some((key.to_string(), value.to_string()))
        })
        .collect()
}

fn parse(text: &str) -> RunConfigs {
    let mut configs = RunConfigs::default();
    let mut selected = None;
    let mut current: Option<RunConfig> = None;
    for line in text.lines() {
        let line = line.trim_end();
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if let Some(name) = trimmed
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            configs.list.extend(current.take());
            current = Some(RunConfig {
                name: name.trim().to_string(),
                ..RunConfig::default()
            });
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim().to_string());
        match current.as_mut() {
            None if key == "selected" => selected = Some(value),
            None => {}
            Some(config) => match key {
                "script" => {
                    config.module = false;
                    config.target = value;
                }
                "module" => {
                    config.module = true;
                    config.target = value;
                }
                "args" => config.args = value,
                "cwd" => config.cwd = value,
                "env_file" => config.env_file = value,
                "env" => {
                    if !config.env.is_empty() {
                        config.env.push('\n');
                    }
                    config.env.push_str(&value);
                }
                _ => {}
            },
        }
    }
    configs.list.extend(current);
    configs.selected = selected.and_then(|name| configs.list.iter().position(|c| c.name == name));
    configs
}

fn to_text(configs: &RunConfigs) -> String {
    let mut text = String::from("# Конфигурации запуска Rust-IDE Python\n");
    if let Some(config) = configs.current() {
        text.push_str(&format!("selected = {}\n", config.name));
    }
    for config in &configs.list {
        text.push_str(&format!("\n[{}]\n", config.name));
        let key = if config.module { "module" } else { "script" };
        text.push_str(&format!("{key} = {}\n", config.target.trim()));
        for (key, value) in [
            ("args", &config.args),
            ("cwd", &config.cwd),
            ("env_file", &config.env_file),
        ] {
            if !value.trim().is_empty() {
                text.push_str(&format!("{key} = {}\n", value.trim()));
            }
        }
        for line in config
            .env
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
        {
            text.push_str(&format!("env = {line}\n"));
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameters_split_like_a_shell() {
        assert_eq!(
            split_args(r#"--live  "two words" 'a b' x="1 2" """#),
            vec!["--live", "two words", "a b", "x=1 2", ""]
        );
        assert!(split_args("   ").is_empty());
    }

    #[test]
    fn env_files_are_read_as_dotenv() {
        let text = "# keys\nexport API_KEY=\"abc def\"\nMODE=test # note\n\nBAD\nURL='x=1'\n";
        assert_eq!(
            parse_env(text),
            vec![
                ("API_KEY".to_string(), "abc def".to_string()),
                ("MODE".to_string(), "test".to_string()),
                ("URL".to_string(), "x=1".to_string()),
            ]
        );
    }

    #[test]
    fn configurations_round_trip() {
        let configs = RunConfigs {
            list: vec![
                RunConfig {
                    name: "bot".into(),
                    target: "start_bot.py".into(),
                    args: "--live \"two words\"".into(),
                    cwd: "logs".into(),
                    env: "MODE=test\nLEVEL=debug".into(),
                    env_file: ".env".into(),
                    ..RunConfig::default()
                },
                RunConfig {
                    name: "api".into(),
                    module: true,
                    target: "uvicorn".into(),
                    args: "app:app --reload".into(),
                    ..RunConfig::default()
                },
            ],
            selected: Some(1),
        };
        assert_eq!(parse(&to_text(&configs)), configs);
        assert_eq!(configs.label(), "api");
        assert_eq!(configs.free_name("bot"), "bot (2)");
    }

    #[test]
    fn a_configuration_resolves_in_the_project() {
        let root = std::env::temp_dir().join(format!("ide-run-{}", std::process::id()));
        std::fs::create_dir_all(root.join("logs")).unwrap();
        std::fs::write(root.join("bot.py"), "").unwrap();
        std::fs::write(root.join(".env"), "MODE=file\nKEY=1\n").unwrap();
        let config = RunConfig {
            name: "bot".into(),
            target: "bot.py".into(),
            args: "--x 1".into(),
            cwd: "logs".into(),
            env: "MODE=typed".into(),
            env_file: ".env".into(),
            ..RunConfig::default()
        };
        let launch = config.launch(&root).unwrap();
        assert_eq!(launch.file, Some(root.join("bot.py")));
        assert_eq!(launch.args[1..], ["--x", "1"]);
        assert_eq!(launch.cwd, root.join("logs"));
        // The typed value comes last, so it wins.
        assert_eq!(
            launch.env.last().unwrap(),
            &("MODE".to_string(), "typed".to_string())
        );
        let module = RunConfig {
            name: "m".into(),
            module: true,
            target: "http.server".into(),
            ..RunConfig::default()
        };
        assert_eq!(module.launch(&root).unwrap().args, ["-m", "http.server"]);
        let missing = RunConfig {
            name: "x".into(),
            target: "nope.py".into(),
            ..RunConfig::default()
        };
        assert!(missing.launch(&root).is_err());
        assert_eq!(
            RunConfig::for_file(&root, &root.join("bot.py")).target,
            "bot.py"
        );
        let _ = std::fs::remove_dir_all(root);
    }
}
