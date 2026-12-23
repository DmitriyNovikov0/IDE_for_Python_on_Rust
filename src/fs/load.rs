use std::path::Path;

use crate::text::{normalize_newlines, LineEnding};

/// A file read for the editor: `\n`-only text plus the line ending it had on disk.
pub struct Loaded {
    pub text: String,
    pub ending: LineEnding,
}

/// Reads a file for the editor: UTF-8, no NUL bytes, `\n` line endings.
///
/// `Err` is a message ready for the banner. Files here are small source
/// files, so a plain blocking read is fine on the UI thread.
pub fn read_text(path: &Path) -> Result<Loaded, String> {
    let text = std::fs::read_to_string(path).map_err(|err| format!("{}: {err}", path.display()))?;
    if text.as_bytes().contains(&0) {
        return Err(format!("{} is not a text file", path.display()));
    }
    let ending = LineEnding::detect(&text);
    Ok(Loaded {
        text: normalize_newlines(text),
        ending,
    })
}

/// Writes `text` (with `\n` breaks) to `path` using `ending`.
pub fn write_text(path: &Path, text: &str, ending: LineEnding) -> Result<(), String> {
    std::fs::write(path, ending.apply(text).as_bytes())
        .map_err(|err| format!("save {}: {err}", path.display()))
}
