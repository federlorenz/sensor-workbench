//! What each plot type draws, in plot units: its marks, each series'
//! extent and the X axis, worked out from the prepared data before any
//! layout. One function per plot type; `geometry` picks among them.
use super::{
    events, exceedance_curve, heatmap_names, union, Bar, Geometry, Marks, Panel, PreparedPlot,
    PreparedSeries, Scatter, XAxis,
};
use crate::render::plot_marks::{bar_value, bin_edges, error_bar, histogram, normalise, BoxStats};
use crate::{
    dataset::Value,
    line_plot::{SeriesData, CATEGORY_SEPARATOR},
    plot_view::{
        BarOrder, BarStatistic, BarStyle, EventSource, HistogramLayout, HistogramView, PairSummary,
        PlotComponents, PlotType, ScatterFit, ScatterView,
    },
    query::display_view_cell,
    records,
    scatter_fit::{agreement_point, Agreement, LinearFit},
};
use anyhow::{anyhow, Result};
use std::collections::{BTreeMap, BTreeSet};

pub fn geometry(
    plot: &PreparedPlot,
    components: &PlotComponents,
    panels: &[Panel],
) -> Result<Geometry> {
    match plot.general.plot_type {
        PlotType::Paired => paired(plot, components, panels),
        PlotType::Events => event_traces(plot, components),
        PlotType::Line => lines(plot, components),
        PlotType::Scatter => scatter(plot, components),
        PlotType::Heatmap => heatmap(plot, components),
        PlotType::Histogram if components.histogram_view.is_curve() => {
            exceedance(plot, components.histogram_view == HistogramView::Ecdf)
        }
        PlotType::Histogram => bins(plot, components, panels),
        PlotType::Box => boxes(plot, components, panels),
        PlotType::Bar => bars(plot, components, panels),
        PlotType::Map => super::map_marks::geometry(plot, components),
    }
}

impl Geometry {
    /// A geometry of `marks` and their `extents`, with each series in the
    /// middle of its category and none of the extras some plot types have.
    pub(super) fn plain(
        x_axis: XAxis,
        marks: Vec<Marks>,
        extents: Vec<super::Extent>,
        zero_based: bool,
    ) -> Self {
        let slots = vec![(0.0, 0.8); marks.len()];
        Self {
            x_axis,
            marks,
            extents,
            zero_based,
            slots,
            edges: Vec::new(),
            rows: Vec::new(),
            horizontal: false,
            cell_range: None,
            single_readings: false,
        }
    }
}

/// The readings in each category of a series.
fn values(line: &PreparedSeries) -> &[(Value, Vec<f64>)] {
    match &line.data {
        SeriesData::Values(categories) => categories,
        _ => &[],
    }
}

/// The readings in each cell of a series, by its column and row values.
fn cells(line: &PreparedSeries) -> &[((Value, Value), Vec<f64>)] {
    match &line.data {
        SeriesData::Cells(cells) => cells,
        _ => &[],
    }
}

/// The distinct box or bar categories across every series, in order.
fn category_values(plot: &PreparedPlot) -> Vec<&Value> {
    let distinct: BTreeSet<&Value> = plot
        .series
        .iter()
        .flat_map(|line| match &line.data {
            SeriesData::Values(categories) => categories.as_slice(),
            _ => &[],
        })
        .map(|(category, _)| category)
        .collect();
    distinct.into_iter().collect()
}

/// The names the category axis shows for `values`; a combination of
/// several X columns' values shows them joined with a dot.
fn category_names(plot: &PreparedPlot, values: &[&Value]) -> Vec<String> {
    let fields = &plot.general.x;
    values
        .iter()
        .map(|value| match (fields.as_slice(), value) {
            ([], _) => String::new(),
            (_, Value::Missing) => "Missing".into(),
            ([field], value) => display_view_cell(field, (*value).clone()),
            (_, Value::Text(text)) => text.replace(CATEGORY_SEPARATOR, " · "),
            (fields, value) => display_view_cell(&fields[0], (*value).clone()),
        })
        .collect()
}

