//! Drawing a combined figure: each part's plot in its own cell of a grid,
//! with the figure's size, font, background and legend.
use super::{
    draw_plot, format_number, legend_entries, legend_series, on_scales, panel_ranges, plot_legend,
    plot_panels, plot_text, scaled_references, series_marks,
    styled::{self, faded, opaque, Stroke, Swatch, TextStyles},
    Drawable, Figure, LayoutSpace, LegendKey, LegendLayout, PanelLayout, PlotBox, PreparedPlot,
    XAxis, PALETTE,
};
use crate::{
    combined::{
        overlay_plan, part_letter, FigureMode, FigureSettings, PartAxes, PartLabels, PartX,
        MAX_COLUMNS,
    },
    dataset::Value,
    plot_style::{unescape, Over, Palette, PlotStyle, SeriesStyle},
    plot_view::{LegendPosition, MapMarks, PlotLegend, PlotSettings, PlotType, PlotVisual},
};
use anyhow::{anyhow, Result};
use plotters::coord::{ranged1d::Ranged, types::RangedCoordf64};
use plotters::{
    coord::Shift,
    prelude::*,
    style::text_anchor::{HPos, Pos, VPos},
};
use std::{collections::BTreeMap, sync::Arc};

/// A part's prepared plot, with the plot settings it was prepared from.
pub struct PreparedPart {
    pub plot: Arc<PreparedPlot>,
    pub settings: PlotSettings,
    /// The unit of each X column, where the schema gives one.
    pub x_units: Vec<Option<String>>,
}

/// A part's prepared plot, or why it has none.
pub type PartCellResult = std::result::Result<Arc<PreparedPart>, String>;

/// A view's plot prepared from its data: its table from its steps, then its
/// series. `None` when there is nothing to plot.
pub fn prepare_view_plot(
    workspace: &std::path::Path,
    revision: &crate::model::Revision,
    table: &crate::table_view::TableSettings,
    settings: &PlotSettings,
) -> Result<Option<PreparedPlot>> {
    let series = crate::line_plot::prepare_plot(workspace, revision, table, settings)?;
    if series.is_empty() {
        return Ok(None);
    }
    let y_units = settings
        .general
        .y
        .iter()
        .map(|field| crate::line_plot::column_unit(revision, table, field))
        .collect();
    Ok(Some(PreparedPlot::new(
        series,
        settings.general.clone(),
        y_units,
    )))
}

/// Prepare a figure part's plot from its view, with `plot` preparing or
/// reusing its series: the app shares them with view tabs and other figures.
pub fn prepare_part_with(
    revision: &crate::model::Revision,
    part: &crate::combined::FigurePart,
    plot: impl FnOnce(
        &crate::table_view::TableSettings,
        &PlotSettings,
    ) -> Result<Option<Arc<PreparedPlot>>>,
) -> PartCellResult {
    let prepare = || -> Result<Option<Arc<PreparedPart>>> {
        let history = part.history()?;
        let table = history.settings()?;
        let settings = history.plot_settings();
        let general = &settings.general;
        if general.x.is_empty() || general.y.is_empty() {
            anyhow::bail!("“{}” has no plot yet.", part.title);
        }
        let Some(plot) = plot(&table, &settings)? else {
            return Ok(None);
        };
        let x_units = general
            .x
            .iter()
            .map(|field| crate::line_plot::column_unit(revision, &table, field))
            .collect();
        Ok(Some(Arc::new(PreparedPart {
            x_units,
            plot,
            settings,
        })))
    };
    match prepare() {
        Ok(Some(part)) => Ok(part),
        Ok(None) => Err(format!("No data to plot for “{}”", part.title)),
        Err(error) => Err(format!("{error:#}")),
    }
}

/// Prepare a figure part's plot from its view.
pub fn prepare_part(
    workspace: &std::path::Path,
    revision: &crate::model::Revision,
    part: &crate::combined::FigurePart,
) -> PartCellResult {
    prepare_part_with(revision, part, |table, settings| {
        Ok(prepare_view_plot(workspace, revision, table, settings)?.map(Arc::new))
    })
}

/// What a figure cell shows.
#[derive(Clone)]
pub enum PartCell {
    Blank,
    Ready(Arc<PreparedPart>),
    /// A part that could not be prepared, and why.
    Problem(String),
}

/// A figure ready to draw: its settings, and a cell for each of its cells.
pub struct CombinedFigure<'a> {
    pub settings: &'a FigureSettings,
    pub cells: &'a [PartCell],
    /// Where to report the room the grid was laid out in, so the sidebar's
    /// sketch can lay it out as the drawing does.
    pub space: Option<&'a std::cell::Cell<Option<LayoutSpace>>>,
    /// Where to report the plots drawn as a message instead, such as an
    /// overlay that cannot share axes: a figure with any is not exported.
    pub problems: Option<&'a std::cell::RefCell<Vec<String>>>,
}

impl CombinedFigure<'_> {
    fn report(&self, problem: String) {
        if let Some(problems) = self.problems {
            problems.borrow_mut().push(problem);
        }
    }
}

impl Drawable for CombinedFigure<'_> {
    fn visual(&self) -> &PlotVisual {
        &self.settings.visual
    }

    fn draw_onto<DB: DrawingBackend>(
        &self,
        area: &DrawingArea<DB, Shift>,
        pixel_scale: f64,
    ) -> Result<()> {
        if let Some(problems) = self.problems {
            problems.borrow_mut().clear();
        }
        draw_combined(area, self, pixel_scale)?;
        area.present().map_err(|error| anyhow!("{error}"))
    }

    fn check(&self) -> Result<()> {
        match self.problems.map(|problems| problems.borrow().join(" ")) {
            Some(problems) if !problems.is_empty() => {
                anyhow::bail!("The figure was not exported. {problems}")
            }
            _ => Ok(()),
        }
    }
}

/// Where each cell sits: its row, first column and the columns it spans,
/// filling rows left to right. A part too wide for what is left of a row
/// starts the next. Returns the places and the number of rows.
pub fn place(spans: &[u32], columns: u32) -> (Vec<(u32, u32, u32)>, u32) {
    let columns = columns.max(1);
    let (mut row, mut column) = (0, 0);
    let mut places = Vec::with_capacity(spans.len());
    for &span in spans {
        let span = span.clamp(1, columns);
        if column + span > columns {
            row += 1;
            column = 0;
        }
        places.push((row, column, span));
        column += span;
    }
    let rows = if spans.is_empty() {
        0
    } else if column == 0 {
        row
    } else {
        row + 1
    };
    (places, rows)
}

/// The columns that fit the cells best: cells closest to Matplotlib's 4:3,
/// among those at least `minimum` in size. None when no number fits.
pub fn automatic_columns(
    spans: &[u32],
    (width, height): (i32, i32),
    minimum: (i32, i32),
) -> Option<u32> {
    let total: u32 = spans.iter().map(|span| span.max(&1)).sum();
    (1..=total.clamp(1, MAX_COLUMNS))
        .filter_map(|columns| {
            let rows = place(spans, columns).1.max(1);
            let cell = (width / columns as i32, height / rows as i32);
            (cell.0 >= minimum.0 && cell.1 >= minimum.1)
                .then(|| (((cell.0 * 3) - (cell.1 * 4)).abs(), columns))
        })
        .min()
        .map(|(_, columns)| columns)
}

