//! Code formatting (Ctrl+Alt+L). The project's own formatter comes first,
//! so the code matches what the team runs: Ruff or Black for Python (from
//! the project's interpreter), Prettier for the web languages. Without one,
//! the language server formats; without that, [`reindent`] puts each line
//! at the depth its brackets give (not in Python, where indentation is the
//! code).

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc::{channel, Receiver};

use crate::Waker;

/// A formatter installed in the project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tool {
    /// For the status bar: "Ruff".
    pub name: &'static str,
    program: String,
    args: Vec<String>,
    /// The tool reads the text on stdin and prints the result; otherwise it
    /// rewrites a file in place.
    stdin: bool,
}

/// The project formatter for `path`, if the project has one installed.
pub fn project_tool(root: &Path, path: &Path) -> Option<Tool> {
    let ext = path.extension()?.to_string_lossy().to_lowercase();
    let arg = |path: PathBuf| path.to_string_lossy().into_owned();
    if ext == "py" || ext == "pyi" {
        return python_tool(root, path, |name| {
            let venv: Vec<PathBuf> = crate::tools::current_python()
                .and_then(|python| python.parent().map(Path::to_path_buf))
                .into_iter()
                .collect();
            crate::lsp::find_program(name, &venv)
        });
    }
    const PRETTIER: [&str; 14] = [
        "js", "mjs", "cjs", "jsx", "ts", "tsx", "vue", "css", "scss", "less", "html", "json",
        "yaml", "yml",
    ];
    let prettier = root
        .join("node_modules")
        .join("prettier")
        .join("bin")
        .join("prettier.cjs");
    if (PRETTIER.contains(&ext.as_str()) || ext == "md") && prettier.is_file() {
        return Some(Tool {
            name: "Prettier",
            program: "node".into(),
            args: vec![
                arg(prettier),
                "--stdin-filepath".into(),
                arg(path.to_path_buf()),
            ],
            stdin: true,
        });
    }
    None
}

/// Ruff or Black, whichever the project uses and `find` finds: Black when
/// `pyproject.toml` configures only Black, Ruff otherwise. Both read the
/// text on stdin; the file name lets them find the project's settings.
fn python_tool(root: &Path, path: &Path, find: impl Fn(&str) -> Option<PathBuf>) -> Option<Tool> {
    let pyproject = std::fs::read_to_string(root.join("pyproject.toml")).unwrap_or_default();
    let black_only = pyproject.contains("[tool.black]") && !pyproject.contains("[tool.ruff");
    let file = path.to_string_lossy().into_owned();
    let ruff = || {
        find("ruff").map(|program| Tool {
            name: "Ruff",
            program: program.to_string_lossy().into_owned(),
            args: vec![
                "format".into(),
                "--stdin-filename".into(),
                file.clone(),
                "-".into(),
            ],
            stdin: true,
        })
    };
    let black = || {
        find("black").map(|program| Tool {
            name: "Black",
            program: program.to_string_lossy().into_owned(),
            args: vec![
                "-q".into(),
                "--stdin-filename".into(),
                file.clone(),
                "-".into(),
            ],
            stdin: true,
        })
    };
    if black_only {
        black().or_else(ruff)
    } else {
        ruff().or_else(black)
    }
}

/// Runs `tool` on `text` in the background. The answer is the formatted
/// text or why it failed; `wake` is called when it is there.
pub fn run(
    tool: &Tool,
    root: &Path,
    path: &Path,
    text: String,
    wake: Waker,
) -> Receiver<Result<String, String>> {
    let (sender, receiver) = channel();
    let tool = tool.clone();
    let root = root.to_path_buf();
    let ext = path
        .extension()
        .map(|ext| ext.to_string_lossy().into_owned())
        .unwrap_or_default();
    std::thread::spawn(move || {
        let _ = sender.send(run_now(&tool, &root, &ext, &text));
        wake();
    });
    receiver
}

