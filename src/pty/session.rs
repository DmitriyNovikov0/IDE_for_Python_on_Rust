use std::io::{Read, Write};
use std::path::Path;
use std::sync::mpsc::{self, Receiver};

use portable_pty::{CommandBuilder, PtySize};

use crate::Waker;

/// A shell (or any program) attached to a pseudo-terminal.
///
/// The reader thread owns the read half. This struct owns the write half
/// and the child process. Dropping it kills the child and closes the fd.
pub struct PtySession {
    master: Option<Box<dyn portable_pty::MasterPty + Send>>,
    writer: Option<Box<dyn Write + Send>>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    rx: Receiver<Vec<u8>>,
    log: Log,
}

/// What went between the IDE and the shell, raw, in a text file: `<<` is
/// what the shell (ConPTY) sent, `>>` what the IDE typed. Escape codes are
/// written out (`\e[3D`), so a misdrawn screen can be traced to the byte.
/// Kept to the last run, at most [`LOG_LIMIT`] bytes.
#[derive(Clone)]
struct Log(Option<std::sync::Arc<std::sync::Mutex<(std::fs::File, usize)>>>);

const LOG_LIMIT: usize = 2 * 1024 * 1024;

/// `%TEMP%\rust-ide-terminal.log` (or the system's temp folder).
pub fn log_path() -> std::path::PathBuf {
    std::env::temp_dir().join("rust-ide-terminal.log")
}

impl Log {
    fn start() -> Self {
        Self(
            std::fs::File::create(log_path())
                .ok()
                .map(|file| std::sync::Arc::new(std::sync::Mutex::new((file, 0)))),
        )
    }

    fn write(&self, arrow: &str, bytes: &[u8]) {
        let Some(shared) = &self.0 else {
            return;
        };
        let Ok(mut guard) = shared.lock() else {
            return;
        };
        let (file, written) = &mut *guard;
        if *written > LOG_LIMIT {
            return;
        }
        let line = format!("{arrow} {}\n", escape(bytes));
        *written += line.len();
        let _ = file.write_all(line.as_bytes());
    }
}

/// Bytes as readable text: ESC as `\e`, other control codes as `\r`,
/// `\n`, `\b`, `\t` or `\xNN`; text stays text.
fn escape(bytes: &[u8]) -> String {
    let mut out = String::new();
    for chunk in String::from_utf8_lossy(bytes).chars() {
        match chunk {
            '\x1b' => out.push_str("\\e"),
            '\r' => out.push_str("\\r"),
            '\n' => out.push_str("\\n"),
            '\x08' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\x07' => out.push_str("\\a"),
            ch if (ch as u32) < 0x20 || ch == '\x7f' => {
                out.push_str(&format!("\\x{:02x}", ch as u32))
            }
            '\\' => out.push_str("\\\\"),
            ch => out.push(ch),
        }
    }
    out
}

