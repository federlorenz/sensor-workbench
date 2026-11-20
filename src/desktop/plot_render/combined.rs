//! Drawing a combined figure: each part's plot in its own cell of a grid,
//! with the figure's size, font, background and legend.
use super::{
    draw_plot, format_number, legend_entries, panel_ranges, plot_fonts, plot_legend, plot_panels,
    Drawable, Figure, LegendKey, LegendLayout, PanelLayout, PlotBox, PreparedPlot, XAxis, PALETTE,
};
use anyhow::{anyhow, Result};
use plotters::coord::{ranged1d::Ranged, types::RangedCoordf64};
use plotters::{
    coord::Shift,
    prelude::*,
    style::text_anchor::{HPos, Pos, VPos},
};
use sensor_workbench::{
    combined::{
        overlay_issue, part_letter, right_axes, FigureMode, FigureSettings, PartAxes, PartLabels,
        PartX, MAX_COLUMNS,
    },
    dataset::Value,
    plot_view::{LegendPosition, PlotLegend, PlotSettings, PlotType, PlotVisual},
};
use std::{collections::BTreeMap, sync::Arc};

/// A part's prepared plot, with the plot settings it was prepared from.
pub(in crate::desktop) struct PreparedPart {
    pub plot: Arc<PreparedPlot>,
    pub settings: PlotSettings,
}

/// What a figure cell shows.
#[derive(Clone)]
pub(in crate::desktop) enum PartCell {
    Blank,
    Ready(Arc<PreparedPart>),
    /// A part that could not be prepared, and why.
    Problem(String),
}

/// A figure ready to draw: its settings, and a cell for each of its cells.
pub(in crate::desktop) struct CombinedFigure<'a> {
    pub settings: &'a FigureSettings,
    pub cells: &'a [PartCell],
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
        draw_combined(area, self, pixel_scale)?;
        area.present().map_err(|error| anyhow!("{error}"))
    }
}