/// The X columns a plot was prepared with, and its box or bar categories by
/// name in their own order; no names for a plot without category columns.
pub fn plot_categories(plot: &PreparedPlot) -> (Vec<String>, Vec<String>) {
    let x = plot.general.x.clone();
    if x.is_empty() || !matches!(plot.general.plot_type, PlotType::Box | PlotType::Bar) {
        return (x, Vec::new());
    }
    let names = category_names(plot, &category_values(plot));
    (x, names)
}

/// The positions in `names` in the order `order` puts them: the names it
/// lists first, then the rest in their own order.
pub fn ordered_categories(names: &[String], order: &[String]) -> Vec<usize> {
    let mut seen = BTreeSet::new();
    let mut positions: Vec<usize> = order
        .iter()
        .filter_map(|name| names.iter().position(|candidate| candidate == name))
        .filter(|index| seen.insert(*index))
        .collect();
    positions.extend((0..names.len()).filter(|index| !seen.contains(index)));
    positions
}

/// The positions in `names` of the categories drawn, in the order drawn,
/// leaving out hidden ones.
fn shown_categories(names: &[String], components: &PlotComponents) -> Vec<usize> {
    let mut shown = ordered_categories(names, &components.category_order);
    shown.retain(|&index| !components.hidden_categories.contains(&names[index]));
    shown
}

/// Box and bar categories as the plot's settings show and order them.
struct Categories<'a> {
    /// Every category in the data, in order.
    values: Vec<&'a Value>,
    /// Where each of `values` is drawn, if it is shown.
    place: Vec<Option<usize>>,
    /// The names of the categories drawn, in the order drawn.
    names: Vec<String>,
}

impl<'a> Categories<'a> {
    fn new(plot: &'a PreparedPlot, components: &PlotComponents) -> Self {
        let values = category_values(plot);
        let all_names = category_names(plot, &values);
        let shown = shown_categories(&all_names, components);
        let mut place = vec![None; values.len()];
        for (position, &index) in shown.iter().enumerate() {
            place[index] = Some(position);
        }
        let names = shown
            .iter()
            .map(|&index| all_names[index].clone())
            .collect();
        Self {
            values,
            place,
            names,
        }
    }

    /// Where `value`'s category is drawn; `None` when it is hidden.
    fn index(&self, value: &Value) -> Option<usize> {
        self.values
            .iter()
            .position(|category| *category == value)
            .and_then(|index| self.place[index])
    }

    /// The X extent of the categories drawn.
    fn extent(&self) -> (f64, f64) {
        (-0.5, self.names.len() as f64 - 0.5)
    }
}

/// Side-by-side slots within each category, among a panel's series, for
/// box plots and unstacked bars.
fn category_slots(series: usize, panels: &[Panel]) -> Vec<(f64, f64)> {
    let mut slots = vec![(0.0, 0.8); series];
    for panel in panels {
        let width = 0.8 / panel.series.len() as f64;
        for (position, &index) in panel.series.iter().enumerate() {
            slots[index] = (-0.4 + width * (position as f64 + 0.5), width);
        }
    }
    slots
}

