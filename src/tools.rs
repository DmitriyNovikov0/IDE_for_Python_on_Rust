//! Python interpreters and the `tools` folder.
//!
//! Interpreters come from three places: a virtual environment in the
//! project (`.venv`, `venv`, `env`), the `tools` folder next to the IDE
//! (portable builds such as `tools/Python-3.12/python.exe`), and the
//! computer (`PATH`, and on Windows the `py` launcher's list).
//!
//! The chosen one goes first in the PATH of every process the IDE starts —
//! the terminal, Pyright, formatters, «Запустить» — with `VIRTUAL_ENV` set
//! for a venv, so `python` and `pip` mean that interpreter everywhere. The
//! IDE's own PATH is not changed. Other sub-folders of `tools` (`node`,
//! `git`, …) go into PATH too.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::RwLock;

/// Where an interpreter was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PythonKind {
    /// A virtual environment inside the project folder.
    Venv,
    /// A folder of `tools`.
    Tools,
    /// Installed on the computer.
    System,
    /// Picked by hand with «Указать путь…».
    Custom,
}

impl PythonKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Venv => "venv проекта",
            Self::Tools => "tools",
            Self::System => "система",
            Self::Custom => "указан вручную",
        }
    }
}

/// One Python interpreter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Python {
    pub kind: PythonKind,
    /// `python.exe` (or `bin/python`). Also the interpreter's id: choices
    /// are saved as this path.
    pub binary: PathBuf,
    /// `3.12.4`, or `?` when the interpreter did not answer.
    pub version: String,
    /// What the menu shows: `.venv`, `Python-3.12`, `C:\Python312`.
    pub name: String,
}

impl Python {
    /// The environment's folder: the venv itself, or the folder of a plain install.
    pub fn home(&self) -> PathBuf {
        let parent = self.binary.parent().unwrap_or(Path::new("."));
        match parent.file_name().and_then(|name| name.to_str()) {
            Some("Scripts" | "bin") => parent.parent().unwrap_or(parent).to_path_buf(),
            _ => parent.to_path_buf(),
        }
    }

    pub fn is_venv(&self) -> bool {
        self.home().join("pyvenv.cfg").is_file()
    }

    /// Folders that go first in PATH: the interpreter's, and where `pip`
    /// puts programs (`Scripts` on Windows).
    pub fn path_dirs(&self) -> Vec<PathBuf> {
        let dir = self.binary.parent().unwrap_or(Path::new(".")).to_path_buf();
        let scripts = dir.join("Scripts");
        if cfg!(windows) && scripts.is_dir() {
            vec![dir, scripts]
        } else {
            vec![dir]
        }
    }
}

/// What `tools` and the computer hold. Project venvs are found per project,
/// see [`project_pythons`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tools {
    /// The `tools` folder, when there is one.
    pub dir: Option<PathBuf>,
    /// Interpreters in `tools`, newest first.
    pub pythons: Vec<Python>,
    /// Interpreters installed on the computer, newest first.
    pub system: Vec<Python>,
    /// Other tools: their name and the folder that goes into PATH.
    pub others: Vec<(String, PathBuf)>,
}

/// The PATH children get; `None` until [`Tools::apply`] — then the IDE's own.
static PATH: RwLock<Option<OsString>> = RwLock::new(None);
/// The PATH the IDE started with, before any tool was put in front.
static SYSTEM_PATH: RwLock<Option<OsString>> = RwLock::new(None);
/// The interpreter in use: its binary, and its venv folder if it is one.
static CURRENT: RwLock<Option<(PathBuf, Option<PathBuf>)>> = RwLock::new(None);

/// The interpreter picked as the IDE-wide default, kept between runs.
pub fn load_choice() -> Option<PathBuf> {
    let file = crate::settings::config_dir()?.join("python.txt");
    read_choice(&file)
}

pub fn save_choice(binary: &Path) {
    if let Some(dir) = crate::settings::config_dir() {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("python.txt"), binary.to_string_lossy().as_bytes());
    }
}

/// The interpreter picked for one project, from `.rust-ide/python.ini`.
/// A venv inside the project is written relative to it
/// (`.venv/Scripts/python.exe`), so the file works for the whole team.
pub fn load_project_choice(root: &Path) -> Option<PathBuf> {
    let text = crate::session::read_project_file(root, "python", "python")?;
    let value = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))?;
    let value = value.strip_prefix("interpreter").map_or(value, |rest| {
        rest.trim_start().trim_start_matches('=').trim()
    });
    (!value.is_empty()).then(|| plain(&crate::session::resolve(root, value)))
}

