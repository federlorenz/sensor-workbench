//! Drawing what a panel's plotting box holds: shaded reference ranges
//! beneath the gridlines, then each series' marks (lines, points, bars,
//! boxes, heatmap cells and the rest), scatter fits and agreement lines,
//! reference lines, and the summary of fits, shares and event counts.
//! `draw_plot` lays out the panel and draws its axes, then calls these in
//! turn.
use super::{
    band_polygons, draw_error_bar, draw_label, draw_line_chunk, draw_styled_segment, envelope,
    share_above, share_at_or_below, stacked_opacity,
    styled::{self, draw_marker, draw_point, faded, opaque, rgba, Stroke, TextStyles},
    thin_to_columns, Bar, CellGrid, Geometry, Marks, PreparedSeries, Scatter, SeriesMark, Window,
    XAxis,
};
use crate::render::{plot_legend, plot_marks::BoxStats, plot_text};
use crate::{
    colormap::Colormap,
    line_plot::SeriesData,
    plot_style::{unescape, Dash, LineLook, Over, PlotStyle},
    plot_view::{
        BarStyle, HistogramLayout, HistogramView, LegendPosition, LineStyle, PlotAxes,
        PlotComponents, PlotLegend, PlotType, PlotVisual, Reference, ReferenceAxis, ReferenceLine,
        ScatterView,
    },
    records,
    scatter_fit::significant_figures,
};
use anyhow::{anyhow, Result};
use plotters::{
    prelude::*,
    style::text_anchor::{HPos, Pos, VPos},
};
use std::{cell::Cell, ops::Range};

/// What drawing a panel's contents needs: where they go, the panel's window
/// onto the data, and how they look.
pub struct PanelPainter<'a, DB: DrawingBackend> {
    pub area: &'a DrawingArea<DB, plotters::coord::Shift>,
    /// From plot units to pixels on `area`.
    pub to_pixel: &'a dyn Fn(f64, f64) -> (i32, i32),
    pub window: Window,
    pub pixel_scale: f64,
    pub geometry: &'a Geometry,
    /// The series the panel shows, by index.
    pub panel_series: &'a [usize],
    pub components: &'a PlotComponents,
    pub style: &'a PlotStyle,
    pub visual: &'a PlotVisual,
    pub foreground: RGBColor,
    pub background: RGBColor,
    /// Line widths in pixels: bold, and thin.
    pub stroke: u32,
    pub hairline: u32,
    /// The edges of boxes, and of bars and bins where the style draws them.
    pub outline: Stroke,
    pub patch_outline: Option<Stroke>,
    pub plot_type: PlotType,
    /// Bars lie on their side.
    pub horizontal: bool,
    pub colormap: Colormap,
    pub color_range: Option<(f64, f64)>,
    /// The legend's font, which names paired blocks.
    pub legend_font: &'a FontDesc<'a>,
    pub value_font: &'a FontDesc<'a>,
    /// The plotting box, in pixels on `area`.
    pub x_pixels: &'a Range<i32>,
    pub y_pixels: &'a Range<i32>,
    /// Where `area` starts on the canvas.
    pub base: (i32, i32),
    /// Where a heatmap reports its cells, as shares of the canvas.
    pub grid: Option<&'a Cell<Option<CellGrid>>>,
}

/// How the summary of fits, shares and event counts looks, and where the
/// legend keeps it from.
pub struct SummaryLook<'a> {
    pub axes: &'a PlotAxes,
    pub legend: &'a PlotLegend,
    pub text_styles: TextStyles,
    /// The legend's text size, in points, which sets the summary's inset.
    pub legend_size: u32,
    /// The gap between rows, in pixels.
    pub row_gap: i32,
}

fn draw_error(error: impl std::fmt::Display) -> anyhow::Error {
    anyhow!("{error}")
}

