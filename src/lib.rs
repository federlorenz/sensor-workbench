pub mod assistant;
mod cadence;
pub mod calculated;
pub mod colormap;
pub mod combined;
pub mod coverage;
pub mod dataset;
pub mod demo;
/// The desktop app's windows: [`desktop::launch`] opens them.
#[cfg(feature = "desktop")]
pub mod desktop;
pub mod duration;
pub mod local_models;
pub use dataset::Dataset;
pub mod ingest;
pub mod length;
pub mod line_plot;
pub mod lookup;
pub mod map_background;
pub mod map_overlay;
pub mod map_tiles;
pub mod metadata;
pub mod model;
pub mod plot_style;
pub mod plot_view;
pub mod project;
pub mod query;
pub mod records;
pub mod render;
pub mod scatter_fit;
pub mod steps;
pub mod summary;
pub mod upas;
pub mod view_bundle;

pub mod table_view;

/// The per-user folder for the app's data, such as the cache and local
/// models: `SENSOR_WORKBENCH_DATA` if set, else `Sensor Workbench` in
/// `%LOCALAPPDATA%` on Windows and in `~/Library/Application Support` on
/// macOS, and `sensor-workbench` in `$XDG_DATA_HOME` (`~/.local/share`)
/// elsewhere.
pub fn data_folder() -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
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