impl PtySession {
    /// Starts an interactive shell in `cwd`.
    ///
    /// `cfg` chooses the program when this file is compiled. Windows reads
    /// `COMSPEC` (usually `cmd.exe`); other systems read `SHELL` or use
    /// `/bin/bash -i`. A `Path` from `canonicalize` on Windows starts with
    /// `\\?\`, and `CreateProcessW` rejects that prefix, so the cwd is a
    /// normal path before the process starts.
    ///
    /// `wake` runs on the reader thread after each chunk of output and once
    /// when the shell exits, so the window repaints only when there is news.
    pub fn spawn_shell(cwd: &Path, wake: Waker) -> Result<Self, String> {
        #[cfg(windows)]
        {
            let shell = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_string());
            // cmd in UTF-8: Python (PYTHONUTF8) writes UTF-8, and Windows 10's
            // ConPTY misplaces the cursor after Cyrillic in code page 866.
            let is_cmd = std::path::Path::new(&shell)
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("cmd.exe"));
            let args: &[&str] = if is_cmd {
                &["/K", "chcp 65001>nul"]
            } else {
                &[]
            };
            Self::spawn(&shell, args, cwd, wake)
        }
        #[cfg(not(windows))]
        {
            let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".to_string());
            Self::spawn(&shell, &["-i"], cwd, wake)
        }
    }

    /// Spawns `program` on a new PTY. `Err` means the PTY or the process could not start.
    pub fn spawn(program: &str, args: &[&str], cwd: &Path, wake: Waker) -> Result<Self, String> {
        Self::spawn_env(program, args, cwd, &[], wake)
    }

    /// [`Self::spawn`] with `env` added last (a run configuration's).
    pub fn spawn_env(
        program: &str,
        args: &[&str],
        cwd: &Path,
        env: &[(String, String)],
        wake: Waker,
    ) -> Result<Self, String> {
        let system = portable_pty::native_pty_system();
        let pair = system
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|err| err.to_string())?;

        let mut command = CommandBuilder::new(program);
        for arg in args {
            command.arg(*arg);
        }
        command.cwd(shell_cwd(cwd));
        command.env("TERM", "xterm-256color");
        // The chosen Python, and the rest from the `tools` folder, first.
        if let Some(path) = crate::tools::path() {
            command.env("PATH", path);
        }
        // An active venv, as its `activate` script leaves it: the shell
        // starts with `(.venv)` in front of the prompt, like PyCharm's.
        match crate::tools::venv_dir() {
            Some(venv) => {
                let name = crate::tools::venv_prompt(&venv);
                command.env("VIRTUAL_ENV", &venv);
                command.env("VIRTUAL_ENV_PROMPT", &name);
                if cfg!(windows) {
                    let current = std::env::var("PROMPT").ok();
                    command.env(
                        "PROMPT",
                        crate::tools::cmd_prompt(&name, current.as_deref()),
                    );
                }
            }
            None => {
                command.env_remove("VIRTUAL_ENV");
                command.env_remove("VIRTUAL_ENV_PROMPT");
            }
        }
        command.env("PYTHONUTF8", "1");
        for (key, value) in env {
            command.env(key, value);
        }

        let child = pair
            .slave
            .spawn_command(command)
            .map_err(|err| err.to_string())?;
        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|err| err.to_string())?;
        let writer = pair.master.take_writer().map_err(|err| err.to_string())?;

        let log = Log::start();
        log.write(
            "##",
            format!("{program} {args:?} in {}", cwd.display()).as_bytes(),
        );
        let reader_log = log.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("pty-reader".into())
            .spawn(move || {
                let mut buf = [0u8; 4096];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            reader_log.write("<<", &buf[..n]);
                            if tx.send(buf[..n].to_vec()).is_err() {
                                break;
                            }
                            wake();
                        }
                        Err(_) => break,
                    }
                }
                // EOF: the shell exited. One more repaint shows "shell exited".
                wake();
            })
            .map_err(|err| err.to_string())?;

        Ok(Self {
            master: Some(pair.master),
            writer: Some(writer),
            child,
            rx,
            log,
        })
    }

    /// Writes bytes to the shell. The slice is borrowed; the PTY owns what it copies.
    pub fn send(&mut self, bytes: &[u8]) -> Result<(), String> {
        let writer = self
            .writer
            .as_mut()
            .ok_or_else(|| "pty closed".to_string())?;
        self.log.write(">>", bytes);
        writer.write_all(bytes).map_err(|err| err.to_string())?;
        writer.flush().map_err(|err| err.to_string())
    }

    /// Tells the PTY its new size, in character cells.
    pub fn resize(&self, cols: u16, rows: u16) -> Result<(), String> {
        self.log
            .write("##", format!("resize {cols}x{rows}").as_bytes());
        let master = self
            .master
            .as_ref()
            .ok_or_else(|| "pty closed".to_string())?;
        master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|err| err.to_string())
    }

    /// Bytes the reader thread has received since the last drain.
    pub fn drain(&self) -> Vec<u8> {
        let mut out = Vec::new();
        while let Ok(chunk) = self.rx.try_recv() {
            out.extend_from_slice(&chunk);
        }
        out
    }

    /// `true` once the child has exited. `try_wait` reaps it; `Ok(None)` means it is still running.
    pub fn has_exited(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)))
    }

    /// The exit code once the child has exited, `None` while it runs.
    pub fn exit_code(&mut self) -> Option<u32> {
        match self.child.try_wait() {
            Ok(Some(status)) => Some(status.exit_code()),
            _ => None,
        }
    }

    /// Ends the child (the Stop button).
    pub fn kill(&mut self) {
        let _ = self.child.kill();
    }
}

/// `canonicalize` on Windows returns `\\?\D:\...`. `CreateProcessW` wants `D:\...`.
fn shell_cwd(cwd: &Path) -> std::path::PathBuf {
    #[cfg(windows)]
    {
        let text = cwd.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            return std::path::PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            return std::path::PathBuf::from(rest.to_string());
        }
    }
    cwd.to_path_buf()
}

impl Drop for PtySession {
    fn drop(&mut self) {
        // The master owns the PTY file descriptor. Dropping it unblocks the reader.
        // We do not join that thread: joining here could stall the UI inside `Drop`.
        let _ = self.child.kill();
        self.writer.take();
        self.master.take();
    }
}

#[cfg(test)]
mod tests {
    use super::PtySession;
    use std::time::{Duration, Instant};

    #[test]
    fn the_log_spells_out_escape_codes() {
        assert_eq!(
            super::escape(b"dir\x1b[3D\x08 \r\n\x7f"),
            "dir\\e[3D\\b \\r\\n\\x7f"
        );
        assert_eq!(super::escape("Парсер\\".as_bytes()), "Парсер\\\\");
    }

    #[test]
    fn echo_runs_in_the_pty() {
        let (program, args): (&str, &[&str]) = if cfg!(windows) {
            ("cmd.exe", &["/C", "echo hello-rust-ide"])
        } else {
            ("/bin/echo", &["hello-rust-ide"])
        };
        let mut session = PtySession::spawn(
            program,
            args,
            std::env::temp_dir().as_path(),
            std::sync::Arc::new(|| {}),
        )
        .expect("pty");
        let start = Instant::now();
        let mut got = Vec::new();
        while start.elapsed() < Duration::from_secs(3) {
            got.extend(session.drain());
            if session.has_exited() {
                std::thread::sleep(Duration::from_millis(30));
                got.extend(session.drain());
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let text = String::from_utf8_lossy(&got);
        assert!(text.contains("hello-rust-ide"), "pty output was {text:?}");
    }
}