/// What a prepared part's axes are, to check whether parts can overlay:
/// its X, and each Y column with its unit.
pub fn part_axes(part: &PreparedPart, title: &str) -> PartAxes {
    let general = &part.settings.general;
    let x = if general.plot_type == PlotType::Bar {
        PartX::Categories(general.x.first().cloned().unwrap_or_default())
    } else if general.plot_type == PlotType::Events {
        // Events run over the minutes from their start, not over time.
        PartX::Numbers(vec![("Minutes from event start".to_owned(), None)])
    } else if part.plot.time_x() {
        PartX::Time
    } else {
        PartX::Numbers(
            general
                .x
                .iter()
                .cloned()
                .zip(part.x_units.iter().cloned().chain(std::iter::repeat(None)))
                .collect(),
        )
    };
    PartAxes {
        title: title.to_owned(),
        plot_type: general.plot_type,
        x,
        y: general
            .y
            .iter()
            .cloned()
            .zip(
                part.plot
                    .y_units
                    .iter()
                    .cloned()
                    .chain(std::iter::repeat(None)),
            )
            .collect(),
    }
}

type Extent = ((f64, f64), (f64, f64));

/// A part's X and Y ranges over all its panels, as it would draw them, and
/// how its X axis runs.
fn part_extent(part: &PreparedPart) -> Result<(Extent, XAxis)> {
    let settings = &part.settings;
    let panel_variables: Vec<String> = settings.panel_variables().cloned().collect();
    let panels = plot_panels(&part.plot, &panel_variables);
    let (logged, axes) = on_scales(&part.plot, &settings.axes, &settings.components)?;
    let plot = logged.as_deref().unwrap_or(&part.plot);
    let geometry = plot.geometry(&settings.components, &panels, &panel_variables, axes.y_log)?;
    let plot_type = settings.general.plot_type;
    let references = settings
        .references
        .resolve(plot_type, matches!(geometry.x_axis, XAxis::Time))
        .and_then(|references| scaled_references(references, &axes))
        .map_err(|error| anyhow!("{error}"))?;
    let ranges = panel_ranges(plot_type, &geometry, &panels, &axes, &references)?;
    let union = |pick: fn(&Extent) -> (f64, f64)| {
        ranges
            .iter()
            .map(pick)
            .fold((f64::INFINITY, f64::NEG_INFINITY), |a, b| {
                (a.0.min(b.0), a.1.max(b.1))
            })
    };
    Ok((
        (union(|range| range.0), union(|range| range.1)),
        geometry.x_axis.clone(),
    ))
}

/// Colours for each part's series. A group keeps one colour across parts,
/// such as room-1 in a line plot and in a histogram; a part's series without
/// groups get colours of their own. Overlaid, every part's series gets its
/// own colour, as they share one set of axes.
pub fn figure_colors(parts: &[&PreparedPart], overlay: bool) -> Vec<Vec<RGBColor>> {
    #[derive(PartialEq, Eq, PartialOrd, Ord)]
    enum Key {
        Groups(Vec<(String, Value)>),
        Own(usize, String),
    }
    let mut assigned: BTreeMap<Key, RGBColor> = BTreeMap::new();
    let mut next = 0usize;
    let mut color = |key: Key| {
        *assigned.entry(key).or_insert_with(|| {
            let [r, g, b] = PALETTE[next % PALETTE.len()];
            next += 1;
            RGBColor(r, g, b)
        })
    };
    parts
        .iter()
        .enumerate()
        .map(|(index, part)| {
            let panel_variables: Vec<String> = part.settings.panel_variables().cloned().collect();
            part.plot
                .series
                .iter()
                .map(|line| {
                    let identity = line.identity.without(&panel_variables);
                    let groups = identity.groups().to_vec();
                    color(if groups.is_empty() || overlay {
                        Key::Own(index, line.label.clone())
                    } else {
                        Key::Groups(groups)
                    })
                })
                .collect()
        })
        .collect()
}

fn legend_key(settings: &PlotSettings) -> LegendKey {
    match settings.general.plot_type {
        PlotType::Line | PlotType::Paired | PlotType::Events => LegendKey::Line,
        PlotType::Histogram if settings.components.histogram_view.is_curve() => LegendKey::Line,
        PlotType::Scatter => LegendKey::Marker,
        PlotType::Map if settings.components.map_marks == MapMarks::Tracks => LegendKey::Line,
        PlotType::Map => LegendKey::Marker,
        _ => LegendKey::Patch,
    }
}

/// Whether a part shows a colour bar in place of legend entries: a heatmap,
/// or a map coloured by value or in grid cells.
fn colored_by_value(settings: &PlotSettings) -> bool {
    match settings.general.plot_type {
        PlotType::Heatmap => true,
        PlotType::Map => {
            !settings.general.color.is_empty() || settings.components.map_marks == MapMarks::Grid
        }
        _ => false,
    }
}

/// The figure legend's entries: each group once, in part order. Overlaid,
/// entries are named by their part's title, as several parts may show the
/// same groups.
fn figure_entries(
    parts: &[&PreparedPart],
    colors: &[Vec<RGBColor>],
    titles: Option<&[String]>,
    foreground: RGBColor,
    figure_series: &SeriesStyle,
) -> Vec<(String, Swatch, LegendKey)> {
    let mut entries: Vec<(String, Swatch, LegendKey)> = Vec::new();
    for (index, (part, colors)) in parts.iter().zip(colors).enumerate() {
        // A heatmap shows its colour bar, not legend entries.
        if colored_by_value(&part.settings) {
            continue;
        }
        let panel_variables: Vec<String> = part.settings.panel_variables().cloned().collect();
        let key = legend_key(&part.settings);
        let series = &figure_series.over(&part.settings.style.series);
        let marks = series_marks(&part.plot, colors, &panel_variables, series);
        let own = legend_entries(
            &part.plot,
            &marks,
            &panel_variables,
            0..part.plot.series.len(),
            series,
        );
        let outline = (key == LegendKey::Patch && series.outline != Default::default())
            .then(|| Stroke::new(opaque(foreground), 1.0).styled(&[&series.outline]));
        let single = own.len() == 1;
        for mark in own {
            let label = match titles.and_then(|titles| titles.get(index)) {
                Some(title) if single && !title.is_empty() => title.clone(),
                Some(title) if !title.is_empty() => format!("{title} · {}", mark.label),
                _ => mark.label.clone(),
            };
            let swatch = mark.swatch(outline);
            if !entries
                .iter()
                .any(|(known, known_swatch, _)| *known == label && *known_swatch == swatch)
            {
                entries.push((label, swatch, key));
            }
        }
    }
    entries
}

