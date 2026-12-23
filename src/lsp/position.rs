//! LSP positions are (line, character), and "character" counts UTF-16 code
//! units unless the server agreed to UTF-8. The editor works in bytes; these
//! helpers convert inside one line.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Encoding {
    /// The LSP default: what JavaScript strings count.
    #[default]
    Utf16,
    Utf8,
}

impl Encoding {
    /// The server's `positionEncoding` capability; absent means UTF-16.
    pub fn from_capability(value: Option<&str>) -> Self {
        match value {
            Some("utf-8") => Self::Utf8,
            _ => Self::Utf16,
        }
    }
}

/// Byte offset in `line` of LSP `character`. Past the end clamps to the end;
/// a position inside a character rounds down to its start.
pub fn character_to_byte(line: &str, character: u32, encoding: Encoding) -> usize {
    let mut units = 0u32;
    for (byte, ch) in line.char_indices() {
        let width = match encoding {
            Encoding::Utf16 => ch.len_utf16() as u32,
            Encoding::Utf8 => ch.len_utf8() as u32,
        };
        if units + width > character {
            return byte;
        }
        units += width;
    }
    line.len()
}

/// LSP `character` of byte offset `byte` in `line`: the reverse of
/// [`character_to_byte`]. A byte past the end counts to the end.
pub fn byte_to_character(line: &str, byte: usize, encoding: Encoding) -> u32 {
    line.char_indices()
        .take_while(|(at, _)| *at < byte)
        .map(|(_, ch)| match encoding {
            Encoding::Utf16 => ch.len_utf16() as u32,
            Encoding::Utf8 => ch.len_utf8() as u32,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::{byte_to_character, character_to_byte, Encoding};

    #[test]
    fn byte_to_character_reverses_character_to_byte() {
        let line = "$ф = '😀'; $x";
        let x = line.find("$x").unwrap();
        assert_eq!(byte_to_character(line, x, Encoding::Utf16), 11);
        assert_eq!(byte_to_character(line, x, Encoding::Utf8), x as u32);
        assert_eq!(byte_to_character(line, 999, Encoding::Utf16), 13);
    }

    #[test]
    fn utf16_counts_differ_from_bytes() {
        // "ф" is 2 bytes and 1 UTF-16 unit; "😀" is 4 bytes and 2 units.
        let line = "$ф = '😀'; $x";
        let x = line.find("$x").unwrap();
        assert_eq!(character_to_byte(line, 11, Encoding::Utf16), x);
        assert_eq!(character_to_byte(line, x as u32, Encoding::Utf8), x);
        // Inside the emoji (unit 7 of 6..8): rounds down to its first byte.
        assert_eq!(
            character_to_byte(line, 7, Encoding::Utf16),
            line.find('😀').unwrap()
        );
        assert_eq!(character_to_byte(line, 999, Encoding::Utf16), line.len());
    }
}
