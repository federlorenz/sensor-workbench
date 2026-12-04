//! A heatmap's colour bar, as Matplotlib draws one: the scale from low
//! (bottom) to high, framed, with ticks and labels on its right and its title
//! beyond them.
use super::styled::{opaque, Stroke};
use anyhow::{anyhow, Result};
use plotters::{
    coord::Shift,
    prelude::*,
    style::text_anchor::{HPos, Pos, VPos},
};
use sensor_workbench::{colormap::Colormap, plot_style::LineLook};

pub(super) struct ColorBar<'a> {
    pub ticks: &'a [f64],
    pub labels: &'a [String],
    /// The values at the bottom and the top.
    pub range: (f64, f64),
    pub colormap: Colormap,
    /// The frame's look; the default draws a hairline.
    pub frame: &'a LineLook,
    pub foreground: RGBColor,
    /// A hairline's width, in pixels.
    pub hairline: u32,
    pub pixel_scale: f64,
    /// A tick's length, in pixels.
    pub tick_mark: i32,
    pub labels_look: (&'a FontDesc<'a>, RGBAColor),
    pub title: &'a str,
    pub title_look: (&'a FontDesc<'a>, RGBAColor),
    /// The gap between the labels and the title, in pixels.
    pub title_gap: i32,
}

impl ColorBar<'_> {
    /// Draws the bar with its left edge at `left`, spanning `top` to
    /// `bottom`.
    pub fn draw<DB: DrawingBackend>(
        &self,
        area: &DrawingArea<DB, Shift>,
        left: i32,
        (top, bottom): (i32, i32),
    ) -> Result<()> {
        let &Self {
            ticks,
            labels,
            range: (low, high),
            colormap,
            frame,
            foreground,
            hairline,
            pixel_scale,
            tick_mark,
            labels_look: (bar_font, bar_color),
            title: color_title,
            title_look: (bar_title_font, bar_title_color),
            title_gap,
        } = self;
        let draw_error = |error| anyhow!("{error}");
        let px = |pixels: u32| (f64::from(pixels) * pixel_scale).round() as i32;
        let right = left + px(15);
        let span = f64::from((bottom - top).max(1));
        for row in top..bottom {
            let t = 1.0 - (f64::from(row - top) + 0.5) / span;
            let [r, g, b] = colormap.color(t);
            area.draw(&Rectangle::new(
                [(left, row), (right, row + 1)],
                RGBColor(r, g, b).filled(),
            ))
            .map_err(draw_error)?;
        }
        // The frame and its ticks.
        let bar_frame = (*frame != LineLook::default())
            .then(|| Stroke::new(opaque(foreground), 1.0).styled(&[frame]));
        match bar_frame {
            Some(frame) => frame.draw_box(area, ((left, top), (right, bottom)), pixel_scale)?,
            None => area
                .draw(&Rectangle::new(
                    [(left, top), (right, bottom)],
                    foreground.stroke_width(hairline),
                ))
                .map_err(draw_error)?,
        }
        let label_style = TextStyle::from(bar_font.clone())
            .color(&bar_color)
            .pos(Pos::new(HPos::Left, VPos::Center));
        let mut widest = 0;
        for (tick, label) in ticks.iter().zip(labels) {
            let y = bottom - ((tick - low) / (high - low) * span).round() as i32;
            match bar_frame {
                Some(frame) => {
                    frame.draw(area, &[(right, y), (right + tick_mark, y)], pixel_scale)?
                }
                None => area
                    .draw(&PathElement::new(
                        [(right, y), (right + tick_mark, y)],
                        foreground.stroke_width(hairline),
                    ))
                    .map_err(draw_error)?,
            }
            area.draw_text(label, &label_style, (right + tick_mark + px(3), y))
                .map_err(draw_error)?;
            widest = widest.max(crate::desktop::plot_text::measure(bar_font, label)?.0);
        }
        let title_height = crate::desktop::plot_text::measure(bar_title_font, color_title)?.1;
        let title = TextStyle::from(bar_title_font.clone().transform(FontTransform::Rotate270))
            .color(&bar_title_color)
            .pos(Pos::new(HPos::Center, VPos::Center));
        area.draw_text(
            color_title,
            &title,
            (
                right + tick_mark + px(3) + widest + title_gap + title_height / 2,
                (top + bottom) / 2,
            ),
        )
        .map_err(draw_error)?;
        Ok(())
    }
}