/// A paired plot: each series in its panel gets a block of the conditions,
/// with each pair's line across them and a summary line over the pairs.
fn paired(plot: &PreparedPlot, components: &PlotComponents, panels: &[Panel]) -> Result<Geometry> {
    let series = &plot.series;
    let mut marks = Vec::with_capacity(series.len());
    let mut extents = Vec::with_capacity(series.len());
    // The conditions in order, across every series.
    let conditions: Vec<&Value> = series
        .iter()
        .flat_map(|line| cells(line).iter().map(|(key, _)| &key.0))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let condition_at: BTreeMap<&Value, usize> = conditions
        .iter()
        .enumerate()
        .map(|(index, value)| (*value, index))
        .collect();
    let names = heatmap_names(plot.general.x.first(), &conditions);
    // Each series in its panel gets a block of the conditions, with
    // a gap between blocks.
    let mut block = vec![0; series.len()];
    for panel in panels {
        for (position, &index) in panel.series.iter().enumerate() {
            block[index] = position;
        }
    }
    let blocks = block.iter().max().map_or(1, |last| last + 1);
    let width = conditions.len() + 1;
    let mut category_names = Vec::new();
    for index in 0..blocks {
        if index > 0 {
            category_names.push(String::new());
        }
        category_names.extend(names.iter().cloned());
    }
    let x_extent = (-0.5, category_names.len() as f64 - 0.5);
    for (index, line) in series.iter().enumerate() {
        records::check_cancelled()?;
        let start = (block[index] * width) as f64;
        // Each pair's statistic at each condition it has.
        let mut pairs: BTreeMap<&Value, Vec<Option<f64>>> = BTreeMap::new();
        for ((condition, pair), readings) in cells(line) {
            if let Some(value) = bar_value(readings, components.statistic) {
                if value.is_finite() {
                    pairs
                        .entry(pair)
                        .or_insert_with(|| vec![None; conditions.len()])[condition_at[condition]] =
                        Some(value);
                }
            }
        }
        // Each pair's line, broken where it lacks a condition.
        let mut lines: Vec<Vec<(f64, f64)>> = Vec::new();
        for values in pairs.values() {
            let mut piece = Vec::new();
            for (condition, value) in values.iter().enumerate() {
                match value {
                    Some(value) => piece.push((start + condition as f64, *value)),
                    None if !piece.is_empty() => lines.push(std::mem::take(&mut piece)),
                    None => {}
                }
            }
            if !piece.is_empty() {
                lines.push(piece);
            }
        }
        let summary: Vec<(f64, f64)> = (0..conditions.len())
            .filter_map(|condition| {
                let mut values: Vec<f64> = pairs
                    .values()
                    .filter_map(|values| values[condition])
                    .collect();
                let statistic = match components.pair_summary {
                    PairSummary::None => return None,
                    PairSummary::Mean => BarStatistic::Mean,
                    PairSummary::Median => BarStatistic::Median,
                };
                values.sort_by(f64::total_cmp);
                bar_value(&values, statistic).map(|value| (start + condition as f64, value))
            })
            .collect();
        let y = union(
            lines
                .iter()
                .flatten()
                .chain(&summary)
                .map(|(_, value)| (*value, *value)),
        );
        extents.push((x_extent, y));
        marks.push(Marks::Pairs {
            centre: start + (conditions.len() as f64 - 1.0) / 2.0,
            lines,
            summary,
        });
    }
    Ok(Geometry::plain(
        XAxis::Categories(category_names),
        marks,
        extents,
        false,
    ))
}

/// An events plot: each group's traces around its events, their summary
/// and band, over minutes before and after each event's start.
fn event_traces(plot: &PreparedPlot, components: &PlotComponents) -> Result<Geometry> {
    let series = &plot.series;
    let mut marks: Vec<Marks> = Vec::with_capacity(series.len());
    let mut extents = Vec::with_capacity(series.len());
    let settings = &components.events;
    let before = f64::from(settings.before_minutes);
    let after = f64::from(settings.after_minutes);
    let level = settings.level()?;
    let marker = plot.general.marker.first();
    for line in series {
        records::check_cancelled()?;
        let starts: Vec<Vec<f64>> = match settings.source {
            EventSource::Level => {
                let level = level.ok_or_else(|| {
                    anyhow!(
                        "Set the level readings rise above to start an event, under \
                         Components."
                    )
                })?;
                let gap = f64::from(settings.gap_minutes) * 60_000.0;
                line.paths()
                    .iter()
                    .map(|path| events::level_starts(path, level, gap))
                    .collect()
            }
            EventSource::Marker => {
                let field = marker.ok_or_else(|| {
                    anyhow!(
                        "Choose a marker column under General to start events where \
                         it changes."
                    )
                })?;
                line.marker_changes
                    .iter()
                    .map(|changes| events::marker_starts(changes, field, &settings.marker_value))
                    .collect()
            }
        };
        let traces: Vec<events::Trace> = line
            .paths()
            .iter()
            .zip(&starts)
            .flat_map(|(path, starts)| {
                events::traces(path, starts, before * 60_000.0, after * 60_000.0)
            })
            .collect();
        let (summary, band) =
            events::summary(&traces, (before, after), settings.summary, settings.band);
        // The window shows in full; Y spans what is drawn.
        let shown_traces = settings.traces.then_some(&traces).into_iter().flatten();
        let y = union(
            shown_traces
                .flatten()
                .flatten()
                .map(|point| point.1)
                .chain(summary.iter().filter_map(|point| point.1))
                .chain(band.iter().flatten().flat_map(|(low, high)| [*low, *high]))
                .map(|value| (value, value)),
        );
        extents.push(((-before, after), y));
        marks.push(Marks::Events {
            traces,
            summary,
            band,
        });
    }
    let found = marks
        .iter()
        .any(|marks| matches!(marks, Marks::Events { traces, .. } if !traces.is_empty()));
    if !found {
        let why = match (settings.source, settings.marker_value.trim()) {
            (EventSource::Level, _) => format!(
                "no reading rises above {} after {} minutes with none above it. Try a \
                 lower level or a shorter quiet gap",
                settings.level.trim(),
                settings.gap_minutes
            ),
            (EventSource::Marker, "") => {
                "the marker column never changes to a value that is set".to_owned()
            }
            (EventSource::Marker, value) => {
                format!("the marker column never changes to {value}")
            }
        };
        anyhow::bail!("No events: {why}.");
    }
    Ok(Geometry::plain(XAxis::Numeric, marks, extents, false))
}