/// `None` forgets the project's own choice.
pub fn save_project_choice(root: &Path, binary: Option<&Path>) {
    match binary {
        Some(binary) => {
            if let Ok(file) = crate::session::writable_project_file(root, "python") {
                let text = format!(
                    "# Rust-IDE: интерпретатор проекта\ninterpreter = {}\n",
                    crate::session::relative(&plain(root), &plain(binary))
                );
                let _ = std::fs::write(file, text);
            }
        }
        None => crate::session::remove_project_file(root, "python", "python"),
    }
}

fn read_choice(file: &Path) -> Option<PathBuf> {
    std::fs::read_to_string(file)
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
        .map(PathBuf::from)
}

/// Why this interpreter is the one in use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PythonSource {
    /// Picked in the menu for this project.
    Project,
    /// The project's own virtual environment.
    Venv,
    /// The IDE-wide choice.
    Default,
    /// Nothing chosen: the newest in `tools`, else the newest installed.
    Newest,
}

/// The interpreter the project uses, and why. `python` is `None` when
/// none was found anywhere.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PythonPick {
    pub python: Option<Python>,
    pub source: PythonSource,
}

impl Default for PythonPick {
    fn default() -> Self {
        Self {
            python: None,
            source: PythonSource::Newest,
        }
    }
}

/// Virtual environments in the project's top folder: `.venv`, `venv`,
/// `env`, `.env`, and any other folder with a `pyvenv.cfg`.
pub fn project_pythons(root: &Path) -> Vec<Python> {
    let mut found: Vec<Python> = sub_dirs(root)
        .into_iter()
        .filter(|dir| dir.join("pyvenv.cfg").is_file())
        .filter_map(|dir| venv_in(&dir))
        .collect();
    // The usual names first, in this order.
    let rank = |python: &Python| match python.name.as_str() {
        ".venv" => 0,
        "venv" => 1,
        "env" => 2,
        ".env" => 3,
        _ => 4,
    };
    found.sort_by_key(|python| (rank(python), python.name.clone()));
    found
}

/// The interpreter of the virtual environment in `dir`.
pub fn venv_in(dir: &Path) -> Option<Python> {
    let binary = venv_binary(dir)?;
    let cfg = std::fs::read_to_string(dir.join("pyvenv.cfg")).unwrap_or_default();
    let version = cfg
        .lines()
        .filter_map(|line| line.split_once('='))
        .find(|(key, _)| matches!(key.trim(), "version" | "version_info"))
        .map(|(_, value)| value.trim().to_string())
        .and_then(|value| version_in(&value))
        .unwrap_or_else(|| ask_version(&binary));
    Some(Python {
        kind: PythonKind::Venv,
        binary,
        version,
        name: file_name(dir),
    })
}

fn venv_binary(dir: &Path) -> Option<PathBuf> {
    let candidates = if cfg!(windows) {
        vec![dir.join("Scripts/python.exe"), dir.join("python.exe")]
    } else {
        vec![dir.join("bin/python3"), dir.join("bin/python")]
    };
    candidates
        .into_iter()
        .find(|path| path.is_file())
        .map(|path| plain(&path))
}

/// `path` without Windows' `\\?\` prefix (from `canonicalize`). Python and
/// cmd break on it: `python -m venv \\?\D:\x` fails in ensurepip, and cmd
/// cannot start `"\\?\D:\x\python.exe"`.
pub fn plain(path: &Path) -> PathBuf {
    PathBuf::from(crate::fs::pretty_path(path))
}

/// `python` (or `python.exe`) directly in `dir`.
fn python_in(dir: &Path, kind: PythonKind) -> Option<Python> {
    let binary = if cfg!(windows) {
        Some(dir.join("python.exe")).filter(|path| path.is_file())
    } else {
        [
            dir.join("bin/python3"),
            dir.join("bin/python"),
            dir.join("python3"),
        ]
        .into_iter()
        .find(|path| path.is_file())
    }
    .map(|path| plain(&path))?;
    let name = file_name(dir);
    // The interpreter knows its full version; the folder name is the fallback.
    let version = match ask_version(&binary) {
        unknown if unknown == "?" => version_in(&name).unwrap_or(unknown),
        version => version,
    };
    Some(Python {
        kind,
        binary,
        version,
        name,
    })
}

/// An interpreter at a path the user gave: a `python` binary, or a folder
/// (a venv or an install) that holds one.
pub fn python_at(path: &Path) -> Option<Python> {
    if path.is_dir() {
        if let Some(mut python) = venv_in(path).or_else(|| python_in(path, PythonKind::Custom)) {
            python.kind = PythonKind::Custom;
            return Some(python);
        }
        return None;
    }
    if !path.is_file() {
        return None;
    }
    let python = Python {
        kind: PythonKind::Custom,
        binary: plain(path),
        version: ask_version(path),
        name: String::new(),
    };
    let home = python.home();
    Some(Python {
        name: pretty_home(&home),
        ..python
    })
}

