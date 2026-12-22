//! Which app is running: Sensor Workbench, or another app built on this
//! library. Its name is shown to people, and its slug names its folders,
//! its window and its environment variables, so each app keeps its own
//! settings and data. The file formats (datasets, views, steps, figures)
//! are the same for every app.
use anyhow::{ensure, Result};
use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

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
    /// The apps it takes the place of, the main one first: it starts with
    /// their settings and uses what they kept.
    pub replaces: &'static [AppIdentity],
}

impl AppIdentity {
    pub const SENSOR_WORKBENCH: Self = Self {
        name: "Sensor Workbench",
        slug: "sensor-workbench",
        replaces: &[],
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

impl AppIdentity {
    /// Where the app keeps `name`, such as `media`, in its data folder: its
    /// own, unless only an app it replaces has one, which then stays where
    /// it is. It can be large, and a folder chosen through the `…_DATA`
    /// variable is used as given.
    pub fn kept_in(&self, name: &str) -> Option<PathBuf> {
        let own = self.data_folder()?.join(name);
        if own.exists() || std::env::var_os(self.variable("DATA")).is_some() {
            return Some(own);
        }
        let before = self
            .replaces
            .iter()
            .filter_map(|app| Some(app.data_folder()?.join(name)))
            .find(|folder| folder.is_dir());
        Some(before.unwrap_or(own))
    }

    /// Start with the settings of the apps it replaces, copied when it has
    /// none of its own yet. Theirs stay as they are.
    pub fn take_over_settings(&self) -> Result<()> {
        let folders = self.replaces.iter().filter_map(AppIdentity::config_folder);
        match self.config_folder() {
            Some(own) => take_over(&own, folders),
            None => Ok(()),
        }
    }
}

/// Copy the settings files of `before` into `own`, unless it has some: where
/// two have a file, the first one's.
fn take_over(own: &Path, before: impl Iterator<Item = PathBuf>) -> Result<()> {
    let files = |folder: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            // Not the data that sits beside them on macOS.
            .filter(|path| {
                path.is_file()
                    && path
                        .extension()
                        .is_some_and(|extension| extension == "toml" || extension == "json")
            })
            .collect()
    };
    if !files(own).is_empty() {
        return Ok(());
    }
    for file in before.flat_map(|folder| files(&folder)) {
        let target = own.join(file.file_name().unwrap_or_default());
        if !target.exists() {
            std::fs::create_dir_all(own)?;
            std::fs::copy(&file, &target)?;
        }
    }
    Ok(())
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
            replaces: &[],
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
            replaces: &[],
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
    fn a_new_app_takes_over_what_the_old_ones_had() {
        let folder = tempfile::tempdir().unwrap();
        let [own, first, second] = ["own", "first", "second"].map(|name| folder.path().join(name));
        for (path, text) in [
            (first.join("settings.toml"), "first"),
            (second.join("settings.toml"), "second"),
            (second.join("server.json"), "servers"),
            (second.join("media/1.jpg"), "photo"),
        ] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let read = |name: &str| std::fs::read_to_string(own.join(name)).unwrap();
        take_over(&own, [first.clone(), second.clone()].into_iter()).unwrap();
        assert_eq!(
            (read("settings.toml").as_str(), read("server.json").as_str()),
            ("first", "servers")
        );
        assert!(!own.join("media").exists() && second.join("settings.toml").exists());
        // Only once: what it has since is its own.
        std::fs::write(own.join("settings.toml"), "changed").unwrap();
        std::fs::remove_file(own.join("server.json")).unwrap();
        take_over(&own, [first, second].into_iter()).unwrap();
        assert_eq!(read("settings.toml"), "changed");
        assert!(!own.join("server.json").exists());
        assert!(take_over(&folder.path().join("none"), std::iter::empty()).is_ok());
    }

    #[test]
    fn the_app_is_named_once() {
        // Tests share the process: the default is Sensor Workbench.
        assert_eq!(*app(), AppIdentity::SENSOR_WORKBENCH);
        assert!(set_app(AppIdentity::SENSOR_WORKBENCH).is_ok());
        let other = AppIdentity {
            name: "Other",
            slug: "other",
            replaces: &[],
        };
        assert!(set_app(other).is_err());
    }
}