/// Where each cell sits: its row, first column and the columns it spans,
/// filling rows left to right. A part too wide for what is left of a row
/// starts the next. Returns the places and the number of rows.
pub(in crate::desktop) fn place(spans: &[u32], columns: u32) -> (Vec<(u32, u32, u32)>, u32) {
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
pub(in crate::desktop) fn automatic_columns(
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

/// What a prepared part's axes are, to check whether parts can overlay.
pub(in crate::desktop) fn part_axes(part: &PreparedPart) -> PartAxes {
    let general = &part.settings.general;
    let x = if general.plot_type == PlotType::Bar {
        PartX::Categories(general.x.first().cloned().unwrap_or_default())
    } else if part.plot.time_x() {
        PartX::Time
    } else {
        PartX::Numbers(general.x.clone())
    };
    PartAxes {
        plot_type: general.plot_type,
        x,
        y_unit: part.plot.shared_unit(),
    }
}

type Extent = ((f64, f64), (f64, f64));

/// A part's X and Y ranges over all its panels, as it would draw them, and
/// how its X axis runs.
fn part_extent(part: &PreparedPart) -> Result<(Extent, XAxis)> {
    let settings = &part.settings;
    let panel_variables: Vec<String> = settings.panel_variables().cloned().collect();
    let panels = plot_panels(&part.plot, &panel_variables);
    let geometry = part
        .plot
        .geometry(&settings.components, &panels, &panel_variables)?;
    let plot_type = settings.general.plot_type;
    let references = settings
        .references
        .resolve(plot_type, matches!(geometry.x_axis, XAxis::Time))
        .map_err(|error| anyhow!("{error}"))?;
    let ranges = panel_ranges(plot_type, &geometry, &panels, &settings.axes, &references)?;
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
pub(in crate::desktop) fn figure_colors(
    parts: &[&PreparedPart],
    overlay: bool,
) -> Vec<Vec<RGBColor>> {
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

fn legend_key(plot_type: PlotType) -> LegendKey {
    match plot_type {
        PlotType::Line => LegendKey::Line,
        PlotType::Scatter => LegendKey::Marker,
        _ => LegendKey::Patch,
    }
}

/// The figure legend's entries: each group once, in part order. Overlaid,
/// entries are named by their part's title, as several parts may show the
/// same groups.
fn figure_entries(
    parts: &[&PreparedPart],
    colors: &[Vec<RGBColor>],
    titles: Option<&[String]>,
) -> Vec<(String, RGBColor, LegendKey)> {
    let mut entries: Vec<(String, RGBColor, LegendKey)> = Vec::new();
    for (index, (part, colors)) in parts.iter().zip(colors).enumerate() {
        // A heatmap shows its colour bar, not legend entries.
        if part.settings.general.plot_type == PlotType::Heatmap {
            continue;
        }
        let panel_variables: Vec<String> = part.settings.panel_variables().cloned().collect();
        let key = legend_key(part.settings.general.plot_type);
        let own = legend_entries(
            &part.plot,
            colors,
            &panel_variables,
            0..part.plot.series.len(),
        );
        let single = own.len() == 1;
        for (label, color) in own {
            let label = match titles.and_then(|titles| titles.get(index)) {
                Some(title) if single && !title.is_empty() => title.clone(),
                Some(title) if !title.is_empty() => format!("{title} · {label}"),
                _ => label,
            };
            if !entries
                .iter()
                .any(|(known, known_color, _)| *known == label && *known_color == color)
            {
                entries.push((label, color, key));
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
    let draw_error = |error| anyhow!("{error}");
    let [r, g, b] = settings.canvas.background;
    let background = RGBColor(r, g, b);
    let luminance = 299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b);
    let foreground = if luminance < 128_000 { WHITE } else { BLACK };
    area.fill(&background).map_err(draw_error)?;
    let px = |pixels: u32| (f64::from(pixels) * pixel_scale).round() as i32;
    let family = plot_fonts::render_family(visual.font)?;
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
            (PartCell::Ready(_), Some(part)) => Some(part.title.clone()),
            _ => None,
        })
        .collect();

    // One legend for the figure, unless each part draws its own.
    let mut chart = (0, 0, width, height);
    let legend_font = (family, px(visual.legend_size)).into_font();
    let legend_settings = &settings.legend.legend;
    let entries = figure_entries(&ready, &colors, overlay.then_some(titles.as_slice()));
    if !settings.legend.per_part {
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
            (pixel_scale, visual.legend_size),
            false,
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
                (background, foreground),
                entries.iter().map(|(_, color, key)| (*color, *key)),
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
            draw_overlay(&chart_area, settings, &ready, &colors, pixel_scale)
        } else {
            Err(anyhow!("{}", problems.join(" ")))
        };
        if let Err(error) = outcome {
            chart_area.fill(&background).map_err(draw_error)?;
            let style = TextStyle::from((family, px(visual.tick_label_size)).into_font())
                .color(&foreground)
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
    let cell_height = chart.3 / rows.max(1) as i32;
    anyhow::ensure!(
        cell_width >= minimum.0 / 2 && cell_height >= minimum.1 / 2,
        "Increase the canvas width or height, or use fewer columns, to fit all the figure's \
         plots"
    );
    let label_font = (family, px(visual.axis_label_size)).into_font();
    let label_style = TextStyle::from(label_font.clone())
        .color(&foreground)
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
    let below = |index: usize| {
        let (row, column, span) = places[index];
        places
            .iter()
            .zip(&time_extents)
            .any(|(&(other_row, other_column, other_span), time)| {
                time.is_some()
                    && other_row > row
                    && other_column < column + span
                    && column < other_column + other_span
            })
    };
    let inner_area = |row: u32, column: u32, span: u32| {
        let (x, y) = (
            chart.0 + column as i32 * cell_width,
            chart.1 + row as i32 * cell_height,
        );
        area.clone().shrink(
            (x, y + label_height),
            (
                cell_width * span as i32,
                (cell_height - label_height).max(1),
            ),
        )
    };
    let hidden = PlotLegend {
        show: false,
        ..PlotLegend::default()
    };
    // Time series on a shared axis line up: each takes the widest Y label
    // area among them, so their plotting boxes start at one place.
    let mut aligned = None;
    if shared_x.is_some() {
        for (cell_index, (cell, &(row, column, span))) in
            figure.cells.iter().zip(&places).enumerate()
        {
            let PartCell::Ready(part) = cell else {
                continue;
            };
            if time_extents[cell_index].is_none() {
                continue;
            }
            let panel_variables: Vec<String> = part.settings.panel_variables().cloned().collect();
            let measured = draw_plot(
                &inner_area(row, column, span),
                &Figure {
                    plot: &part.plot,
                    legend: &hidden,
                    visual,
                    canvas: &settings.canvas,
                    panel_variables: &panel_variables,
                    panel_layout: PanelLayout {
                        columns: part.settings.panel.columns,
                        order: &part.settings.panel.order,
                        shared_x,
                        hide_x_labels: below(cell_index),
                        measure_only: true,
                        ..PanelLayout::default()
                    },
                    colors: &colors[ready
                        .iter()
                        .position(|other| std::ptr::eq(*other, &**part))
                        .unwrap_or(0)],
                    components: &part.settings.components,
                    axes: &part.settings.axes,
                    references: &part.settings.references,
                },
                pixel_scale,
            );
            if let Ok(Some(drawn)) = measured {
                aligned = aligned.max(Some(drawn.label_areas.0));
            }
        }
    }
    let mut part_index = 0;
    for (cell_index, (cell, &(row, column, span))) in figure.cells.iter().zip(&places).enumerate() {
        let (x, y) = (
            chart.0 + column as i32 * cell_width,
            chart.1 + row as i32 * cell_height,
        );
        let (w, h) = (cell_width * span as i32, cell_height);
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
                .map_or("", |part| part.title.as_str());
            let text = match settings.options.labels {
                PartLabels::LettersAndTitles if !title.is_empty() => {
                    format!("({}) {title}", part_letter(letter_index))
                }
                _ => format!("({})", part_letter(letter_index)),
            };
            area.draw_text(&text, &label_style, (x + px(6), y + px(4)))
                .map_err(draw_error)?;
        }
        let inner = area
            .clone()
            .shrink((x, y + label_height), (w, (h - label_height).max(1)));
        let message = match cell {
            PartCell::Blank => continue,
            PartCell::Problem(message) => Some(message.clone()),
            PartCell::Ready(part) => {
                let index = ready
                    .iter()
                    .position(|other| std::ptr::eq(*other, &**part))
                    .unwrap_or(0);
                let panel_variables: Vec<String> =
                    part.settings.panel_variables().cloned().collect();
                let heatmap = part.settings.general.plot_type == PlotType::Heatmap;
                let legend = if settings.legend.per_part || heatmap {
                    &part.settings.legend
                } else {
                    &hidden
                };
                let drawn = draw_plot(
                    &inner,
                    &Figure {
                        plot: &part.plot,
                        legend,
                        visual,
                        canvas: &settings.canvas,
                        panel_variables: &panel_variables,
                        panel_layout: PanelLayout {
                            columns: part.settings.panel.columns,
                            order: &part.settings.panel.order,
                            shared_x: shared_x.filter(|_| time_extents[cell_index].is_some()),
                            hide_x_labels: time_extents[cell_index].is_some() && below(cell_index),
                            y_label_area: aligned.filter(|_| time_extents[cell_index].is_some()),
                            ..PanelLayout::default()
                        },
                        colors: &colors[index],
                        components: &part.settings.components,
                        axes: &part.settings.axes,
                        references: &part.settings.references,
                    },
                    pixel_scale,
                );
                drawn.err().map(|error| format!("{error:#}"))
            }
        };
        if let Some(message) = message {
            inner.fill(&background).map_err(draw_error)?;
            let weak = foreground.mix(0.6);
            let style = TextStyle::from((family, px(visual.tick_label_size)).into_font())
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

/// Draw parts overlaid on one set of axes. The first part draws the axes,
/// for the left Y unit; the others draw their marks into the same plotting
/// box. Parts with
/// another unit use a range of their own, labelled on a right-hand axis.
fn draw_overlay<DB: DrawingBackend>(
    area: &DrawingArea<DB, Shift>,
    settings: &FigureSettings,
    parts: &[&PreparedPart],
    colors: &[Vec<RGBColor>],
    pixel_scale: f64,
) -> Result<()> {
    let axes: Vec<PartAxes> = parts.iter().map(|part| part_axes(part)).collect();
    if let Some(issue) = overlay_issue(&axes) {
        anyhow::bail!(
            "These plots cannot share one set of axes. {issue} Choose Grid under Options."
        );
    }
    if parts
        .iter()
        .any(|part| part.settings.panel_variables().next().is_some())
    {
        anyhow::bail!(
            "Overlaid plots cannot have panels. Clear Panel mode in their views, or choose Grid \
             under Options."
        );
    }
    let right = right_axes(&axes);
    let prepared: Vec<Arc<PreparedPlot>> =
        parts.iter().map(|part| Arc::clone(&part.plot)).collect();
    let extents: Vec<Extent> = parts
        .iter()
        .zip(&prepared)
        .map(|(part, plot)| {
            let (extent, _) = part_extent(&PreparedPart {
                plot: Arc::clone(plot),
                settings: part.settings.clone(),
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

    // Room at the right for the second axis: tick labels, then its title.
    let visual = &settings.visual;
    let px = |pixels: u32| (f64::from(pixels) * pixel_scale).round() as i32;
    let family = plot_fonts::render_family(visual.font)?;
    let tick_font = (family, px(visual.tick_label_size)).into_font();
    let title_font = (family, px(visual.axis_label_size)).into_font();
    let measure = |font: &FontDesc, text: &str| {
        font.box_size(text)
            .map(|(width, height)| (width as i32, height as i32))
            .map_err(|error| anyhow!("Could not measure axis text. {error:?}"))
    };
    let right_part = right.iter().position(|&on_right| on_right);
    let right_ticks: Vec<f64> = right_y
        .map(|(low, high)| RangedCoordf64::from(low..high).key_points(6))
        .unwrap_or_default();
    let right_labels: Vec<String> = right_ticks.iter().copied().map(format_number).collect();
    let right_title = right_part.map(|index| prepared[index].y_label());
    let tick_mark = px(5);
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
        let drawn = draw_plot(
            area,
            &Figure {
                plot: &prepared[index],
                legend: &hidden,
                visual,
                canvas: &settings.canvas,
                panel_variables: &[],
                panel_layout: layout,
                colors: &colors[index],
                components: &part.settings.components,
                axes: &part.settings.axes,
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
        let [r, g, b] = settings.canvas.background;
        let luminance = 299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b);
        let foreground = if luminance < 128_000 { WHITE } else { BLACK };
        let hairline = px(1).max(1) as u32;
        let to_y = |value: f64| {
            let share = (value - low) / (high - low).max(f64::MIN_POSITIVE);
            (f64::from(drawn.y.end) - share * f64::from(drawn.y.end - drawn.y.start)).round() as i32
        };
        let x = drawn.x.end;
        let label_style = TextStyle::from(tick_font.clone())
            .color(&foreground)
            .pos(Pos::new(HPos::Left, VPos::Center));
        let mut widest = 0;
        for (tick, label) in right_ticks.iter().zip(&right_labels) {
            let y = to_y(*tick);
            area.draw(&PathElement::new(
                [(x, y), (x + tick_mark, y)],
                foreground.stroke_width(hairline),
            ))
            .map_err(draw_error)?;
            area.draw_text(label, &label_style, (x + 2 * tick_mark, y))
                .map_err(draw_error)?;
            widest = widest.max(measure(&tick_font, label)?.0);
        }
        let title_style = TextStyle::from(title_font.clone().transform(FontTransform::Rotate90))
            .color(&foreground)
            .pos(Pos::new(HPos::Center, VPos::Center));
        let title_height = measure(&title_font, &title)?.1;
        area.draw_text(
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
    use crate::desktop::combined_view::prepare_part;
    use sensor_workbench::{
        combined::{FigureOptions, FigurePart, FigureParts},
        ingest,
        model::Config,
        plot_view::{PlotEdit, PlotGeneral},
        table_view::{
            Aggregation, CalendarComponent, CalendarGrouping, Statistic, TableEdit, TableHistory,
            TableLayout,
        },
    };
    use std::path::{Path, PathBuf};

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
                },
                options: FigureOptions {
                    mode: if grid {
                        FigureMode::Grid
                    } else {
                        FigureMode::Overlay
                    },
                    share_x: grid,
                    labels: PartLabels::Letters,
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
                let outcome = draw_overlay(&area, &settings, &ready, &colors, 1.0);
                drop(area);
                if name == "not-overlaid" {
                    let error = outcome.unwrap_err().to_string();
                    assert!(error.contains("histogram"), "{error}");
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
            if let Some(out) = std::env::var_os("REVIEW_OUT") {
                let out = PathBuf::from(out);
                std::fs::create_dir_all(&out)?;
                super::super::export(
                    &CombinedFigure {
                        settings: &settings,
                        cells: &cells,
                    },
                    super::super::ExportFormat::Png,
                    &out.join(format!("{name}.png")),
                )?;
            }
        }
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