/// A line plot over time, or over numbers such as calendar parts.
fn lines(plot: &PreparedPlot, components: &PlotComponents) -> Result<Geometry> {
    let series = &plot.series;
    let mut marks = Vec::with_capacity(series.len());
    let mut extents = Vec::with_capacity(series.len());
    for line in series {
        records::check_cancelled()?;
        let (mut x, mut y) = (
            (f64::INFINITY, f64::NEG_INFINITY),
            (f64::INFINITY, f64::NEG_INFINITY),
        );
        for (time, value) in line.paths().iter().flatten() {
            if let Some(value) = value {
                x = (x.0.min(*time), x.1.max(*time));
                y = (y.0.min(*value), y.1.max(*value));
            }
        }
        // A band shown around the line widens its range.
        for (low, high) in line
            .bands
            .get(components.band)
            .into_iter()
            .flatten()
            .flatten()
            .flatten()
        {
            if low.is_finite() && high.is_finite() {
                y = (y.0.min(*low), y.1.max(*high));
            }
        }
        // A series without readings has an empty extent.
        extents.push((x, y));
        marks.push(Marks::Lines);
    }
    // Lines over numbers, such as calendar parts, rather than times.
    // Weekdays and months are named.
    let axis = if series.iter().all(|line| line.time_x) {
        XAxis::Time
    } else {
        match &plot.general.x[..] {
            [x] => crate::line_plot::calendar_names(x).map_or(XAxis::Numeric, XAxis::Named),
            _ => XAxis::Numeric,
        }
    };
    Ok(Geometry::plain(axis, marks, extents, false))
}

/// A scatter plot, or its Bland–Altman agreement view, with each group's
/// fit and limits of agreement.
fn scatter(plot: &PreparedPlot, components: &PlotComponents) -> Result<Geometry> {
    let series = &plot.series;
    let mut marks = Vec::with_capacity(series.len());
    let mut extents = Vec::with_capacity(series.len());
    let agreement_view = components.scatter_view == ScatterView::Agreement;
    for line in series {
        records::check_cancelled()?;
        let raw = match &line.data {
            SeriesData::Points(points) => points.as_slice(),
            _ => &[],
        };
        let moved: Option<Vec<_>> =
            agreement_view.then(|| raw.iter().copied().map(agreement_point).collect());
        let points = moved.as_deref().unwrap_or(raw);
        let fit = match components.fit {
            ScatterFit::None => None,
            ScatterFit::Linear => LinearFit::new(points, false),
            ScatterFit::Origin => LinearFit::new(points, true),
        };
        let agreement = agreement_view.then(|| Agreement::new(raw)).flatten();
        // Of the points as measured, in either view.
        let errors = components
            .error_metrics
            .then(|| crate::scatter_fit::ErrorMetrics::new(raw))
            .flatten();
        let x = union(points.iter().map(|(x, _)| (*x, *x)));
        let mut y = union(points.iter().map(|(_, y)| (*y, *y)));
        // The limits of agreement stay in view, as the points do.
        if let Some(agreement) = agreement {
            let (low, high) = agreement.limits();
            y = (y.0.min(low), y.1.max(high));
        }
        extents.push((x, y));
        marks.push(Marks::Points(Scatter {
            moved,
            fit,
            agreement,
            errors,
            x_span: x,
        }));
    }
    Ok(Geometry::plain(XAxis::Numeric, marks, extents, false))
}

