//! A panel's axes: their titles, the text and spacing they use, the X ticks
//! chosen to fit their labels, and drawing the frame, ticks, labels and
//! titles around the plotting box.
use super::{
    styled::{opaque, Stroke, TextStyles},
    y_axis_title, DrawnTicks, Geometry, PreparedPlot, XAxis,
};
use crate::render::{
    plot_marks::{block_ticks, category_ticks, format_number, log_ticks, log_value, numeric_ticks},
    plot_text,
    time_ticks::TimeAxis,
};
use crate::table_view::heading;
use crate::{
    plot_style::{unescape, Over, PlotStyle, Rotation},
    plot_view::{BarStatistic, PlotAxes, PlotComponents, PlotType, PlotVisual, ScatterView},
};
use anyhow::{anyhow, Result};
use plotters::{
    coord::Shift,
    prelude::*,
    style::text_anchor::{HPos, Pos, VPos},
};
use std::{cell::RefCell, ops::Range};

/// What the axes and a heatmap's colour bar are titled.
pub struct AxisTitles {
    pub x: String,
    pub y: String,
    pub color_bar: String,
}

/// The axis titles: the style's or the settings' own, else named after the
/// columns plotted. On its side, a bar plot's values are titled along X.
pub fn axis_titles(
    plot: &PreparedPlot,
    components: &PlotComponents,
    axes: &PlotAxes,
    style: &PlotStyle,
    geometry: &Geometry,
    hide_x_labels: bool,
    horizontal: bool,
) -> AxisTitles {
    let single = |fields: &[String], several: &str| match fields {
        // Elapsed time is always in hours.
        [field] if field == crate::model::ELAPSED => format!("{} (h)", heading(field)),
        [field] => heading(field).to_owned(),
        _ => several.to_owned(),
    };
    // Calendar parts are titled by name, such as "Hour of day".
    let calendar = |fields: &[String]| match fields {
        [field] => crate::line_plot::calendar_title(field).map(str::to_owned),
        _ => None,
    };
    let automatic_x = match plot.general.plot_type {
        PlotType::Line => calendar(&plot.general.x).unwrap_or_else(|| {
            let time = plot.series.iter().all(|line| line.time_x);
            single(&plot.general.x, if time { "Datetime" } else { "Value" })
        }),
        PlotType::Scatter if components.scatter_view == ScatterView::Agreement => {
            plot.agreement_labels().0
        }
        PlotType::Scatter => {
            calendar(&plot.general.x).unwrap_or_else(|| single(&plot.general.x, "Value"))
        }
        // Several category columns are titled together, as their names are.
        PlotType::Box | PlotType::Bar => single(
            &plot.general.x,
            &plot
                .general
                .x
                .iter()
                .map(|field| heading(field))
                .collect::<Vec<_>>()
                .join(" · "),
        ),
        PlotType::Heatmap | PlotType::Paired => {
            calendar(&plot.general.x).unwrap_or_else(|| single(&plot.general.x, ""))
        }
        // A histogram's X axis holds the readings.
        PlotType::Histogram => plot.y_label(),
        PlotType::Events => "Minutes from event start".to_owned(),
        PlotType::Map => single(&plot.general.x, "Longitude"),
    };
    // A heatmap's colour bar is titled with what the colours show; a map's
    // with its colour column, or its cells' statistic of it.
    let color_title = if plot.general.plot_type == PlotType::Map {
        let colour = (!plot.general.color.is_empty()).then(|| single(&plot.general.color, ""));
        match (colour, components.map_marks) {
            (None, _) => "Readings".to_owned(),
            (Some(colour), crate::plot_view::MapMarks::Grid)
                if components.cell_statistic != BarStatistic::Count =>
            {
                format!("{} {colour}", components.cell_statistic.label())
            }
            (Some(_), crate::plot_view::MapMarks::Grid) => "Readings".to_owned(),
            (Some(colour), _) => colour,
        }
    } else if components.cell_statistic == BarStatistic::Count {
        "Count".to_owned()
    } else if geometry.single_readings {
        // The statistic of one reading is that reading.
        plot.y_label()
    } else {
        format!("{} {}", components.cell_statistic.label(), plot.y_label())
    };
    let titled = |typed: &str, automatic: String| {
        if typed.trim().is_empty() {
            automatic
        } else {
            unescape(typed.trim())
        }
    };
    let x_label = if hide_x_labels {
        String::new()
    } else {
        titled(
            style.x_axis.title_text.as_deref().unwrap_or(&axes.x_title),
            automatic_x,
        )
    };
    let y_label = y_axis_title(plot, components, axes, style);
    // Titles go with what they name: on its side, a bar plot's values are
    // titled along X and its categories up Y.
    let (x, y) = if horizontal {
        (y_label, x_label)
    } else {
        (x_label, y_label)
    };
    AxisTitles {
        x,
        y,
        color_bar: color_title,
    }
}

