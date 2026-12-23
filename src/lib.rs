pub mod assistant;
mod cadence;
pub mod calculated;
pub mod cli;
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
pub mod linked;
pub mod lookup;
pub mod map_background;
pub mod map_overlay;
pub mod map_tiles;
pub mod metadata;
pub mod model;
pub mod plot_style;
pub mod plot_view;
pub mod project;
pub mod project_versions;
pub mod projects;
pub mod query;
pub mod records;
pub mod render;
pub mod scatter_fit;
pub mod steps;
pub mod summary;
pub mod upas;
pub mod view_bundle;

pub mod table_view;

mod identity;
pub use identity::{app, set_app, AppIdentity};

/// The per-user folder for the running app's data, such as the cache and
/// local models: see [`AppIdentity::data_folder`].
pub fn data_folder() -> Option<std::path::PathBuf> {
    app().data_folder()
}