/// A heatmap: a statistic in each cell of X columns and rows.
fn heatmap(plot: &PreparedPlot, components: &PlotComponents) -> Result<Geometry> {
    let series = &plot.series;
    let mut marks = Vec::with_capacity(series.len());
    let mut extents = Vec::with_capacity(series.len());
    let positions = |pick: fn(&(Value, Value)) -> &Value| {
        let values: BTreeSet<&Value> = series
            .iter()
            .flat_map(|line| cells(line).iter().map(move |(key, _)| pick(key)))
            .collect();
        values.into_iter().collect::<Vec<_>>()
    };
    let columns = positions(|key| &key.0);
    let row_values = positions(|key| &key.1);
    let column_at: BTreeMap<&Value, usize> =
        columns.iter().enumerate().map(|(i, v)| (*v, i)).collect();
    // The first row is drawn at the top, as Matplotlib's imshow and
    // seaborn's heatmap draw it.
    let row_at: BTreeMap<&Value, usize> = row_values
        .iter()
        .enumerate()
        .map(|(i, v)| (*v, row_values.len() - 1 - i))
        .collect();
    let mut range = (f64::INFINITY, f64::NEG_INFINITY);
    for line in series {
        records::check_cancelled()?;
        let mut drawn = Vec::new();
        for ((column, row), readings) in cells(line) {
            if let Some(value) = bar_value(readings, components.cell_statistic) {
                if value.is_finite() {
                    range = (range.0.min(value), range.1.max(value));
                    drawn.push((column_at[column], row_at[row], value));
                }
            }
        }
        extents.push((
            (-0.5, columns.len() as f64 - 0.5),
            (-0.5, row_values.len() as f64 - 0.5),
        ));
        marks.push(Marks::Cells(drawn));
    }
    anyhow::ensure!(range.0 <= range.1, "No data to plot");
    let single_readings = series
        .iter()
        .flat_map(cells)
        .all(|(_, readings)| readings.len() == 1);
    let row_field = plot.general.rows.first();
    let mut rows = heatmap_names(row_field, &row_values);
    rows.reverse();
    Ok(Geometry {
        rows,
        cell_range: Some(range),
        single_readings,
        ..Geometry::plain(
            XAxis::Categories(heatmap_names(plot.general.x.first(), &columns)),
            marks,
            extents,
            false,
        )
    })
}

/// A histogram's exceedance curve: the share of readings above each value.
/// Each group's exceedance curve, or with `cumulative` its cumulative
/// distribution: the share of readings at or below each value.
fn exceedance(plot: &PreparedPlot, cumulative: bool) -> Result<Geometry> {
    let series = &plot.series;
    let mut marks = Vec::with_capacity(series.len());
    let mut extents = Vec::with_capacity(series.len());
    for line in series {
        records::check_cancelled()?;
        let mut readings: Vec<f64> = values(line)
            .iter()
            .flat_map(|(_, readings)| readings.iter().copied())
            .filter(|value| value.is_finite())
            .collect();
        readings.sort_by(f64::total_cmp);
        let mut curve = exceedance_curve(&readings);
        if cumulative {
            for point in &mut curve {
                point.1 = 100.0 - point.1;
            }
        }
        let x = union(readings.iter().map(|value| (*value, *value)));
        extents.push((x, (0.0, 100.0)));
        marks.push(Marks::Curve(curve));
    }
    Ok(Geometry::plain(XAxis::Numeric, marks, extents, true))
}

