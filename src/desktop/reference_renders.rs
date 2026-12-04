//! The library's reference renders, for the app's tests, which draw into
//! egui images.
use anyhow::Result;
use eframe::egui;
pub(super) use sensor_workbench::render::reference_renders::check_png_file;
use sensor_workbench::render::{reference_renders, Bitmap, Rgb};

/// Compares a rendered image with the reference named `name`.
pub(super) fn check_image(name: &str, image: &egui::ColorImage) -> Result<()> {
    let bitmap = Bitmap {
        size: image.size,
        pixels: image
            .pixels
            .iter()
            .map(|p| Rgb::from_rgb(p.r(), p.g(), p.b()))
            .collect(),
    };
    reference_renders::check_image(name, &bitmap)
}