fn pretty_home(home: &Path) -> String {
    crate::fs::pretty_path(home)
}

/// Interpreters installed on the computer: on `PATH`, and on Windows those
/// the `py` launcher knows. The Microsoft Store stubs in `WindowsApps`
/// (they open the Store instead of running Python) are left out.
fn system_pythons(path: &OsString) -> Vec<Python> {
    let names: &[&str] = if cfg!(windows) {
        &["python.exe"]
    } else {
        &["python3", "python"]
    };
    let mut binaries: Vec<PathBuf> = std::env::split_paths(path)
        .filter(|dir| !is_store_stub(dir))
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .filter(|candidate| candidate.is_file())
        .collect();
    if cfg!(windows) {
        binaries.extend(py_launcher_list());
    }
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut found = Vec::new();
    for binary in binaries {
        let real = std::fs::canonicalize(&binary).unwrap_or_else(|_| binary.clone());
        if seen.contains(&real) {
            continue;
        }
        seen.push(real);
        let version = ask_version(&binary);
        if version == "?" {
            continue;
        }
        let home = binary.parent().unwrap_or(Path::new(".")).to_path_buf();
        found.push(Python {
            kind: PythonKind::System,
            name: pretty_home(&home),
            binary,
            version,
        });
    }
    found.sort_by_key(|python| std::cmp::Reverse(version_key(&python.version)));
    found
}

fn is_store_stub(dir: &Path) -> bool {
    dir.components()
        .any(|part| part.as_os_str().eq_ignore_ascii_case("WindowsApps"))
}

/// `py -0p`: one line per installed Python, the path last.
fn py_launcher_list() -> Vec<PathBuf> {
    let mut command = Command::new("py");
    command.arg("-0p");
    crate::git::hide_console(&mut command);
    let Ok(out) = command.output() else {
        return Vec::new();
    };
    parse_py_list(&String::from_utf8_lossy(&out.stdout))
}

/// ` -V:3.12 *        C:\Program Files\Python312\python.exe` → the path.
/// The path starts at its drive letter, so spaces inside it are kept.
fn parse_py_list(text: &str) -> Vec<PathBuf> {
    text.lines()
        .filter_map(|line| {
            let start = line.find(":\\")?.checked_sub(1)?;
            let path = line[start..].trim();
            path.to_ascii_lowercase()
                .ends_with("python.exe")
                .then(|| PathBuf::from(path))
        })
        .collect()
}

/// The version the interpreter reports; `?` if it does not run.
fn ask_version(binary: &Path) -> String {
    let mut command = Command::new(binary);
    command.args([
        "-c",
        "import sys; print('.'.join(map(str, sys.version_info[:3])))",
    ]);
    crate::git::hide_console(&mut command);
    command
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|version| !version.is_empty())
        .unwrap_or_else(|| "?".to_string())
}

/// `python -m venv <dir>` with `base`; returns what happened.
/// The new venv's interpreter and a warning (pip missing), or why not.
pub type VenvResult = Result<(PathBuf, Option<String>), String>;

pub fn create_venv(base: &Path, dir: &Path) -> VenvResult {
    let base = plain(&base_python(base));
    let dir = &plain(dir);
    let out = run_quiet(&base, &["-m", "venv"], dir)?;
    let mut warning = None;
    if !out.0 {
        if !out.1.contains("ensurepip") {
            return Err(format!(
                "Окружение не создано ({} -m venv):\n{}",
                base.display(),
                out.1
            ));
        }
        // pip did not install (ensurepip hides why): make the venv without
        // it, then bootstrap pip ourselves to get the real error.
        let bare = run_quiet(&base, &["-m", "venv", "--without-pip"], dir)?;
        if !bare.0 {
            return Err(format!(
                "Окружение не создано ({} -m venv):\n{}",
                base.display(),
                bare.1
            ));
        }
        if let Some(python) = venv_binary(dir) {
            let pip = run_quiet(
                &python,
                &["-m", "ensurepip", "--upgrade", "--default-pip"],
                Path::new(""),
            )?;
            if !pip.0 {
                warning = Some(format!(
                    "Окружение создано, но pip в него не встал:\n{}",
                    pip.1
                ));
            }
        }
    }
    let binary = venv_binary(dir).ok_or_else(|| {
        let store = if is_store_python(&base) {
            " Это Python из Microsoft Store: он пишет файлы в свою скрытую папку. \
             Поставьте Python с python.org и выберите его."
        } else {
            ""
        };
        format!(
            "python -m venv отработал, но в {} нет интерпретатора.{store}",
            dir.display()
        )
    })?;
    Ok((binary, warning))
}