impl<DB: DrawingBackend> PanelPainter<'_, DB> {
    fn px(&self, pixels: u32) -> i32 {
        (f64::from(pixels) * self.pixel_scale).round() as i32
    }

    /// An events plot's shading before each event, the line at its start,
    /// every group's band and then every event's trace, so that no group's
    /// band or traces cover another's summary line.
    pub fn events_backdrop(&self, marks: &[SeriesMark]) -> Result<()> {
        let &Self {
            area,
            to_pixel,
            window,
            pixel_scale,
            geometry,
            panel_series,
            components,
            style,
            foreground,
            ..
        } = self;
        // The time before each event is shaded, and its start marked.
        let before = -f64::from(components.events.before_minutes);
        if let Some([a, b]) = window.rectangle((before, window.y.1), (0.0, window.y.0)) {
            area.draw(&Rectangle::new(
                [to_pixel(a.0, a.1), to_pixel(b.0, b.1)],
                foreground.mix(0.06).filled(),
            ))
            .map_err(draw_error)?;
        }
        if (window.x.0..=window.x.1).contains(&0.0) {
            let start = Stroke {
                color: foreground.mix(0.6),
                width: 1.0,
                dash: Dash::Dashed,
            };
            let line = [to_pixel(0.0, window.y.0), to_pixel(0.0, window.y.1)];
            start.draw(area, &line, pixel_scale)?;
        }
        for &index in panel_series {
            let Marks::Events { summary, band, .. } = &geometry.marks[index] else {
                continue;
            };
            let opacity = style.series.band_opacity.unwrap_or(components.band_opacity);
            let fill = marks[index].color.mix(f64::from(opacity) / 100.0).filled();
            for polygon in band_polygons(summary, band, &window) {
                let polygon = envelope(
                    polygon
                        .iter()
                        .map(|&(x, low, high)| (to_pixel(x, low), to_pixel(x, high)))
                        .collect(),
                );
                if polygon.len() >= 3 {
                    area.draw(&Polygon::new(polygon, fill))
                        .map_err(draw_error)?;
                }
            }
        }
        for &index in panel_series.iter().filter(|_| components.events.traces) {
            let Marks::Events { traces, .. } = &geometry.marks[index] else {
                continue;
            };
            let mark = &marks[index];
            // Each event faint and thin, under the bold summary.
            let trace_line = Stroke {
                color: mark.faded(0.3),
                width: mark.width * 0.6,
                dash: mark.dash,
            };
            for piece in traces.iter().flatten() {
                records::check_cancelled()?;
                for piece in window.polyline(piece) {
                    let piece: Vec<_> = piece.iter().map(|&(x, y)| to_pixel(x, y)).collect();
                    trace_line.draw(area, &thin_to_columns(&piece), pixel_scale)?;
                }
            }
        }
        Ok(())
    }

    /// Draws series `index` of the panel.
    pub fn series(&self, index: usize, line: &PreparedSeries, mark: &SeriesMark) -> Result<()> {
        records::check_cancelled()?;
        match &self.geometry.marks[index] {
            Marks::Lines => self.lines(index, line, mark),
            Marks::Points(scatter) => self.points(index, line, mark, scatter),
            Marks::Pairs {
                centre,
                lines,
                summary,
            } => self.pairs(mark, centre, lines, summary),
            Marks::Events { summary, .. } => self.event_summary(mark, summary),
            Marks::Curve(points) => self.curve(mark, points),
            Marks::Bins { bottoms, tops } => self.bins(mark, bottoms, tops),
            Marks::Bars(bars) => self.bars(mark, bars, self.geometry.slots[index]),
            Marks::Cells(cells) => self.cells(cells),
            Marks::Boxes(boxes) => self.boxes(mark, boxes, self.geometry.slots[index]),
            Marks::Map(map) => self.map(map, mark),
        }
    }

    /// A line series: its band, then its paths, broken at missing readings.
    fn lines(&self, index: usize, line: &PreparedSeries, mark: &SeriesMark) -> Result<()> {
        let &Self {
            area,
            to_pixel,
            window,
            pixel_scale,
            geometry,
            components,
            style,
            ..
        } = self;
        let px = |pixels: u32| self.px(pixels);
        let color = mark.color;
        let clip = !window.covers(geometry.extents[index]);
        let line_color = mark.faded(1.0);
        let line_stroke = (mark.width * pixel_scale).round().max(1.0) as u32;
        // Draw contiguous chunks with one shared endpoint so
        // cancellation can interrupt large paths without
        // introducing visible breaks.
        let draw_path = |path: &[(f64, f64)]| -> Result<()> {
            for start in (0..path.len().saturating_sub(1)).step_by(8192) {
                records::check_cancelled()?;
                let mut points: Vec<_> = path[start..(start + 8193).min(path.len())]
                    .iter()
                    .map(|&(x, y)| to_pixel(x, y))
                    .collect();
                points.dedup();
                let points = thin_to_columns(&points);
                if mark.dash == Dash::Solid {
                    draw_line_chunk(area, &points, line_color, line_stroke)?;
                } else {
                    styled::draw_polyline(
                        area,
                        &points,
                        line_color.stroke_width(line_stroke),
                        mark.dash,
                    )?;
                }
            }
            Ok(())
        };
        if let Some(band) = line.bands.get(components.band) {
            let opacity = style.series.band_opacity.unwrap_or(components.band_opacity);
            let fill = color.mix(f64::from(opacity) / 100.0).filled();
            for (path, spreads) in line.paths().iter().zip(band) {
                records::check_cancelled()?;
                for polygon in band_polygons(path, spreads, &window) {
                    let polygon = envelope(
                        polygon
                            .iter()
                            .map(|&(x, low, high)| (to_pixel(x, low), to_pixel(x, high)))
                            .collect(),
                    );
                    if polygon.len() >= 3 {
                        area.draw(&Polygon::new(polygon, fill))
                            .map_err(draw_error)?;
                    }
                }
            }
        }
        for path in line.paths() {
            // Split at missing readings as well as between source identifiers.
            for segment in path.split(|point| point.1.is_none()) {
                let readings: Vec<_> = segment
                    .iter()
                    .filter_map(|(x, y)| y.map(|y| (*x, y)))
                    .collect();
                if let [point] = readings[..] {
                    // A value with no neighbour has no line;
                    // a dot keeps it visible unless hidden.
                    if !components.hide_isolated && window.contains(point) {
                        area.draw(&Circle::new(
                            to_pixel(point.0, point.1),
                            px(3),
                            line_color.filled(),
                        ))
                        .map_err(draw_error)?;
                    }
                } else if clip {
                    for piece in window.polyline(&readings) {
                        draw_path(&piece)?;
                    }
                } else {
                    draw_path(&readings)?;
                }
            }
        }
        Ok(())
    }

    /// Scatter points, one marker per screen position.
    fn points(
        &self,
        index: usize,
        line: &PreparedSeries,
        mark: &SeriesMark,
        scatter: &Scatter,
    ) -> Result<()> {
        let &Self {
            area,
            to_pixel,
            window,
            geometry,
            components,
            ..
        } = self;
        let px = |pixels: u32| self.px(pixels);
        let color = mark.color;
        // One marker per screen position. Opaque markers at
        // one position look the same however many there are,
        // but translucent ones darken as they pile up: the
        // marker is drawn once, as opaque as all of them would
        // be together.
        let radius = px(mark.marker_size.unwrap_or(components.marker_size)).max(1);
        let opacity = mark
            .opacity
            .unwrap_or(f64::from(components.marker_opacity) / 100.0);
        let clip = !window.covers(geometry.extents[index]);
        let mut order = Vec::new();
        let mut counts = std::collections::HashMap::new();
        let points = match (&scatter.moved, &line.data) {
            (Some(moved), _) => Some(moved.as_slice()),
            (None, SeriesData::Points(points)) => Some(points.as_slice()),
            _ => None,
        };
        if let Some(points) = points {
            for (count, &(x, y)) in points.iter().enumerate() {
                if count % 8192 == 0 {
                    records::check_cancelled()?;
                }
                if clip && !window.contains((x, y)) {
                    continue;
                }
                let point = to_pixel(x, y);
                let seen = counts.entry(point).or_insert(0_u32);
                if *seen == 0 {
                    order.push(point);
                }
                *seen += 1;
            }
        }
        for (count, point) in order.into_iter().enumerate() {
            if count % 8192 == 0 {
                records::check_cancelled()?;
            }
            let alpha = if opacity >= 1.0 {
                1.0
            } else {
                stacked_opacity(opacity, counts[&point])
            };
            draw_marker(area, point, radius, mark.marker, color.mix(alpha))?;
        }
        Ok(())
    }

    /// A paired plot's block: each pair faint, the summary bold over them,
    /// and its name above when blocks stand side by side.
    fn pairs(
        &self,
        mark: &SeriesMark,
        centre: &f64,
        lines: &[Vec<(f64, f64)>],
        summary: &[(f64, f64)],
    ) -> Result<()> {
        let &Self {
            area,
            to_pixel,
            window,
            pixel_scale,
            panel_series,
            legend_font,
            y_pixels,
            ..
        } = self;
        let px = |pixels: u32| self.px(pixels);
        let color = mark.color;
        // Each pair faint and thin, the summary bold over them.
        let faint = mark.faded(0.35);
        let pair_line = Stroke {
            color: faint,
            width: mark.width * 0.6,
            dash: mark.dash,
        };
        let radius = px(mark.marker_size.unwrap_or(2)).max(1);
        for line in lines {
            records::check_cancelled()?;
            for piece in window.polyline(line) {
                let piece: Vec<_> = piece.iter().map(|&(x, y)| to_pixel(x, y)).collect();
                pair_line.draw(area, &piece, pixel_scale)?;
            }
            for &point in line {
                if window.contains(point) {
                    draw_marker(area, to_pixel(point.0, point.1), radius, mark.marker, faint)?;
                }
            }
        }
        let bold = Stroke {
            color: opaque(color),
            width: mark.width * 1.75,
            dash: mark.dash,
        };
        for piece in window.polyline(summary) {
            let piece: Vec<_> = piece.iter().map(|&(x, y)| to_pixel(x, y)).collect();
            bold.draw(area, &piece, pixel_scale)?;
        }
        for &point in summary {
            if window.contains(point) {
                draw_marker(
                    area,
                    to_pixel(point.0, point.1),
                    (radius * 5 / 2).max(2),
                    mark.marker,
                    opaque(color),
                )?;
            }
        }
        // Blocks side by side are named over their middles.
        // Each title is cut to its own block's width, so long
        // names do not run into the next block's.
        if panel_series.len() > 1 && (window.x.0..=window.x.1).contains(centre) {
            let (low, high) = lines
                .iter()
                .flatten()
                .chain(summary)
                .fold((*centre, *centre), |(low, high), &(x, _)| {
                    (low.min(x), high.max(x))
                });
            let (left, _) = to_pixel(low - 0.9, window.y.1);
            let (right, _) = to_pixel(high + 0.9, window.y.1);
            let title =
                plot_legend::fit_text(legend_font, plot_text::one_line(&mark.label), right - left)?;
            let (x, _) = to_pixel(*centre, window.y.1);
            let text = TextStyle::from(legend_font.clone())
                .color(&color)
                .pos(Pos::new(HPos::Center, VPos::Top));
            area.draw_text(&title, &text, (x, y_pixels.start + px(4)))
                .map_err(draw_error)?;
        }
        Ok(())
    }

    /// An events plot's summary line, over the bands and traces.
    fn event_summary(&self, mark: &SeriesMark, summary: &[(f64, Option<f64>)]) -> Result<()> {
        let &Self {
            area,
            to_pixel,
            window,
            pixel_scale,
            ..
        } = self;
        let color = mark.color;
        // Bands and traces lie under every summary line,
        // drawn for the whole panel first.
        let bold = Stroke {
            color: opaque(color),
            width: mark.width * 1.25,
            dash: mark.dash,
        };
        for run in summary.split(|point| point.1.is_none()) {
            let run: Vec<(f64, f64)> = run.iter().filter_map(|&(x, y)| Some((x, y?))).collect();
            for piece in window.polyline(&run) {
                let piece: Vec<_> = piece.iter().map(|&(x, y)| to_pixel(x, y)).collect();
                bold.draw(area, &thin_to_columns(&piece), pixel_scale)?;
            }
        }
        Ok(())
    }

    /// A curve, such as an exceedance curve.
    fn curve(&self, mark: &SeriesMark, points: &[(f64, f64)]) -> Result<()> {
        let &Self {
            area,
            to_pixel,
            window,
            pixel_scale,
            ..
        } = self;
        let line = Stroke {
            color: mark.faded(1.0),
            width: mark.width,
            dash: mark.dash,
        };
        for piece in window.polyline(points) {
            records::check_cancelled()?;
            let piece: Vec<_> = piece.iter().map(|&(x, y)| to_pixel(x, y)).collect();
            line.draw(area, &thin_to_columns(&piece), pixel_scale)?;
        }
        Ok(())
    }

    /// A histogram's bins, as bars or a step outline.
    fn bins(&self, mark: &SeriesMark, bottoms: &[f64], tops: &[f64]) -> Result<()> {
        let &Self {
            area,
            to_pixel,
            window,
            pixel_scale,
            geometry,
            panel_series,
            components,
            patch_outline,
            ..
        } = self;
        let color = mark.color;
        let layout = components.histogram;
        // Overlaid histograms show through each other.
        let fill = match mark.opacity {
            Some(opacity) => color.mix(opacity).filled(),
            None if layout == HistogramLayout::Overlay && panel_series.len() > 1 => {
                color.mix(0.5).filled()
            }
            None => color.filled(),
        };
        let mut outline = Vec::new();
        for ((edge, bottom), top) in geometry.edges.windows(2).zip(bottoms).zip(tops) {
            if layout == HistogramLayout::Step {
                outline.push((edge[0], *top));
                outline.push((edge[1], *top));
            } else if top > bottom {
                if let Some([a, b]) = window.rectangle((edge[0], *top), (edge[1], *bottom)) {
                    let corners = (to_pixel(a.0, a.1), to_pixel(b.0, b.1));
                    area.draw(&Rectangle::new([corners.0, corners.1], fill))
                        .map_err(draw_error)?;
                    if let Some(outline) = patch_outline {
                        outline.draw_box(area, corners, pixel_scale)?;
                    }
                }
            }
        }
        if layout == HistogramLayout::Step {
            let (first, last) = (geometry.edges[0], geometry.edges[geometry.edges.len() - 1]);
            outline.insert(0, (first, 0.0));
            outline.push((last, 0.0));
            for piece in window.polyline(&outline) {
                let piece: Vec<_> = piece.into_iter().map(|(x, y)| to_pixel(x, y)).collect();
                Stroke {
                    color: mark.faded(1.0),
                    width: mark.width,
                    dash: mark.dash,
                }
                .draw(area, &piece, pixel_scale)?;
            }
        }
        Ok(())
    }

    /// Bars, or points with their error bars.
    fn bars(&self, mark: &SeriesMark, bars: &[Bar], (offset, slot): (f64, f64)) -> Result<()> {
        let &Self {
            area,
            to_pixel,
            window,
            pixel_scale,
            geometry,
            components,
            foreground,
            hairline,
            patch_outline,
            horizontal,
            ..
        } = self;
        let px = |pixels: u32| self.px(pixels);
        let color = mark.color;
        let points = components.bar_style == BarStyle::Points;
        let last = geometry.rows.len().saturating_sub(1) as f64;
        // Where a category and value sit: categories along X,
        // or up Y from the first at the top on their side.
        let at = |category: f64, value: f64| {
            if horizontal {
                (value, last - category)
            } else {
                (category, value)
            }
        };
        for bar in bars {
            let (shift, width) = bar.place.unwrap_or((offset, slot));
            let centre = bar.category as f64 + shift;
            let half = width / 2.0;
            // A point's error bar lies beneath it.
            if let (true, Some((down, up))) = (points, bar.error) {
                let ends = [at(centre, bar.top - down), at(centre, bar.top + up)];
                if let Some((from, to)) = window.segment(ends[0], ends[1]) {
                    // A cap marks the end of the interval, so
                    // a clipped end gets none.
                    let cap = |end, shown| if end == shown { px(4) } else { 0 };
                    draw_error_bar(
                        area,
                        [to_pixel(from.0, from.1), to_pixel(to.0, to.1)],
                        [cap(ends[0], from), cap(ends[1], to)],
                        foreground.stroke_width(hairline),
                    )?;
                }
            }
            if points {
                let point = at(centre, bar.top);
                if window.contains(point) {
                    let radius = px(mark.marker_size.unwrap_or(4)).max(1);
                    draw_marker(
                        area,
                        to_pixel(point.0, point.1),
                        radius,
                        mark.marker,
                        mark.faded(1.0),
                    )?;
                }
                continue;
            }
            if let Some([a, b]) =
                window.rectangle(at(centre - half, bar.top), at(centre + half, bar.bottom))
            {
                let corners = (to_pixel(a.0, a.1), to_pixel(b.0, b.1));
                let fill = match mark.opacity {
                    Some(opacity) => color.mix(opacity).filled(),
                    None => color.filled(),
                };
                area.draw(&Rectangle::new([corners.0, corners.1], fill))
                    .map_err(draw_error)?;
                if let Some(outline) = patch_outline {
                    outline.draw_box(area, corners, pixel_scale)?;
                }
            }
            // Error bars above the bars, as Matplotlib draws
            // them.
            if let Some((down, up)) = bar.error {
                let ends = [at(centre, bar.top - down), at(centre, bar.top + up)];
                if let Some((from, to)) = window.segment(ends[0], ends[1]) {
                    let cap = |end, shown| if end == shown { px(4) } else { 0 };
                    draw_error_bar(
                        area,
                        [to_pixel(from.0, from.1), to_pixel(to.0, to.1)],
                        [cap(ends[0], from), cap(ends[1], to)],
                        foreground.stroke_width(hairline),
                    )?;
                }
            }
        }
        Ok(())
    }

    /// A heatmap's cells, with marks on cells below a value and the values
    /// written where they fit.
    fn cells(&self, cells: &[(usize, usize, f64)]) -> Result<()> {
        let &Self {
            area,
            to_pixel,
            window,
            pixel_scale,
            geometry,
            components,
            style,
            visual,
            foreground,
            colormap,
            color_range,
            value_font,
            base,
            grid,
            ..
        } = self;
        let px = |pixels: u32| self.px(pixels);
        let (low, high) = color_range.unwrap_or((0.0, 1.0));
        let columns = match &geometry.x_axis {
            XAxis::Categories(names) => names.len(),
            _ => 0,
        };
        if let Some(grid) = grid.filter(|_| columns > 0) {
            // In shares of the whole drawing, which is the
            // canvas at this scale.
            let (width, height) = (
                f64::from(visual.width) * pixel_scale,
                f64::from(visual.height) * pixel_scale,
            );
            let rows = geometry.rows.len();
            let corner = |x: f64, y: f64| {
                let (px, py) = to_pixel(x, y);
                (
                    f64::from(px + base.0) / width,
                    f64::from(py + base.1) / height,
                )
            };
            let (left, top) = corner(-0.5, rows as f64 - 0.5);
            let (right, bottom) = corner(columns as f64 - 0.5, -0.5);
            grid.set(Some(CellGrid {
                left,
                top,
                right,
                bottom,
                columns,
                rows,
            }));
        }
        // Cells below a value are outlined, in red, inside
        // their edges.
        let below = components.cell_below()?;
        let mark_width = px(2).max(1);
        let mark = RGBColor(214, 39, 40);
        let cell_edges = (style.heatmap.edges != LineLook::default())
            .then(|| Stroke::new(opaque(foreground), 1.0).styled(&[&style.heatmap.edges]));
        let texts: Vec<String> = if components.cell_values {
            cells
                .iter()
                .map(|cell| significant_figures(cell.2, 3))
                .collect()
        } else {
            Vec::new()
        };
        // Values are written only when every one fits its cell.
        let corner = to_pixel(0.0, 0.0);
        let next = to_pixel(1.0, 1.0);
        let cell_size = ((next.0 - corner.0).abs(), (next.1 - corner.1).abs());
        let mut written = !texts.is_empty();
        for text in &texts {
            let (width, height) = plot_text::measure(value_font, text)?;
            if width + px(4) > cell_size.0 || height + px(2) > cell_size.1 {
                written = false;
                break;
            }
        }
        for (number, &(column, row, value)) in cells.iter().enumerate() {
            if number % 4096 == 0 {
                records::check_cancelled()?;
            }
            let (x, y) = (column as f64, row as f64);
            let Some([a, b]) = window.rectangle((x - 0.5, y + 0.5), (x + 0.5, y - 0.5)) else {
                continue;
            };
            let [r, g, b_] = colormap.color((value - low) / (high - low));
            let corners = (to_pixel(a.0, a.1), to_pixel(b.0, b.1));
            area.draw(&Rectangle::new(
                [corners.0, corners.1],
                RGBColor(r, g, b_).filled(),
            ))
            .map_err(draw_error)?;
            if let Some(edges) = cell_edges {
                edges.draw_box(area, corners, pixel_scale)?;
            }
            if below.is_some_and(|below| value < below) {
                let (left, right) = (
                    corners.0 .0.min(corners.1 .0),
                    corners.0 .0.max(corners.1 .0),
                );
                let (top, bottom) = (
                    corners.0 .1.min(corners.1 .1),
                    corners.0 .1.max(corners.1 .1),
                );
                // Inset, so neighbours' marks stay apart.
                let inset = mark_width;
                if right - left > 4 * mark_width && bottom - top > 4 * mark_width {
                    area.draw(&Rectangle::new(
                        [
                            (left + inset, top + inset),
                            (right - inset - 1, bottom - inset - 1),
                        ],
                        mark.stroke_width(mark_width as u32),
                    ))
                    .map_err(draw_error)?;
                } else {
                    // Too small to outline: a mark across it.
                    area.draw(&PathElement::new(
                        vec![(left, bottom), (right, top)],
                        mark.stroke_width(1),
                    ))
                    .map_err(draw_error)?;
                }
            }
            if written {
                // Dark text on light cells, light on dark.
                let light =
                    299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b_) >= 128_000;
                let automatic = opaque(if light { BLACK } else { WHITE });
                let value_color = style.heatmap.values.color.map_or(automatic, rgba);
                let style = TextStyle::from(value_font.clone())
                    .color(&value_color)
                    .pos(Pos::new(HPos::Center, VPos::Center));
                area.draw_text(&texts[number], &style, to_pixel(x, y))
                    .map_err(draw_error)?;
            }
        }
        Ok(())
    }

    /// Boxes with whiskers, medians, outliers and means.
    fn boxes(
        &self,
        mark: &SeriesMark,
        boxes: &[(usize, BoxStats)],
        (offset, slot): (f64, f64),
    ) -> Result<()> {
        let &Self {
            area,
            to_pixel,
            window,
            pixel_scale,
            components,
            style,
            foreground,
            background,
            stroke,
            hairline,
            outline,
            ..
        } = self;
        let px = |pixels: u32| self.px(pixels);
        let color = mark.color;
        // Boxes take most of their slot, leaving a gap between
        // neighbours.
        let half = slot * 0.4;
        let edge = foreground.stroke_width(hairline);
        let parts = &style.boxes;
        let whiskers = (parts.whiskers != LineLook::default())
            .then(|| Stroke::new(opaque(foreground), 1.0).styled(&[&parts.whiskers]));
        let median = (parts.median != LineLook::default())
            .then(|| Stroke::new(opaque(foreground), 2.0).styled(&[&parts.median]));
        for (category, stats) in boxes {
            let centre = *category as f64 + offset;
            // A violin's outline, with a slim box inside it.
            let violin = components.violin && !stats.shape.is_empty();
            let box_half = if violin { half * 0.12 } else { half };
            if violin {
                let inside = clip_shape(&stats.shape, window.y);
                for piece in inside {
                    let outline: Vec<(i32, i32)> = piece
                        .iter()
                        .map(|&(y, width)| to_pixel(centre - width * half, y))
                        .chain(
                            piece
                                .iter()
                                .rev()
                                .map(|&(y, width)| to_pixel(centre + width * half, y)),
                        )
                        .collect();
                    if outline.len() >= 3 {
                        area.draw(&Polygon::new(
                            outline.clone(),
                            color.mix(mark.opacity.unwrap_or(0.8)).filled(),
                        ))
                        .map_err(draw_error)?;
                        let mut closed = outline;
                        closed.push(closed[0]);
                        area.draw(&PathElement::new(closed, edge))
                            .map_err(draw_error)?;
                    }
                }
            }
            if let Some([a, b]) =
                window.rectangle((centre - box_half, stats.q3), (centre + box_half, stats.q1))
            {
                let corners = [to_pixel(a.0, a.1), to_pixel(b.0, b.1)];
                let fill = if violin {
                    opaque(foreground).filled()
                } else {
                    color.mix(mark.opacity.unwrap_or(0.8)).filled()
                };
                area.draw(&Rectangle::new(corners, fill))
                    .map_err(draw_error)?;
                if !violin {
                    outline.draw_box(area, (corners[0], corners[1]), pixel_scale)?;
                }
            }
            // A violin's whiskers have no caps: its outline shows the ends.
            let cap = if violin {
                0
            } else {
                (to_pixel(centre + half / 2.0, 0.0).0 - to_pixel(centre, 0.0).0).max(1)
            };
            for (from, to) in [
                (stats.q3, stats.high_whisker),
                (stats.q1, stats.low_whisker),
            ] {
                let Some((shown_from, shown_to)) = window.segment((centre, from), (centre, to))
                else {
                    continue;
                };
                // The whisker's cap marks its end, so only an
                // end that shows gets one.
                let end_cap = if shown_to.1 == to { cap } else { 0 };
                let ends = [
                    to_pixel(shown_from.0, shown_from.1),
                    to_pixel(shown_to.0, shown_to.1),
                ];
                match whiskers {
                    Some(whiskers) => {
                        whiskers.draw(area, &ends, pixel_scale)?;
                        if end_cap > 0 {
                            let (x, y) = ends[1];
                            whiskers.draw(
                                area,
                                &[(x - end_cap, y), (x + end_cap, y)],
                                pixel_scale,
                            )?;
                        }
                    }
                    None => draw_error_bar(area, ends, [0, end_cap], edge)?,
                }
            }
            if violin && window.contains((centre, stats.median)) {
                // A light dot on the slim box marks the median.
                let point = to_pixel(centre, stats.median);
                area.draw(&Circle::new(point, px(3), background.filled()))
                    .map_err(draw_error)?;
            } else if window.contains((centre, stats.median)) {
                let ends = [
                    to_pixel(centre - half, stats.median),
                    to_pixel(centre + half, stats.median),
                ];
                match median {
                    Some(median) => median.draw(area, &ends, pixel_scale)?,
                    None => area
                        .draw(&PathElement::new(ends, foreground.stroke_width(stroke)))
                        .map_err(draw_error)?,
                }
            }
            if components.outliers {
                for &value in &stats.outliers {
                    if window.contains((centre, value)) {
                        let point = to_pixel(centre, value);
                        if parts.outliers == Default::default() {
                            area.draw(&Circle::new(point, px(3), edge))
                                .map_err(draw_error)?;
                        } else {
                            draw_point(
                                area,
                                point,
                                &parts.outliers,
                                (opaque(foreground), None),
                                pixel_scale,
                            )?;
                        }
                    }
                }
            }
            if components.means && window.contains((centre, stats.mean)) {
                let point = to_pixel(centre, stats.mean);
                if parts.means == Default::default() {
                    area.draw(&Circle::new(point, px(3), background.filled()))
                        .map_err(draw_error)?;
                    area.draw(&Circle::new(point, px(3), edge))
                        .map_err(draw_error)?;
                } else {
                    draw_point(
                        area,
                        point,
                        &parts.means,
                        (opaque(foreground), Some(opaque(background))),
                        pixel_scale,
                    )?;
                }
            }
        }
        Ok(())
    }

    /// A scatter plot's line of identity (or of no difference, in a
    /// Bland–Altman plot), each group's bias and limits of agreement, and its
    /// fitted line.
    pub fn scatter_lines(&self, marks: &[SeriesMark], axes: &PlotAxes) -> Result<()> {
        let &Self {
            area,
            to_pixel,
            window,
            pixel_scale,
            geometry,
            panel_series,
            components,
            style,
            foreground,
            background,
            stroke,
            hairline,
            ..
        } = self;

        let agreement_view = components.scatter_view == ScatterView::Agreement;
        if components.identity_line && axes.x_log != axes.y_log {
            // Y = X with one log axis is a curve, drawn through many
            // points across the window.
            let points: Vec<(f64, f64)> = (0..=400)
                .filter_map(|step| {
                    let x = window.x.0 + (window.x.1 - window.x.0) * f64::from(step) / 400.0;
                    let value = if axes.x_log { 10f64.powf(x) } else { x };
                    let y = if axes.y_log {
                        (value > 0.0).then(|| value.log10())?
                    } else {
                        value
                    };
                    Some((x, y))
                })
                .collect();
            let line = Stroke {
                color: faded(opaque(foreground), 0.7),
                width: 2.0,
                dash: Dash::Dashed,
            }
            .styled(&[&style.scatter.identity]);
            for piece in window.polyline(&points) {
                let piece: Vec<_> = piece.iter().map(|&(x, y)| to_pixel(x, y)).collect();
                line.draw(area, &piece, pixel_scale)?;
            }
        } else if components.identity_line {
            // Y = X, or no difference in a Bland–Altman plot.
            let ends = if agreement_view {
                ((window.x.0, 0.0), (window.x.1, 0.0))
            } else {
                let low = window.x.0.min(window.y.0);
                let high = window.x.1.max(window.y.1);
                ((low, low), (high, high))
            };
            if let Some((a, b)) = window.segment(ends.0, ends.1) {
                let ends = [to_pixel(a.0, a.1), to_pixel(b.0, b.1)];
                if style.scatter.identity == LineLook::default() {
                    draw_styled_segment(
                        area,
                        ends,
                        foreground.mix(0.7).stroke_width(stroke),
                        LineStyle::Dashed,
                    )?;
                } else {
                    Stroke {
                        color: faded(opaque(foreground), 0.7),
                        width: 2.0,
                        dash: Dash::Dashed,
                    }
                    .styled(&[&style.scatter.identity])
                    .draw(area, &ends, pixel_scale)?;
                }
            }
        }
        for &index in panel_series {
            let Marks::Points(scatter) = &geometry.marks[index] else {
                continue;
            };
            let color = marks[index].color;
            if let Some(agreement) = scatter.agreement {
                let (low, high) = agreement.limits();
                for (value, line_style, look) in [
                    (agreement.bias, LineStyle::Solid, &style.scatter.bias),
                    (low, LineStyle::Dashed, &style.scatter.limits),
                    (high, LineStyle::Dashed, &style.scatter.limits),
                ] {
                    if let Some((a, b)) = window.segment((window.x.0, value), (window.x.1, value)) {
                        let ends = [to_pixel(a.0, a.1), to_pixel(b.0, b.1)];
                        if *look == LineLook::default() {
                            draw_styled_segment(
                                area,
                                ends,
                                color.stroke_width(stroke),
                                line_style,
                            )?;
                        } else {
                            let dash = if line_style == LineStyle::Dashed {
                                Dash::Dashed
                            } else {
                                Dash::Solid
                            };
                            Stroke {
                                color: opaque(color),
                                width: 2.0,
                                dash,
                            }
                            .styled(&[look])
                            .draw(area, &ends, pixel_scale)?;
                        }
                    }
                }
            }
            if let Some(fit) = scatter.fit {
                let (x0, x1) = scatter.x_span;
                if let Some((a, b)) = window.segment((x0, fit.at(x0)), (x1, fit.at(x1))) {
                    let ends = [to_pixel(a.0, a.1), to_pixel(b.0, b.1)];
                    let fit = Stroke::new(opaque(color), 2.0).styled(&[&style.scatter.fit]);
                    // A halo keeps the line clear of the points beneath.
                    let width = fit.pixels(pixel_scale);
                    area.draw(&PathElement::new(
                        ends,
                        background.stroke_width(width + 2 * hairline),
                    ))
                    .map_err(draw_error)?;
                    if style.scatter.fit == LineLook::default() {
                        area.draw(&PathElement::new(ends, color.stroke_width(stroke)))
                            .map_err(draw_error)?;
                    } else {
                        fit.draw(area, &ends, pixel_scale)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Reference ranges, shaded, beneath the gridlines as Matplotlib's spans
    /// lie beneath its grid.
    pub fn reference_ranges(&self, references: &[(&ReferenceLine, Reference)]) -> Result<()> {
        let &Self {
            area,
            to_pixel,
            window,
            style,
            ..
        } = self;
        for (line, reference) in references {
            let Reference::Range(low, high) = *reference else {
                continue;
            };
            let corners = match line.axis {
                ReferenceAxis::Y => window.rectangle((window.x.0, high), (window.x.1, low)),
                ReferenceAxis::X => window.rectangle((low, window.y.1), (high, window.y.0)),
            };
            if let Some([a, b]) = corners {
                let [r, g, b_] = line.color;
                let opacity = style
                    .references
                    .range_opacity
                    .map_or(0.2, |percent| f64::from(percent) / 100.0);
                area.draw(&Rectangle::new(
                    [to_pixel(a.0, a.1), to_pixel(b.0, b.1)],
                    RGBColor(r, g, b_).mix(opacity).filled(),
                ))
                .map_err(draw_error)?;
            }
        }
        Ok(())
    }

    /// Reference lines, then every label above them, each on a backing of
    /// the background so that lines and points do not run through it.
    pub fn references(
        &self,
        references: &[(&ReferenceLine, Reference)],
        reference_font: &FontDesc<'_>,
    ) -> Result<()> {
        let &Self {
            area,
            to_pixel,
            window,
            pixel_scale,
            style,
            background,
            stroke,
            x_pixels,
            y_pixels,
            ..
        } = self;
        let px = |pixels: u32| self.px(pixels);
        // Lines first, then every label above them, each on a backing of
        // the background so that lines and points do not run through it.
        // Labels of vertical lines and ranges run up beside them, which
        // keeps neighbours from overlapping.
        let mut labels: Vec<(String, RGBColor, (i32, i32), bool)> = Vec::new();
        let nudge = px(4);
        let reference_stroke = style.references.width.map_or(stroke, |width| {
            (width.pixels() * pixel_scale).round().max(1.0) as u32
        });
        for (line, reference) in references {
            let [r, g, b] = line.color;
            let color = RGBColor(r, g, b);
            let label_color = style
                .references
                .labels
                .color
                .map_or(color, |own| RGBColor(own.rgb[0], own.rgb[1], own.rgb[2]));
            let label = unescape(line.label.trim());
            let (low, high) = reference.span();
            let size = if label.is_empty() {
                (0, 0)
            } else {
                plot_text::measure(reference_font, &label)?
            };
            let upright = (size.1, size.0);
            match (line.axis, *reference) {
                (ReferenceAxis::Y, Reference::Line(value)) => {
                    let Some((a, b)) = window.segment((window.x.0, value), (window.x.1, value))
                    else {
                        continue;
                    };
                    let (a, b) = (to_pixel(a.0, a.1), to_pixel(b.0, b.1));
                    draw_styled_segment(
                        area,
                        [a, b],
                        color.stroke_width(reference_stroke),
                        line.style,
                    )?;
                    // Above the line at its right end, or below it near
                    // the top of the box.
                    let top = if a.1 - nudge - size.1 >= y_pixels.start {
                        a.1 - nudge - size.1
                    } else {
                        a.1 + nudge
                    };
                    labels.push((label, label_color, (b.0 - nudge - size.0, top), false));
                }
                (ReferenceAxis::X, Reference::Line(value)) => {
                    let Some((a, b)) = window.segment((value, window.y.0), (value, window.y.1))
                    else {
                        continue;
                    };
                    let (a, b) = (to_pixel(a.0, a.1), to_pixel(b.0, b.1));
                    draw_styled_segment(
                        area,
                        [a, b],
                        color.stroke_width(reference_stroke),
                        line.style,
                    )?;
                    // Right of the line at the top, or left of it near
                    // the right of the box.
                    let clear = nudge + reference_stroke as i32 / 2;
                    let left = if a.0 + clear + upright.0 <= x_pixels.end {
                        a.0 + clear
                    } else {
                        a.0 - clear - upright.0
                    };
                    labels.push((label, label_color, (left, y_pixels.start + nudge), true));
                }
                // A range's label sits inside it, at its top right (Y)
                // or along its left edge (X).
                (ReferenceAxis::Y, Reference::Range(..)) => {
                    if high >= window.y.0 && low <= window.y.1 {
                        let corner = to_pixel(window.x.1, high.min(window.y.1));
                        labels.push((
                            label,
                            label_color,
                            (corner.0 - nudge - size.0, corner.1 + nudge),
                            false,
                        ));
                    }
                }
                (ReferenceAxis::X, Reference::Range(..)) => {
                    if high >= window.x.0 && low <= window.x.1 {
                        let corner = to_pixel(low.max(window.x.0), window.y.1);
                        labels.push((
                            label,
                            label_color,
                            (corner.0 + nudge, corner.1 + nudge),
                            true,
                        ));
                    }
                }
            }
        }
        for (label, color, top_left, rotated) in labels {
            if !label.is_empty() {
                draw_label(
                    area,
                    &label,
                    reference_font,
                    (color, background),
                    top_left,
                    rotated,
                    px(2),
                )?;
            }
        }
        Ok(())
    }

    /// Each group's fit and agreement, its share above each vertical line of
    /// an exceedance curve, or its count of events, in its colour, in a
    /// corner the legend does not take.
    pub fn summary(
        &self,
        marks: &[SeriesMark],
        references: &[(&ReferenceLine, Reference)],
        look: &SummaryLook<'_>,
    ) -> Result<()> {
        let &Self {
            area,
            geometry,
            panel_series,
            components,
            style,
            visual,
            background,
            plot_type,
            x_pixels,
            y_pixels,
            ..
        } = self;
        let px = |pixels: u32| self.px(pixels);
        let &SummaryLook {
            axes,
            legend: settings,
            text_styles,
            legend_size,
            row_gap,
        } = look;
        use LegendPosition::*;
        // Each group's share above each vertical line of an exceedance
        // curve, as for the fit summary below.
        let exceedance = plot_type == PlotType::Histogram && components.histogram_view.is_curve();
        let cumulative = components.histogram_view == HistogramView::Ecdf;
        let levels: Vec<(&str, f64)> = references
            .iter()
            .filter_map(|(line, reference)| match (line.axis, reference) {
                (ReferenceAxis::X, Reference::Line(value)) if exceedance => {
                    Some((line.value.trim(), *value))
                }
                _ => None,
            })
            .collect();
        let events = plot_type == PlotType::Events;
        if (plot_type == PlotType::Scatter && (components.fit_summary || components.error_metrics))
            || !levels.is_empty()
            || events
        {
            // Each group's fit and agreement, in its colour, in a corner
            // the legend does not take.
            let color_of = |index: usize| marks[index].color;
            let shares = panel_series.iter().flat_map(|&index| {
                let curve = match &geometry.marks[index] {
                    Marks::Curve(curve) => curve.as_slice(),
                    _ => &[],
                };
                // A label of several lines takes one in the summary.
                let label = plot_text::one_line(&marks[index].label);
                levels
                    .iter()
                    .filter(move |_| !curve.is_empty())
                    .map(move |(text, level)| {
                        let label = &label;
                        (
                            if cumulative {
                                format!(
                                    "{label}: {}% at or below {text}",
                                    significant_figures(share_at_or_below(curve, *level), 3)
                                )
                            } else {
                                format!(
                                    "{label}: {}% above {text}",
                                    significant_figures(share_above(curve, *level), 3)
                                )
                            },
                            color_of(index),
                        )
                    })
            });
            // How many events each group's summary is of, after its name.
            let counts: Vec<(String, String, RGBColor)> = panel_series
                .iter()
                .filter_map(|&index| {
                    let Marks::Events { traces, .. } = &geometry.marks[index] else {
                        return None;
                    };
                    let count = traces.len();
                    let events = if count == 1 { "event" } else { "events" };
                    Some((
                        plot_text::one_line(&marks[index].label),
                        format!(": {count} {events}"),
                        color_of(index),
                    ))
                })
                .collect();
            let rows: Vec<(String, RGBColor)> = shares
                .chain(
                    counts
                        .iter()
                        .map(|(label, count, color)| (format!("{label}{count}"), *color)),
                )
                .chain(
                    panel_series
                        .iter()
                        .filter_map(|&index| match &geometry.marks[index] {
                            Marks::Points(scatter) => Some((index, scatter)),
                            _ => None,
                        })
                        .flat_map(|(index, scatter)| {
                            let written = components.fit_summary;
                            [
                                scatter
                                    .agreement
                                    .filter(|_| written)
                                    .map(|agreement| agreement.summary()),
                                scatter
                                    .fit
                                    .filter(|_| written)
                                    .map(|fit| fit.summary_on(axes.x_log, axes.y_log)),
                                scatter.errors.map(|errors| errors.summary()),
                            ]
                            .into_iter()
                            .flatten()
                            .map(move |text| (text, color_of(index)))
                        }),
                )
                .collect();
            if !rows.is_empty() {
                let summary = &style.scatter.summary;
                let (font, _) = text_styles
                    .resolve(&summary.over(&style.legend.entries), visual.legend_size)?;
                // Long group names are cut so the counts take at most
                // two fifths of the plot's width.
                let rows = if counts.is_empty() {
                    rows
                } else {
                    let limit = (x_pixels.end - x_pixels.start) * 2 / 5;
                    counts
                        .iter()
                        .map(|(label, count, color)| {
                            let room = limit - plot_text::measure(&font, count)?.0;
                            let label = plot_legend::fit_text(&font, label.clone(), room)?;
                            Ok((format!("{label}{count}"), *color))
                        })
                        .collect::<Result<Vec<_>>>()?
                };
                let sizes = rows
                    .iter()
                    .map(|(text, _)| plot_text::measure(&font, text))
                    .collect::<Result<Vec<_>>>()?;
                let row_height = sizes.iter().map(|size| size.1).max().unwrap_or(0) + row_gap;
                let padding = px(4);
                let box_size = (
                    sizes.iter().map(|size| size.0).max().unwrap_or(0) + 2 * padding,
                    row_height * rows.len() as i32 - row_gap + 2 * padding,
                );
                let inset = px(legend_size / 2);
                let inside = settings.show && settings.inside;
                let legend_top_left = inside && matches!(settings.position, TopLeft | Top | Left);
                let legend_top_right = inside && matches!(settings.position, TopRight | Right);
                let top_left = (x_pixels.start + inset, y_pixels.start + inset);
                let top_right = (x_pixels.end - inset - box_size.0, y_pixels.start + inset);
                let bottom_right = (
                    x_pixels.end - inset - box_size.0,
                    y_pixels.end - inset - box_size.1,
                );
                let bottom_left = (x_pixels.start + inset, y_pixels.end - inset - box_size.1);
                // Exceedance curves start high at the left and fall away,
                // leaving the top right clear.
                let corner = match (exceedance, legend_top_left, legend_top_right) {
                    (true, _, true) => bottom_left,
                    (true, _, false) => top_right,
                    (false, true, _) => bottom_right,
                    (false, false, _) => top_left,
                };
                area.draw(&Rectangle::new(
                    [corner, (corner.0 + box_size.0, corner.1 + box_size.1)],
                    background.mix(0.8).filled(),
                ))
                .map_err(draw_error)?;
                for (row, (text, color)) in rows.iter().enumerate() {
                    let color = summary.color.map_or(opaque(*color), rgba);
                    let style = TextStyle::from(font.clone())
                        .color(&color)
                        .pos(Pos::new(HPos::Left, VPos::Top));
                    area.draw_text(
                        text,
                        &style,
                        (
                            corner.0 + padding,
                            corner.1 + padding + row as i32 * row_height,
                        ),
                    )
                    .map_err(draw_error)?;
                }
            }
        }
        Ok(())
    }
}

/// The parts of a violin's outline, (value, width) in value order, within
/// the window's values `(low, high)`, ending at its edges.
fn clip_shape(shape: &[(f64, f64)], (low, high): (f64, f64)) -> Vec<Vec<(f64, f64)>> {
    let at = |a: (f64, f64), b: (f64, f64), y: f64| {
        let t = (y - a.0) / (b.0 - a.0);
        (y, a.1 + (b.1 - a.1) * t)
    };
    let inside = |y: f64| y >= low && y <= high;
    let mut pieces = Vec::new();
    let mut piece: Vec<(f64, f64)> = Vec::new();
    for (index, &point) in shape.iter().enumerate() {
        if let Some(&previous) = index.checked_sub(1).map(|i| &shape[i]) {
            for edge in [low, high] {
                let crosses = (previous.0 < edge) != (point.0 < edge);
                if crosses && previous.0 != point.0 {
                    let cut = at(previous, point, edge);
                    if inside(previous.0) {
                        piece.push(cut);
                        pieces.push(std::mem::take(&mut piece));
                    } else {
                        piece.push(cut);
                    }
                }
            }
        }
        if inside(point.0) {
            piece.push(point);
        }
    }
    if !piece.is_empty() {
        pieces.push(piece);
    }
    pieces.retain(|piece| piece.len() >= 2);
    pieces
}

#[cfg(test)]
mod violin_tests {
    use super::*;

    #[test]
    fn violins_are_cut_at_the_window() {
        let shape = [(0.0, 0.0), (2.0, 1.0), (4.0, 0.5), (6.0, 0.0)];
        assert_eq!(clip_shape(&shape, (-1.0, 10.0)), [shape.to_vec()]);
        assert_eq!(
            clip_shape(&shape, (1.0, 5.0)),
            [vec![(1.0, 0.5), (2.0, 1.0), (4.0, 0.5), (5.0, 0.25)]]
        );
        assert!(clip_shape(&shape, (7.0, 9.0)).is_empty());
    }
}
