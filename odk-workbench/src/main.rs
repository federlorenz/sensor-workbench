//! ODK Workbench: Sensor Workbench's tables and plots, with ODK's forms and
//! submissions.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;

fn main() -> eframe::Result {
    sensor_workbench::desktop::launch_app(app::app())
}