/// The fonts and colours of the axes' text, and the axes' spacing, in
/// pixels. Plotters puts tick labels two tick lengths from the axis; below
/// the X tick labels comes the shared date when it is shown, then the axis
/// title, each a small gap apart.
pub struct AxisText {
    /// The Y tick labels; other small text, such as reference labels,
    /// follows them unless styled itself.
    pub tick_font: FontDesc<'static>,
    pub tick_color: RGBAColor,
    pub x_tick_font: FontDesc<'static>,
    pub x_tick_color: RGBAColor,
    /// The Y title; the colour bar's title follows it.
    pub title_font: FontDesc<'static>,
    pub title_color: RGBAColor,
    pub bar_font: FontDesc<'static>,
    pub bar_color: RGBAColor,
    pub bar_title_font: FontDesc<'static>,
    pub bar_title_color: RGBAColor,
    pub reference_font: FontDesc<'static>,
    pub value_font: FontDesc<'static>,
    pub x_title_font: FontDesc<'static>,
    pub x_title_color: RGBAColor,
    /// The shared date under a time axis.
    pub offset_font: FontDesc<'static>,
    pub offset_color: RGBAColor,
    /// X tick labels read upwards.
    pub vertical_x: bool,
    /// The automatic tick length, and each axis's own.
    pub tick_mark: i32,
    pub x_tick_mark: i32,
    pub y_tick_mark: i32,
    /// From each axis to its tick labels.
    pub x_label_distance: i32,
    pub label_distance: i32,
    pub title_gap: i32,
    pub row_gap: i32,
    /// The height of the X tick labels' row, and of the shared date's.
    pub tick_height: i32,
    pub offset_height: i32,
}

impl AxisText {
    pub fn new(
        style: &PlotStyle,
        text_styles: &TextStyles,
        visual: &PlotVisual,
        pixel_scale: f64,
    ) -> Result<Self> {
        let px = |pixels: u32| (f64::from(pixels) * pixel_scale).round() as i32;
        let text_size = |font: &FontDesc, text: &str| plot_text::measure(font, text);
        let color_bar_style = &style.heatmap.color_bar;
        let (tick_font, tick_color) =
            text_styles.resolve(&style.y_axis.labels, visual.tick_label_size)?;
        let (x_tick_font, x_tick_color) =
            text_styles.resolve(&style.x_axis.labels, visual.tick_label_size)?;
        // The Y title; the colour bar's title follows it.
        let (title_font, title_color) =
            text_styles.resolve(&style.y_axis.title, visual.axis_label_size)?;
        // Small text in the plot follows the Y tick labels, and the colour bar's
        // title the Y axis title, unless styled itself.
        let (bar_font, bar_color) = text_styles.resolve(
            &color_bar_style.labels.over(&style.y_axis.labels),
            visual.tick_label_size,
        )?;
        let (bar_title_font, bar_title_color) = text_styles.resolve(
            &color_bar_style.title.over(&style.y_axis.title),
            visual.axis_label_size,
        )?;
        let (reference_font, _) = text_styles.resolve(
            &style.references.labels.over(&style.y_axis.labels),
            visual.tick_label_size,
        )?;
        let (value_font, _) = text_styles.resolve(
            &style.heatmap.values.over(&style.y_axis.labels),
            visual.tick_label_size,
        )?;
        let (x_title_font, x_title_color) =
            text_styles.resolve(&style.x_axis.title, visual.axis_label_size)?;
        let (offset_font, offset_color) =
            text_styles.resolve(&style.date_offset, visual.tick_label_size)?;
        let vertical_x = style.x_axis.rotation == Rotation::Vertical;
        let tick_mark = px(5);
        let x_tick_mark = style.x_axis.tick_length.map_or(tick_mark, px);
        let y_tick_mark = style.y_axis.tick_length.map_or(tick_mark, px);
        // Labels stand as far beyond their ticks as the automatic ticks are long.
        let x_label_distance = x_tick_mark + tick_mark;
        let label_distance = y_tick_mark + tick_mark;
        let title_gap = px(6);
        let row_gap = px(3);
        // Reworded X tick labels of several lines make their row taller.
        let tick_height = style
            .x_axis
            .tick_labels
            .values()
            .filter(|text| text.contains("\\n"))
            .map(|text| text_size(&x_tick_font, &unescape(text.trim())).map(|size| size.1))
            .try_fold(
                text_size(&x_tick_font, "0123456789:-")?.1,
                |tallest, height| height.map(|height| tallest.max(height)),
            )?;
        let offset_height = text_size(&offset_font, "0123456789:-")?.1;
        Ok(Self {
            tick_font,
            tick_color,
            x_tick_font,
            x_tick_color,
            title_font,
            title_color,
            bar_font,
            bar_color,
            bar_title_font,
            bar_title_color,
            reference_font,
            value_font,
            x_title_font,
            x_title_color,
            offset_font,
            offset_color,
            vertical_x,
            tick_mark,
            x_tick_mark,
            y_tick_mark,
            x_label_distance,
            label_distance,
            title_gap,
            row_gap,
            tick_height,
            offset_height,
        })
    }
}