fn run_now(tool: &Tool, root: &Path, ext: &str, text: &str) -> Result<String, String> {
    use std::io::Write;
    let mut command = crate::tools::command(&tool.program);
    command.args(&tool.args).current_dir(root);
    crate::git::hide_console(&mut command);
    let failed =
        |error: std::io::Error| format!("{} не запустился ({}): {error}", tool.name, tool.program);
    if tool.stdin {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(failed)?;
        if let Some(mut input) = child.stdin.take() {
            input
                .write_all(text.as_bytes())
                .map_err(|error| error.to_string())?;
        }
        let output = child
            .wait_with_output()
            .map_err(|error| error.to_string())?;
        if !output.status.success() {
            return Err(first_line(tool.name, &output.stderr, &output.stdout));
        }
        return String::from_utf8(output.stdout)
            .map_err(|_| format!("{}: ответ не в UTF-8", tool.name));
    }
    // The tool rewrites a file: a copy of the text in the temp folder,
    // so the file on disk stays as it is until the user saves.
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let file = std::env::temp_dir().join(format!(
        "rust-ide-format-{}-{next}.{ext}",
        std::process::id()
    ));
    std::fs::write(&file, text).map_err(|error| error.to_string())?;
    let output = command.arg(&file).stdin(Stdio::null()).output();
    let result = match output {
        Ok(output) if output.status.success() => {
            std::fs::read_to_string(&file).map_err(|error| error.to_string())
        }
        Ok(output) => Err(first_line(tool.name, &output.stderr, &output.stdout)),
        Err(error) => Err(failed(error)),
    };
    let _ = std::fs::remove_file(&file);
    result
}

fn first_line(name: &str, stderr: &[u8], stdout: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let other = String::from_utf8_lossy(stdout);
    let line = text
        .lines()
        .chain(other.lines())
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("без сообщения");
    format!("{name}: {line}")
}

// ---- Built-in: indentation by brackets --------------------------------------

/// Files whose blocks are brackets, so [`reindent`] can place their lines.
/// Python, YAML and markup are left alone.
pub fn can_reindent(path: &Path) -> bool {
    let ext = path
        .extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "js" | "mjs"
            | "cjs"
            | "jsx"
            | "ts"
            | "tsx"
            | "json"
            | "css"
            | "scss"
            | "less"
            | "rs"
            | "go"
            | "java"
            | "c"
            | "h"
            | "cpp"
            | "hpp"
            | "cc"
            | "cs"
            | "kt"
            | "swift"
            | "dart"
    )
}