fn draw_combined<DB: DrawingBackend>(
    area: &DrawingArea<DB, Shift>,
    figure: &CombinedFigure<'_>,
    pixel_scale: f64,
) -> Result<()> {
    let settings = figure.settings;
    let visual = &settings.visual;
    let style = &settings.style;
    let draw_error = |error| anyhow!("{error}");
    let (background, foreground) = figure_colours(settings);
    area.fill(&background).map_err(draw_error)?;
    let px = |pixels: u32| (f64::from(pixels) * pixel_scale).round() as i32;
    let text_styles = figure_text(settings, pixel_scale);
    let (message_font, message_color) =
        text_styles.resolve(&Default::default(), visual.tick_label_size)?;
    // The figure's title takes a row above the rest.
    let titled_area;
    let title = unescape(style.title.text.trim());
    let area = match title.as_str() {
        "" => area,
        title => {
            let (font, color) =
                text_styles.resolve(&style.title.look, visual.axis_label_size + 3)?;
            let (_, height) = plot_text::measure(&font, title)?;
            let pad = px(8);
            let (width, _) = area.dim_in_pixel();
            let text = TextStyle::from(font)
                .color(&color)
                .pos(Pos::new(HPos::Center, VPos::Top));
            plot_text::draw(area, title, &text, (width as i32 / 2, pad)).map_err(draw_error)?;
            titled_area = area.clone().margin(pad + height + pad / 2, 0, 0, 0);
            &titled_area
        }
    };
    let (width, height) = area.dim_in_pixel();
    let (width, height) = (width as i32, height as i32);

    let ready: Vec<&PreparedPart> = figure
        .cells
        .iter()
        .filter_map(|cell| match cell {
            PartCell::Ready(part) => Some(&**part),
            _ => None,
        })
        .collect();
    let overlay = settings.options.mode == FigureMode::Overlay;
    let colors = figure_colors(&ready, overlay);
    let titles: Vec<String> = figure
        .cells
        .iter()
        .zip(&settings.parts.cells)
        .filter_map(|(cell, part)| match (cell, part) {
            // A part's title names its legend entries on one line.
            (PartCell::Ready(_), Some(part)) => {
                Some(plot_text::one_line(&unescape(part.title.trim())))
            }
            _ => None,
        })
        .collect();

    // One legend for the figure, unless each part draws its own.
    let mut chart = (0, 0, width, height);
    let (legend_font, _) = text_styles.resolve(&style.legend.entries, visual.legend_size)?;
    let legend_fill = style.legend.fill.map_or(opaque(background), styled::rgba);
    let legend_settings = &settings.legend.legend;
    let entries = figure_entries(
        &ready,
        &colors,
        overlay.then_some(titles.as_slice()),
        foreground,
        &style.series,
    );
    // An overlay has one set of axes, so one legend: the figure's.
    if !settings.legend.per_part || overlay {
        use LegendPosition::*;
        let side = matches!(legend_settings.position, Left | Right);
        let bounds = if side {
            (width / 3, height - 2 * px(10))
        } else {
            (width - 2 * px(10), height / 3)
        };
        let outside = PlotLegend {
            inside: false,
            ..legend_settings.clone()
        };
        if let Some(legend) = LegendLayout::new(
            entries.iter().map(|(label, _, _)| label.clone()),
            &outside,
            &legend_font,
            bounds,
            (
                pixel_scale,
                style.legend.entries.size.unwrap_or(visual.legend_size),
            ),
            false,
            style.legend.key_length,
        )? {
            let (w, h) = legend.size();
            let edge = px(6);
            let reserved = match legend_settings.position {
                Left => {
                    chart = (edge + w + edge, 0, width - edge - w - edge, height);
                    (edge, 0, w, height)
                }
                Right => {
                    chart.2 = width - w - 2 * edge;
                    (width - w - edge, 0, w, height)
                }
                Top | TopLeft | TopRight => {
                    chart = (0, edge + h + edge, width, height - edge - h - edge);
                    (edge, edge, width - 2 * edge, h)
                }
                Bottom | BottomLeft | BottomRight => {
                    chart.3 = height - h - 2 * edge;
                    (edge, height - h - edge, width - 2 * edge, h)
                }
            };
            let position = plot_legend::align(legend_settings.position, reserved, (w, h));
            legend.draw(
                area,
                position,
                &legend_font,
                plot_legend::LegendLook {
                    fill: legend_fill,
                    border: Stroke::new(faded(opaque(foreground), 0.3), 1.0)
                        .styled(&[&style.legend.border]),
                    text: styled::legend_text(style, legend_fill),
                    pixel_scale,
                },
                entries.iter().map(|(_, swatch, key)| (*swatch, *key)),
            )?;
        }
    }

    if overlay {
        let chart_area = area.clone().shrink((chart.0, chart.1), (chart.2, chart.3));
        let problems: Vec<&str> = figure
            .cells
            .iter()
            .filter_map(|cell| match cell {
                PartCell::Problem(message) => Some(message.as_str()),
                _ => None,
            })
            .collect();
        let outcome = if problems.is_empty() {
            draw_overlay(&chart_area, settings, &ready, &titles, &colors, pixel_scale)
        } else {
            Err(anyhow!("{}", problems.join(" ")))
        };
        if let Err(error) = outcome {
            figure.report(format!("{error:#}"));
            chart_area.fill(&background).map_err(draw_error)?;
            let style = TextStyle::from(message_font.clone())
                .color(&message_color)
                .pos(Pos::new(HPos::Center, VPos::Center));
            let (w, h) = chart_area.dim_in_pixel();
            chart_area
                .draw_text(&format!("{error:#}"), &style, (w as i32 / 2, h as i32 / 2))
                .map_err(draw_error)?;
        }
        return Ok(());
    }

    // The grid.
    let spans: Vec<u32> = settings
        .parts
        .cells
        .iter()
        .map(|cell| cell.as_ref().map_or(1, |part| part.span))
        .collect();
    let minimum = (px(150), px(120));
    if let Some(report) = figure.space {
        report.set(Some(LayoutSpace {
            size: (chart.2, chart.3),
            minimum,
        }));
    }
    let columns = match settings.parts.columns {
        Some(columns) => columns,
        None => automatic_columns(&spans, (chart.2, chart.3), minimum).ok_or_else(|| {
            anyhow!("Increase the canvas width or height to fit all the figure's plots")
        })?,
    };
    // No empty columns: more than the cells fill gives one column each.
    let columns = columns.clamp(1, spans.iter().sum::<u32>().max(1));
    let (places, rows) = place(&spans, columns);
    let cell_width = chart.2 / columns as i32;
    // Rows share the height in proportion to their heights, equal unless set.
    let tops = row_tops(&settings.parts.row_heights, rows, chart.3);
    let row_top = |row: u32| chart.1 + tops[row as usize];
    let row_height = |row: u32| tops[row as usize + 1] - tops[row as usize];
    anyhow::ensure!(
        cell_width >= minimum.0 / 2 && (0..rows).all(|row| row_height(row) >= minimum.1 / 2),
        "Increase the canvas width or height, or use fewer columns or more even row heights, \
         to fit all the figure's plots"
    );
    let (label_font, label_color) =
        text_styles.resolve(&style.part_labels, visual.axis_label_size)?;
    let label_style = TextStyle::from(label_font.clone())
        .color(&label_color)
        .pos(Pos::new(HPos::Left, VPos::Top));
    let label_height = if settings.options.labels == PartLabels::None {
        0
    } else {
        label_font
            .box_size("(a)")
            .map_err(|error| anyhow!("Could not measure the figure's labels. {error:?}"))?
            .1 as i32
            + px(6)
    };
    // A shared time range for the grid's time series, with dates only at the
    // bottom of each column.
    let time_extents: Vec<Option<(f64, f64)>> = figure
        .cells
        .iter()
        .map(|cell| match cell {
            PartCell::Ready(part) if settings.options.share_x => part_extent(part)
                .ok()
                .filter(|(_, axis)| matches!(axis, XAxis::Time))
                .map(|(extent, _)| extent.0),
            _ => None,
        })
        .collect();
    let shared_x = time_extents
        .iter()
        .flatten()
        .copied()
        .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)));
    let timed: Vec<bool> = time_extents.iter().map(Option::is_some).collect();
    let below = |index: usize| covered_below(&places, &timed, index);
    let inner_area = |row: u32, column: u32, span: u32| {
        let (x, y) = (chart.0 + column as i32 * cell_width, row_top(row));
        area.clone().shrink(
            (x, y + label_height),
            (
                cell_width * span as i32,
                (row_height(row) - label_height).max(1),
            ),
        )
    };
    let hidden = PlotLegend {
        show: false,
        ..PlotLegend::default()
    };
    let color_index = |part: &PreparedPart| {
        ready
            .iter()
            .position(|other| std::ptr::eq(*other, part))
            .unwrap_or(0)
    };
    let panel_variables: Vec<Vec<String>> = figure
        .cells
        .iter()
        .map(|cell| match cell {
            PartCell::Ready(part) => part.settings.panel_variables().cloned().collect(),
            _ => Vec::new(),
        })
        .collect();
    // Draw (or measure) a part in its cell, with its plotting box moved in
    // by `margins` at the left and right.
    let draw_part = |cell_index: usize, part: &PreparedPart, margins: (i32, i32), measure: bool| {
        let (row, column, span) = places[cell_index];
        let time = time_extents[cell_index].is_some();
        let heatmap = colored_by_value(&part.settings);
        let legend = if settings.legend.per_part || heatmap {
            &part.settings.legend
        } else {
            &hidden
        };
        let style = part_style(&settings.style, &part.settings.style);
        draw_plot(
            &inner_area(row, column, span),
            &Figure {
                plot: &part.plot,
                legend,
                visual,
                canvas: &settings.canvas,
                style: &style,
                panel_variables: &panel_variables[cell_index],
                panel_layout: PanelLayout {
                    columns: part.settings.panel.columns,
                    order: &part.settings.panel.order,
                    shared_x: shared_x.filter(|_| time),
                    hide_x_labels: time && below(cell_index),
                    measure_only: measure,
                    left_margin: margins.0,
                    right_margin: margins.1,
                    ..PanelLayout::default()
                },
                colors: &colors[color_index(part)],
                components: &part.settings.components,
                axes: &part.settings.axes,
                references: &part.settings.references,
            },
            pixel_scale,
        )
    };
    // Time series on a shared axis line up at both ends: measured with the
    // legends they draw, each plotting box is moved in to where the others
    // in its columns start and end. Plots of several panels keep their own.
    let mut margins = vec![(0, 0); figure.cells.len()];
    if shared_x.is_some() {
        let boxes: Vec<Option<PlotBox>> = figure
            .cells
            .iter()
            .enumerate()
            .map(|(cell_index, cell)| match cell {
                PartCell::Ready(part)
                    if time_extents[cell_index].is_some()
                        && panel_variables[cell_index].is_empty() =>
                {
                    draw_part(cell_index, part, (0, 0), true).ok().flatten()
                }
                _ => None,
            })
            .collect();
        for (cell_index, drawn) in boxes.iter().enumerate() {
            let Some(drawn) = drawn else {
                continue;
            };
            let (_, column, span) = places[cell_index];
            let same: Vec<&PlotBox> = boxes
                .iter()
                .zip(&places)
                .filter(|(_, place)| place.1 == column && place.2 == span)
                .filter_map(|(other, _)| other.as_ref())
                .collect();
            let start = same
                .iter()
                .map(|other| other.x.start)
                .max()
                .unwrap_or(drawn.x.start);
            let end = same
                .iter()
                .map(|other| other.x.end)
                .min()
                .unwrap_or(drawn.x.end);
            margins[cell_index] = (start - drawn.x.start, drawn.x.end - end);
        }
    }
    let mut part_index = 0;
    for (cell_index, (cell, &(row, column, _))) in figure.cells.iter().zip(&places).enumerate() {
        let (x, y) = (chart.0 + column as i32 * cell_width, row_top(row));
        let letter_index = match cell {
            PartCell::Blank => continue,
            _ => {
                part_index += 1;
                part_index - 1
            }
        };
        if label_height > 0 {
            let title = settings
                .parts
                .parts()
                .nth(letter_index)
                .map_or(String::new(), |part| {
                    plot_text::one_line(&unescape(part.title.trim()))
                });
            let text = match settings.options.labels {
                PartLabels::LettersAndTitles if !title.is_empty() => {
                    format!("({}) {title}", part_letter(letter_index))
                }
                _ => format!("({})", part_letter(letter_index)),
            };
            area.draw_text(&text, &label_style, (x + px(6), y + px(4)))
                .map_err(draw_error)?;
        }
        let message = match cell {
            PartCell::Blank => continue,
            PartCell::Problem(message) => Some(message.clone()),
            PartCell::Ready(part) => draw_part(cell_index, part, margins[cell_index], false)
                .err()
                .map(|error| format!("{error:#}")),
        };
        if let Some(message) = message {
            let title = settings
                .parts
                .parts()
                .nth(letter_index)
                .map_or("", |part| part.title.as_str());
            figure.report(format!(
                "({}) {title}: {message}",
                part_letter(letter_index)
            ));
            let (_, _, span) = places[cell_index];
            let inner = inner_area(row, column, span);
            inner.fill(&background).map_err(draw_error)?;
            let weak = faded(message_color, 0.6);
            let style = TextStyle::from(message_font.clone())
                .color(&weak)
                .pos(Pos::new(HPos::Center, VPos::Center));
            let (inner_width, inner_height) = inner.dim_in_pixel();
            inner
                .draw_text(
                    &message,
                    &style,
                    (inner_width as i32 / 2, inner_height as i32 / 2),
                )
                .map_err(draw_error)?;
        }
    }
    Ok(())
}