/// Runs `python args [target]` hidden, with the IDE's and the user's
/// Python/pip settings kept out (a `user = true` in pip.ini or PIP_USER
/// breaks pip inside a venv). `(success, last lines of the output)`.
fn run_quiet(python: &Path, args: &[&str], target: &Path) -> Result<(bool, String), String> {
    let mut command = Command::new(python);
    command.args(args);
    if !target.as_os_str().is_empty() {
        command.arg(target);
    }
    command.stdin(std::process::Stdio::null());
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy().to_ascii_uppercase();
        if name.starts_with("PIP_")
            || matches!(
                name.as_str(),
                "VIRTUAL_ENV" | "PYTHONHOME" | "PYTHONPATH" | "PYTHONSTARTUP" | "PYTHONUSERBASE"
            )
        {
            command.env_remove(&key);
        }
    }
    command
        .env(
            "PIP_CONFIG_FILE",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("PYTHONNOUSERSITE", "1");
    crate::git::hide_console(&mut command);
    let out = command
        .output()
        .map_err(|err| format!("Не удалось запустить {}: {err}", python.display()))?;
    let mut text = String::from_utf8_lossy(&out.stderr).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stdout));
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let tail = lines[lines.len().saturating_sub(8)..].join("\n");
    Ok((
        out.status.success(),
        if tail.is_empty() {
            "python завершился с ошибкой".to_string()
        } else {
            tail
        },
    ))
}

/// The Python a venv was made from (`home` in its `pyvenv.cfg`), so a new
/// venv is made from a real install, not from another venv; else `binary`.
fn base_python(binary: &Path) -> PathBuf {
    let Some(folder) = binary.parent() else {
        return binary.to_path_buf();
    };
    let root = match folder.file_name().and_then(|name| name.to_str()) {
        Some(name) if name.eq_ignore_ascii_case("scripts") || name == "bin" => {
            folder.parent().unwrap_or(folder)
        }
        _ => folder,
    };
    let cfg = std::fs::read_to_string(root.join("pyvenv.cfg")).unwrap_or_default();
    let home = cfg
        .lines()
        .filter_map(|line| line.split_once('='))
        .find(|(key, _)| key.trim() == "home")
        .map(|(_, value)| PathBuf::from(value.trim()));
    let names: &[&str] = if cfg!(windows) {
        &["python.exe"]
    } else {
        &["python3", "python"]
    };
    home.and_then(|home| {
        names
            .iter()
            .map(|name| home.join(name))
            .find(|path| path.is_file())
    })
    .unwrap_or_else(|| binary.to_path_buf())
}

/// Microsoft Store Python, whose writes into AppData are redirected.
fn is_store_python(binary: &Path) -> bool {
    let text = binary.to_string_lossy();
    text.contains("WindowsApps") || text.contains("PythonSoftwareFoundation")
}

/// Opens `dir` itself in the file manager (not its parent, as «Показать
/// в проводнике» does for a file).
pub fn open_folder(dir: &Path) -> Result<(), String> {
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    Command::new(program)
        .arg(dir)
        .spawn()
        .map(|_| ())
        .map_err(|err| format!("Не удалось открыть папку: {err}"))
}

/// ConEmu in `tools` (`tools/ConEmu/ConEmu64.exe`), if it is there.
pub fn conemu(tools: &Tools) -> Option<PathBuf> {
    let dir = tools.dir.as_ref()?;
    sub_dirs(dir).into_iter().find_map(|folder| {
        ["ConEmu64.exe", "ConEmu.exe"]
            .iter()
            .map(|name| folder.join(name))
            .find(|path| path.is_file())
    })
}

/// A console window of its own in `root`, with the interpreter's PATH: ConEmu
/// from `tools` when it is there, else a plain `cmd` window. In UTF-8,
/// as the built-in terminal.
pub fn open_console(tools: &Tools, root: &Path) -> Result<String, String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
        let (mut command, what) = match conemu(tools) {
            Some(exe) => {
                let mut command = Command::new(exe);
                command.arg("-NoSingle").arg("-Dir").arg(root).args([
                    "-run",
                    "cmd.exe",
                    "/k",
                    "chcp 65001>nul",
                ]);
                (command, "ConEmu")
            }
            None => {
                let mut command = Command::new("cmd.exe");
                command
                    .args(["/k", "chcp 65001>nul"])
                    .creation_flags(CREATE_NEW_CONSOLE);
                (command, "cmd")
            }
        };
        command.current_dir(root);
        set_env(&mut command);
        command
            .spawn()
            .map(|_| format!("Открыта внешняя консоль ({what})."))
            .map_err(|err| format!("Не открыть консоль ({what}): {err}"))
    }
    #[cfg(not(windows))]
    {
        let _ = tools;
        let mut command = Command::new("x-terminal-emulator");
        command.current_dir(root);
        set_env(&mut command);
        command
            .spawn()
            .map(|_| "Открыта внешняя консоль.".to_string())
            .map_err(|err| format!("Не открыть консоль: {err}"))
    }
}

