//! SWBench: sensor logs and ODK forms in tables, plots and figures. Without
//! arguments it opens its window; with some it runs a command, such as
//! `swbench render DATASET VIEW OUTPUT.png`.
//!
//! No console window opens beside the app on Windows: the command line uses
//! the console it was started from.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;

fn main() -> anyhow::Result<()> {
    sensor_workbench::set_app(app::IDENTITY)?;
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if !arguments.is_empty() {
        return sensor_workbench::cli::run(&arguments);
    }
    // Without them the app starts with its own, no worse than new.
    if let Err(error) = app::IDENTITY.take_over_settings() {
        eprintln!("Could not take over earlier settings: {error:#}");
    }
    sensor_workbench::desktop::launch_app(app::app()).map_err(|error| anyhow::anyhow!("{error}"))
}