/// Whether time plots below the cell at `index` cover every column it spans,
/// so its dates and X title can be left to them: a full-width plot over one
/// half-width plot keeps its own.
fn covered_below(places: &[(u32, u32, u32)], timed: &[bool], index: usize) -> bool {
    let (row, column, span) = places[index];
    (column..column + span).all(|covered| {
        places
            .iter()
            .zip(timed)
            .any(|(&(other_row, other_column, other_span), &time)| {
                time && other_row > row
                    && (other_column..other_column + other_span).contains(&covered)
            })
    })
}

/// A part's style in a figure: the figure's settings laid over the plot's
/// own, with the figure's background behind every part, and the part titled
/// by its label rather than its plot's title.
fn part_style(figure: &PlotStyle, part: &PlotStyle) -> PlotStyle {
    let mut style = figure.over(part);
    style.canvas.figure = figure.canvas.figure;
    style.title.text.clear();
    style
}

/// The figure's background, and the automatic colour of what is drawn on
/// it: white on dark backgrounds, black on light.
fn figure_colours(settings: &FigureSettings) -> (RGBColor, RGBColor) {
    let [r, g, b] = settings
        .style
        .canvas
        .figure
        .map_or(settings.canvas.background, |color| color.rgb);
    let luminance = 299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b);
    let foreground = if luminance < 128_000 { WHITE } else { BLACK };
    (RGBColor(r, g, b), foreground)
}

