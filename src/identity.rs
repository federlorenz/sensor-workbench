//! Which app is running: Sensor Workbench, or another app built on this
//! library. Its name is shown to people, and its slug names its folders,
//! its window and its environment variables, so each app keeps its own
//! settings and data. The file formats (datasets, views, steps, figures)
//! are the same for every app.
use anyhow::{ensure, Result};
use std::{path::PathBuf, sync::OnceLock};

/// An app's name and the names derived from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppIdentity {
    /// The name shown to people, as in "About Sensor Workbench". Also the
    /// folder name on Windows and macOS.
    pub name: &'static str,
    /// Lower case words joined by hyphens, as in `sensor-workbench`: the
    /// folder name on Linux and the window's app ID. In upper case with
    /// underscores it prefixes the environment variables, as in
    /// `SENSOR_WORKBENCH_DATA`.
    pub slug: &'static str,
}

impl AppIdentity {
    pub const SENSOR_WORKBENCH: Self = Self {
        name: "Sensor Workbench",
        slug: "sensor-workbench",
    };

    /// Whether the name and slug can name folders and variables: a name
    /// without path separators, and a slug of lower case letters, digits
    /// and single hyphens.
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.name.trim().is_empty()
                && self.name.trim() == self.name
                && !self.name.contains(['/', '\\', ':']),
            "An app name must be text without slashes or colons"
        );
        ensure!(
            !self.slug.is_empty()
                && self.slug.split('-').all(|word| !word.is_empty()
                    && word
                        .bytes()
                        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())),
            "An app slug must be lower case words joined by hyphens, such as sensor-workbench"
        );
        Ok(())
    }

    /// The app's environment variable `NAME`, as `SENSOR_WORKBENCH_NAME`.
    pub fn variable(&self, name: &str) -> String {
        format!("{}_{name}", self.slug.to_uppercase().replace('-', "_"))
    }

    /// The per-user folder for the app's data, such as the cache and local
    /// models: the `…_DATA` variable if set, else the app's name in
    /// `%LOCALAPPDATA%` on Windows and in `~/Library/Application Support` on
    /// macOS, and its slug in `$XDG_DATA_HOME` (`~/.local/share`) elsewhere.
    pub fn data_folder(&self) -> Option<PathBuf> {
        let env = |name: &str| std::env::var_os(name).map(PathBuf::from);
        if let Some(path) = env(&self.variable("DATA")) {
            return Some(path);
        }
        Some(if cfg!(target_os = "windows") {
            env("LOCALAPPDATA")?.join(self.name)
        } else if cfg!(target_os = "macos") {
            env("HOME")?
                .join("Library/Application Support")
                .join(self.name)
        } else {
            env("XDG_DATA_HOME")
                .filter(|path| path.is_absolute())
                .or_else(|| env("HOME").map(|home| home.join(".local/share")))?
                .join(self.slug)
        })
    }

    /// The per-user folder for the app's settings: the app's name in
    /// `%APPDATA%` on Windows and in `~/Library/Application Support` on
    /// macOS, and its slug in `$XDG_CONFIG_HOME` (`~/.config`) elsewhere.
    pub fn config_folder(&self) -> Option<PathBuf> {
        let env = |name: &str| std::env::var_os(name).map(PathBuf::from);
        Some(if cfg!(target_os = "windows") {
            env("APPDATA")?.join(self.name)
        } else if cfg!(target_os = "macos") {
            env("HOME")?
                .join("Library/Application Support")
                .join(self.name)
        } else {
            env("XDG_CONFIG_HOME")
                .filter(|path| path.is_absolute())
                .or_else(|| env("HOME").map(|home| home.join(".config")))?
                .join(self.slug)
        })
    }
}

static APP: OnceLock<AppIdentity> = OnceLock::new();

/// Name the running app, once, before anything reads its folders: an app
/// built on this library calls it first thing. Naming it again the same is
/// allowed; naming another app is an error.
pub fn set_app(identity: AppIdentity) -> Result<()> {
    identity.validate()?;
    let set = APP.get_or_init(|| identity);
    ensure!(
        *set == identity,
        "The app is already named {}; it can't become {}",
        set.name,
        identity.name
    );
    Ok(())
}

/// The running app: as [`set_app`] named it, else Sensor Workbench.
pub fn app() -> &'static AppIdentity {
    APP.get_or_init(|| AppIdentity::SENSOR_WORKBENCH)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_derive_from_the_slug_and_name() {
        let odk = AppIdentity {
            name: "ODK Workbench",
            slug: "odk-workbench",
        };
        assert!(odk.validate().is_ok());
        assert_eq!(odk.variable("DATA"), "ODK_WORKBENCH_DATA");
        assert_eq!(
            AppIdentity::SENSOR_WORKBENCH.variable("SETTINGS"),
            "SENSOR_WORKBENCH_SETTINGS"
        );
        for slug in [
            "",
            "ODK",
            "odk workbench",
            "odk--workbench",
            "-odk",
            "odk/x",
        ] {
            assert!(AppIdentity { slug, ..odk }.validate().is_err(), "{slug:?}");
        }
        for name in ["", " ODK", "ODK/Workbench"] {
            assert!(AppIdentity { name, ..odk }.validate().is_err(), "{name:?}");
        }
    }

    #[test]
    fn the_data_folder_follows_its_variable() {
        let odk = AppIdentity {
            name: "ODK Workbench",
            slug: "odk-workbench",
        };
        let folder = tempfile::tempdir().unwrap();
        std::env::set_var("ODK_WORKBENCH_DATA", folder.path());
        assert_eq!(odk.data_folder().as_deref(), Some(folder.path()));
        std::env::remove_var("ODK_WORKBENCH_DATA");
        if cfg!(target_os = "linux") && std::env::var_os("XDG_CONFIG_HOME").is_none() {
            let home = PathBuf::from(std::env::var_os("HOME").unwrap());
            assert_eq!(
                odk.config_folder(),
                Some(home.join(".config/odk-workbench"))
            );
        }
    }

    #[test]
    fn the_app_is_named_once() {
        // Tests share the process: the default is Sensor Workbench.
        assert_eq!(*app(), AppIdentity::SENSOR_WORKBENCH);
        assert!(set_app(AppIdentity::SENSOR_WORKBENCH).is_ok());
        let other = AppIdentity {
            name: "Other",
            slug: "other",
        };
        assert!(set_app(other).is_err());
    }
}
