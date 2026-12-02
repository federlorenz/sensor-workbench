//! Settings that belong to the app rather than to a dataset, kept in a small
//! TOML file in the user's configuration folder.
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct AppSettings {
    /// Memory for the tables and plots of views not on screen, in megabytes:
    /// None for automatic (a tenth of the computer's memory, 512 MB to 4 GB),
    /// zero to keep none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background_memory_mb: Option<u64>,
}

impl AppSettings {
    /// The settings file: `SENSOR_WORKBENCH_SETTINGS` if set, else
    /// `settings.toml` in the platform's configuration folder.
    pub fn path() -> Option<PathBuf> {
        if let Some(path) = std::env::var_os("SENSOR_WORKBENCH_SETTINGS") {
            return Some(PathBuf::from(path));
        }
        let env = |name| std::env::var_os(name).map(PathBuf::from);
        let folder = if cfg!(target_os = "windows") {
            env("APPDATA")?.join("Sensor Workbench")
        } else if cfg!(target_os = "macos") {
            env("HOME")?.join("Library/Application Support/Sensor Workbench")
        } else {
            env("XDG_CONFIG_HOME")
                .filter(|path| path.is_absolute())
                .or_else(|| env("HOME").map(|home| home.join(".config")))?
                .join("sensor-workbench")
        };
        Some(folder.join("settings.toml"))
    }

    /// The per-user folder for the app's data, such as the cache:
    /// `SENSOR_WORKBENCH_DATA` if set, else `Sensor Workbench` in
    /// `%LOCALAPPDATA%` on Windows and in `~/Library/Application Support` on
    /// macOS, and `sensor-workbench` in `$XDG_DATA_HOME` (`~/.local/share`)
    /// elsewhere.
    pub fn data_folder() -> Option<PathBuf> {
        let env = |name| std::env::var_os(name).map(PathBuf::from);
        if let Some(path) = env("SENSOR_WORKBENCH_DATA") {
            return Some(path);
        }
        Some(if cfg!(target_os = "windows") {
            env("LOCALAPPDATA")?.join("Sensor Workbench")
        } else if cfg!(target_os = "macos") {
            env("HOME")?.join("Library/Application Support/Sensor Workbench")
        } else {
            env("XDG_DATA_HOME")
                .filter(|path| path.is_absolute())
                .or_else(|| env("HOME").map(|home| home.join(".local/share")))?
                .join("sensor-workbench")
        })
    }

    /// Where files the user saves are suggested: their Documents folder,
    /// or their home folder without one.
    pub fn documents_folder() -> Option<PathBuf> {
        let home = std::env::var_os(if cfg!(target_os = "windows") {
            "USERPROFILE"
        } else {
            "HOME"
        })
        .map(PathBuf::from)?;
        let documents = home.join("Documents");
        Some(if documents.is_dir() { documents } else { home })
    }

    /// The saved settings, or the defaults when there are none or they
    /// cannot be read.
    pub fn load() -> Self {
        Self::path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| toml::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        let path = Self::path().context("No configuration folder is known for this system")?;
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)
                .with_context(|| format!("Could not create {}", folder.display()))?;
        }
        std::fs::write(&path, toml::to_string(self)?)
            .with_context(|| format!("Could not save settings to {}", path.display()))
    }

    /// The memory cap for background views, in bytes.
    pub fn background_limit(&self) -> usize {
        match self.background_memory_mb {
            None => super::background::automatic_limit(),
            Some(megabytes) => usize::try_from(megabytes)
                .unwrap_or(usize::MAX)
                .saturating_mul(1024 * 1024),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_through_their_file() -> Result<()> {
        let empty: AppSettings = toml::from_str("")?;
        assert_eq!(empty, AppSettings::default());
        assert_eq!(toml::to_string(&empty)?, "");
        let custom = AppSettings {
            background_memory_mb: Some(1500),
        };
        let text = toml::to_string(&custom)?;
        assert_eq!(text.trim(), "background_memory_mb = 1500");
        assert_eq!(toml::from_str::<AppSettings>(&text)?, custom);
        assert_eq!(custom.background_limit(), 1500 * 1024 * 1024);
        assert_eq!(
            AppSettings {
                background_memory_mb: Some(0)
            }
            .background_limit(),
            0
        );
        Ok(())
    }
}