/// The X ticks for `x_axis` over `x_min..x_max`, with their labels, as many
/// as `fits` finds room for, and the date a time axis's labels share:
/// major ticks, minor ticks, labels and the shared date.
pub fn x_ticks(
    x_axis: &XAxis,
    (x_min, x_max): (f64, f64),
    fits: &dyn Fn(&[f64], &[String]) -> bool,
    style: &PlotStyle,
    visual: &PlotVisual,
    axes: &PlotAxes,
    plot_type: PlotType,
) -> (Vec<f64>, Vec<f64>, Vec<String>, Option<String>) {
    let date_format = style.x_axis.date_format.trim();
    let dated = |ticks: &[i64]| -> Vec<String> {
        ticks
            .iter()
            .map(|tick| {
                chrono::DateTime::from_timestamp_millis(*tick)
                    .map(|time| time.naive_utc().format(date_format).to_string())
                    .unwrap_or_default()
            })
            .collect()
    };
    match x_axis {
        // A date format of the style's own labels every tick with it,
        // with no shared date.
        XAxis::Time if !date_format.is_empty() => {
            let (first, last) = (x_min.round() as i64, x_max.round() as i64);
            let axis = TimeAxis::full(first, last, |ticks: &[i64], _: &[String]| {
                let at: Vec<_> = ticks.iter().map(|tick| *tick as f64).collect();
                fits(&at, &dated(ticks))
            });
            let labels = dated(&axis.ticks);
            (
                axis.ticks.iter().map(|tick| *tick as f64).collect(),
                axis.minor.iter().map(|tick| *tick as f64).collect(),
                labels,
                None,
            )
        }
        XAxis::Time => {
            let choose = if visual.concise_dates {
                TimeAxis::new
            } else {
                TimeAxis::full
            };
            let (first, last) = (x_min.round() as i64, x_max.round() as i64);
            let axis = choose(first, last, |ticks: &[i64], labels: &[String]| {
                let ticks: Vec<_> = ticks.iter().map(|tick| *tick as f64).collect();
                fits(&ticks, labels)
            });
            (
                axis.ticks.iter().map(|tick| *tick as f64).collect(),
                axis.minor.iter().map(|tick| *tick as f64).collect(),
                axis.labels,
                axis.offset,
            )
        }
        XAxis::Numeric if axes.x_log => {
            let label = |tick: &f64| style.x_axis.numbers.format(log_value(*tick), format_number);
            let (ticks, minor) = log_ticks(x_min, x_max, |ticks| {
                fits(ticks, &ticks.iter().map(label).collect::<Vec<_>>())
            });
            let labels = ticks.iter().map(label).collect();
            (ticks, minor, labels, None)
        }
        XAxis::Numeric => {
            let format_x = |value: f64| style.x_axis.numbers.format(value, format_number);
            let (ticks, minor, labels) = numeric_ticks(x_min, x_max, format_x, fits);
            (ticks, minor, labels, None)
        }
        XAxis::Named(names) => {
            // Every name that fits: every one, else every second…
            let shown: Vec<_> = names
                .iter()
                .filter(|(value, _)| (x_min..=x_max).contains(value))
                .collect();
            let pick = |step: usize| {
                let picked: Vec<_> = shown.iter().step_by(step).collect();
                (
                    picked.iter().map(|(value, _)| *value).collect::<Vec<_>>(),
                    picked
                        .iter()
                        .map(|(_, name)| (*name).to_owned())
                        .collect::<Vec<_>>(),
                )
            };
            let (ticks, labels) = (1..=shown.len().max(1))
                .map(pick)
                .find(|(ticks, labels)| fits(ticks, labels))
                .unwrap_or_else(|| pick(shown.len().max(1)));
            (ticks, Vec::new(), labels, None)
        }
        XAxis::Categories(names) if plot_type == PlotType::Paired => {
            let (ticks, labels) = block_ticks(names, fits);
            (ticks, Vec::new(), labels, None)
        }
        XAxis::Categories(names) => {
            let (mut ticks, mut labels) = category_ticks(names, fits);
            if plot_type == PlotType::Heatmap {
                // Many heatmap columns, such as days, tick only the
                // labelled ones.
                let kept: Vec<_> = ticks
                    .into_iter()
                    .zip(labels)
                    .filter(|(_, label)| !label.is_empty())
                    .collect();
                (ticks, labels) = kept.into_iter().unzip();
            }
            (ticks, Vec::new(), labels, None)
        }
    }
}