/// A histogram's bins: counts, shares or densities, side by side, stacked
/// or overlapping.
fn bins(plot: &PreparedPlot, components: &PlotComponents, panels: &[Panel]) -> Result<Geometry> {
    let series = &plot.series;
    let mut marks = Vec::with_capacity(series.len());
    let mut extents = Vec::with_capacity(series.len());
    let range = union(
        series
            .iter()
            .flat_map(values)
            .flat_map(|(_, readings)| readings.iter().map(|value| (*value, *value))),
    );
    anyhow::ensure!(range.0.is_finite(), "No data to plot");
    let edges = bin_edges(range.0, range.1, components.bins as usize);
    let counts: Vec<Vec<f64>> = series
        .iter()
        .map(|line| {
            let readings: Vec<f64> = values(line)
                .iter()
                .flat_map(|(_, readings)| readings.iter().copied())
                .collect();
            histogram(&readings, &edges)
        })
        .collect();
    // Percentages and densities are of each series' readings, or of
    // all readings in its panel.
    let mut totals: Vec<f64> = counts.iter().map(|counts| counts.iter().sum()).collect();
    if components.basis.whole_panel(components.histogram) {
        for panel in panels {
            let total: f64 = panel.series.iter().map(|&index| totals[index]).sum();
            for &index in &panel.series {
                totals[index] = total;
            }
        }
    }
    let heights: Vec<Vec<f64>> = counts
        .iter()
        .zip(&totals)
        .map(|(counts, total)| normalise(counts, *total, &edges, components.scale))
        .collect();
    let mut bottoms = vec![vec![0.0; edges.len() - 1]; series.len()];
    if components.histogram == HistogramLayout::Stacked {
        for panel in panels {
            let mut base = vec![0.0; edges.len() - 1];
            for &index in &panel.series {
                bottoms[index].clone_from(&base);
                for (base, height) in base.iter_mut().zip(&heights[index]) {
                    *base += height;
                }
            }
        }
    }
    for (bottoms, heights) in bottoms.into_iter().zip(heights) {
        let tops: Vec<f64> = bottoms.iter().zip(&heights).map(|(b, h)| b + h).collect();
        extents.push((
            (edges[0], edges[edges.len() - 1]),
            union(std::iter::once((0.0, 0.0)).chain(tops.iter().map(|top| (*top, *top)))),
        ));
        marks.push(Marks::Bins { bottoms, tops });
    }
    Ok(Geometry {
        edges,
        ..Geometry::plain(XAxis::Numeric, marks, extents, true)
    })
}

/// Box plots: a box for each shown category, side by side among a panel's
/// series.
fn boxes(plot: &PreparedPlot, components: &PlotComponents, panels: &[Panel]) -> Result<Geometry> {
    let series = &plot.series;
    let categories = Categories::new(plot, components);
    let mut marks = Vec::with_capacity(series.len());
    let mut extents = Vec::with_capacity(series.len());
    for line in series {
        let mut boxes = Vec::new();
        let mut y = (f64::INFINITY, f64::NEG_INFINITY);
        let mut extend = |value: f64| y = (y.0.min(value), y.1.max(value));
        for (category, readings) in values(line) {
            records::check_cancelled()?;
            let Some(category) = categories.index(category) else {
                continue;
            };
            if let Some(stats) = BoxStats::new(readings) {
                let stats = if components.violin {
                    stats.with_violin(readings)
                } else {
                    stats
                };
                extend(stats.low_whisker);
                extend(stats.high_whisker);
                // A violin reaches the lowest and highest readings.
                if let (Some(first), Some(last)) = (stats.shape.first(), stats.shape.last()) {
                    extend(first.0);
                    extend(last.0);
                }
                if components.outliers {
                    stats.outliers.iter().copied().for_each(&mut extend);
                }
                if components.means {
                    extend(stats.mean);
                }
                boxes.push((category, stats));
            }
        }
        extents.push((categories.extent(), y));
        marks.push(Marks::Boxes(boxes));
    }
    Ok(Geometry {
        slots: category_slots(series.len(), panels),
        ..Geometry::plain(XAxis::Categories(categories.names), marks, extents, false)
    })
}