/// One indent level as the file writes it: a tab, or 2 or 4 spaces.
pub fn indent_unit(text: &str) -> String {
    let mut tabs = 0;
    let mut spaced = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        if line.starts_with('\t') {
            tabs += 1;
        } else {
            let spaces = line.len() - line.trim_start_matches(' ').len();
            if spaces > 0 {
                spaced.push(spaces);
            }
        }
    }
    if tabs > spaced.len() {
        return "\t".into();
    }
    // 2 when the first level is written with 2 more often than with 4:
    // a messy file with a stray 2 stays at 4.
    let two =
        spaced.iter().filter(|&&n| n == 2).count() > spaced.iter().filter(|&&n| n == 4).count();
    if two {
        "  ".into()
    } else {
        "    ".into()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scan {
    Code,
    Block,
    Text(char),
    /// A heredoc (`<<<EOT` … `EOT`): until a line that starts with the label.
    Heredoc,
}

/// Puts lines `first..=last` (from 0) at the depth their brackets give,
/// with `unit` per level, and drops trailing spaces. Lines inside
/// strings, heredocs and the like stay as they are.
pub fn reindent(text: &str, first: usize, last: usize, unit: &str) -> String {
    let mut out = String::with_capacity(text.len() + 64);
    // Open brackets and the line each was opened on.
    let mut stack: Vec<(char, usize)> = Vec::new();
    let mut scan = Scan::Code;
    let mut label = String::new();
    for (number, raw) in text.split_inclusive('\n').enumerate() {
        let (line, ending) = match raw.strip_suffix('\n') {
            Some(line) => match line.strip_suffix('\r') {
                Some(line) => (line, "\r\n"),
                None => (line, "\n"),
            },
            None => (raw, ""),
        };
        let starts_in = scan;
        let trimmed = line.trim();
        if starts_in == Scan::Heredoc
            && trimmed
                .trim_end_matches([';', ',', ')'])
                .starts_with(label.as_str())
            && !label.is_empty()
        {
            scan = Scan::Code;
        }
        // Closers at the start belong to the outer level: `}`, `});`, `]`.
        let mut popped = stack.clone();
        let mut closed_line = None;
        if starts_in == Scan::Code {
            for ch in trimmed.chars() {
                if matches!(ch, '}' | ')' | ']') && !popped.is_empty() {
                    closed_line = popped.pop().map(|(_, line)| line);
                } else {
                    break;
                }
            }
        }
        // `}, [$item]);` closes the `{` of `array_map(function () {`: it
        // goes back to that line's level, its `(` included.
        if let Some(line) = closed_line {
            popped.retain(|&(_, opened)| opened != line);
        }
        let depth = distinct_lines(&popped);
        let mine = number >= first && number <= last;
        match starts_in {
            _ if !mine => out.push_str(line),
            Scan::Text(_) | Scan::Heredoc => out.push_str(line),
            _ if trimmed.is_empty() => {}
            Scan::Block if trimmed.starts_with('*') => {
                out.push_str(&unit.repeat(depth));
                out.push(' ');
                out.push_str(trimmed);
            }
            _ => {
                out.push_str(&unit.repeat(depth));
                out.push_str(trimmed);
            }
        }
        out.push_str(ending);
        if starts_in != Scan::Heredoc || scan == Scan::Code {
            scan_line(line, number, &mut scan, &mut stack, &mut label);
        }
    }
    out
}

/// How many levels the open brackets make: brackets opened on one line
/// count once (`foo(function () {` indents the body by one level).
fn distinct_lines(stack: &[(char, usize)]) -> usize {
    let mut count = 0;
    let mut last = None;
    for &(_, line) in stack {
        if last != Some(line) {
            count += 1;
            last = Some(line);
        }
    }
    count
}

fn scan_line(
    line: &str,
    number: usize,
    scan: &mut Scan,
    stack: &mut Vec<(char, usize)>,
    label: &mut String,
) {
    let chars: Vec<char> = line.chars().collect();
    let mut at = 0;
    if *scan == Scan::Heredoc {
        return;
    }
    while at < chars.len() {
        let ch = chars[at];
        let next = chars.get(at + 1).copied();
        match *scan {
            Scan::Block => {
                if ch == '*' && next == Some('/') {
                    *scan = Scan::Code;
                    at += 1;
                }
            }
            Scan::Text(quote) => {
                if ch == '\\' {
                    at += 1;
                } else if ch == quote {
                    *scan = Scan::Code;
                }
            }
            Scan::Heredoc => return,
            Scan::Code => match ch {
                '/' if next == Some('/') => return,
                '#' if next.is_none_or(|next| matches!(next, ' ' | '!' | '\t' | '#')) => return,
                '/' if next == Some('*') => {
                    *scan = Scan::Block;
                    at += 1;
                }
                '\'' | '"' | '`' => *scan = Scan::Text(ch),
                '<' if chars.get(at + 1..at + 3) == Some(&['<', '<'][..]) => {
                    let rest: String = chars[at + 3..].iter().collect();
                    let name: String = rest
                        .trim()
                        .trim_matches(['\'', '"'])
                        .chars()
                        .take_while(|ch| ch.is_alphanumeric() || *ch == '_')
                        .collect();
                    if !name.is_empty() {
                        *label = name;
                        *scan = Scan::Heredoc;
                        return;
                    }
                }
                '{' | '(' | '[' => stack.push((ch, number)),
                '}' | ')' | ']' => {
                    stack.pop();
                }
                _ => {}
            },
        }
        at += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(text: &str, unit: &str) -> String {
        reindent(text, 0, usize::MAX, unit)
    }

    #[test]
    fn brackets_set_the_depth() {
        let messy = "<?php\nclass A\n{\n  public function b()   \n      {\n  if ($x) {\n return [\n 1,\n        2,\n ];\n}\n    }\n}\n";
        let clean = "<?php\nclass A\n{\n    public function b()\n    {\n        if ($x) {\n            return [\n                1,\n                2,\n            ];\n        }\n    }\n}\n";
        assert_eq!(all(messy, "    "), clean);
    }

    #[test]
    fn brackets_opened_on_one_line_count_once() {
        let text = "Route::get('/', function () {\nreturn view('a');\n});\n$x = foo(bar(\n1\n));\n$y = array_map(function ($x) {\nreturn $x;\n}, [1]);\n";
        let want = "Route::get('/', function () {\n    return view('a');\n});\n$x = foo(bar(\n    1\n));\n$y = array_map(function ($x) {\n    return $x;\n}, [1]);\n";
        assert_eq!(all(text, "    "), want);
    }

    #[test]
    fn strings_comments_and_heredocs_are_kept() {
        let text = "<?php\nif (1) {\n/**\n* Doc { not a block\n*/\n$s = 'a {\n  b';\n// { comment\n$h = <<<EOT\n   keep { me\nEOT;\n$t = 1;\n}\n";
        let want = "<?php\nif (1) {\n    /**\n     * Doc { not a block\n     */\n    $s = 'a {\n  b';\n    // { comment\n    $h = <<<EOT\n   keep { me\nEOT;\n    $t = 1;\n}\n";
        assert_eq!(all(text, "    "), want);
    }

    #[test]
    fn only_the_chosen_lines_change() {
        let text = "{\nx\ny\n}\n";
        assert_eq!(reindent(text, 2, 2, "\t"), "{\nx\n\ty\n}\n");
        assert_eq!(all("a {\r\nb\r\n}", "  "), "a {\r\n  b\r\n}");
    }

    #[test]
    fn the_indent_unit_follows_the_file() {
        assert_eq!(indent_unit("a\n\tb\n\t\tc\n"), "\t");
        assert_eq!(indent_unit("a\n  b\n    c\n  d\n"), "  ");
        assert_eq!(indent_unit("a\n    b\n        c\n"), "    ");
        assert_eq!(indent_unit("plain\n"), "    ");
        assert_eq!(indent_unit("a\n  b\n        c\n    d\n    e\n"), "    ");
    }

    #[test]
    fn tools_are_found_in_the_project() {
        let root = std::env::temp_dir().join(format!("ide-format-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(root.join("node_modules/prettier/bin")).unwrap();
        std::fs::write(root.join("node_modules/prettier/bin/prettier.cjs"), "").unwrap();
        assert_eq!(
            project_tool(&root, &root.join("a.ts")).unwrap().name,
            "Prettier"
        );
        let py = root.join("app/main.py");
        let none = |_: &str| None;
        assert_eq!(python_tool(&root, &py, none), None);
        let both = |name: &str| Some(PathBuf::from(format!("/venv/bin/{name}")));
        let ruff = python_tool(&root, &py, both).unwrap();
        assert_eq!(ruff.name, "Ruff");
        assert_eq!(ruff.program, "/venv/bin/ruff");
        assert!(ruff.stdin && ruff.args.contains(&py.to_string_lossy().into_owned()));
        std::fs::write(
            root.join("pyproject.toml"),
            "[tool.black]\nline-length = 100\n",
        )
        .unwrap();
        assert_eq!(python_tool(&root, &py, both).unwrap().name, "Black");
        let only_ruff = |name: &str| (name == "ruff").then(|| PathBuf::from("/venv/bin/ruff"));
        assert_eq!(python_tool(&root, &py, only_ruff).unwrap().name, "Ruff");
        let _ = std::fs::remove_dir_all(&root);
        assert!(can_reindent(Path::new("a.js")));
        assert!(!can_reindent(Path::new("a.py")));
        assert!(!can_reindent(Path::new("a.php")));
    }
}