/// What drawing a panel's axes needs, once its plotting box is known.
pub struct AxesDrawing<'a> {
    pub text: &'a AxisText,
    pub style: &'a PlotStyle,
    pub foreground: RGBColor,
    pub pixel_scale: f64,
    /// The plotting box, in pixels on the area.
    pub x_pixels: &'a Range<i32>,
    pub y_pixels: &'a Range<i32>,
    /// From axis units to pixels on the area.
    pub at: &'a dyn Fn(f64, f64) -> (i32, i32),
    /// The X ticks and their labels, in their own wording.
    pub x_ticks: (&'a [f64], &'a [String]),
    pub y_ticks: &'a [f64],
    /// The automatic label of a Y tick.
    pub y_tick_label: &'a dyn Fn(f64) -> String,
    /// The bottom-left corner, in axis units, which places the ticks.
    pub corner: (f64, f64),
    pub hide_x_labels: bool,
    /// Where the Y tick labels drawn are reported, for rewording.
    pub drawn: Option<&'a RefCell<DrawnTicks>>,
    pub shared_date: Option<&'a str>,
    /// The height of the X tick labels' row.
    pub label_row: i32,
    pub titles: (&'a str, &'a str),
    /// Where the X title starts below the box, and the Y title's centre
    /// left of it.
    pub x_title_top: i32,
    pub y_title_left: i32,
}