/// Bars or points with error bars: a statistic for each shown category,
/// side by side among a panel's series or stacked, and sorted by value when
/// the settings ask.
fn bars(plot: &PreparedPlot, components: &PlotComponents, panels: &[Panel]) -> Result<Geometry> {
    let series = &plot.series;
    let categories = Categories::new(plot, components);
    let stacked = components.stacks_bars();
    let mut marks = Vec::with_capacity(series.len());
    let mut extents = Vec::with_capacity(series.len());
    let mut bars: Vec<Vec<Bar>> = series
        .iter()
        .map(|line| {
            values(line)
                .iter()
                .filter_map(|(category, readings)| {
                    let category = categories.index(category)?;
                    let value = bar_value(readings, components.statistic)?;
                    let error = components
                        .shows_error_bars()
                        .then(|| error_bar(readings, components.error_bars))
                        .flatten()
                        .map(|spread| (spread, spread));
                    Some(Bar {
                        category,
                        bottom: 0.0,
                        top: value,
                        error,
                        place: None,
                    })
                })
                .collect()
        })
        .collect();
    // Categories by their mean value across the groups, when sorted;
    // categories without values go last.
    let extent = categories.extent();
    let mut category_names = categories.names.clone();
    if components.bar_order != BarOrder::Categories {
        let mut totals = vec![(0.0, 0_usize); category_names.len()];
        for bar in bars.iter().flatten() {
            if bar.top.is_finite() {
                totals[bar.category].0 += bar.top;
                totals[bar.category].1 += 1;
            }
        }
        let key = |index: usize| {
            let (sum, count) = totals[index];
            (count > 0).then_some(sum / count as f64)
        };
        let mut order: Vec<usize> = (0..category_names.len()).collect();
        order.sort_by(|&a, &b| match (key(a), key(b)) {
            (Some(a), Some(b)) if components.bar_order == BarOrder::Rising => a.total_cmp(&b),
            (Some(a), Some(b)) => b.total_cmp(&a),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        });
        let mut rank = vec![0; order.len()];
        for (place, &old) in order.iter().enumerate() {
            rank[old] = place;
        }
        for bar in bars.iter_mut().flatten() {
            bar.category = rank[bar.category];
        }
        category_names = order
            .iter()
            .map(|&old| category_names[old].clone())
            .collect();
    }
    // Bars and points share their category only with the groups that
    // have a value there, so a group's lone bar sits on the centre.
    // Where every group has one, they sit in their series' slots.
    let span = if components.bar_style == BarStyle::Points {
        0.6
    } else {
        0.8
    };
    if !stacked {
        for panel in panels {
            for category in 0..category_names.len() {
                let present: Vec<usize> = panel
                    .series
                    .iter()
                    .copied()
                    .filter(|&index| bars[index].iter().any(|bar| bar.category == category))
                    .collect();
                let width = span / present.len().max(1) as f64;
                for (position, &index) in present.iter().enumerate() {
                    for bar in &mut bars[index] {
                        if bar.category == category {
                            bar.place =
                                Some((-span / 2.0 + width * (position as f64 + 0.5), width));
                        }
                    }
                }
            }
        }
    }
    if stacked {
        // Positive values stack upwards from zero and negative ones
        // downwards, in each panel.
        for panel in panels {
            let mut above = vec![0.0; category_names.len()];
            let mut below = vec![0.0; category_names.len()];
            for &index in &panel.series {
                for bar in &mut bars[index] {
                    let base = if bar.top >= 0.0 {
                        &mut above[bar.category]
                    } else {
                        &mut below[bar.category]
                    };
                    bar.bottom = *base;
                    bar.top += *base;
                    *base = bar.top;
                }
            }
        }
    }
    let zero = components.bar_style == BarStyle::Bars;
    for bars in bars {
        let y = union(
            zero.then_some((0.0, 0.0))
                .into_iter()
                .chain(bars.iter().map(|bar| {
                    let (down, up) = bar.error.unwrap_or((0.0, 0.0));
                    (bar.top - down, bar.top + up)
                })),
        );
        extents.push((extent, y));
        marks.push(Marks::Bars(bars));
    }
    // Points float at their values, so their axis need not reach zero.
    let geometry = Geometry::plain(XAxis::Categories(category_names), marks, extents, zero);
    if stacked {
        return Ok(geometry);
    }
    Ok(Geometry {
        slots: category_slots(series.len(), panels),
        ..geometry
    })
}
