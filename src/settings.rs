//! User settings, kept in a small `key = value` file between runs.
//!
//! Windows: `%APPDATA%\Rust-IDE\settings.ini`.
//! Elsewhere: `$XDG_CONFIG_HOME/rust-ide/settings.ini`, or `~/.config/...`.
//! Unknown keys and bad values are ignored, so an old or hand-edited file
//! never stops the editor from starting.

use std::path::PathBuf;

/// How open tabs are laid out when they do not fit in one row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TabLayout {
    /// One row; extra tabs scroll sideways (arrow buttons, mouse wheel).
    #[default]
    Scroll,
    /// As many rows as needed, like PhpStorm's "Multiple rows".
    Wrap,
}

impl TabLayout {
    fn key(self) -> &'static str {
        match self {
            Self::Scroll => "scroll",
            Self::Wrap => "wrap",
        }
    }

    fn from_key(value: &str) -> Option<Self> {
        match value {
            "scroll" => Some(Self::Scroll),
            "wrap" => Some(Self::Wrap),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub tab_layout: TabLayout,
}

impl Settings {
    /// Reads the settings file. A missing or unreadable file gives defaults.
    pub fn load() -> Self {
        settings_path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    /// Writes the settings file, creating its folder. `Err` is a banner message.
    pub fn save(&self) -> Result<(), String> {
        let path = settings_path().ok_or("no folder for settings (APPDATA/HOME not set)")?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
        }
        std::fs::write(&path, self.to_text()).map_err(|err| format!("{}: {err}", path.display()))
    }

    fn parse(text: &str) -> Self {
        let mut settings = Self::default();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            if key.trim() == "tab_layout" {
                if let Some(layout) = TabLayout::from_key(value.trim()) {
                    settings.tab_layout = layout;
                }
            }
        }
        settings
    }

    fn to_text(self) -> String {
        format!(
            "# Rust-IDE settings\n# tab_layout: scroll | wrap\ntab_layout = {}\n",
            self.tab_layout.key()
        )
    }
}

fn settings_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("settings.ini"))
}

/// Folder for the editor's own files: settings, the IDE-wide interpreter
/// and the last project.
///
/// Windows: `%APPDATA%\Rust-IDE-Python`. Elsewhere:
/// `$XDG_CONFIG_HOME/rust-ide-python`, or `~/.config/rust-ide-python`.
/// `None` when neither variable is set. Its own folder, not the one of the
/// PHP edition (see [`shared_config_dir`]): the two editors no longer reopen
/// each other's last project.
pub fn config_dir() -> Option<PathBuf> {
    base_config_dir().map(|dir| {
        dir.join(if cfg!(windows) {
            "Rust-IDE-Python"
        } else {
            "rust-ide-python"
        })
    })
}

/// The folder the editor shared with its PHP edition before. Projects'
/// old sessions and database settings are still read from there.
pub fn shared_config_dir() -> Option<PathBuf> {
    base_config_dir().map(|dir| {
        dir.join(if cfg!(windows) {
            "Rust-IDE"
        } else {
            "rust-ide"
        })
    })
}

fn base_config_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
    }
}

/// On the first start of this edition: takes the settings (tab layout,
/// default interpreter) from the shared folder, so nothing has to be set
/// again. Later starts do nothing.
pub fn adopt_shared_settings() {
    let (Some(own), Some(shared)) = (config_dir(), shared_config_dir()) else {
        return;
    };
    copy_once(&shared, &own);
}

fn copy_once(shared: &std::path::Path, own: &std::path::Path) {
    if own.exists() || !shared.is_dir() {
        return;
    }
    if std::fs::create_dir_all(own).is_err() {
        return;
    }
    for name in ["settings.ini", "python.txt"] {
        let from = shared.join(name);
        if from.is_file() {
            let _ = std::fs::copy(&from, own.join(name));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{copy_once, Settings, TabLayout};

    #[test]
    fn the_first_start_takes_the_shared_settings_once() {
        let base = std::env::temp_dir().join(format!("ide-adopt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (shared, own) = (base.join("Rust-IDE"), base.join("Rust-IDE-Python"));
        std::fs::create_dir_all(shared.join("sessions")).unwrap();
        std::fs::write(shared.join("settings.ini"), "tab_layout = wrap\n").unwrap();
        std::fs::write(shared.join("sessions/last-project.txt"), "D:\\site").unwrap();
        copy_once(&shared, &own);
        assert!(own.join("settings.ini").is_file());
        assert!(
            !own.join("sessions").exists(),
            "the last project stays the other editor's"
        );
        std::fs::write(shared.join("settings.ini"), "tab_layout = scroll\n").unwrap();
        copy_once(&shared, &own);
        let kept = std::fs::read_to_string(own.join("settings.ini")).unwrap();
        assert!(kept.contains("wrap"), "copied once, never again");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn round_trip_and_tolerant_parse() {
        let wrap = Settings {
            tab_layout: TabLayout::Wrap,
        };
        assert_eq!(Settings::parse(&wrap.to_text()), wrap);
        assert_eq!(Settings::parse(""), Settings::default());
        assert_eq!(
            Settings::parse("tab_layout = sideways\njunk"),
            Settings::default()
        );
        assert_eq!(
            Settings::parse("  tab_layout=wrap  ").tab_layout,
            TabLayout::Wrap
        );
    }
}