impl AxesDrawing<'_> {
    /// The frame's top and right edges, the axes along the left and bottom,
    /// their ticks and labels, the shared date and the axis titles.
    pub fn draw<DB: DrawingBackend>(&self, area: &DrawingArea<DB, Shift>) -> Result<()> {
        let &Self {
            text,
            style,
            foreground,
            pixel_scale,
            x_pixels,
            y_pixels,
            at,
            x_ticks: (x_ticks_at, x_tick_labels),
            y_ticks: y_ticks_at,
            y_tick_label,
            corner: (x_min, y_start),
            hide_x_labels,
            drawn,
            shared_date,
            label_row,
            titles: (x_label, y_label),
            x_title_top,
            y_title_left,
        } = self;
        let AxisText {
            tick_font,
            tick_color,
            x_tick_font,
            x_tick_color,
            title_font,
            title_color,
            x_title_font,
            x_title_color,
            offset_font,
            offset_color,
            vertical_x,
            x_tick_mark,
            y_tick_mark,
            x_label_distance,
            label_distance,
            row_gap,
            ..
        } = text;
        let (vertical_x, x_tick_mark, y_tick_mark, x_label_distance, label_distance, row_gap) = (
            *vertical_x,
            *x_tick_mark,
            *y_tick_mark,
            *x_label_distance,
            *label_distance,
            *row_gap,
        );
        let (tick_color, x_tick_color, title_color, x_title_color, offset_color) = (
            *tick_color,
            *x_tick_color,
            *title_color,
            *x_title_color,
            *offset_color,
        );
        let draw_error = |error| anyhow!("{error}");
        let text_size = |font: &FontDesc, text: &str| plot_text::measure(font, text);
        // The frame's top and right edges, and the axes along the
        // left and bottom, just outside the plotting area as Plotters
        // draws them, so all four sides line up.
        let automatic = Stroke::new(opaque(foreground), 1.0);
        let frame = automatic.styled(&[&style.canvas.frame]);
        let x_line = automatic.styled(&[&style.x_axis.line, &style.canvas.frame]);
        let y_line = automatic.styled(&[&style.y_axis.line, &style.canvas.frame]);
        let x_tick =
            automatic.styled(&[&style.x_axis.ticks, &style.x_axis.line, &style.canvas.frame]);
        let y_tick =
            automatic.styled(&[&style.y_axis.ticks, &style.y_axis.line, &style.canvas.frame]);
        let (left, right, top, bottom) = (
            x_pixels.start - 1,
            x_pixels.end,
            y_pixels.start - 1,
            y_pixels.end,
        );
        frame.draw(
            area,
            &[(left, top), (right, top), (right, bottom)],
            pixel_scale,
        )?;
        // The Y axis stops just short of the corner, as Plotters drew it.
        x_line.draw(
            area,
            &[(x_pixels.start, bottom), (right, bottom)],
            pixel_scale,
        )?;
        y_line.draw(
            area,
            &[(left, y_pixels.start), (left, bottom - 1)],
            pixel_scale,
        )?;
        let x_text = TextStyle::from(x_tick_font.clone())
            .color(&x_tick_color)
            .pos(Pos::new(HPos::Center, VPos::Top));
        let upright_font = x_tick_font.clone().transform(FontTransform::Rotate270);
        let upright = TextStyle::from(upright_font)
            .color(&x_tick_color)
            .pos(Pos::new(HPos::Center, VPos::Center));
        for (tick, label) in x_ticks_at.iter().zip(x_tick_labels) {
            let x = at(*tick, y_start).0;
            if !(x_pixels.start..=x_pixels.end).contains(&x) {
                continue;
            }
            if x_tick_mark > 0 {
                x_tick.draw(area, &[(x, bottom), (x, bottom + x_tick_mark)], pixel_scale)?;
            }
            if hide_x_labels || label.is_empty() {
                continue;
            }
            if vertical_x {
                // Reading upwards, its end just below the tick.
                let (width, _) = text_size(x_tick_font, label)?;
                let at = (x, bottom + x_label_distance + width / 2);
                plot_text::draw(area, label, &upright, at).map_err(draw_error)?;
            } else {
                let at = (x, bottom + x_label_distance);
                plot_text::draw(area, label, &x_text, at).map_err(draw_error)?;
            }
        }
        let y_text = TextStyle::from(tick_font.clone())
            .color(&tick_color)
            .pos(Pos::new(HPos::Right, VPos::Center));
        for value in y_ticks_at {
            let y = at(x_min, *value).1;
            if !(y_pixels.start..=y_pixels.end).contains(&y) {
                continue;
            }
            if y_tick_mark > 0 {
                y_tick.draw(area, &[(left - y_tick_mark, y), (left, y)], pixel_scale)?;
            }
            let label = y_tick_label(*value);
            if let Some(drawn) = drawn {
                DrawnTicks::add(&mut drawn.borrow_mut().y, &label);
            }
            let label = style.y_axis.tick_label(&label);
            let at = (x_pixels.start - label_distance, y);
            plot_text::draw(area, &label, &y_text, at).map_err(draw_error)?;
        }
        if let Some(shared_date) = shared_date {
            // The shared date, under the right end of the tick labels.
            let text = TextStyle::from(offset_font.clone())
                .color(&offset_color)
                .pos(Pos::new(HPos::Right, VPos::Top));
            let top = y_pixels.end + x_label_distance + label_row + row_gap;
            area.draw_text(shared_date, &text, (x_pixels.end, top))
                .map_err(draw_error)?;
        }
        // Axis titles sit just beyond the tick labels, centred on the box.
        let x_title = TextStyle::from(x_title_font.clone())
            .color(&x_title_color)
            .pos(Pos::new(HPos::Center, VPos::Top));
        if !x_label.is_empty() {
            plot_text::draw(
                area,
                x_label,
                &x_title,
                (
                    (x_pixels.start + x_pixels.end) / 2,
                    y_pixels.end + x_title_top,
                ),
            )
            .map_err(draw_error)?;
        }
        let y_title = TextStyle::from(title_font.clone().transform(FontTransform::Rotate270))
            .color(&title_color)
            .pos(Pos::new(HPos::Center, VPos::Center));
        plot_text::draw(
            area,
            y_label,
            &y_title,
            (y_title_left, (y_pixels.start + y_pixels.end) / 2),
        )
        .map_err(draw_error)?;
        Ok(())
    }
}