/// A `Command` that finds programs in the tools' PATH first, with the
/// chosen interpreter's `VIRTUAL_ENV`.
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    set_env(&mut command);
    command
}

/// The environment of the chosen interpreter for any child: PATH,
/// `VIRTUAL_ENV`, and UTF-8 output (Cyrillic prints right in a Windows
/// console).
pub fn set_env(command: &mut Command) {
    if let Some(path) = path() {
        command.env("PATH", path);
    }
    match venv_dir() {
        Some(dir) => command.env("VIRTUAL_ENV", dir),
        None => command.env_remove("VIRTUAL_ENV"),
    };
    command.env("PYTHONUTF8", "1");
    command.env("PYTHONIOENCODING", "utf-8");
}

/// The PATH for a child process, when tools or an interpreter are in use.
pub fn path() -> Option<OsString> {
    PATH.read().ok().and_then(|path| path.clone())
}

/// The interpreter in use (its binary): for «Запустить», pip, Pyright.
pub fn current_python() -> Option<PathBuf> {
    CURRENT
        .read()
        .ok()
        .and_then(|current| current.as_ref().map(|(binary, _)| binary.clone()))
}

/// What a venv calls itself in a prompt: `prompt = …` of its
/// `pyvenv.cfg` (set by `python -m venv --prompt`), else its folder name.
pub fn venv_prompt(dir: &Path) -> String {
    let cfg = std::fs::read_to_string(dir.join("pyvenv.cfg")).unwrap_or_default();
    cfg.lines()
        .filter_map(|line| line.split_once('='))
        .find(|(key, _)| key.trim() == "prompt")
        .map(|(_, value)| value.trim().trim_matches(['\'', '"']).to_string())
        .filter(|prompt| !prompt.is_empty())
        .unwrap_or_else(|| file_name(dir))
}

/// cmd's `PROMPT` with the venv in front, as `activate.bat` writes it,
/// and green as in PyCharm: `$E` is the escape character, so
/// `$E[32m(.venv)$E[0m $P$G` shows `(.venv) D:\project>` with a green `(.venv)`.
pub fn cmd_prompt(venv: &str, current: Option<&str>) -> String {
    let current = current
        .filter(|prompt| !prompt.is_empty())
        .unwrap_or("$P$G");
    format!("$E[32m({venv})$E[0m {current}")
}

/// The folder of the venv in use, if the interpreter is one.
pub fn venv_dir() -> Option<PathBuf> {
    CURRENT
        .read()
        .ok()
        .and_then(|current| current.as_ref().and_then(|(_, venv)| venv.clone()))
}

impl Tools {
    /// Looks through `tools` (when there is one) and the computer.
    pub fn scan() -> Self {
        let mut tools = match tools_dir() {
            Some(dir) => Self::scan_dir(&dir),
            None => Self::default(),
        };
        tools.system = system_pythons(&system_path());
        tools
    }

    /// Only the `tools` folder; [`Self::scan`] adds the installed ones.
    pub fn scan_dir(dir: &Path) -> Self {
        let mut tools = Tools {
            dir: Some(dir.to_path_buf()),
            ..Self::default()
        };
        for folder in sub_dirs(dir) {
            let name = file_name(&folder);
            if name.starts_with('.') {
                continue;
            }
            if let Some(python) = python_in(&folder, PythonKind::Tools) {
                tools.pythons.push(python);
                continue;
            }
            // A folder of versions: `tools/python/Python-3.12`.
            let inner: Vec<Python> = sub_dirs(&folder)
                .iter()
                .filter_map(|inner| python_in(inner, PythonKind::Tools))
                .collect();
            if !inner.is_empty() {
                tools.pythons.extend(inner);
                continue;
            }
            let bin = folder.join("bin");
            if has_programs(&bin) {
                tools.others.push((name, bin));
            } else if has_programs(&folder) {
                tools.others.push((name, folder));
            }
        }
        tools
            .pythons
            .sort_by_key(|python| std::cmp::Reverse(version_key(&python.version)));
        tools.others.sort();
        tools
    }

    /// Every interpreter to offer for `root`: its venvs, then `tools`,
    /// then the installed ones.
    pub fn all_for(&self, root: Option<&Path>) -> Vec<Python> {
        let mut all: Vec<Python> = root.map(project_pythons).unwrap_or_default();
        all.extend(self.pythons.iter().cloned());
        all.extend(self.system.iter().cloned());
        all
    }

