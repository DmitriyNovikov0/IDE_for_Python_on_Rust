//! File paths to `file://` URIs and back, the way language servers spell
//! them: `D:\site\app\User.php` is `file:///D:/site/app/User.php`, and
//! anything outside `A-Z a-z 0-9 - . _ ~ /` is percent-encoded.

use std::path::{Path, PathBuf};

use crate::fs::pretty_path;

/// `file://` URI for `path`. Windows' `\\?\` prefix is dropped first.
pub fn path_to_uri(path: &Path) -> String {
    let plain = pretty_path(path).replace('\\', "/");
    let mut uri = String::from("file://");
    // `D:/x` needs the third slash; `/tmp/x` already starts with one.
    if !plain.starts_with('/') {
        uri.push('/');
    }
    for byte in plain.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                uri.push(byte as char);
            }
            // The drive colon stays readable, as VS Code writes it.
            b':' if uri.len() == "file:///D".len() => uri.push(':'),
            _ => uri.push_str(&format!("%{byte:02X}")),
        }
    }
    uri
}

/// The path a `file://` URI names. `None` for other schemes or bad escapes.
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let mut bytes = Vec::with_capacity(rest.len());
    let mut iter = rest.bytes();
    while let Some(byte) = iter.next() {
        if byte == b'%' {
            let hex = [iter.next()?, iter.next()?];
            bytes.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            bytes.push(byte);
        }
    }
    let decoded = String::from_utf8(bytes).ok()?;
    // `/D:/site` (also `/d%3A/site`) is a Windows drive path.
    let drive = decoded.as_bytes();
    if drive.len() >= 3 && drive[0] == b'/' && drive[1].is_ascii_alphabetic() && drive[2] == b':' {
        return Some(PathBuf::from(decoded[1..].replace('/', "\\")));
    }
    Some(PathBuf::from(decoded))
}

#[cfg(test)]
mod tests {
    use super::{path_to_uri, uri_to_path};
    use std::path::{Path, PathBuf};

    #[test]
    fn unix_paths_round_trip() {
        let uri = path_to_uri(Path::new("/tmp/my site/Юзер.php"));
        assert_eq!(uri, "file:///tmp/my%20site/%D0%AE%D0%B7%D0%B5%D1%80.php");
        assert_eq!(
            uri_to_path(&uri),
            Some(PathBuf::from("/tmp/my site/Юзер.php"))
        );
    }

    #[test]
    fn windows_paths_use_a_drive_and_forward_slashes() {
        let uri = path_to_uri(Path::new(r"\\?\D:\LocalWEBServer\site\app\User.php"));
        assert_eq!(uri, "file:///D:/LocalWEBServer/site/app/User.php");
        assert_eq!(
            uri_to_path("file:///d%3A/site/User.php"),
            Some(PathBuf::from(r"d:\site\User.php"))
        );
        assert_eq!(uri_to_path("http://x"), None);
    }
}