/// The font and colour the figure's own text starts from.
fn figure_text(settings: &FigureSettings, pixel_scale: f64) -> TextStyles {
    let style = &settings.style;
    TextStyles {
        font: style.text.font.unwrap_or(settings.visual.font),
        color: style
            .text
            .color
            .map_or(opaque(figure_colours(settings).1), styled::rgba),
        pixel_scale,
    }
}

/// The figure's series, each once by its automatic legend name, with the
/// colour each takes from `palette`: for styling each series.
pub fn figure_series(
    parts: &[&PreparedPart],
    overlay: bool,
    palette: Palette,
) -> Vec<(String, [u8; 3])> {
    let colors = figure_colors(parts, overlay);
    let mut entries: Vec<(String, [u8; 3])> = Vec::new();
    for (part, colors) in parts.iter().zip(&colors) {
        let panel_variables: Vec<String> = part.settings.panel_variables().cloned().collect();
        for (key, color) in legend_series(&part.plot, colors, &panel_variables, palette) {
            if !entries.iter().any(|(known, _)| *known == key) {
                entries.push((key, [color.0, color.1, color.2]));
            }
        }
    }
    entries
}

/// The top of each row, from 0, and the bottom of the last, at `height`:
/// rows share the height in proportion to `heights`, missing or invalid
/// ones counting as 1.
pub fn row_tops(heights: &[f64], rows: u32, height: i32) -> Vec<i32> {
    let weight = |row: usize| {
        heights
            .get(row)
            .copied()
            .filter(|value| value.is_finite() && *value > 0.0)
            .unwrap_or(1.0)
    };
    let total: f64 = (0..rows as usize)
        .map(weight)
        .sum::<f64>()
        .max(f64::MIN_POSITIVE);
    let mut tops = Vec::with_capacity(rows as usize + 1);
    let mut sum = 0.0;
    tops.push(0);
    for row in 0..rows as usize {
        sum += weight(row);
        tops.push((f64::from(height) * sum / total).round() as i32);
    }
    tops
}