    /// The interpreter for a project folder (`None`: loose files): its own
    /// choice, else its venv, else the IDE-wide `default`, else the newest.
    pub fn pick_for(&self, root: Option<&Path>, default: Option<&Path>) -> PythonPick {
        let own = root.and_then(load_project_choice);
        self.pick(root, own.as_deref(), default)
    }

    /// [`Self::pick_for`] with the project's own choice given.
    fn pick(&self, root: Option<&Path>, own: Option<&Path>, default: Option<&Path>) -> PythonPick {
        let all = self.all_for(root);
        let find = |binary: &Path| {
            all.iter()
                .find(|python| same_path(&python.binary, binary))
                .cloned()
                .or_else(|| python_at(binary))
        };
        if let Some(python) = own.and_then(find) {
            return PythonPick {
                python: Some(python),
                source: PythonSource::Project,
            };
        }
        if let Some(python) = all.iter().find(|python| python.kind == PythonKind::Venv) {
            return PythonPick {
                python: Some(python.clone()),
                source: PythonSource::Venv,
            };
        }
        if let Some(python) = default.and_then(find) {
            return PythonPick {
                python: Some(python),
                source: PythonSource::Default,
            };
        }
        PythonPick {
            python: all.into_iter().next(),
            source: PythonSource::Newest,
        }
    }

    /// Builds the PATH children get: the interpreter's folders, then the
    /// other tools, then the system PATH.
    pub fn apply(&self, python: Option<&Python>) {
        let system = system_path();
        let mut front: Vec<PathBuf> = Vec::new();
        if let Some(python) = python {
            front.extend(python.path_dirs());
        }
        front.extend(self.others.iter().map(|(_, dir)| dir.clone()));
        let value = if front.is_empty() {
            None
        } else {
            let mut all: Vec<PathBuf> = front;
            all.extend(std::env::split_paths(&system));
            std::env::join_paths(all).ok()
        };
        *PATH.write().unwrap_or_else(|err| err.into_inner()) = value;
        *CURRENT.write().unwrap_or_else(|err| err.into_inner()) = python.map(|python| {
            let venv = python.is_venv().then(|| python.home());
            (plain(&python.binary), venv.map(|venv| plain(&venv)))
        });
    }
}

/// The PATH the IDE started with.
fn system_path() -> OsString {
    let mut saved = SYSTEM_PATH.write().unwrap_or_else(|err| err.into_inner());
    saved
        .get_or_insert_with(|| std::env::var_os("PATH").unwrap_or_default())
        .clone()
}

/// Two spellings of one file: `C:\X\python.exe` and `c:/x/python.exe`.
fn same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// `tools` next to the program, or in a folder above it (so a build in
/// `target/release` finds the project's); one outside `target` wins.
pub fn tools_dir() -> Option<PathBuf> {
    let starts = [
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf)),
        std::env::current_dir().ok(),
    ];
    let mut under_target = None;
    for start in starts.into_iter().flatten() {
        for dir in start.ancestors() {
            let candidate = dir.join("tools");
            if !candidate.is_dir() {
                continue;
            }
            if !candidate
                .components()
                .any(|part| part.as_os_str() == "target")
            {
                return Some(candidate);
            }
            under_target.get_or_insert(candidate);
        }
    }
    under_target
}

/// Where a new `tools` folder goes: beside the program, or above
/// `target` for a build run from the project.
pub fn new_tools_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let mut dir = exe.parent()?.to_path_buf();
    while dir.components().any(|part| part.as_os_str() == "target") {
        dir = dir.parent()?.to_path_buf();
    }
    Some(dir.join("tools"))
}

fn sub_dirs(dir: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.is_dir())
                .collect()
        })
        .unwrap_or_default();
    dirs.sort();
    dirs
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// `3.12.4` out of `python-3.12.4-embed-amd64` or `Python-3.12`.
fn version_in(name: &str) -> Option<String> {
    let start = name.find(|ch: char| ch.is_ascii_digit())?;
    let version: String = name[start..]
        .chars()
        .take_while(|ch| ch.is_ascii_digit() || *ch == '.')
        .collect();
    let version = version.trim_end_matches('.');
    version.contains('.').then(|| version.to_string())
}

/// `8.10` after `8.9`: the numbers compared one by one.
fn version_key(version: &str) -> Vec<u32> {
    version
        .split('.')
        .map(|part| part.parse().unwrap_or(0))
        .collect()
}

