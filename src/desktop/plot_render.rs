//! The library's renderer, as the app uses it: everything it offers, with
//! plots drawn into the images egui shows.
pub(super) use crate::render::*;
use anyhow::Result;
use eframe::egui;

/// Draw the figure into an image at `dpi`, as the library's `render_bitmap`
/// does.
pub(super) fn render_bitmap(figure: &impl Drawable, dpi: f64) -> Result<egui::ColorImage> {
    let bitmap = crate::render::render_bitmap(figure, dpi)?;
    Ok(egui::ColorImage::from_rgb(bitmap.size, &bitmap.rgb()))
}