/// Draw parts overlaid on one set of axes. The first part draws the axes,
/// for the left Y unit; the others draw their marks into the same plotting
/// box. Parts with
/// another unit use a range of their own, labelled on a right-hand axis.
fn draw_overlay<DB: DrawingBackend>(
    area: &DrawingArea<DB, Shift>,
    settings: &FigureSettings,
    parts: &[&PreparedPart],
    titles: &[String],
    colors: &[Vec<RGBColor>],
    pixel_scale: f64,
) -> Result<()> {
    let axes: Vec<PartAxes> = parts
        .iter()
        .zip(titles)
        .map(|(part, title)| part_axes(part, title))
        .collect();
    anyhow::ensure!(
        !parts.iter().any(|part| {
            part.settings
                .components
                .lies_horizontal(part.settings.general.plot_type)
        }),
        "Horizontal bars cannot share one set of axes with other plots. Clear Horizontal in \
         their views, or choose Grid under Options."
    );
    let plan = overlay_plan(&axes, settings.options.different_x).map_err(|issue| {
        anyhow!("These plots cannot share one set of axes. {issue} Or choose Grid under Options.")
    })?;
    if parts
        .iter()
        .any(|part| part.settings.panel_variables().next().is_some())
    {
        anyhow::bail!(
            "Overlaid plots cannot have panels. Clear Panel mode in their views, or choose Grid \
             under Options."
        );
    }
    let right = plan.right;
    // One set of axes has one scale along each: every part's X, and the Y of
    // the parts on each side, alike.
    let scales: Vec<(bool, bool)> = parts
        .iter()
        .map(|part| super::log_scales(&part.plot, &part.settings.axes, &part.settings.components))
        .collect();
    let alike = |pick: &dyn Fn(usize) -> bool, of: fn(&(bool, bool)) -> bool| {
        let mut chosen = scales.iter().enumerate().filter(|(index, _)| pick(*index));
        let first = chosen.next().map(|(_, scale)| of(scale));
        chosen.all(|(_, scale)| Some(of(scale)) == first)
    };
    anyhow::ensure!(
        alike(&|_| true, |scale| scale.0)
            && alike(&|index| !right[index], |scale| scale.1)
            && alike(&|index| right[index], |scale| scale.1),
        "These plots cannot share one set of axes: one has a log scale where another has a \
         linear one. Match their scales under Axes, or choose Grid under Options."
    );
    // Differently named X columns share the axis title, unless one is typed.
    let x_title = plan.x_columns.map(|columns| columns.join(" / "));
    let prepared: Vec<Arc<PreparedPlot>> =
        parts.iter().map(|part| Arc::clone(&part.plot)).collect();
    let extents: Vec<Extent> = parts
        .iter()
        .zip(&prepared)
        .map(|(part, plot)| {
            let (extent, _) = part_extent(&PreparedPart {
                plot: Arc::clone(plot),
                settings: part.settings.clone(),
                x_units: part.x_units.clone(),
            })?;
            Ok(extent)
        })
        .collect::<Result<_>>()?;
    let union = |pick: &dyn Fn(usize) -> bool, of: fn(&Extent) -> (f64, f64)| {
        extents
            .iter()
            .enumerate()
            .filter(|(index, _)| pick(*index))
            .map(|(_, extent)| of(extent))
            .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
    };
    let shared_x = union(&|_| true, |extent| extent.0);
    let left_y = union(&|index| !right[index], |extent| extent.1);
    let right_y = union(&|index| right[index], |extent| extent.1);

    // Room at the right for the second axis: tick labels, then its title,
    // styled as the plot on the right styles its Y axis.
    let visual = &settings.visual;
    let px = |pixels: u32| (f64::from(pixels) * pixel_scale).round() as i32;
    let right_part = right.iter().position(|&on_right| on_right);
    let right_style = right_part.map_or_else(PlotStyle::default, |index| {
        part_style(&settings.style, &parts[index].settings.style)
    });
    let right_text = TextStyles {
        font: right_style.text.font.unwrap_or(visual.font),
        color: right_style
            .text
            .color
            .map_or(opaque(figure_colours(settings).1), styled::rgba),
        pixel_scale,
    };
    let (tick_font, tick_color) =
        right_text.resolve(&right_style.y_axis.labels, visual.tick_label_size)?;
    let (title_font, title_color) =
        right_text.resolve(&right_style.y_axis.title, visual.axis_label_size)?;
    let measure = |font: &FontDesc, text: &str| plot_text::measure(font, text);
    let right_log = right_part.is_some_and(|index| scales[index].1);
    let right_ticks: Vec<f64> = right_y
        .map(|(low, high)| {
            if right_log {
                super::log_ticks(low, high, |ticks| ticks.len() <= 8).0
            } else {
                RangedCoordf64::from(low..high).key_points(6)
            }
        })
        .unwrap_or_default();
    let right_labels: Vec<String> = right_ticks
        .iter()
        .map(|&tick| {
            let value = if right_log {
                super::log_value(tick)
            } else {
                tick
            };
            right_style.y_axis.numbers.format(value, format_number)
        })
        .collect();
    // Titled as that plot titles its Y axis: the title typed for it, or its
    // own.
    let right_title = right_part.map(|index| {
        super::y_axis_title(
            &prepared[index],
            &parts[index].settings.components,
            &parts[index].settings.axes,
            &right_style,
        )
    });
    let tick_mark = right_style.y_axis.tick_length.map_or(px(5), px);
    let right_margin = match &right_title {
        Some(title) => {
            let widest = right_labels
                .iter()
                .map(|label| measure(&tick_font, label).map(|size| size.0))
                .collect::<Result<Vec<_>>>()?
                .into_iter()
                .max()
                .unwrap_or(0);
            2 * tick_mark + widest + px(6) + measure(&title_font, title)?.1 + px(2)
        }
        None => 0,
    };

    // The first part with the left unit draws the axes.
    let mut order: Vec<usize> = (0..parts.len()).collect();
    order.sort_by_key(|&index| right[index]);
    let hidden = PlotLegend {
        show: false,
        ..PlotLegend::default()
    };
    let axes_for = |axes: &crate::plot_view::PlotAxes| {
        let mut axes = axes.clone();
        if let Some(title) = x_title.as_ref().filter(|_| axes.x_title.trim().is_empty()) {
            axes.x_title.clone_from(title);
        }
        axes
    };
    let mut plot_box: Option<PlotBox> = None;
    for index in order {
        let part = parts[index];
        let layout = PanelLayout {
            shared_x,
            shared_y: if right[index] { right_y } else { left_y },
            marks_only: plot_box.is_some(),
            right_margin,
            y_label_area: plot_box.as_ref().map(|drawn| drawn.label_areas.0),
            x_label_area: plot_box.as_ref().map(|drawn| drawn.label_areas.1),
            ..PanelLayout::default()
        };
        let style = part_style(&settings.style, &part.settings.style);
        let drawn = draw_plot(
            area,
            &Figure {
                plot: &prepared[index],
                legend: &hidden,
                visual,
                canvas: &settings.canvas,
                style: &style,
                panel_variables: &[],
                panel_layout: layout,
                colors: &colors[index],
                components: &part.settings.components,
                axes: &axes_for(&part.settings.axes),
                references: &part.settings.references,
            },
            pixel_scale,
        )?;
        if plot_box.is_none() {
            plot_box = drawn;
        }
    }

    // The right-hand axis.
    if let (Some(drawn), Some((low, high)), Some(title)) = (plot_box, right_y, right_title) {
        let draw_error = |error| anyhow!("{error}");
        let (_, foreground) = figure_colours(settings);
        let ticks = Stroke::new(opaque(foreground), 1.0).styled(&[
            &right_style.y_axis.ticks,
            &right_style.y_axis.line,
            &right_style.canvas.frame,
        ]);
        let to_y = |value: f64| {
            let share = (value - low) / (high - low).max(f64::MIN_POSITIVE);
            (f64::from(drawn.y.end) - share * f64::from(drawn.y.end - drawn.y.start)).round() as i32
        };
        let x = drawn.x.end;
        let label_style = TextStyle::from(tick_font.clone())
            .color(&tick_color)
            .pos(Pos::new(HPos::Left, VPos::Center));
        let mut widest = 0;
        for (tick, label) in right_ticks.iter().zip(&right_labels) {
            let y = to_y(*tick);
            ticks.draw(area, &[(x, y), (x + tick_mark, y)], pixel_scale)?;
            let label = right_style.y_axis.tick_label(label);
            plot_text::draw(area, &label, &label_style, (x + 2 * tick_mark, y))
                .map_err(draw_error)?;
            widest = widest.max(measure(&tick_font, &label)?.0);
        }
        let title_style = TextStyle::from(title_font.clone().transform(FontTransform::Rotate90))
            .color(&title_color)
            .pos(Pos::new(HPos::Center, VPos::Center));
        let title_height = measure(&title_font, &title)?.1;
        plot_text::draw(
            area,
            &title,
            &title_style,
            (
                x + 2 * tick_mark + widest + px(6) + title_height / 2,
                (drawn.y.start + drawn.y.end) / 2,
            ),
        )
        .map_err(draw_error)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        combined::{FigureOptions, FigurePart, FigureParts},
        ingest,
        model::Config,
        plot_view::{PlotEdit, PlotGeneral},
        table_view::{
            Aggregation, CalendarComponent, CalendarGrouping, Statistic, TableEdit, TableHistory,
            TableLayout,
        },
    };
    use std::path::Path;

    fn part(title: &str, plot_type: PlotType, x: &str, y: &str, steps: &[TableEdit]) -> FigurePart {
        let mut history = TableHistory::new(TableLayout::Full);
        for step in steps {
            history.push(step.clone()).unwrap();
        }
        history
            .push(TableEdit::Plot {
                edit: PlotEdit::General {
                    settings: PlotGeneral {
                        plot_type,
                        x: vec![x.into()],
                        y: vec![y.into()],
                        ..PlotGeneral::default()
                    },
                },
            })
            .unwrap();
        FigurePart::from_history(title, &history)
    }

    #[test]
    fn overlays_share_axes_with_a_second_unit_on_the_right() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(
            Path::new("demo/logs"),
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let pm = "particle-monitor_PM2.5";
        let temperature = "particle-monitor_Temperature";
        let hourly = TableEdit::Aggregate {
            specification: Aggregation {
                confidence: 95,
                time_basis: Default::default(),
                group_by: Vec::new(),
                values: vec![pm.into()],
                statistics: vec![Statistic::Mean, Statistic::Max],
                time: None,
                calendar: Some(CalendarGrouping {
                    field: "timestamp".into(),
                    components: vec![CalendarComponent::HourOfDay],
                }),
                completeness: None,
                events: None,
                threshold: None,
                empty_windows: false,
            },
        };
        let figures = [
            (
                "two-units",
                vec![
                    part("PM2.5", PlotType::Line, "timestamp", pm, &[]),
                    part("Temperature", PlotType::Line, "timestamp", temperature, &[]),
                ],
            ),
            (
                "points-and-line",
                vec![
                    part("Readings", PlotType::Scatter, temperature, pm, &[]),
                    part(
                        "Hourly mean",
                        PlotType::Line,
                        "hour_of_day",
                        &format!("{pm}_mean"),
                        std::slice::from_ref(&hourly),
                    ),
                ],
            ),
            (
                "not-overlaid",
                vec![
                    part("PM2.5", PlotType::Line, "timestamp", pm, &[]),
                    part("Readings", PlotType::Histogram, "timestamp", pm, &[]),
                ],
            ),
            (
                "shared-x",
                vec![
                    part("PM2.5", PlotType::Line, "timestamp", pm, &[]),
                    part("Temperature", PlotType::Line, "timestamp", temperature, &[]),
                ],
            ),
        ];
        for (name, parts) in figures {
            let grid = name == "shared-x";
            let settings = FigureSettings {
                parts: FigureParts {
                    columns: Some(1),
                    cells: parts.iter().cloned().map(Some).collect(),
                    row_heights: Vec::new(),
                },
                options: FigureOptions {
                    mode: if grid {
                        FigureMode::Grid
                    } else {
                        FigureMode::Overlay
                    },
                    share_x: grid,
                    labels: PartLabels::Letters,
                    different_x: false,
                },
                ..FigureSettings::default()
            };
            let cells: Vec<PartCell> = parts
                .iter()
                .map(|part| PartCell::Ready(prepare_part(&workspace, &revision, part).unwrap()))
                .collect();
            let ready: Vec<&PreparedPart> = cells
                .iter()
                .map(|cell| match cell {
                    PartCell::Ready(part) => &**part,
                    _ => unreachable!(),
                })
                .collect();
            if !grid {
                let colors = figure_colors(&ready, true);
                let mut buffer = vec![255; 1000 * 700 * 3];
                let area = BitMapBackend::with_buffer(&mut buffer, (1000, 700)).into_drawing_area();
                let titles: Vec<String> = parts.iter().map(|part| part.title.clone()).collect();
                let outcome = draw_overlay(&area, &settings, &ready, &titles, &colors, 1.0);
                drop(area);
                if name == "not-overlaid" {
                    let error = outcome.unwrap_err().to_string();
                    assert!(error.contains("histogram"), "{error}");
                } else if name == "points-and-line" {
                    // Points against temperature and a line against the hour
                    // (a column without a unit) are two quantities on X:
                    // refused, even where different X columns are allowed.
                    let error = outcome.unwrap_err().to_string();
                    assert!(error.contains("measure different quantities"), "{error}");
                } else {
                    outcome?;
                    // The right axis has text beyond the plotting box.
                    // Near-black text between the plotting box's usual right
                    // edge and the canvas margin: the right axis's labels.
                    let dark_right = (100..600).any(|y| {
                        (930..980)
                            .any(|x| buffer[(y * 1000 + x) * 3..][..3].iter().all(|&c| c < 60))
                    });
                    assert_eq!(dark_right, name == "two-units", "{name}");
                }
                // Overlaid colours differ per part.
                assert_ne!(colors[0][0], colors[1][0]);
            }
            if name == "two-units" {
                // An overlay has one legend for the figure, whatever the
                // grid's “a legend for each plot” says.
                let draw = |per_part: bool, show: bool| {
                    let mut settings = settings.clone();
                    settings.legend.per_part = per_part;
                    settings.legend.legend.show = show;
                    super::super::render_bitmap(
                        &CombinedFigure {
                            settings: &settings,
                            cells: &cells,
                            space: None,
                            problems: None,
                        },
                        96.0,
                    )
                };
                let shared = draw(false, true)?;
                assert_eq!(draw(true, true)?.pixels, shared.pixels);
                assert_ne!(draw(true, false)?.pixels, shared.pixels);

                // Each axis keeps the Y title typed for its plot, the
                // right-hand one included.
                let typed: Vec<PartCell> = cells
                    .iter()
                    .enumerate()
                    .map(|(index, cell)| match cell {
                        PartCell::Ready(part) => {
                            let mut settings = part.settings.clone();
                            settings.axes.y_title = format!("Typed Y title {index}");
                            PartCell::Ready(Arc::new(PreparedPart {
                                plot: Arc::clone(&part.plot),
                                settings,
                                x_units: part.x_units.clone(),
                            }))
                        }
                        other => other.clone(),
                    })
                    .collect();
                let path = temp.path().join("typed-titles.svg");
                super::super::export(
                    &CombinedFigure {
                        settings: &settings,
                        cells: &typed,
                        space: None,
                        problems: None,
                    },
                    super::super::ExportFormat::Svg,
                    &path,
                )?;
                let svg = std::fs::read_to_string(&path)?;
                assert!(
                    svg.contains("Typed Y title 0") && svg.contains("Typed Y title 1"),
                    "an axis lost its typed title"
                );
            }
            {
                let path = temp.path().join(format!("{name}.png"));
                super::super::export(
                    &CombinedFigure {
                        settings: &settings,
                        cells: &cells,
                        space: None,
                        problems: None,
                    },
                    super::super::ExportFormat::Png,
                    &path,
                )?;
                crate::render::reference_renders::check_png_file(&format!("{name}.png"), &path)?;
            }
        }
        Ok(())
    }

    /// A figure's style lays its settings over every plot's own: its
    /// background, title, part labels, legend and palette, and a plot area
    /// colour that replaces a plot's own. Settings it leaves unset keep each
    /// plot's.
    #[test]
    fn figure_style_lays_over_every_plot() -> Result<()> {
        use crate::plot_style::{Color, OKABE_ITO};
        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(
            Path::new("demo/logs"),
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let pm = "particle-monitor_PM2.5";
        let temperature = "particle-monitor_Temperature";
        let parts = [
            part("PM2.5", PlotType::Line, "timestamp", pm, &[]),
            part("Temperature", PlotType::Line, "timestamp", temperature, &[]),
        ];
        let yellow = Color::opaque([250, 240, 200]);
        let cells: Vec<PartCell> = parts
            .iter()
            .enumerate()
            .map(|(index, part)| {
                let prepared = prepare_part(&workspace, &revision, part).unwrap();
                let mut settings = prepared.settings.clone();
                // The first plot has its own plot area colour.
                if index == 0 {
                    settings.style.canvas.plot_area = Some(yellow);
                }
                PartCell::Ready(Arc::new(PreparedPart {
                    plot: Arc::clone(&prepared.plot),
                    settings,
                    x_units: prepared.x_units.clone(),
                }))
            })
            .collect();
        let mut settings = FigureSettings {
            parts: FigureParts {
                columns: Some(2),
                cells: parts.iter().cloned().map(Some).collect(),
                row_heights: Vec::new(),
            },
            options: FigureOptions {
                labels: PartLabels::Letters,
                ..FigureOptions::default()
            },
            ..FigureSettings::default()
        };
        let draw = |settings: &FigureSettings| {
            super::super::render_bitmap(
                &CombinedFigure {
                    settings,
                    cells: &cells,
                    space: None,
                    problems: None,
                },
                96.0,
            )
        };
        let count = |image: &crate::render::Bitmap, color: Color| {
            let [r, g, b] = color.rgb;
            image
                .pixels
                .iter()
                .filter(|pixel| **pixel == crate::render::Rgb::from_rgb(r, g, b))
                .count()
        };
        let plain = draw(&settings)?;
        let dark = Color::opaque([30, 30, 40]);
        let pale = Color::opaque([230, 240, 255]);
        let fill = Color::opaque([255, 230, 220]);
        let green = Color::opaque([0, 200, 0]);
        let style = &mut settings.style;
        style.canvas.figure = Some(dark);
        style.canvas.plot_area = Some(pale);
        style.title.text = "Air quality".into();
        style.part_labels.color = Some(green);
        style.part_labels.bold = true;
        style.legend.fill = Some(fill);
        style.series.palette = crate::plot_style::Palette::OkabeIto;
        let styled = draw(&settings)?;
        for (name, image) in [("default", &plain), ("styled", &styled)] {
            crate::render::reference_renders::check_image(
                &format!("figure-style-{name}.png"),
                image,
            )?;
        }
        // The first plot's own plot area shows until the figure sets one.
        assert!(count(&plain, yellow) > 10_000 && count(&styled, yellow) == 0);
        assert!(count(&plain, pale) == 0 && count(&styled, pale) > 20_000);
        assert!(count(&plain, dark) == 0 && count(&styled, dark) > 10_000);
        assert!(count(&styled, fill) > 300, "the figure legend's fill");
        assert!(count(&plain, Color::opaque(OKABE_ITO[0])) == 0);
        assert!(
            count(&styled, Color::opaque(OKABE_ITO[0])) > 50,
            "the figure's palette"
        );
        let greenish = styled
            .pixels
            .iter()
            .filter(|pixel| pixel.g() > 120 && pixel.r() < 80 && pixel.b() < 80)
            .count();
        assert!(greenish > 10, "the part labels");
        let path = temp.path().join("styled.svg");
        super::super::export(
            &CombinedFigure {
                settings: &settings,
                cells: &cells,
                space: None,
                problems: None,
            },
            super::super::ExportFormat::Svg,
            &path,
        )?;
        assert!(std::fs::read_to_string(&path)?.contains("Air quality"));
        Ok(())
    }

    #[test]
    fn rows_share_the_height_in_proportion() {
        assert_eq!(row_tops(&[], 2, 300), [0, 150, 300]);
        assert_eq!(row_tops(&[2.0, 1.0], 2, 300), [0, 200, 300]);
        // Rows not given, or given nonsense, count as 1.
        assert_eq!(row_tops(&[3.0], 3, 500), [0, 300, 400, 500]);
        assert_eq!(row_tops(&[f64::NAN, -1.0], 2, 100), [0, 50, 100]);
    }

    #[test]
    fn dates_are_left_to_plots_below_only_where_they_cover_the_cell() {
        // A full-width plot over one half-width plot keeps its dates; over
        // two half-width plots it leaves them to them.
        let one = [(0, 0, 2), (1, 0, 1)];
        assert!(!covered_below(&one, &[true, true], 0));
        let two = [(0, 0, 2), (1, 0, 1), (1, 1, 1)];
        assert!(covered_below(&two, &[true, true, true], 0));
        // Only time plots count, and nothing is below the bottom row.
        assert!(!covered_below(&two, &[true, true, false], 0));
        assert!(!covered_below(&two, &[true, true, true], 1));
        // A half-width plot over a full-width one is covered.
        let wide = [(0, 1, 1), (1, 0, 2)];
        assert!(covered_below(&wide, &[true, true], 0));
    }

    #[test]
    fn shared_time_axes_line_up_at_both_ends() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(
            Path::new("demo/logs"),
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        // Legends of different widths would give the two plots different
        // plotting boxes; on a shared time axis they line up anyway.
        let parts = [
            part(
                "PM",
                PlotType::Line,
                "timestamp",
                "particle-monitor_PM2.5",
                &[],
            ),
            part(
                "Temperature",
                PlotType::Line,
                "timestamp",
                "particle-monitor_Temperature",
                &[],
            ),
        ];
        let boxes = |share_x: bool| -> Result<Vec<(usize, usize)>> {
            let settings = FigureSettings {
                parts: FigureParts {
                    columns: Some(1),
                    cells: parts.iter().cloned().map(Some).collect(),
                    row_heights: vec![2.0, 1.0],
                },
                options: FigureOptions {
                    share_x,
                    ..FigureOptions::default()
                },
                legend: crate::combined::FigureLegend {
                    per_part: true,
                    ..Default::default()
                },
                ..FigureSettings::default()
            };
            let cells: Vec<PartCell> = parts
                .iter()
                .map(|part| PartCell::Ready(prepare_part(&workspace, &revision, part).unwrap()))
                .collect();
            let image = super::super::render_bitmap(
                &CombinedFigure {
                    settings: &settings,
                    cells: &cells,
                    space: None,
                    problems: None,
                },
                96.0,
            )?;
            {
                let path = temp.path().join(format!("aligned-{share_x}.png"));
                super::super::export(
                    &CombinedFigure {
                        settings: &settings,
                        cells: &cells,
                        space: None,
                        problems: None,
                    },
                    super::super::ExportFormat::Png,
                    &path,
                )?;
                crate::render::reference_renders::check_png_file(
                    &format!("aligned-{share_x}.png"),
                    &path,
                )?;
            }
            let [width, height] = image.size;
            let dark = |x: usize, y: usize| {
                let pixel = image.pixels[y * width + x];
                pixel.r() < 90 && pixel.g() < 90 && pixel.b() < 90
            };
            // The top edge of each plotting box: the first long dark run in
            // each row's band (the first two thirds, then the last third).
            let band = |from: usize, to: usize| {
                (from..to)
                    .find_map(|y| {
                        // The longest unbroken dark run in the row, so tick
                        // labels beside the frame do not count.
                        let (mut best, mut start) = ((0, 0), None);
                        for x in 0..=width {
                            match (x < width && dark(x, y), start) {
                                (true, None) => start = Some(x),
                                (false, Some(from)) => {
                                    if x - from > best.1 - best.0 {
                                        best = (from, x);
                                    }
                                    start = None;
                                }
                                _ => {}
                            }
                        }
                        (best.1 - best.0 > width / 3).then_some(best)
                    })
                    .unwrap_or((0, 0))
            };
            Ok(vec![band(0, height * 2 / 3), band(height * 2 / 3, height)])
        };
        let shared = boxes(true)?;
        assert_eq!(shared[0], shared[1], "{shared:?}");
        // Without a shared axis, the legends leave the boxes unequal, and
        // the first row is the taller.
        let own = boxes(false)?;
        assert_ne!(own[0], own[1], "{own:?}");
        Ok(())
    }

    #[test]
    fn cells_fill_rows_and_wide_parts_start_a_new_row() {
        // Three columns: a part spanning two, then one, then one that wraps.
        assert_eq!(
            place(&[2, 1, 1, 3], 3),
            (vec![(0, 0, 2), (0, 2, 1), (1, 0, 1), (2, 0, 3)], 3)
        );
        // A full last row adds no empty one; a span wider than the grid is
        // cut to it.
        assert_eq!(place(&[1, 1], 2), (vec![(0, 0, 1), (0, 1, 1)], 1));
        assert_eq!(place(&[5], 2), (vec![(0, 0, 2)], 1));
        assert_eq!(place(&[], 2), (vec![], 0));

        // Automatic columns keep cells near 4:3, and none fit a tiny canvas.
        assert_eq!(
            automatic_columns(&[1, 1, 1, 1], (800, 600), (100, 80)),
            Some(2)
        );
        assert_eq!(
            automatic_columns(&[1, 1, 1], (1200, 300), (100, 80)),
            Some(3)
        );
        assert_eq!(automatic_columns(&[1, 1], (50, 50), (100, 80)), None);
    }
}