/// A folder with programs in it: `.exe`, `.bat`, `.cmd` on Windows,
/// executable files elsewhere.
fn has_programs(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let path = entry.path();
        if !path.is_file() {
            return false;
        }
        if cfg!(windows) {
            path.extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ["exe", "bat", "cmd"].contains(&ext.to_lowercase().as_str()))
        } else {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                entry
                    .metadata()
                    .is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0)
            }
            #[cfg(not(unix))]
            {
                false
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_from_folder_names() {
        assert_eq!(version_in("Python-3.12").as_deref(), Some("3.12"));
        assert_eq!(
            version_in("python-3.12.4-embed-amd64").as_deref(),
            Some("3.12.4")
        );
        assert_eq!(version_in("Python312").as_deref(), None);
        assert!(version_key("3.10") > version_key("3.9"));
    }

    #[test]
    fn the_py_launcher_list_keeps_spaces_in_paths() {
        let text = " -V:3.13 *        C:\\Program Files\\Python313\\python.exe\n \
                    -V:3.11          C:\\Users\\Ann\\AppData\\Local\\Programs\\Python\\Python311\\python.exe\n\
                    no python here\n";
        assert_eq!(
            parse_py_list(text),
            vec![
                PathBuf::from("C:\\Program Files\\Python313\\python.exe"),
                PathBuf::from(
                    "C:\\Users\\Ann\\AppData\\Local\\Programs\\Python\\Python311\\python.exe"
                ),
            ]
        );
    }

    #[test]
    fn the_prompt_names_the_venv() {
        assert_eq!(cmd_prompt(".venv", None), "$E[32m(.venv)$E[0m $P$G");
        assert_eq!(
            cmd_prompt("bot", Some("$T $P$G")),
            "$E[32m(bot)$E[0m $T $P$G"
        );
        let dir = std::env::temp_dir().join(format!("ide-prompt-{}", std::process::id()));
        let venv = dir.join(".venv");
        std::fs::create_dir_all(&venv).unwrap();
        std::fs::write(venv.join("pyvenv.cfg"), "home = /usr/bin\n").unwrap();
        assert_eq!(venv_prompt(&venv), ".venv");
        std::fs::write(
            venv.join("pyvenv.cfg"),
            "home = /usr/bin\nprompt = 'start_bot'\n",
        )
        .unwrap();
        assert_eq!(venv_prompt(&venv), "start_bot");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn store_stubs_are_not_interpreters() {
        let stub: PathBuf = [
            "Users",
            "Ann",
            "AppData",
            "Local",
            "Microsoft",
            "WindowsApps",
        ]
        .iter()
        .collect();
        assert!(is_store_stub(&stub));
        assert!(!is_store_stub(Path::new("Python312")));
    }

    #[cfg(unix)]
    fn program(path: PathBuf, text: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ide-py-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    #[test]
    fn venvs_of_the_project_are_found_usual_names_first() {
        let root = temp("venvs");
        for name in ["venv", ".venv", "zzz"] {
            program(
                root.join(name).join("bin/python3"),
                "#!/bin/sh\necho 3.11.2\n",
            );
            std::fs::write(root.join(name).join("pyvenv.cfg"), "version = 3.11.2\n").unwrap();
        }
        // A folder with a python but no pyvenv.cfg is not a venv.
        program(
            root.join("tools-ish/bin/python3"),
            "#!/bin/sh\necho 3.9.0\n",
        );
        let names: Vec<String> = project_pythons(&root)
            .into_iter()
            .map(|python| python.name)
            .collect();
        assert_eq!(names, [".venv", "venv", "zzz"]);
        let venv = venv_in(&root.join(".venv")).unwrap();
        assert_eq!((venv.version.as_str(), venv.is_venv()), ("3.11.2", true));
        assert_eq!(venv.home(), root.join(".venv"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_project_choice_wins_then_its_venv_then_the_default() {
        let tools_dir = temp("tools");
        program(
            tools_dir.join("Python-3.12/bin/python3"),
            "#!/bin/sh\necho 3.12.1\n",
        );
        program(
            tools_dir.join("py/Python-3.10/bin/python3"),
            "#!/bin/sh\necho 3.10.9\n",
        );
        program(tools_dir.join("node-v20/bin/node"), "#!/bin/sh\n");
        std::fs::create_dir_all(tools_dir.join("notes")).unwrap();
        let tools = Tools::scan_dir(&tools_dir);
        let names: Vec<&str> = tools.pythons.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            ["Python-3.12", "Python-3.10"],
            "newest first, nested too"
        );
        assert_eq!(
            tools.others,
            vec![("node-v20".to_string(), tools_dir.join("node-v20/bin"))]
        );

        let root = temp("project");
        let old = tools.pythons[1].binary.clone();
        // No venv, no choice: the newest.
        let pick = tools.pick(Some(&root), None, None);
        assert_eq!(pick.source, PythonSource::Newest);
        assert_eq!(pick.python.unwrap().version, "3.12.1");
        // The IDE-wide default.
        let pick = tools.pick(Some(&root), None, Some(&old));
        assert_eq!(pick.source, PythonSource::Default);
        // A venv in the project beats the default.
        program(root.join(".venv/bin/python3"), "#!/bin/sh\necho 3.11.0\n");
        std::fs::write(
            root.join(".venv/pyvenv.cfg"),
            "version_info = 3.11.0.final.0\n",
        )
        .unwrap();
        let pick = tools.pick(Some(&root), None, Some(&old));
        assert_eq!(pick.source, PythonSource::Venv);
        assert_eq!(pick.python.as_ref().unwrap().version, "3.11.0");
        // The project's own choice beats its venv.
        let pick = tools.pick(Some(&root), Some(&old), None);
        assert_eq!(pick.source, PythonSource::Project);
        assert_eq!(pick.python.as_ref().unwrap().binary, old);
        // A choice that is gone falls through.
        let gone = root.join("gone/bin/python3");
        assert_eq!(
            tools.pick(Some(&root), Some(&gone), None).source,
            PythonSource::Venv
        );

        // The venv goes first in PATH and is the VIRTUAL_ENV of children.
        let venv = tools.pick(Some(&root), None, None).python.unwrap();
        tools.apply(Some(&venv));
        let parts: Vec<PathBuf> = std::env::split_paths(&path().unwrap()).collect();
        assert_eq!(parts[0], root.join(".venv/bin"));
        assert_eq!(parts[1], tools_dir.join("node-v20/bin"));
        assert_eq!(venv_dir(), Some(root.join(".venv")));
        assert_eq!(current_python(), Some(root.join(".venv/bin/python3")));
        let out = command("python3").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "3.11.0");
        tools.apply(None);
        assert_eq!(venv_dir(), None);
        *PATH.write().unwrap() = None;
        let _ = std::fs::remove_dir_all(&tools_dir);
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod venv_tests {
    use super::*;

    #[test]
    fn paths_lose_the_verbatim_prefix() {
        assert_eq!(
            plain(Path::new(r"\\?\D:\p\.venv\Scripts\python.exe")),
            PathBuf::from(r"D:\p\.venv\Scripts\python.exe")
        );
        assert_eq!(plain(Path::new("/tmp/x")), PathBuf::from("/tmp/x"));
    }

    #[test]
    fn a_venv_is_made_from_its_base_python() {
        let dir = std::env::temp_dir().join(format!("ide-base-{}", std::process::id()));
        let home = dir.join("home");
        let venv = dir.join("v");
        let scripts = venv.join(if cfg!(windows) { "Scripts" } else { "bin" });
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&scripts).unwrap();
        let real = home.join(if cfg!(windows) {
            "python.exe"
        } else {
            "python3"
        });
        std::fs::write(&real, "").unwrap();
        std::fs::write(
            venv.join("pyvenv.cfg"),
            format!("home = {}\nversion = 3.12.1\n", home.display()),
        )
        .unwrap();
        let inside = scripts.join(if cfg!(windows) {
            "python.exe"
        } else {
            "python3"
        });
        assert_eq!(base_python(&inside), real);
        // A plain install stays itself.
        assert_eq!(base_python(&real), real);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A Python whose `venv` fails in ensurepip, as on the user's Windows:
    /// the venv is still made (without pip) and pip's own error is shown.
    #[cfg(unix)]
    #[test]
    fn a_failed_pip_still_leaves_a_venv() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ide-fake-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("python3");
        let script = r#"#!/bin/sh
if [ "$1" = "-m" ] && [ "$2" = "ensurepip" ]; then echo "pip: access denied" >&2; exit 1; fi
if [ "$3" = "--without-pip" ]; then mkdir -p "$4/bin"; cp "$0" "$4/bin/python3"; exit 0; fi
echo "Error: Command '[...ensurepip...]' returned non-zero exit status 1." >&2; exit 1
"#;
        std::fs::write(&fake, script).unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let venv = dir.join(".venv");
        let (binary, warning) = create_venv(&fake, &venv).unwrap();
        assert_eq!(binary, venv.join("bin/python3"));
        assert!(warning.unwrap().contains("access denied"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn create_venv_gives_the_new_interpreter() {
        let Ok(python) = std::env::var("RUST_IDE_TEST_PYTHON") else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("ide-venv-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (binary, warning) = create_venv(Path::new(&python), &dir.join(".venv")).unwrap();
        assert_eq!(warning, None);
        assert!(binary.is_file());
        assert!(binary.starts_with(dir.join(".venv")));
        let _ = std::fs::remove_dir_all(dir);
    }
}
