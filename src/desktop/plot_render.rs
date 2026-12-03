pub(super) mod combined;
mod events;
pub(super) mod styled;

use super::{
    plot_legend::{self, LegendKey, LegendLayout},
    plot_marks::{
        bar_value, bin_edges, block_ticks, category_ticks, error_bar, format_number, histogram,
        log_ticks, log_value, normalise, numeric_ticks, BoxStats,
    },
    plot_text,
    table_controls::heading,
    time_ticks::TimeAxis,
};
use anyhow::{anyhow, Context, Result};
use eframe::egui;
use plotters::{
    coord::{
        cartesian::MeshLine,
        ranged1d::{BoldPoints, DefaultFormatting, KeyPointHint, LightPoints, Ranged},
        types::RangedCoordf64,
        Shift,
    },
    prelude::*,
    style::text_anchor::{HPos, Pos, VPos},
};
use sensor_workbench::{
    dataset::Value,
    line_plot::{LineIdentity, PlotSeries as PreparedSeries, SeriesData, CATEGORY_SEPARATOR},
    plot_style::{
        unescape, Dash, LineLook, Marker, Over, Palette, PlotStyle, Rotation, SeriesStyle,
    },
    plot_view::{
        arrange_panels, typed_title, BarOrder, BarStatistic, BarStyle, EventSource,
        HistogramLayout, HistogramView, LegendPosition, LineStyle, PairSummary, PanelKey, PanelRef,
        PlotAxes, PlotCanvas, PlotComponents, PlotGeneral, PlotLegend, PlotReferences, PlotType,
        PlotVisual, Reference, ReferenceAxis, ReferenceLine, ScatterFit, ScatterView,
    },
    query::display_view_cell,
    records,
    scatter_fit::{agreement_point, significant_figures, Agreement, LinearFit},
};
use std::collections::{BTreeMap, BTreeSet};
use styled::{draw_marker, draw_point, faded, opaque, rgba, Stroke, Swatch, TextStyles};

const PALETTE: [[u8; 3]; 10] = sensor_workbench::plot_style::TABLEAU;

/// Colours that stay with their group within a view. Each plot type and set
/// of colour columns has its own palette, so colouring by site starts from the
/// first colour even after the view was coloured by site and room, or drawn as
/// another type of plot.
#[derive(Clone, Default)]
pub(super) struct SeriesColors {
    schemes: BTreeMap<Vec<String>, Scheme>,
}

#[derive(Clone, Default)]
struct Scheme {
    assigned: BTreeMap<LineIdentity, [u8; 3]>,
    used: BTreeSet<[u8; 3]>,
}

impl SeriesColors {
    fn color(&mut self, plot_type: PlotType, identity: LineIdentity) -> Result<[u8; 3]> {
        let fields = std::iter::once(plot_type.label())
            .chain(identity.group_fields())
            .map(str::to_owned)
            .collect();
        let scheme = self.schemes.entry(fields).or_default();
        if let Some(color) = scheme.assigned.get(&identity) {
            return Ok(*color);
        }
        for color in PALETTE {
            if scheme.used.insert(color) {
                scheme.assigned.insert(identity, color);
                return Ok(color);
            }
        }
        let hash = blake3::hash(&serde_json::to_vec(&identity)?);
        let seed = u32::from_le_bytes(hash.as_bytes()[..4].try_into()?);
        let mut color = [0; 3];
        for offset in 0..u32::MAX {
            // A broad hue range with darker colours for a white plotting surface.
            let index = seed.wrapping_add(offset.wrapping_mul(0x9e3779b9));
            let hue = f64::from(index & 0xffff) / 65536.0;
            let saturation = 0.55 + 0.35 * f64::from((index >> 16) & 255) / 255.0;
            let lightness = 0.33 + 0.14 * f64::from(index >> 24) / 255.0;
            let (r, g, b) = HSLColor(hue, saturation, lightness).rgb();
            color = [r, g, b];
            if scheme.used.insert(color) {
                break;
            }
        }
        scheme.assigned.insert(identity, color);
        Ok(color)
    }
}

/// A plot with its values on log axes as log10, and the axes, X then Y,
/// it was made for.
type LoggedPlot = ((bool, bool), std::sync::Arc<PreparedPlot>);

pub(super) struct PreparedPlot {
    general: PlotGeneral,
    series: Vec<PreparedSeries>,
    /// The unit of each Y column, where the schema gives one.
    y_units: Vec<Option<String>>,
    geometry: std::sync::Mutex<Option<(GeometryKey, std::sync::Arc<Geometry>)>>,
    /// The plot with its values on log axes as log10, for the axes it was
    /// made for.
    logged: std::sync::Mutex<Option<LoggedPlot>>,
}

impl PreparedPlot {
    /// Roughly how much memory the plot keeps: every series' readings and
    /// bands, and the cached marks that hold more than a few numbers per
    /// series (moved scatter points, heatmap cells, box outliers).
    pub fn memory_bytes(&self) -> usize {
        let series: usize = self
            .series
            .iter()
            .map(|line| line.data.memory_bytes() + line.bands.memory_bytes())
            .sum();
        let marks = self.geometry.lock().map_or(0, |cached| {
            cached.as_ref().map_or(0, |(_, geometry)| {
                geometry
                    .marks
                    .iter()
                    .map(|marks| match marks {
                        Marks::Points(scatter) => scatter.moved.as_ref().map_or(0, Vec::len) * 16,
                        Marks::Cells(cells) => cells.len() * 24,
                        Marks::Events {
                            traces, summary, ..
                        } => {
                            traces.iter().flatten().map(Vec::len).sum::<usize>() * 16
                                + summary.len() * 40
                        }
                        Marks::Boxes(boxes) => boxes
                            .iter()
                            .map(|(_, stats)| 64 + stats.outliers.len() * 8)
                            .sum(),
                        _ => 0,
                    })
                    .sum()
            })
        });
        let logged = self.logged.lock().map_or(0, |cached| {
            cached
                .as_ref()
                .map_or(0, |(_, logged)| logged.memory_bytes())
        });
        series + marks + logged
    }

    pub fn new(
        series: Vec<PreparedSeries>,
        general: PlotGeneral,
        y_units: Vec<Option<String>>,
    ) -> Self {
        Self {
            general,
            series,
            y_units,
            geometry: std::sync::Mutex::new(None),
            logged: std::sync::Mutex::new(None),
        }
    }

    /// The plot with log10 of its values along log axes, made once for each
    /// pair of scales: line and scatter readings, and the readings a
    /// histogram bins along X. Values at or below zero are left out, a
    /// line breaking where one was, as Matplotlib masks them. Boxes, bars
    /// and histogram heights are worked out from the readings first, and
    /// only then put on the log scale.
    fn logged(&self, log_x: bool, log_y: bool) -> Result<std::sync::Arc<PreparedPlot>> {
        let mut cache = self
            .logged
            .lock()
            .map_err(|_| anyhow!("The plot cache is unavailable"))?;
        if let Some((key, logged)) = cache.as_ref() {
            if *key == (log_x, log_y) {
                return Ok(logged.clone());
            }
        }
        let log = |on: bool, value: f64| {
            if !on {
                Some(value)
            } else if value > 0.0 {
                Some(value.log10())
            } else {
                None
            }
        };
        let plot_type = self.general.plot_type;
        let mut series = Vec::with_capacity(self.series.len());
        for line in &self.series {
            records::check_cancelled()?;
            let data = match &line.data {
                // Events are found in the readings as they are, and only
                // their traces and summary are put on the log scale.
                SeriesData::Paths(paths) if plot_type == PlotType::Events => {
                    SeriesData::Paths(paths.clone())
                }
                SeriesData::Paths(paths) => SeriesData::Paths(
                    paths
                        .iter()
                        .map(|path| {
                            path.iter()
                                .map(|&(x, y)| match log(log_x, x) {
                                    Some(x) => (x, y.and_then(|y| log(log_y, y))),
                                    // A time or number that cannot be shown
                                    // breaks the line, at the old position.
                                    None => (x, None),
                                })
                                .collect()
                        })
                        .collect(),
                ),
                SeriesData::Points(points) => SeriesData::Points(
                    points
                        .iter()
                        .filter_map(|&(x, y)| Some((log(log_x, x)?, log(log_y, y)?)))
                        .collect(),
                ),
                SeriesData::Values(categories) if plot_type == PlotType::Histogram => {
                    SeriesData::Values(
                        categories
                            .iter()
                            .map(|(category, readings)| {
                                (
                                    category.clone(),
                                    readings.iter().filter_map(|&v| log(log_x, v)).collect(),
                                )
                            })
                            .collect(),
                    )
                }
                SeriesData::Values(categories) => SeriesData::Values(categories.clone()),
                SeriesData::Cells(cells) => SeriesData::Cells(cells.clone()),
            };
            let band = |paths: &Vec<sensor_workbench::line_plot::BandPath>| {
                paths
                    .iter()
                    .map(|path| {
                        path.iter()
                            .map(|spread| {
                                spread.and_then(|(low, high)| {
                                    Some((log(log_y, low)?, log(log_y, high)?))
                                })
                            })
                            .collect()
                    })
                    .collect()
            };
            series.push(PreparedSeries {
                identity: line.identity.clone(),
                label: line.label.clone(),
                data,
                bands: sensor_workbench::line_plot::Bands {
                    sd: band(&line.bands.sd),
                    se: band(&line.bands.se),
                    ci: band(&line.bands.ci),
                    iqr: band(&line.bands.iqr),
                },
                time_x: line.time_x,
                marker_changes: line.marker_changes.clone(),
            });
        }
        let logged = std::sync::Arc::new(PreparedPlot::new(
            series,
            self.general.clone(),
            self.y_units.clone(),
        ));
        *cache = Some(((log_x, log_y), logged.clone()));
        Ok(logged)
    }

    /// The Y axis title: the column and its unit, or "Value" with the unit
    /// that several columns share.
    fn y_label(&self) -> String {
        let name = match self.general.y.as_slice() {
            [field] => heading(field),
            _ => "Value",
        };
        self.with_unit(name)
    }

    /// A title followed by the unit the Y columns share, if they do.
    fn with_unit(&self, name: &str) -> String {
        let shared = match self.y_units.as_slice() {
            [first, rest @ ..] if rest.iter().all(|unit| unit == first) => first.as_deref(),
            _ => None,
        };
        match shared {
            Some(unit) => format!("{name} ({unit})"),
            None => name.to_owned(),
        }
    }

    /// Bland–Altman axis titles: the mean of the pair, and their difference.
    fn agreement_labels(&self) -> (String, String) {
        match (self.general.x.as_slice(), self.general.y.as_slice()) {
            ([x], [y]) => (
                self.with_unit(&format!("Mean of {} and {}", heading(y), heading(x))),
                self.with_unit(&format!("{} − {}", heading(y), heading(x))),
            ),
            _ => (self.with_unit("Mean of Y and X"), self.with_unit("Y − X")),
        }
    }
}

/// A colour for each series. Grouping columns that split the plot into panels
/// are left out, so a group keeps one colour and one legend entry across
/// panels.
pub(super) fn series_colors(
    plot: &PreparedPlot,
    panel_variables: &[String],
    colors: &mut SeriesColors,
) -> Result<Vec<RGBColor>> {
    plot.series
        .iter()
        .map(|line| {
            let [r, g, b] = colors.color(
                plot.general.plot_type,
                line.identity.without(panel_variables),
            )?;
            Ok(RGBColor(r, g, b))
        })
        .collect()
}

/// How a series is drawn: its colour, from the palette or its own, the rest
/// of its style, and its legend entry.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct SeriesMark {
    /// The automatic legend name, which names the series in the style.
    pub key: String,
    /// The legend's wording.
    pub label: String,
    pub color: RGBColor,
    /// The opacity the style sets; unset, each plot type has its own.
    pub opacity: Option<f64>,
    /// Line width, in reference pixels.
    pub width: f64,
    pub dash: Dash,
    pub marker: Marker,
    /// Marker radius in reference pixels, where the style sets one.
    pub marker_size: Option<u32>,
}

impl SeriesMark {
    /// The colour at the style's opacity, or at `automatic`.
    fn faded(&self, automatic: f64) -> RGBAColor {
        faded(opaque(self.color), self.opacity.unwrap_or(automatic))
    }

    /// The legend's key for the series, opaque unless the style sets an
    /// opacity, with the outline of a filled patch.
    fn swatch(&self, outline: Option<Stroke>) -> Swatch {
        Swatch {
            color: self.faded(1.0),
            width: self.width,
            dash: self.dash,
            marker: self.marker,
            outline,
        }
    }
}

/// A palette's colour for one of the default colours, which the series were
/// given in turn: the same place in the palette's own turns. Colours past
/// the palette's end, and those made up beyond the default ten, are kept.
fn recolor(color: RGBColor, palette: Palette) -> RGBColor {
    if palette == Palette::Default {
        return color;
    }
    let cycle = palette.cycle();
    match PALETTE
        .iter()
        .position(|known| *known == [color.0, color.1, color.2])
    {
        Some(index) if index < cycle.len() => {
            let [r, g, b] = cycle[index];
            RGBColor(r, g, b)
        }
        _ => color,
    }
}

/// How each series is drawn, from the colours it was given and the style.
pub(super) fn series_marks(
    plot: &PreparedPlot,
    colors: &[RGBColor],
    panel_variables: &[String],
    style: &SeriesStyle,
) -> Vec<SeriesMark> {
    let keys: Vec<String> = plot
        .series
        .iter()
        .map(|line| line.identity.without(panel_variables).label(&plot.general))
        .collect();
    // A sequential palette spreads its colours over the legend's entries.
    let ranks: BTreeMap<&str, usize> = if style.palette.sequential() {
        let entries = legend_order(plot, &keys, panel_variables, 0..keys.len(), style);
        let mut names: Vec<&str> = entries.iter().map(|&index| keys[index].as_str()).collect();
        names.dedup();
        names
            .into_iter()
            .enumerate()
            .map(|(rank, name)| (name, rank))
            .collect()
    } else {
        BTreeMap::new()
    };
    let count = ranks.len();
    keys.iter()
        .zip(colors)
        .map(|(key, &color)| {
            let look = style.look(key);
            let given = match ranks.get(key.as_str()) {
                Some(&rank) => {
                    let [r, g, b] = style.palette.along(rank, count);
                    RGBColor(r, g, b)
                }
                None => recolor(color, style.palette),
            };
            let (color, alpha) = look.color.map_or((given, 1.0), |color| {
                let [r, g, b] = color.rgb;
                (RGBColor(r, g, b), color.opacity())
            });
            let opacity = look.opacity.map(|percent| f64::from(percent) / 100.0);
            SeriesMark {
                key: key.clone(),
                label: if look.label.trim().is_empty() {
                    key.clone()
                } else {
                    unescape(look.label.trim())
                },
                color,
                opacity: match (opacity, alpha < 1.0) {
                    (Some(opacity), _) => Some(opacity * alpha),
                    (None, true) => Some(alpha),
                    (None, false) => None,
                },
                width: look.width.map_or(2.0, |width| width.pixels()),
                dash: look.dash.unwrap_or_default(),
                marker: look.marker.unwrap_or_default(),
                marker_size: look.marker_size,
            }
        })
        .collect()
}

/// One series for each legend entry among the given series: each group
/// once, in group order, then in the order the style gives.
fn legend_order(
    plot: &PreparedPlot,
    keys: &[String],
    panel_variables: &[String],
    series: impl Iterator<Item = usize>,
    style: &SeriesStyle,
) -> Vec<usize> {
    let mut entries = BTreeMap::new();
    for index in series {
        entries
            .entry(plot.series[index].identity.without(panel_variables))
            .or_insert(index);
    }
    let mut entries: Vec<usize> = entries.into_values().collect();
    entries.sort_by_key(|&index| {
        style
            .order
            .iter()
            .position(|placed| *placed == keys[index])
            .unwrap_or(usize::MAX)
    });
    entries
}

/// The legend's entries among the given series.
fn legend_entries<'a>(
    plot: &PreparedPlot,
    marks: &'a [SeriesMark],
    panel_variables: &[String],
    series: impl Iterator<Item = usize>,
    style: &SeriesStyle,
) -> Vec<&'a SeriesMark> {
    let keys: Vec<String> = marks.iter().map(|mark| mark.key.clone()).collect();
    legend_order(plot, &keys, panel_variables, series, style)
        .into_iter()
        .map(|index| &marks[index])
        .collect()
}

/// The legend's series in their automatic order, each with the colour the
/// palette gives it, for styling each series.
pub(super) fn legend_series(
    plot: &PreparedPlot,
    colors: &[RGBColor],
    panel_variables: &[String],
    palette: Palette,
) -> Vec<(String, RGBColor)> {
    if plot.general.plot_type == PlotType::Heatmap {
        return Vec::new();
    }
    let style = SeriesStyle {
        palette,
        ..SeriesStyle::default()
    };
    let marks = series_marks(plot, colors, panel_variables, &style);
    let mut entries: Vec<(String, RGBColor)> =
        legend_entries(plot, &marks, panel_variables, 0..marks.len(), &style)
            .into_iter()
            .map(|mark| (mark.key.clone(), mark.color))
            .collect();
    entries.dedup_by(|a, b| a.0 == b.0);
    entries
}

struct Panel {
    title: Option<String>,
    /// The panel variables' values, which identify the panel in a designed
    /// order.
    values: Vec<serde_json::Value>,
    series: Vec<usize>,
}

/// A table value as a panel's identity: the value itself, not its display.
fn panel_value(value: &Value) -> serde_json::Value {
    serde_json::to_value(value).unwrap_or(serde_json::Value::Null)
}

/// A panel for each heatmap series, which would hide each other in one,
/// titled when there are several.
fn heatmap_panels(series: &[PreparedSeries]) -> Vec<Panel> {
    let titled = series.len() > 1;
    series
        .iter()
        .enumerate()
        .map(|(index, line)| Panel {
            title: titled.then(|| line.label.clone()),
            // The groups, and the measurement the colours show: heatmaps of
            // one room coloured by PM2.5 and by temperature are two panels.
            values: line
                .identity
                .groups()
                .iter()
                .map(|(_, value)| panel_value(value))
                .chain(std::iter::once(serde_json::json!({
                    "measurement": line.identity.y()
                })))
                .collect(),
            series: vec![index],
        })
        .collect()
}

/// The panels a plot draws: titled heatmap groups, or panel-variable values.
fn plot_panels(plot: &PreparedPlot, variables: &[String]) -> Vec<Panel> {
    if plot.general.plot_type == PlotType::Heatmap {
        heatmap_panels(&plot.series)
    } else {
        panels(&plot.series, variables)
    }
}

/// The titles of a plot's panels in sorted order, for designing their
/// layout; empty for a plot of one untitled panel.
pub(super) fn panel_keys(plot: &PreparedPlot, variables: &[String]) -> Vec<PanelKey> {
    let panels = plot_panels(plot, variables);
    if panels.len() < 2 {
        return Vec::new();
    }
    panels
        .into_iter()
        .filter_map(|panel| {
            Some(PanelKey {
                title: panel.title?,
                values: panel.values,
            })
        })
        .collect()
}

fn panels(series: &[PreparedSeries], variables: &[String]) -> Vec<Panel> {
    if variables.is_empty() {
        return vec![Panel {
            title: None,
            values: Vec::new(),
            series: (0..series.len()).collect(),
        }];
    }
    let mut groups = BTreeMap::new();
    for (index, line) in series.iter().enumerate() {
        let values: Vec<_> = variables
            .iter()
            .map(|field| line.identity.group_value(field).unwrap_or(&Value::Missing))
            .collect();
        groups.entry(values).or_insert_with(Vec::new).push(index);
    }
    groups
        .into_iter()
        .map(|(values, series)| {
            let identity = values.iter().map(|value| panel_value(value)).collect();
            let title = variables
                .iter()
                .zip(values)
                .map(|(field, value)| {
                    let label = if *value == Value::Missing {
                        "Missing".into()
                    } else {
                        display_view_cell(field, value.clone())
                    };
                    format!("{} = {label}", heading(field))
                })
                .collect::<Vec<_>>()
                .join(", ");
            Panel {
                title: Some(title),
                values: identity,
                series,
            }
        })
        .collect()
}

fn draw_line_chunk<DB: DrawingBackend>(
    area: &DrawingArea<DB, Shift>,
    points: &[(i32, i32)],
    color: RGBAColor,
    stroke: u32,
) -> Result<()> {
    let draw_error = |error| anyhow!("{error}");
    if let [point] = points {
        return area.draw_pixel(*point, &color).map_err(draw_error);
    }
    let style = color.stroke_width(stroke);
    let mut start = 0;
    if stroke > 1 {
        for (index, triple) in points.windows(3).enumerate() {
            let [a, b, c] = [triple[0], triple[1], triple[2]];
            let incoming = (f64::from(b.0 - a.0), f64::from(b.1 - a.1));
            let outgoing = (f64::from(c.0 - b.0), f64::from(c.1 - b.1));
            let dot = incoming.0 * outgoing.0 + incoming.1 * outgoing.1;
            let length_squared = |(x, y): (f64, f64)| x * x + y * y;
            // A miter longer than four half-widths can produce a spike on
            // Plotters' inner edge. Break the stroke there and round the join.
            if dot < 0.0
                && dot * dot > 0.765625 * length_squared(incoming) * length_squared(outgoing)
            {
                let join = index + 1;
                area.draw(&PathElement::new(points[start..=join].to_vec(), style))
                    .map_err(draw_error)?;
                area.draw(&Circle::new(b, stroke / 2, color.filled()))
                    .map_err(draw_error)?;
                start = join;
            }
        }
    }
    if points.len() > start + 1 {
        area.draw(&PathElement::new(points[start..].to_vec(), style))
            .map_err(draw_error)?;
    }
    Ok(())
}

/// Keep the first, lowest, highest and last point of each run of points in one
/// pixel column. The drawn line covers the same pixels, but a long series costs
/// a few points per column instead of one per reading.
fn thin_to_columns(points: &[(i32, i32)]) -> Vec<(i32, i32)> {
    let mut thinned = Vec::with_capacity(points.len().min(4096));
    let mut start = 0;
    while start < points.len() {
        let column = points[start].0;
        let (mut low, mut high, mut end) = (start, start, start);
        while end < points.len() && points[end].0 == column {
            if points[end].1 < points[low].1 {
                low = end;
            }
            if points[end].1 > points[high].1 {
                high = end;
            }
            end += 1;
        }
        let mut keep = [start, low, high, end - 1];
        keep.sort_unstable();
        for index in keep {
            // Different readings can share a pixel, and a zero-length segment
            // makes Plotters draw a spike, so never repeat a point.
            if thinned.last() != Some(&points[index]) {
                thinned.push(points[index]);
            }
        }
        start = end;
    }
    thinned
}

/// Everything the figure needs apart from its target and resolution.
/// How panels are laid out: columns per row (None to fit the canvas) and
/// their designed order, as [`PlotPanel`](sensor_workbench::plot_view::PlotPanel) keeps them.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct PanelLayout<'a> {
    pub columns: Option<u32>,
    pub order: &'a [Option<PanelRef>],
    /// An X range to use in place of the plot's own, shared with other
    /// plots of a figure.
    pub shared_x: Option<(f64, f64)>,
    /// A Y range to use in place of the plot's own, shared with plots
    /// overlaid on the same axis.
    pub shared_y: Option<(f64, f64)>,
    /// Leave out the X tick labels and title, for a plot with another below
    /// it on a shared time axis.
    pub hide_x_labels: bool,
    /// Draw only the marks, onto axes another plot drew, for an overlay.
    pub marks_only: bool,
    /// Extra room at the right, for a second Y axis.
    pub right_margin: i32,
    /// The Y label area's width to use, so plots line up exactly: overlaid,
    /// or above each other on a shared axis.
    pub y_label_area: Option<i32>,
    /// The X label area's height to use, so overlaid plots line up.
    pub x_label_area: Option<i32>,
    /// Only work out where the plotting box goes; draw nothing.
    pub measure_only: bool,
    /// Extra room at the left, to line a plotting box up with others.
    pub left_margin: i32,
    /// Where to report the room the panels were laid out in, so a preview
    /// can lay them out as the drawing does.
    pub space: Option<&'a std::cell::Cell<Option<LayoutSpace>>>,
    /// Where to report the tick labels drawn, so they can be reworded.
    pub ticks: Option<&'a std::cell::RefCell<DrawnTicks>>,
    /// Where to report a heatmap's grid of cells, so a pointer over the
    /// drawing can tell which cell it is on.
    pub grid: Option<&'a std::cell::Cell<Option<CellGrid>>>,
}

/// Where a heatmap's cells lie in the drawing, as shares of its width and
/// height from its top left, and how many columns and rows they make: the
/// first row at the top.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct CellGrid {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
    pub columns: usize,
    pub rows: usize,
}

impl CellGrid {
    /// The column and row (from the top) at a point given as shares of the
    /// drawing's width and height, if it is on a cell.
    pub fn cell_at(&self, (x, y): (f64, f64)) -> Option<(usize, usize)> {
        let column = (x - self.left) / (self.right - self.left);
        let row = (y - self.top) / (self.bottom - self.top);
        ((0.0..1.0).contains(&column) && (0.0..1.0).contains(&row)).then_some((
            (column * self.columns as f64) as usize,
            (row * self.rows as f64) as usize,
        ))
    }
}

/// The tick labels a drawing showed, as automatic text before any wording of
/// their own, in the order first drawn: what the Style editor offers to
/// reword.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct DrawnTicks {
    pub x: Vec<String>,
    pub y: Vec<String>,
}

impl DrawnTicks {
    fn add(labels: &mut Vec<String>, label: &str) {
        if !label.is_empty() && !labels.iter().any(|known| known == label) {
            labels.push(label.to_owned());
        }
    }
}

/// The room a grid of cells was laid out in, and the smallest a cell may
/// be, in pixels of the drawing: what automatic columns are chosen from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LayoutSpace {
    pub size: (i32, i32),
    pub minimum: (i32, i32),
}

/// The columns automatic panel layout gives `count` cells: as many as fit,
/// closest to square cells. None when they do not fit at all.
pub(super) fn auto_panel_columns(count: usize, space: LayoutSpace) -> Option<usize> {
    let LayoutSpace {
        size: (width, height),
        minimum: (min_width, min_height),
    } = space;
    if count <= 1 {
        return Some(1);
    }
    (1..=count.min((width / min_width.max(1)).max(0) as usize))
        .filter(|columns| height / count.div_ceil(*columns) as i32 >= min_height)
        .min_by_key(|columns| {
            let rows = count.div_ceil(*columns) as i32;
            (width / *columns as i32 - height / rows).abs()
        })
}

/// Where a plot's (last) plotting box was drawn, in pixels of its area,
/// with the label areas that placed it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct PlotBox {
    pub x: std::ops::Range<i32>,
    pub y: std::ops::Range<i32>,
    pub label_areas: (i32, i32),
}

pub(super) struct Figure<'a> {
    pub plot: &'a PreparedPlot,
    pub legend: &'a PlotLegend,
    pub visual: &'a PlotVisual,
    pub canvas: &'a PlotCanvas,
    pub panel_variables: &'a [String],
    pub panel_layout: PanelLayout<'a>,
    /// A colour for each series, from [`series_colors`].
    pub colors: &'a [RGBColor],
    pub components: &'a PlotComponents,
    pub axes: &'a PlotAxes,
    pub references: &'a PlotReferences,
    pub style: &'a PlotStyle,
}

/// Render at the visual settings' DPI, as a PNG export does.
#[cfg(test)]
pub(super) fn render_line(
    plot: &PreparedPlot,
    settings: &PlotLegend,
    visual: &PlotVisual,
    canvas: &PlotCanvas,
    panel_variables: &[String],
) -> Result<egui::ColorImage> {
    visual.validate()?;
    let colors = series_colors(plot, panel_variables, &mut SeriesColors::default())?;
    let figure = Figure {
        plot,
        legend: settings,
        visual,
        canvas,
        panel_variables,
        panel_layout: PanelLayout::default(),
        colors: &colors,
        components: &PlotComponents::default(),
        axes: &PlotAxes::default(),
        references: &PlotReferences::default(),
        style: &PlotStyle::default(),
    };
    render_bitmap(&figure, f64::from(visual.dpi))
}

/// Draw the figure into a bitmap at `dpi`, where 96 DPI draws one pixel per
/// reference pixel of the canvas. The figure is drawn at twice the size and
/// averaged down, which smooths lines and text: Plotters' bitmap backend draws
/// lines without anti-aliasing.
pub(super) fn render_bitmap(figure: &impl Drawable, dpi: f64) -> Result<egui::ColorImage> {
    let scale = dpi / f64::from(PlotVisual::REFERENCE_DPI);
    let side = |pixels: u32| ((f64::from(pixels) * scale).round() as usize).max(1);
    let visual = figure.visual();
    let (width, height) = (side(visual.width), side(visual.height));
    anyhow::ensure!(
        width.max(height) <= 2 * PlotVisual::MAX_BITMAP_SIDE as usize,
        "The plot is too large to draw"
    );
    // Supersampling quadruples the pixels, so very large figures skip it.
    let factor = if width * height <= 4_000_000 { 2 } else { 1 };
    let (wide, high) = (width * factor, height * factor);
    let mut buffer = vec![255; wide * high * 3];
    {
        let area =
            BitMapBackend::with_buffer(&mut buffer, (wide as u32, high as u32)).into_drawing_area();
        figure.draw_onto(&area, scale * factor as f64)?;
    }
    Ok(egui::ColorImage::from_rgb(
        [width, height],
        &downsample(&buffer, (wide, high), factor),
    ))
}

/// Average each `factor` × `factor` block of an RGB buffer into one pixel.
fn downsample(pixels: &[u8], (width, height): (usize, usize), factor: usize) -> Vec<u8> {
    if factor == 1 {
        return pixels.to_vec();
    }
    let (out_width, out_height) = (width / factor, height / factor);
    let count = (factor * factor) as u32;
    let mut out = Vec::with_capacity(out_width * out_height * 3);
    for y in 0..out_height {
        for x in 0..out_width {
            let mut sum = [0u32; 3];
            for dy in 0..factor {
                let row = (y * factor + dy) * width;
                for dx in 0..factor {
                    let index = (row + x * factor + dx) * 3;
                    for (total, value) in sum.iter_mut().zip(&pixels[index..index + 3]) {
                        *total += u32::from(*value);
                    }
                }
            }
            out.extend(sum.map(|total| ((total + count / 2) / count) as u8));
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ExportFormat {
    Png,
    Svg,
}

impl ExportFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Svg => "svg",
        }
    }
}

/// Write the figure to a file. PNG uses the visual settings' DPI; SVG declares
/// the canvas size in reference pixels, which viewers show at 96 DPI.
pub(super) fn export(
    figure: &impl Drawable,
    format: ExportFormat,
    path: &std::path::Path,
) -> Result<()> {
    let visual = figure.visual();
    visual.validate()?;
    match format {
        ExportFormat::Png => {
            let image = render_bitmap(figure, f64::from(visual.dpi))?;
            figure.check()?;
            let [width, height] = image.size;
            let file = std::io::BufWriter::new(
                std::fs::File::create(path)
                    .with_context(|| format!("Could not create {}", path.display()))?,
            );
            let mut encoder = png::Encoder::new(file, width as u32, height as u32);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_depth(png::BitDepth::Eight);
            // Record the DPI so that documents place the image at the canvas size.
            let per_metre = (f64::from(visual.dpi) / 0.0254).round() as u32;
            encoder.set_pixel_dims(Some(png::PixelDimensions {
                xppu: per_metre,
                yppu: per_metre,
                unit: png::Unit::Meter,
            }));
            let rgb: Vec<u8> = image
                .pixels
                .iter()
                .flat_map(|pixel| [pixel.r(), pixel.g(), pixel.b()])
                .collect();
            encoder
                .write_header()
                .and_then(|mut writer| writer.write_image_data(&rgb))
                .with_context(|| format!("Could not write {}", path.display()))?;
        }
        ExportFormat::Svg => {
            // Plotters writes whole-number coordinates, so draw at four times
            // the canvas size for quarter-pixel detail, then declare the canvas
            // size so that viewers show it at its intended size.
            const DETAIL: u32 = 4;
            let (width, height) = (visual.width, visual.height);
            let mut svg = String::new();
            {
                let area = SVGBackend::with_string(&mut svg, (width * DETAIL, height * DETAIL))
                    .into_drawing_area();
                figure.draw_onto(&area, f64::from(DETAIL))?;
            }
            figure.check()?;
            let drawn = format!(r#"width="{}" height="{}""#, width * DETAIL, height * DETAIL);
            let svg = svg.replacen(&drawn, &format!(r#"width="{width}" height="{height}""#), 1);
            std::fs::write(path, svg)
                .with_context(|| format!("Could not write {}", path.display()))?;
        }
    }
    Ok(())
}

/// A plot's Y axis title: the one typed for it, or the one its plot type
/// and Y columns give. An overlay's right-hand axis is titled by this too.
pub(super) fn y_axis_title(
    plot: &PreparedPlot,
    components: &PlotComponents,
    axes: &PlotAxes,
    style: &PlotStyle,
) -> String {
    let typed = style
        .y_axis
        .title_text
        .as_deref()
        .unwrap_or(&axes.y_title)
        .trim();
    if !typed.is_empty() {
        return unescape(typed);
    }
    match plot.general.plot_type {
        PlotType::Histogram if components.histogram_view == HistogramView::Exceedance => {
            "Readings above (%)".to_owned()
        }
        PlotType::Histogram => components.scale.label().to_owned(),
        PlotType::Bar | PlotType::Paired if components.statistic == BarStatistic::Count => {
            "Count".to_owned()
        }
        PlotType::Bar | PlotType::Paired => {
            format!("{} {}", components.statistic.label(), plot.y_label())
        }
        PlotType::Scatter if components.scatter_view == ScatterView::Agreement => {
            plot.agreement_labels().1
        }
        PlotType::Heatmap => match plot.general.rows.as_slice() {
            [field] => sensor_workbench::line_plot::calendar_title(field)
                .map_or_else(|| heading(field).to_owned(), str::to_owned),
            _ => String::new(),
        },
        _ => plot.y_label(),
    }
}

/// What a series draws beyond its readings, in data units.
enum Marks {
    Lines,
    Points(Scatter),
    /// Heatmap cells: column and row positions, and the value coloured.
    Cells(Vec<(usize, usize, f64)>),
    /// A box for each category that has readings.
    Boxes(Vec<(usize, BoxStats)>),
    Bars(Vec<Bar>),
    /// A line through these points, such as an exceedance curve.
    Curve(Vec<(f64, f64)>),
    /// A paired plot's block: each pair's line through its statistic at
    /// each condition, broken where a condition is missing, and the summary
    /// line across the pairs.
    Pairs {
        /// The block's centre along X, under which its group is named.
        centre: f64,
        lines: Vec<Vec<(f64, f64)>>,
        summary: Vec<(f64, f64)>,
    },
    /// Readings around events, in minutes from each start: each event's
    /// trace, and the summary line through them with its band, at evenly
    /// spaced moments.
    Events {
        traces: Vec<events::Trace>,
        summary: Vec<(f64, Option<f64>)>,
        band: Vec<Option<(f64, f64)>>,
    },
    /// Histogram bars over the shared bin edges, from their bottoms (non-zero
    /// when stacked) to their tops.
    Bins {
        bottoms: Vec<f64>,
        tops: Vec<f64>,
    },
}

/// A scatter series' points as drawn, and the lines fitted to them.
struct Scatter {
    /// Bland–Altman coordinates, when shown; else the series' own points.
    moved: Option<Vec<(f64, f64)>>,
    fit: Option<LinearFit>,
    agreement: Option<Agreement>,
    /// The X range of the points, which a fitted line spans.
    x_span: (f64, f64),
}

struct Bar {
    category: usize,
    bottom: f64,
    top: f64,
    /// How far the error bar reaches below and above the top: the same
    /// both ways, until put on a log scale.
    error: Option<(f64, f64)>,
    /// The offset from its category's centre and the width of its slot,
    /// among the groups with a value there, in place of its series' slot.
    place: Option<(f64, f64)>,
}

#[derive(Clone)]
enum XAxis {
    /// Times in milliseconds, ticked as `AutoDateLocator` does.
    Time,
    Numeric,
    /// Numbers with names, such as weekdays, ticked at named values only.
    Named(Vec<(f64, &'static str)>),
    /// Categories at 0, 1, 2…, named in order.
    Categories(Vec<String>),
}

/// The marks of a figure and the extent of each series, shared by all its
/// panels. Building it reads every value, so it is cached on the prepared plot
/// for the settings it depends on.
struct Geometry {
    x_axis: XAxis,
    marks: Vec<Marks>,
    /// Each series' extent along X and along Y, in data units.
    extents: Vec<Extent>,
    /// Bars and histograms rest on zero, so Y is not padded past it.
    zero_based: bool,
    /// Each series' offset from its category's centre, and the width it may
    /// use, for side-by-side boxes and bars.
    slots: Vec<(f64, f64)>,
    edges: Vec<f64>,
    /// A heatmap's row names, or a horizontal bar plot's categories, by
    /// position from the bottom.
    rows: Vec<String>,
    /// A bar plot on its side: categories up the Y axis, from the first at
    /// the top, and values along X.
    horizontal: bool,
    /// The range of a heatmap's cell values, across every panel.
    cell_range: Option<(f64, f64)>,
    /// Whether every heatmap cell holds one reading, such as an aggregated
    /// mean, so its statistic is that reading.
    single_readings: bool,
}

/// What a cached geometry was built for: the mark settings and the panels,
/// which decide stacking, side-by-side slots and histogram denominators.
#[derive(Clone, PartialEq)]
struct GeometryKey {
    components: PlotComponents,
    panel_variables: Vec<String>,
    log_y: bool,
}

/// Which axes take a log scale: those set to under Axes where the plot type
/// has numbers along them. Named calendar parts keep their linear axis, and
/// an agreement plot its linear axes, as its differences can be negative.
fn log_scales(plot: &PreparedPlot, axes: &PlotAxes, components: &PlotComponents) -> (bool, bool) {
    let plot_type = plot.general.plot_type;
    let agreement =
        plot_type == PlotType::Scatter && components.scatter_view == ScatterView::Agreement;
    let named = plot_type == PlotType::Line
        && matches!(&plot.general.x[..],
            [x] if sensor_workbench::line_plot::calendar_names(x).is_some());
    (
        axes.x_log && PlotAxes::x_log_applies(plot_type, plot.time_x()) && !agreement && !named,
        axes.y_log && PlotAxes::y_log_applies(plot_type) && !agreement,
    )
}

/// The plot as drawn on its scales: its values along log axes as log10,
/// and its axes set to the scales it takes.
fn on_scales(
    plot: &PreparedPlot,
    axes: &PlotAxes,
    components: &PlotComponents,
) -> Result<(Option<std::sync::Arc<PreparedPlot>>, PlotAxes)> {
    let (x_log, y_log) = log_scales(plot, axes, components);
    let logged = (x_log || y_log)
        .then(|| plot.logged(x_log, y_log))
        .transpose()?;
    Ok((
        logged,
        PlotAxes {
            x_log,
            y_log,
            ..axes.clone()
        },
    ))
}

/// Reference lines and ranges on the plot's scales: log10 of their values
/// along a log axis, where they must be above zero.
fn scaled_references<'a>(
    references: Vec<(&'a ReferenceLine, Reference)>,
    axes: &PlotAxes,
) -> Result<Vec<(&'a ReferenceLine, Reference)>> {
    references
        .into_iter()
        .map(|(line, reference)| {
            let log = match line.axis {
                ReferenceAxis::X => axes.x_log,
                ReferenceAxis::Y => axes.y_log,
            };
            if !log {
                return Ok((line, reference));
            }
            let log10 = |value: f64| {
                anyhow::ensure!(
                    value > 0.0,
                    "Reference lines on a log scale must be above zero"
                );
                Ok(value.log10())
            };
            Ok((
                line,
                match reference {
                    Reference::Line(value) => Reference::Line(log10(value)?),
                    Reference::Range(low, high) => Reference::Range(log10(low)?, log10(high)?),
                },
            ))
        })
        .collect()
}

/// Where values at or below zero go on a log scale: far below any axis, so
/// that bars and bins from zero run off its bottom.
const LOG_FLOOR: f64 = -300.0;

/// log10 of a value, or the floor for one at or below zero.
fn log_or_floor(value: f64) -> f64 {
    if value > 0.0 {
        value.log10().max(LOG_FLOOR)
    } else {
        LOG_FLOOR
    }
}

/// Boxes, bars and histogram bins, worked out from the readings, put on a
/// log Y scale, as Matplotlib draws them: bars and bins rest below the
/// axis, and each series' extent spans only what can be shown.
fn log_marks(marks: &mut [Marks], extents: &mut [Extent]) {
    let shown = |values: &mut dyn Iterator<Item = f64>| {
        union(
            values
                .filter(|value| *value > LOG_FLOOR)
                .map(|value| (value, value)),
        )
    };
    for (marks, extent) in marks.iter_mut().zip(extents.iter_mut()) {
        match marks {
            Marks::Boxes(boxes) => {
                for (_, stats) in boxes.iter_mut() {
                    for value in [
                        &mut stats.q1,
                        &mut stats.median,
                        &mut stats.q3,
                        &mut stats.low_whisker,
                        &mut stats.high_whisker,
                        &mut stats.mean,
                    ] {
                        *value = log_or_floor(*value);
                    }
                    stats.outliers.retain(|value| *value > 0.0);
                    stats
                        .outliers
                        .iter_mut()
                        .for_each(|value| *value = value.log10());
                }
                let mut values = boxes.iter().flat_map(|(_, stats)| {
                    [stats.low_whisker, stats.high_whisker, stats.mean]
                        .into_iter()
                        .chain(stats.outliers.iter().copied())
                });
                extent.1 = shown(&mut values);
            }
            Marks::Bars(bars) => {
                for bar in bars.iter_mut() {
                    let top = log_or_floor(bar.top);
                    bar.error = bar.error.map(|(down, up)| {
                        (
                            top - log_or_floor(bar.top - down),
                            log_or_floor(bar.top + up) - top,
                        )
                    });
                    bar.bottom = log_or_floor(bar.bottom);
                    bar.top = top;
                }
                let mut values = bars.iter().flat_map(|bar| {
                    let (down, up) = bar.error.unwrap_or((0.0, 0.0));
                    [bar.top, bar.top - down, bar.top + up]
                });
                extent.1 = shown(&mut values);
                // Bars rise from the power of ten below the lowest.
                extent.1 .0 = extent.1 .0.floor();
            }
            Marks::Pairs { lines, summary, .. } => {
                for point in lines.iter_mut().flatten().chain(summary.iter_mut()) {
                    point.1 = log_or_floor(point.1);
                }
                let mut values = lines
                    .iter()
                    .flatten()
                    .chain(summary.iter())
                    .map(|point| point.1);
                extent.1 = shown(&mut values);
            }
            Marks::Events {
                traces,
                summary,
                band,
            } => {
                // Readings at or below zero break a trace, as on a line.
                for trace in traces.iter_mut() {
                    *trace = std::mem::take(trace)
                        .into_iter()
                        .flat_map(|piece| {
                            piece
                                .split(|point| point.1 <= 0.0)
                                .filter(|piece| !piece.is_empty())
                                .map(|piece| piece.iter().map(|&(x, y)| (x, y.log10())).collect())
                                .collect::<Vec<Vec<_>>>()
                        })
                        .collect();
                }
                for point in summary.iter_mut() {
                    point.1 = point.1.filter(|y| *y > 0.0).map(f64::log10);
                }
                for spread in band.iter_mut() {
                    *spread = spread.map(|(low, high)| (log_or_floor(low), log_or_floor(high)));
                }
                let mut values = traces
                    .iter()
                    .flatten()
                    .flatten()
                    .map(|point| point.1)
                    .chain(summary.iter().filter_map(|point| point.1))
                    .chain(band.iter().flatten().flat_map(|(low, high)| [*low, *high]));
                extent.1 = shown(&mut values);
            }
            Marks::Curve(points) => {
                points
                    .iter_mut()
                    .for_each(|point| point.1 = log_or_floor(point.1));
                extent.1 = shown(&mut points.iter().map(|point| point.1));
            }
            Marks::Bins { bottoms, tops } => {
                bottoms
                    .iter_mut()
                    .for_each(|value| *value = log_or_floor(*value));
                tops.iter_mut()
                    .for_each(|value| *value = log_or_floor(*value));
                extent.1 = shown(&mut tops.iter().copied());
                extent.1 .0 = extent.1 .0.floor();
            }
            _ => {}
        }
    }
}

/// 4% of a span on each side, or a small fixed margin around a single value.
fn padded((low, high): (f64, f64)) -> (f64, f64) {
    let padding = if low == high {
        (low.abs() * 0.05).max(0.01)
    } else {
        (high - low) * 0.04
    };
    (low - padding, high + padding)
}

/// The X and Y range of some marks, each low then high. Empty marks have
/// infinite ends the wrong way round.
type Extent = ((f64, f64), (f64, f64));

fn union(extents: impl Iterator<Item = (f64, f64)>) -> (f64, f64) {
    extents.fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), (a, b)| {
        (low.min(a), high.max(b))
    })
}

/// Each panel's X and Y ranges, in plot units.
fn panel_ranges(
    plot_type: PlotType,
    geometry: &Geometry,
    panels: &[Panel],
    axes: &PlotAxes,
    references: &[(&ReferenceLine, Reference)],
) -> Result<Vec<Extent>> {
    // Limits typed for another plot type, such as times kept after a
    // switch from a line plot, are reported where they can be changed.
    let under_axes = |error: anyhow::Error| anyhow!("{error}. Change it under Axes.");
    let time_x = matches!(geometry.x_axis, XAxis::Time);
    let (x_limits, y_limits) = if geometry.horizontal {
        // Value limits, typed as Y, turn with the bars to X, on the value
        // axis's scale.
        let values = PlotAxes {
            y_log: axes.x_log,
            ..axes.clone()
        };
        (
            values.y_limits_for(plot_type).map_err(under_axes)?,
            (None, None),
        )
    } else {
        (
            axes.x_limits(plot_type, time_x).map_err(under_axes)?,
            axes.y_limits_for(plot_type).map_err(under_axes)?,
        )
    };
    // Each panel's ranges: from all series when panels share an axis, or from
    // its own; padded as Matplotlib pads them (not past zero for bars and
    // histograms, whose sticky edges keep them on it); then any typed limits.
    let all_series: Vec<usize> = (0..geometry.extents.len()).collect();
    let extent = |members: &[usize], axis: fn(&Extent) -> (f64, f64)| {
        let range = union(members.iter().map(|&index| axis(&geometry.extents[index])));
        // A panel with no readings of its own keeps the shared range.
        if range.0 <= range.1 {
            range
        } else {
            union(
                all_series
                    .iter()
                    .map(|&index| axis(&geometry.extents[index])),
            )
        }
    };
    panels
        .iter()
        .map(|panel| {
            let members = |shared: bool| if shared { &all_series } else { &panel.series };
            let x = extent(members(axes.share_x), |extent| extent.0);
            let y = extent(members(axes.share_y), |extent| extent.1);
            anyhow::ensure!(x.0.is_finite() && y.0.is_finite(), "No data to plot");
            // Reference lines and ranges stay in view, as Matplotlib's
            // axhline and axvspan keep them.
            let (mut x, mut y) = (x, y);
            for (line, reference) in references {
                let (low, high) = reference.span();
                let range = match line.axis {
                    ReferenceAxis::X => &mut x,
                    ReferenceAxis::Y => &mut y,
                };
                *range = (range.0.min(low), range.1.max(high));
            }
            // A horizontal bar plot's values run along X: padded, not past
            // zero for bars; its categories, up Y, show exactly.
            if geometry.horizontal {
                let padded_x = padded(x);
                let x = (
                    if geometry.zero_based && x.0 >= 0.0 {
                        x.0
                    } else {
                        padded_x.0
                    },
                    if geometry.zero_based && x.1 <= 0.0 {
                        x.1
                    } else {
                        padded_x.1
                    },
                );
                let x = (x_limits.0.unwrap_or(x.0), x_limits.1.unwrap_or(x.1));
                anyhow::ensure!(
                    x.0 < x.1,
                    "The value limits leave no range: set the other limit too"
                );
                return Ok((x, y));
            }
            let x = match plot_type {
                // Lines span their readings; a single time gets two seconds.
                PlotType::Line if x.0 == x.1 && time_x => (x.0 - 1000.0, x.1 + 1000.0),
                PlotType::Line if x.0 == x.1 => (x.0 - 0.5, x.1 + 0.5),
                PlotType::Line
                | PlotType::Box
                | PlotType::Bar
                | PlotType::Heatmap
                | PlotType::Paired
                // Events span their window.
                | PlotType::Events => x,
                PlotType::Scatter | PlotType::Histogram => padded(x),
            };
            let padded_y = padded(y);
            // Heatmap rows span exactly their cells.
            let y = if plot_type == PlotType::Heatmap {
                y
            } else {
                (
                    if geometry.zero_based && y.0 >= 0.0 {
                        y.0
                    } else {
                        padded_y.0
                    },
                    if geometry.zero_based && y.1 <= 0.0 {
                        y.1
                    } else {
                        padded_y.1
                    },
                )
            };
            let x = (x_limits.0.unwrap_or(x.0), x_limits.1.unwrap_or(x.1));
            let y = (y_limits.0.unwrap_or(y.0), y_limits.1.unwrap_or(y.1));
            anyhow::ensure!(
                x.0 < x.1,
                "The X limits leave no range: set the other limit too"
            );
            anyhow::ensure!(
                y.0 < y.1,
                "The Y limits leave no range: set the other limit too"
            );
            Ok((x, y))
        })
        .collect()
}

impl PreparedPlot {
    /// Whether every series runs over time.
    pub(super) fn time_x(&self) -> bool {
        !self.series.is_empty() && self.series.iter().all(|line| line.time_x)
    }

    /// The geometry for these settings, built once and reused by redraws
    /// that change only the legend, appearance, axes or resolution.
    fn geometry(
        &self,
        components: &PlotComponents,
        panels: &[Panel],
        panel_variables: &[String],
        log_y: bool,
    ) -> Result<std::sync::Arc<Geometry>> {
        let key = GeometryKey {
            components: components.clone(),
            panel_variables: panel_variables.to_vec(),
            log_y,
        };
        let mut cache = self
            .geometry
            .lock()
            .map_err(|_| anyhow!("The plot cache is unavailable"))?;
        if let Some((cached, geometry)) = cache.as_ref() {
            if *cached == key {
                return Ok(geometry.clone());
            }
        }
        let mut built = geometry(self, components, panels)?;
        if log_y {
            log_marks(&mut built.marks, &mut built.extents);
            built.zero_based = false;
        }
        if components.lies_horizontal(self.general.plot_type) {
            if let XAxis::Categories(names) = &built.x_axis {
                built.rows = names.iter().rev().cloned().collect();
            }
            built.x_axis = XAxis::Numeric;
            built.horizontal = true;
            for extent in &mut built.extents {
                *extent = (extent.1, extent.0);
            }
        }
        let geometry = std::sync::Arc::new(built);
        *cache = Some((key, geometry.clone()));
        Ok(geometry)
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
pub(super) fn plot_categories(plot: &PreparedPlot) -> (Vec<String>, Vec<String>) {
    let x = plot.general.x.clone();
    if x.is_empty() || !matches!(plot.general.plot_type, PlotType::Box | PlotType::Bar) {
        return (x, Vec::new());
    }
    let names = category_names(plot, &category_values(plot));
    (x, names)
}

/// The positions in `names` in the order `order` puts them: the names it
/// lists first, then the rest in their own order.
pub(super) fn ordered_categories(names: &[String], order: &[String]) -> Vec<usize> {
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

fn geometry(
    plot: &PreparedPlot,
    components: &PlotComponents,
    panels: &[Panel],
) -> Result<Geometry> {
    let series = &plot.series;
    fn values(line: &PreparedSeries) -> &[(Value, Vec<f64>)] {
        match &line.data {
            SeriesData::Values(categories) => categories,
            _ => &[],
        }
    }
    // Categories in order across every series, for box and bar plots, as
    // the plot's settings show and order them.
    let category_values = category_values(plot);
    let all_names = category_names(plot, &category_values);
    let shown = shown_categories(&all_names, components);
    let mut place = vec![None; category_values.len()];
    for (position, &index) in shown.iter().enumerate() {
        place[index] = Some(position);
    }
    let category_index = |value: &Value| {
        category_values
            .iter()
            .position(|category| *category == value)
            .and_then(|index| place[index])
    };
    let category_names: Vec<String> = shown
        .iter()
        .map(|&index| all_names[index].clone())
        .collect();
    let categories = (-0.5, category_names.len() as f64 - 0.5);
    // Side-by-side slots within each category, among a panel's series.
    let mut slots = vec![(0.0, 0.8); series.len()];
    let stacked = plot.general.plot_type == PlotType::Bar && components.stacks_bars();
    if matches!(plot.general.plot_type, PlotType::Box | PlotType::Bar) && !stacked {
        for panel in panels {
            let width = 0.8 / panel.series.len() as f64;
            for (position, &index) in panel.series.iter().enumerate() {
                slots[index] = (-0.4 + width * (position as f64 + 0.5), width);
            }
        }
    }
    let mut edges = Vec::new();
    let mut rows = Vec::new();
    let mut cell_range = None;
    let mut single_readings = false;
    let mut marks: Vec<Marks> = Vec::with_capacity(series.len());
    let mut extents = Vec::with_capacity(series.len());
    let (x_axis, zero_based) = match plot.general.plot_type {
        PlotType::Paired => {
            fn cells(line: &PreparedSeries) -> &[((Value, Value), Vec<f64>)] {
                match &line.data {
                    SeriesData::Cells(cells) => cells,
                    _ => &[],
                }
            }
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
                                .or_insert_with(|| vec![None; conditions.len()])
                                [condition_at[condition]] = Some(value);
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
            (XAxis::Categories(category_names), false)
        }
        PlotType::Events => {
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
                            .map(|changes| {
                                events::marker_starts(changes, field, &settings.marker_value)
                            })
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
            (XAxis::Numeric, false)
        }
        PlotType::Line => {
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
                    [x] => sensor_workbench::line_plot::calendar_names(x)
                        .map_or(XAxis::Numeric, XAxis::Named),
                    _ => XAxis::Numeric,
                }
            };
            (axis, false)
        }
        PlotType::Scatter => {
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
                    x_span: x,
                }));
            }
            (XAxis::Numeric, false)
        }
        PlotType::Heatmap => {
            fn cells(line: &PreparedSeries) -> &[((Value, Value), Vec<f64>)] {
                match &line.data {
                    SeriesData::Cells(cells) => cells,
                    _ => &[],
                }
            }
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
            cell_range = Some(range);
            single_readings = series
                .iter()
                .flat_map(cells)
                .all(|(_, readings)| readings.len() == 1);
            let row_field = plot.general.rows.first();
            rows = heatmap_names(row_field, &row_values);
            rows.reverse();
            (
                XAxis::Categories(heatmap_names(plot.general.x.first(), &columns)),
                false,
            )
        }
        PlotType::Histogram if components.histogram_view == HistogramView::Exceedance => {
            for line in series {
                records::check_cancelled()?;
                let mut readings: Vec<f64> = values(line)
                    .iter()
                    .flat_map(|(_, readings)| readings.iter().copied())
                    .filter(|value| value.is_finite())
                    .collect();
                readings.sort_by(f64::total_cmp);
                let curve = exceedance_curve(&readings);
                let x = union(readings.iter().map(|value| (*value, *value)));
                extents.push((x, (0.0, 100.0)));
                marks.push(Marks::Curve(curve));
            }
            (XAxis::Numeric, true)
        }
        PlotType::Histogram => {
            let range = union(
                series
                    .iter()
                    .flat_map(values)
                    .flat_map(|(_, readings)| readings.iter().map(|value| (*value, *value))),
            );
            anyhow::ensure!(range.0.is_finite(), "No data to plot");
            edges = bin_edges(range.0, range.1, components.bins as usize);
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
            (XAxis::Numeric, true)
        }
        PlotType::Box => {
            for line in series {
                let mut boxes = Vec::new();
                let mut y = (f64::INFINITY, f64::NEG_INFINITY);
                let mut extend = |value: f64| y = (y.0.min(value), y.1.max(value));
                for (category, readings) in values(line) {
                    records::check_cancelled()?;
                    let Some(category) = category_index(category) else {
                        continue;
                    };
                    if let Some(stats) = BoxStats::new(readings) {
                        extend(stats.low_whisker);
                        extend(stats.high_whisker);
                        if components.outliers {
                            stats.outliers.iter().copied().for_each(&mut extend);
                        }
                        if components.means {
                            extend(stats.mean);
                        }
                        boxes.push((category, stats));
                    }
                }
                extents.push((categories, y));
                marks.push(Marks::Boxes(boxes));
            }
            (XAxis::Categories(category_names), false)
        }
        PlotType::Bar => {
            let mut bars: Vec<Vec<Bar>> = series
                .iter()
                .map(|line| {
                    values(line)
                        .iter()
                        .filter_map(|(category, readings)| {
                            let category = category_index(category)?;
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
            let mut category_names = category_names;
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
                    (count > 0).then(|| sum / count as f64)
                };
                let mut order: Vec<usize> = (0..category_names.len()).collect();
                order.sort_by(|&a, &b| match (key(a), key(b)) {
                    (Some(a), Some(b)) if components.bar_order == BarOrder::Rising => {
                        a.total_cmp(&b)
                    }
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
                                    bar.place = Some((
                                        -span / 2.0 + width * (position as f64 + 0.5),
                                        width,
                                    ));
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
                extents.push((categories, y));
                marks.push(Marks::Bars(bars));
            }
            // Points float at their values, so their axis need not reach zero.
            (
                XAxis::Categories(category_names),
                components.bar_style == BarStyle::Bars,
            )
        }
    };
    Ok(Geometry {
        x_axis,
        marks,
        extents,
        zero_based,
        slots,
        edges,
        rows,
        horizontal: false,
        cell_range,
        single_readings,
    })
}

/// The share of readings above each value, in percent, from sorted
/// readings: a step down at each reading, from 100% before the first to 0%
/// at the last, as the complement of the empirical distribution function.
/// Repeated readings make one step.
fn exceedance_curve(sorted: &[f64]) -> Vec<(f64, f64)> {
    let count = sorted.len() as f64;
    let mut curve = Vec::new();
    let mut index = 0;
    while index < sorted.len() {
        let value = sorted[index];
        let mut next = index;
        while next < sorted.len() && sorted[next] == value {
            next += 1;
        }
        curve.push((value, 100.0 * (sorted.len() - index) as f64 / count));
        curve.push((value, 100.0 * (sorted.len() - next) as f64 / count));
        index = next;
    }
    curve
}

/// The share of readings above `level` along an exceedance curve, in
/// percent: where the curve has stepped down to after the readings at or
/// below it.
fn share_above(curve: &[(f64, f64)], level: f64) -> f64 {
    let mut share = 100.0;
    for &(value, after) in curve {
        if value > level {
            break;
        }
        share = after;
    }
    share
}

/// Names for the values along a heatmap axis: weekday and month names for
/// those calendar parts, dates alone for datetimes that all fall at
/// midnight (such as daily windows), and the table's own text otherwise.
fn heatmap_names(field: Option<&String>, values: &[&Value]) -> Vec<String> {
    let field = field.map_or("", String::as_str);
    let calendar = sensor_workbench::line_plot::calendar_names(field);
    let daily = values
        .iter()
        .all(|value| matches!(value, Value::Timestamp(time) if time.rem_euclid(86_400_000) == 0));
    values
        .iter()
        .map(|value| match value {
            Value::Number(_) | Value::Record(_) if calendar.is_some() => {
                let number = match value {
                    Value::Number(number) => *number,
                    Value::Record(number) => *number as f64,
                    _ => f64::NAN,
                };
                calendar
                    .as_ref()
                    .and_then(|names| names.iter().find(|(at, _)| *at == number))
                    .map_or_else(
                        || display_view_cell(field, (*value).clone()),
                        |(_, name)| (*name).to_owned(),
                    )
            }
            Value::Timestamp(time) if daily => chrono::DateTime::from_timestamp_millis(*time)
                .map_or_else(String::new, |time| time.format("%Y-%m-%d").to_string()),
            value => display_view_cell(field, (*value).clone()),
        })
        .collect()
}

/// A numeric axis with its ticks given: Plotters' `WithKeyPoints` over an
/// `f64` range cannot take a label formatter.
struct GivenTicks {
    range: RangedCoordf64,
    major: Vec<f64>,
    minor: Vec<f64>,
}

impl Ranged for GivenTicks {
    type ValueType = f64;
    type FormatOption = DefaultFormatting;

    fn range(&self) -> std::ops::Range<f64> {
        self.range.range()
    }

    fn map(&self, value: &f64, limit: (i32, i32)) -> i32 {
        self.range.map(value, limit)
    }

    fn key_points<Hint: KeyPointHint>(&self, hint: Hint) -> Vec<f64> {
        if hint.weight().allow_light_points() {
            self.minor.clone()
        } else {
            self.major.clone()
        }
    }
}

/// A vertical line between two points, with caps `cap` pixels to each side.
/// The data a panel shows, in plot units. Manual limits can leave readings
/// outside it, and marks are clipped here so nothing is drawn beyond the
/// plotting box.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Window {
    x: (f64, f64),
    y: (f64, f64),
}

impl Window {
    fn contains(&self, (x, y): (f64, f64)) -> bool {
        (self.x.0..=self.x.1).contains(&x) && (self.y.0..=self.y.1).contains(&y)
    }

    /// Whether everything within `extent` shows, so no clipping is needed.
    fn covers(&self, ((x0, x1), (y0, y1)): Extent) -> bool {
        // An empty extent (no readings) has its ends the wrong way round.
        x0 > x1 || y0 > y1 || (self.contains((x0, y0)) && self.contains((x1, y1)))
    }

    /// The visible part of an axis-aligned rectangle, if any.
    fn rectangle(&self, a: (f64, f64), b: (f64, f64)) -> Option<[(f64, f64); 2]> {
        let x = (a.0.min(b.0).max(self.x.0), a.0.max(b.0).min(self.x.1));
        let y = (a.1.min(b.1).max(self.y.0), a.1.max(b.1).min(self.y.1));
        (x.0 < x.1 && y.0 < y.1).then_some([(x.0, y.1), (x.1, y.0)])
    }

    /// The visible part of a line segment (Liang–Barsky). Ends that show are
    /// returned unchanged.
    fn segment(&self, a: (f64, f64), b: (f64, f64)) -> Option<((f64, f64), (f64, f64))> {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let (mut enter, mut leave) = (0.0_f64, 1.0_f64);
        for (p, q) in [
            (-dx, a.0 - self.x.0),
            (dx, self.x.1 - a.0),
            (-dy, a.1 - self.y.0),
            (dy, self.y.1 - a.1),
        ] {
            if p == 0.0 {
                if q < 0.0 {
                    return None;
                }
            } else {
                let t = q / p;
                if p < 0.0 {
                    enter = enter.max(t);
                } else {
                    leave = leave.min(t);
                }
            }
        }
        if enter > leave {
            return None;
        }
        let at = |t: f64| match t {
            0.0 => a,
            1.0 => b,
            t => (a.0 + t * dx, a.1 + t * dy),
        };
        Some((at(enter), at(leave)))
    }

    /// Split a polyline into the pieces that show.
    fn polyline(&self, points: &[(f64, f64)]) -> Vec<Vec<(f64, f64)>> {
        let mut pieces = Vec::new();
        let mut piece = Vec::new();
        for pair in points.windows(2) {
            match self.segment(pair[0], pair[1]) {
                Some((start, end)) => {
                    if piece.is_empty() || start != pair[0] {
                        if !piece.is_empty() {
                            pieces.push(std::mem::take(&mut piece));
                        }
                        piece.push(start);
                    }
                    piece.push(end);
                    if end != pair[1] {
                        pieces.push(std::mem::take(&mut piece));
                    }
                }
                None if !piece.is_empty() => pieces.push(std::mem::take(&mut piece)),
                None => {}
            }
        }
        if !piece.is_empty() {
            pieces.push(piece);
        }
        pieces
    }
}

/// The runs of a line's band to shade, as (time, lower, upper), split where
/// the band is missing and kept inside the panel's window. A band crossing
/// the window's edge is cut at it: clamping both ends keeps exactly the part
/// of the band inside.
fn band_polygons(
    path: &[(f64, Option<f64>)],
    spreads: &[Option<(f64, f64)>],
    window: &Window,
) -> Vec<Vec<(f64, f64, f64)>> {
    let clamp = |value: f64, (low, high): (f64, f64)| value.clamp(low, high);
    let mut runs = Vec::new();
    let mut run = Vec::new();
    for (&(time, _), spread) in path.iter().zip(spreads) {
        match spread.filter(|(low, high)| low.is_finite() && high.is_finite()) {
            Some((low, high)) => run.push((
                clamp(time, window.x),
                clamp(low, window.y),
                clamp(high, window.y),
            )),
            None if run.len() >= 2 => runs.push(std::mem::take(&mut run)),
            None => run.clear(),
        }
    }
    if run.len() >= 2 {
        runs.push(run);
    }
    runs
}

/// A band's outline in pixels: its upper edge forward, then its lower edge
/// back. Points in one pixel column merge to the band's full extent there,
/// so a long band has at most a few vertices per column.
fn envelope(points: Vec<((i32, i32), (i32, i32))>) -> Vec<(i32, i32)> {
    let mut upper: Vec<(i32, i32)> = Vec::with_capacity(points.len());
    let mut lower: Vec<(i32, i32)> = Vec::with_capacity(points.len());
    for (low, high) in points {
        // Pixel rows grow downwards: the upper edge has the smaller row.
        let (top, bottom) = (high.1.min(low.1), high.1.max(low.1));
        match (upper.last_mut(), lower.last_mut()) {
            (Some(up), Some(down)) if up.0 == high.0 => {
                up.1 = up.1.min(top);
                down.1 = down.1.max(bottom);
            }
            _ => {
                upper.push((high.0, top));
                lower.push((low.0, bottom));
            }
        }
    }
    upper.extend(lower.into_iter().rev());
    upper
}

/// How opaque `count` coincident markers of `opacity` look together: each
/// covers that fraction of what shows through the ones beneath it.
fn stacked_opacity(opacity: f64, count: u32) -> f64 {
    1.0 - (1.0 - opacity).powi(count.min(i32::MAX as u32) as i32)
}

fn draw_error_bar<DB: DrawingBackend>(
    area: &DrawingArea<DB, Shift>,
    [from, to]: [(i32, i32); 2],
    caps: [i32; 2],
    style: ShapeStyle,
) -> Result<()> {
    let draw_error = |error| anyhow!("{error}");
    area.draw(&PathElement::new([from, to], style))
        .map_err(draw_error)?;
    // Caps across the bar: level on an upright bar, upright on a level one.
    let upright = from.0 == to.0;
    for ((x, y), cap) in [from, to].into_iter().zip(caps) {
        if cap > 0 {
            let ends = if upright {
                [(x - cap, y), (x + cap, y)]
            } else {
                [(x, y - cap), (x, y + cap)]
            };
            area.draw(&PathElement::new(ends, style))
                .map_err(draw_error)?;
        }
    }
    Ok(())
}

/// A straight line in a line style. Dashes follow Matplotlib's pattern for
/// the line's width: 3.7 widths on and 1.6 off, or for dots 1 on and 1.65 off.
fn draw_styled_segment<DB: DrawingBackend>(
    area: &DrawingArea<DB, Shift>,
    [from, to]: [(i32, i32); 2],
    style: ShapeStyle,
    line: LineStyle,
) -> Result<()> {
    let draw_error = |error| anyhow!("{error}");
    let width = f64::from(style.stroke_width.max(1));
    let (on, off) = match line {
        LineStyle::Solid => {
            return area
                .draw(&PathElement::new([from, to], style))
                .map_err(draw_error);
        }
        LineStyle::Dashed => (3.7 * width, 1.6 * width),
        LineStyle::Dotted => (width, 1.65 * width),
    };
    let (dx, dy) = (f64::from(to.0 - from.0), f64::from(to.1 - from.1));
    let length = dx.hypot(dy);
    if length == 0.0 {
        return Ok(());
    }
    let at = |distance: f64| {
        let t = distance / length;
        (
            from.0 + (dx * t).round() as i32,
            from.1 + (dy * t).round() as i32,
        )
    };
    let mut start = 0.0;
    while start < length {
        let (a, b) = (at(start), at((start + on).min(length)));
        if a != b {
            area.draw(&PathElement::new([a, b], style))
                .map_err(draw_error)?;
        }
        start += on + off;
    }
    Ok(())
}

/// A label with its top-left corner at `top_left`, on a backing of the
/// background `padding` wide. Rotated labels read upwards.
fn draw_label<DB: DrawingBackend>(
    area: &DrawingArea<DB, Shift>,
    text: &str,
    font: &FontDesc,
    (color, background): (RGBColor, RGBColor),
    top_left: (i32, i32),
    rotated: bool,
    padding: i32,
) -> Result<()> {
    let draw_error = |error| anyhow!("{error}");
    let (width, height) = plot_text::measure(font, text)?;
    let (width, height) = if rotated {
        (height, width)
    } else {
        (width, height)
    };
    let (x, y) = top_left;
    area.draw(&Rectangle::new(
        [
            (x - padding, y - padding),
            (x + width + padding, y + height + padding),
        ],
        background.mix(0.75).filled(),
    ))
    .map_err(draw_error)?;
    let font = if rotated {
        font.clone().transform(FontTransform::Rotate270)
    } else {
        font.clone()
    };
    let style = TextStyle::from(font)
        .color(&color)
        .pos(Pos::new(HPos::Center, VPos::Center));
    plot_text::draw(area, text, &style, (x + width / 2, y + height / 2)).map_err(draw_error)
}

/// Draw the figure on any Plotters backend, with `pixel_scale` backend pixels
/// per reference pixel of the canvas.
fn draw_figure<DB: DrawingBackend>(
    area: &DrawingArea<DB, Shift>,
    figure: &Figure<'_>,
    pixel_scale: f64,
) -> Result<()> {
    draw_plot(area, figure, pixel_scale)?;
    area.present()
        .map_err(|error| anyhow!("{error}"))
        .context("Could not draw the line plot")
}

/// What can be drawn as a bitmap or exported: a plot, or a figure of
/// several.
pub(super) trait Drawable {
    fn visual(&self) -> &PlotVisual;

    /// Draw onto the whole area, where `pixel_scale` pixels make a reference
    /// pixel, and present it.
    fn draw_onto<DB: DrawingBackend>(
        &self,
        area: &DrawingArea<DB, Shift>,
        pixel_scale: f64,
    ) -> Result<()>;

    /// After drawing for an export, whether the drawing may be written: an
    /// error stops the export before anything is written.
    fn check(&self) -> Result<()> {
        Ok(())
    }
}

impl Drawable for Figure<'_> {
    fn visual(&self) -> &PlotVisual {
        self.visual
    }

    fn draw_onto<DB: DrawingBackend>(
        &self,
        area: &DrawingArea<DB, Shift>,
        pixel_scale: f64,
    ) -> Result<()> {
        draw_figure(area, self, pixel_scale)
    }
}

/// Draw a plot onto an area, which may be one cell of a larger figure.
/// Returns where its plotting box went.
fn draw_plot<DB: DrawingBackend>(
    area: &DrawingArea<DB, Shift>,
    figure: &Figure<'_>,
    pixel_scale: f64,
) -> Result<Option<PlotBox>> {
    let Figure {
        plot,
        legend: settings,
        visual,
        canvas,
        panel_variables,
        panel_layout,
        colors,
        components,
        axes,
        references,
        style,
    } = figure;
    let style: &PlotStyle = style;
    let (plot, settings, visual, canvas, colors, components, axes, references) = (
        *plot,
        *settings,
        *visual,
        *canvas,
        *colors,
        *components,
        *axes,
        *references,
    );
    let panel_variables: &[String] = panel_variables;
    // Along log axes, the plot's values as log10, from here on.
    let (logged, mut scaled_axes) = on_scales(plot, axes, components)?;
    let plot = logged.as_deref().unwrap_or(plot);
    // A horizontal bar plot's values, and their log scale set as Y, run
    // along X.
    let horizontal = components.lies_horizontal(plot.general.plot_type);
    let value_log = scaled_axes.y_log;
    if horizontal {
        scaled_axes.x_log = value_log;
        scaled_axes.y_log = false;
    }
    let axes = &scaled_axes;
    let marks = series_marks(plot, colors, panel_variables, &style.series);
    let colormap = style.heatmap.colormap.unwrap_or(components.colormap);
    let mut plot_box = None;
    let [r, g, b] = style
        .canvas
        .figure
        .map_or(canvas.background, |color| color.rgb);
    let background = RGBColor(r, g, b);
    let luminance = 299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b);
    let foreground = if luminance < 128_000 { WHITE } else { BLACK };
    let text_styles = TextStyles {
        font: style.text.font.unwrap_or(visual.font),
        color: style.text.color.map_or(opaque(foreground), styled::rgba),
        pixel_scale,
    };
    // The plot's title takes a row above the rest.
    let titled_area;
    let title = unescape(style.title.text.trim());
    let area = match title.as_str() {
        "" => area,
        title => {
            let (font, color) =
                text_styles.resolve(&style.title.look, visual.axis_label_size + 3)?;
            let (_, height) = plot_text::measure(&font, title)?;
            let pad = (8.0 * pixel_scale).round() as i32;
            if !panel_layout.marks_only && !panel_layout.measure_only {
                let draw_error = |error| anyhow!("{error}");
                area.fill(&background).map_err(draw_error)?;
                let (width, _) = area.dim_in_pixel();
                let text = TextStyle::from(font)
                    .color(&color)
                    .pos(Pos::new(HPos::Center, VPos::Top));
                plot_text::draw(area, title, &text, (width as i32 / 2, pad)).map_err(draw_error)?;
            }
            titled_area = area.clone().margin(pad + height + pad / 2, 0, 0, 0);
            &titled_area
        }
    };
    let series = &plot.series;
    let heatmap = plot.general.plot_type == PlotType::Heatmap;
    // Where this area starts on the canvas, to turn Plotters' backend
    // pixels into pixels on this area.
    let base = area.get_base_pixel();
    let local = |(x, y): (i32, i32)| (x - base.0, y - base.1);
    let mut panels = plot_panels(plot, panel_variables);
    // The grid cells, in the designed order, with blank cells as None, and
    // the titles typed for panels.
    // A lone panel keeps its design too, such as the one site a filter
    // leaves, and a lone heatmap shows a title typed for it.
    let cells: Vec<Option<usize>> = {
        let keys: Vec<PanelKey> = panels
            .iter()
            .filter_map(|panel| {
                let title = panel.title.clone().or_else(|| {
                    heatmap
                        .then(|| panel.series.first().map(|&line| series[line].label.clone()))
                        .flatten()
                })?;
                Some(PanelKey {
                    title,
                    values: panel.values.clone(),
                })
            })
            .collect();
        if !panels.is_empty() && keys.len() == panels.len() {
            for (panel, key) in panels.iter_mut().zip(&keys) {
                if let Some(title) = typed_title(panel_layout.order, key) {
                    panel.title = Some(unescape(title));
                }
            }
            arrange_panels(&keys, panel_layout.order)
        } else {
            (0..panels.len()).map(Some).collect()
        }
    };
    let px = |pixels: u32| (f64::from(pixels) * pixel_scale).round() as i32;
    let (width, height) = area.dim_in_pixel();
    let (width, height) = (width as i32, height as i32);
    let gap = px(10);
    let stroke = px(2).max(1) as u32;
    let hairline = px(1).max(1) as u32;
    let geometry = plot.geometry(components, &panels, panel_variables, value_log)?;
    let plot_type = plot.general.plot_type;
    // Lines at values turn with horizontal bars: they run up the plot.
    let turned;
    let (references, resolve_as) = if horizontal {
        turned = PlotReferences {
            lines: references
                .lines
                .iter()
                .filter(|line| line.axis == ReferenceAxis::Y)
                .map(|line| ReferenceLine {
                    axis: ReferenceAxis::X,
                    ..line.clone()
                })
                .collect(),
        };
        (&turned, PlotType::Scatter)
    } else {
        (references, plot_type)
    };
    let references = references
        .resolve(resolve_as, matches!(geometry.x_axis, XAxis::Time))
        .and_then(|references| scaled_references(references, axes))
        .map_err(|error| anyhow!("{error}. Change it under Reference lines."))?;
    let mut ranges = panel_ranges(plot_type, &geometry, &panels, axes, &references)?;
    for range in &mut ranges {
        if let Some(x) = panel_layout.shared_x {
            range.0 = x;
        }
        if let Some(y) = panel_layout.shared_y {
            range.1 = y;
        }
    }
    // An overlaid plot leaves reference lines to the plot that drew the axes.
    let references = if panel_layout.marks_only {
        Vec::new()
    } else {
        references
    };
    let magnitude = ranges
        .iter()
        .map(|(_, y)| y.0.abs().max(y.1.abs()))
        .fold(0.0, f64::max);
    // Keep tick generation in range for extreme magnitudes.
    let scale = if magnitude != 0.0 && !(1.0e-250..1.0e280).contains(&magnitude) {
        magnitude
    } else {
        1.0
    };
    let single = |fields: &[String], several: &str| match fields {
        // Elapsed time is always in hours.
        [field] if field == sensor_workbench::model::ELAPSED => format!("{} (h)", heading(field)),
        [field] => heading(field).to_owned(),
        _ => several.to_owned(),
    };
    // Calendar parts are titled by name, such as "Hour of day".
    let calendar = |fields: &[String]| match fields {
        [field] => sensor_workbench::line_plot::calendar_title(field).map(str::to_owned),
        _ => None,
    };
    let automatic_x = match plot_type {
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
    };
    // A heatmap's colour bar is titled with what the colours show.
    let color_title = if components.cell_statistic == BarStatistic::Count {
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
    let x_label = if panel_layout.hide_x_labels {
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
    let (x_label, y_label) = if horizontal {
        (y_label, x_label)
    } else {
        (x_label, y_label)
    };
    let legend_key = match plot_type {
        PlotType::Line => LegendKey::Line,
        PlotType::Bar if components.bar_style == BarStyle::Points => LegendKey::Marker,
        PlotType::Histogram if components.histogram_view == HistogramView::Exceedance => {
            LegendKey::Line
        }
        PlotType::Scatter => LegendKey::Marker,
        PlotType::Paired | PlotType::Events => LegendKey::Line,
        PlotType::Box | PlotType::Bar | PlotType::Histogram | PlotType::Heatmap => LegendKey::Patch,
    };

    // Axis layout, measured from the text it holds. Plotters puts tick labels
    // two tick lengths from the axis; below the X tick labels comes the shared
    // date when it is shown, then the axis title, each a small gap apart.
    // Y tick labels; other small text, such as reference labels, follows them.
    let (tick_font, tick_color) =
        text_styles.resolve(&style.y_axis.labels, visual.tick_label_size)?;
    let (x_tick_font, x_tick_color) =
        text_styles.resolve(&style.x_axis.labels, visual.tick_label_size)?;
    // The Y title; the colour bar's title follows it.
    let (title_font, title_color) =
        text_styles.resolve(&style.y_axis.title, visual.axis_label_size)?;
    // Small text in the plot follows the Y tick labels, and the colour bar's
    // title the Y axis title, unless styled itself.
    let color_bar_style = &style.heatmap.color_bar;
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
    let text_size = |font: &FontDesc, text: &str| plot_text::measure(font, text);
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
    let format_y = |value: f64| {
        let value = if axes.y_log {
            log_value(value)
        } else {
            value * scale
        };
        style.y_axis.numbers.format(value, format_number)
    };
    let y_ticks = 6;
    // A log axis's ticks, no more than Plotters' own number on a linear one.
    let y_log_ticks = |low: f64, high: f64| log_ticks(low, high, |ticks| ticks.len() <= 8);
    // The widest Y tick label of any panel sets the label area for all.
    // Heatmap rows, or the categories of bars on their side, name Y ticks.
    let rows_y = heatmap || horizontal;
    let y_labels: Vec<String> = if rows_y {
        geometry.rows.clone()
    } else if axes.y_log {
        ranges
            .iter()
            .flat_map(|(_, y)| y_log_ticks(y.0, y.1).0)
            .map(format_y)
            .collect()
    } else {
        ranges
            .iter()
            .flat_map(|(_, y)| RangedCoordf64::from(y.0 / scale..y.1 / scale).key_points(y_ticks))
            .map(format_y)
            .collect()
    };
    let widest_y_label = y_labels
        .iter()
        .map(|label| text_size(&tick_font, &style.y_axis.tick_label(label)).map(|(width, _)| width))
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .max()
        .unwrap_or(0);
    let x_title_height = if x_label.is_empty() {
        0
    } else {
        text_size(&x_title_font, &x_label)?.1
    };
    let y_title_height = text_size(&title_font, &y_label)?.1;
    // Where the X title starts below the axis, with or without the shared date.
    let tick_row = if panel_layout.hide_x_labels {
        0
    } else {
        tick_height
    };
    // Below the axis: the tick labels' row (as tall as the widest label when
    // they run upright), the shared date's row, then the title.
    let x_title_top = |offset_row: bool, label_row: i32| {
        x_label_distance
            + label_row
            + if offset_row {
                row_gap + offset_height
            } else {
                0
            }
            + title_gap
    };
    let x_area_for = |offset_row: bool, label_row: i32| {
        x_title_top(offset_row, label_row) + x_title_height + px(2)
    };
    let x_area = panel_layout
        .x_label_area
        .unwrap_or_else(|| x_area_for(visual.concise_dates && visual.date_offset, tick_row));
    let y_area = panel_layout
        .y_label_area
        .unwrap_or(label_distance + widest_y_label + title_gap + y_title_height + px(2));
    let all_entries = legend_entries(
        plot,
        &marks,
        panel_variables,
        0..series.len(),
        &style.series,
    );
    let (font, _) = text_styles.resolve(&style.legend.entries, visual.legend_size)?;
    let legend_size = TextStyles::size(&style.legend.entries, visual.legend_size);
    // The edges of bars, bins and boxes, and of their legend keys, where the
    // style draws them.
    let outline = Stroke::new(opaque(foreground), 1.0).styled(&[&style.series.outline]);
    let patch_outline = (legend_key == LegendKey::Patch
        && style.series.outline != Default::default())
    .then_some(outline);
    let legend_fill = style.legend.fill.map_or(opaque(background), styled::rgba);
    let legend_look = plot_legend::LegendLook {
        fill: legend_fill,
        border: Stroke::new(faded(opaque(foreground), 0.3), 1.0).styled(&[&style.legend.border]),
        text: styled::legend_text(style, legend_fill),
        pixel_scale,
    };
    use LegendPosition::*;
    let side = matches!(settings.position, Left | Right);
    // A heatmap shows a colour bar in place of a legend.
    let legend = if settings.inside || heatmap {
        None
    } else {
        let bounds = if side {
            ((width / 3).min(width - y_area - px(90)), height - 2 * gap)
        } else {
            (width - 2 * gap, height / 3)
        };
        LegendLayout::new(
            all_entries.iter().map(|mark| mark.label.clone()),
            settings,
            &font,
            bounds,
            (pixel_scale, legend_size),
            !panel_variables.is_empty(),
            style.legend.key_length,
        )?
    };
    let mut chart_offset = (0, 0);
    let mut chart_size = (width, height);
    let mut reserved = None;
    if let Some(legend) = &legend {
        let (w, h) = legend.size();
        // A legend sits a small margin in from the canvas edge. The charts
        // keep a wider margin at the top and right, for the tick labels that
        // overhang there, so a legend on the left or below adds its own gap.
        let edge = px(6);
        match settings.position {
            Left | Right => {
                let x = if settings.position == Left {
                    chart_offset.0 = edge + w + edge;
                    chart_size.0 -= edge + w + edge;
                    edge
                } else {
                    chart_size.0 -= w + edge;
                    chart_size.0
                };
                reserved = Some((x, gap, w, height - 2 * gap));
            }
            position => {
                let y = if matches!(position, Top | TopLeft | TopRight) {
                    chart_offset.1 = edge + h;
                    chart_size.1 -= edge + h;
                    edge
                } else {
                    chart_size.1 -= h + 2 * edge;
                    chart_size.1 + edge
                };
                reserved = Some((gap, y, width - 2 * gap, h));
            }
        }
    }
    let count = cells.len();
    let panel_count = panels.len();
    // The colour bar's ticks, and the strip it takes at the right.
    let color_range = match (geometry.cell_range, components.color_limits()) {
        (Some((low, high)), Ok((typed_low, typed_high))) => {
            let (low, high) = (typed_low.unwrap_or(low), typed_high.unwrap_or(high));
            anyhow::ensure!(
                low < high || (typed_low.is_none() && typed_high.is_none()),
                "The colour limits leave no range: set the other limit too. Change it under \
                 Components."
            );
            // Cells of one value take the middle of the scale.
            Some(if low == high {
                (low - 0.5, high + 0.5)
            } else {
                (low, high)
            })
        }
        (Some(_), Err(error)) => return Err(anyhow!("{error}. Change it under Components.")),
        (None, _) => None,
    };
    let color_bar = color_range.filter(|_| settings.show).map(|(low, high)| {
        let ticks: Vec<f64> = RangedCoordf64::from(low..high).key_points(6);
        let labels: Vec<String> = ticks
            .iter()
            .map(|&tick| color_bar_style.numbers.format(tick, format_number))
            .collect();
        (ticks, labels)
    });
    if let Some((_, labels)) = &color_bar {
        let widest = labels
            .iter()
            .map(|label| text_size(&bar_font, label).map(|(width, _)| width))
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .max()
            .unwrap_or(0);
        let title_height = text_size(&bar_title_font, &color_title)?.1;
        chart_size.0 -=
            px(12) + px(15) + tick_mark + px(3) + widest + title_gap + title_height + px(8);
    }
    let panel_title_size = TextStyles::size(&style.panel_titles, visual.axis_label_size);
    let title_space = if panels.iter().any(|panel| panel.title.is_some()) {
        px(panel_title_size + 10)
    } else {
        0
    };
    let min_width = y_area + px(90);
    let min_height = x_area + title_space + px(80);
    let space = LayoutSpace {
        size: chart_size,
        minimum: (min_width, min_height),
    };
    if let Some(report) = panel_layout.space {
        report.set(Some(space));
    }
    let fits = |columns: usize| {
        chart_size.0 / columns as i32 >= min_width
            && chart_size.1 / count.div_ceil(columns) as i32 >= min_height
    };
    let columns = if count == 1 {
        1
    } else if let Some(fixed) = panel_layout.columns {
        // No empty columns: more columns than cells gives one per cell.
        let columns = (fixed as usize).clamp(1, count);
        anyhow::ensure!(
            fits(columns),
            "Increase the canvas width or height, or use fewer columns, to fit all \
             {panel_count} panels. Change it under Panel → Design panels."
        );
        columns
    } else {
        auto_panel_columns(count, space).ok_or_else(|| {
            anyhow!("Increase the canvas width or height to fit all {panel_count} panels")
        })?
    };
    let rows = count.div_ceil(columns);
    {
        let draw_error = |error| anyhow!("{error}");
        if !panel_layout.marks_only && !panel_layout.measure_only {
            area.fill(&background).map_err(draw_error)?;
        }
        let cell_width = chart_size.0 / columns as i32;
        // The top and bottom of the plotting boxes, which the colour bar spans.
        let mut plotted_rows = (i32::MAX, i32::MIN);
        let cell_height = chart_size.1 / rows as i32;
        for (position, &cell) in cells.iter().enumerate() {
            let Some(index) = cell else {
                continue;
            };
            let panel = &panels[index];
            records::check_cancelled()?;
            let offset = (
                chart_offset.0 + (position % columns) as i32 * cell_width,
                chart_offset.1 + (position / columns) as i32 * cell_height,
            );
            let mut chart_area = area.clone().shrink(offset, (cell_width, cell_height));
            let ((x_min, x_max), (y_low, y_high)) = ranges[index];
            let y_range = y_low / scale..y_high / scale;
            let window = Window {
                x: (x_min, x_max),
                y: (y_low, y_high),
            };
            // A panel title is drawn once the plotting box is known, so that it
            // can be centred on the box rather than on the whole cell, which
            // includes the Y-axis labels. Here its row is reserved.
            let mut title_row = None;
            if let Some(title) = &panel.title {
                let size = px(panel_title_size);
                let (title_font, _) =
                    text_styles.resolve(&style.panel_titles, visual.axis_label_size)?;
                let (title_width, _) = plot_text::measure(&title_font, title)?;
                let available = (cell_width - 2 * gap).max(1);
                let scale = (f64::from(available) / f64::from(title_width.max(1))).min(1.0);
                let font = title_font.resize(f64::from(size) * scale);
                let (width, height) = plot_text::measure(&font, title)?;
                // The padding stays a single line's, however many lines.
                let line_height = plot_text::measure(&font, title.lines().next().unwrap_or(""))?.1;
                let padding = (line_height / 2).min(px(5));
                // Leave a gap above the title, as below it.
                let top = px(8) + padding;
                chart_area = chart_area.margin(top + height + padding, 0, 0, 0);
                title_row = Some((title, font, width, offset.1 + top));
            }
            let chart_builder = |x_axis, y_axis, x_area| {
                ChartBuilder::on(&chart_area)
                    .margin_top(px(18))
                    .margin_right(px(18) + panel_layout.right_margin)
                    .margin_left(px(6) + panel_layout.left_margin)
                    .margin_bottom(px(6))
                    .x_label_area_size(x_area)
                    .y_label_area_size(y_area)
                    .build_cartesian_2d(x_axis, y_axis)
                    .map_err(draw_error)
            };
            // Measure the plotting box first, then choose the ticks.
            let given = |major: Vec<f64>, minor: Vec<f64>| GivenTicks {
                range: (x_min..x_max).into(),
                major,
                minor,
            };
            let given_y = |major: Vec<f64>, minor: Vec<f64>| GivenTicks {
                range: y_range.clone().into(),
                major,
                minor,
            };
            let (x_pixels, measured_y) = chart_builder(
                given(Vec::new(), Vec::new()),
                given_y(Vec::new(), Vec::new()),
                x_area,
            )?
            .plotting_area()
            .get_pixel_range();
            // Y ticks: Plotters' own for numbers, or each heatmap row whose
            // label has room, every second row's if not, and so on.
            let (y_major, y_minor) = if rows_y {
                let rows = geometry.rows.len().max(1);
                let per_row = f64::from(measured_y.end - measured_y.start) / rows as f64;
                let needed = f64::from(tick_height + px(2));
                let step = ((needed / per_row.max(f64::MIN_POSITIVE)).ceil() as usize).max(1);
                // Count from the top row, so it is always labelled.
                let major = (0..rows)
                    .rev()
                    .step_by(step)
                    .map(|row| row as f64)
                    .collect();
                (major, Vec::new())
            } else if axes.y_log {
                y_log_ticks(y_range.start, y_range.end)
            } else {
                let axis = RangedCoordf64::from(y_range.clone());
                (
                    axis.key_points(y_ticks),
                    axis.key_points(LightPoints::new(y_ticks, y_ticks * 4)),
                )
            };
            let axis_width = x_pixels.end - x_pixels.start;
            // Upright labels take their height along the axis.
            // Labels are measured as drawn, in their own wording.
            let label_width = |label: &String| {
                let label = style.x_axis.tick_label(label);
                if vertical_x && !label.contains('\n') {
                    return tick_height;
                }
                plot_text::measure(&x_tick_font, &label).map_or(i32::MAX / 64, |(width, height)| {
                    if vertical_x {
                        height
                    } else {
                        width
                    }
                })
            };
            // Neighbouring labels, centred on their ticks, must not overlap,
            // with a small gap between them.
            let per_unit = f64::from(axis_width) / (x_max - x_min).max(f64::MIN_POSITIVE);
            let fits = |ticks: &[f64], labels: &[String]| {
                let widths: Vec<_> = labels
                    .iter()
                    .map(|label| {
                        if label.is_empty() {
                            0
                        } else {
                            label_width(label)
                        }
                    })
                    .collect();
                ticks
                    .windows(2)
                    .zip(widths.windows(2))
                    .all(|(tick, width)| {
                        (tick[1] - tick[0]) * per_unit
                            >= f64::from((width[0] + width[1]) / 2 + px(4))
                    })
            };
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
            let (x_ticks_at, x_minor, x_tick_labels, shared_offset) = match &geometry.x_axis {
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
                    let label =
                        |tick: &f64| style.x_axis.numbers.format(log_value(*tick), format_number);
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
                    if heatmap {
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
            };
            // Each label in its own wording, if it has one; the automatic
            // text is reported, for rewording.
            if let Some(drawn) = panel_layout.ticks.filter(|_| !panel_layout.hide_x_labels) {
                let mut drawn = drawn.borrow_mut();
                for (tick, label) in x_ticks_at.iter().zip(&x_tick_labels) {
                    if (x_min..=x_max).contains(tick) {
                        DrawnTicks::add(&mut drawn.x, label);
                    }
                }
            }
            let x_tick_labels: Vec<String> = x_tick_labels
                .iter()
                .map(|label| style.x_axis.tick_label(label))
                .collect();
            let categorical = matches!(geometry.x_axis, XAxis::Categories(_));
            let x_ticks = x_ticks_at.len().max(1);
            // The X label area holds a row for the shared date only when
            // there is one to show.
            let shared_date = shared_offset
                .as_ref()
                .filter(|_| visual.date_offset && !panel_layout.hide_x_labels);
            let label_row = if panel_layout.hide_x_labels {
                0
            } else if vertical_x {
                x_tick_labels
                    .iter()
                    .map(|label| text_size(&x_tick_font, label).map(|(width, _)| width))
                    .collect::<Result<Vec<_>>>()?
                    .into_iter()
                    .max()
                    .unwrap_or(0)
            } else {
                x_tick_labels
                    .iter()
                    .filter(|label| label.contains('\n'))
                    .map(|label| text_size(&x_tick_font, label).map(|(_, height)| height))
                    .try_fold(tick_height, |tallest, height| {
                        height.map(|h| tallest.max(h))
                    })?
            };
            let used_x_area = panel_layout
                .x_label_area
                .unwrap_or_else(|| x_area_for(shared_date.is_some(), label_row));
            let y_ticks_at = y_major.clone();
            let chart = chart_builder(
                given(x_ticks_at.clone(), x_minor),
                given_y(y_major, y_minor),
                used_x_area,
            )?;
            // Plotters gives backend pixels; this area may be one cell of a
            // figure, so drawing on it takes pixels relative to its corner.
            let (x_pixels, y_pixels) = {
                let (x, y) = chart.plotting_area().get_pixel_range();
                (
                    x.start - base.0..x.end - base.0,
                    y.start - base.1..y.end - base.1,
                )
            };
            plotted_rows = (
                plotted_rows.0.min(y_pixels.start),
                plotted_rows.1.max(y_pixels.end),
            );
            plot_box = Some(PlotBox {
                x: x_pixels.clone(),
                y: y_pixels.clone(),
                label_areas: (y_area, used_x_area),
            });
            if panel_layout.measure_only {
                return Ok(plot_box);
            }
            if let Some((title, font, width, top)) = title_row.filter(|_| !panel_layout.marks_only)
            {
                // Centred on the plotting box, but kept inside the cell when the
                // title is wider than the box.
                let half = width / 2;
                let low = offset.0 + gap + half;
                let high = (offset.0 + cell_width - gap - half).max(low);
                let centre = ((x_pixels.start + x_pixels.end) / 2).clamp(low, high);
                let (_, title_color) =
                    text_styles.resolve(&style.panel_titles, visual.axis_label_size)?;
                let text = TextStyle::from(font)
                    .color(&title_color)
                    .pos(Pos::new(HPos::Center, VPos::Top));
                plot_text::draw(area, title, &text, (centre, top)).map_err(draw_error)?;
            }
            if let Some(fill) = style.canvas.plot_area.filter(|_| !panel_layout.marks_only) {
                area.draw(&Rectangle::new(
                    [
                        (x_pixels.start, y_pixels.start),
                        (x_pixels.end, y_pixels.end),
                    ],
                    styled::rgba(fill).filled(),
                ))
                .map_err(draw_error)?;
            }
            let coords = chart.as_coord_spec();
            fn endpoints<X: Ranged, Y: Ranged>(
                line: MeshLine<'_, X, Y>,
            ) -> ((bool, i32), (i32, i32), (i32, i32)) {
                match line {
                    MeshLine::XMesh(start, end, _) => ((true, start.0), start, end),
                    MeshLine::YMesh(start, end, _) => ((false, start.1), start, end),
                }
            }
            // Reference ranges lie beneath the gridlines, as Matplotlib's
            // spans lie beneath its grid.
            {
                let plotting = chart.plotting_area();
                let map = |x: f64, y: f64| local(plotting.map_coordinate(&(x, y / scale)));
                for (line, reference) in &references {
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
                            [map(a.0, a.1), map(b.0, b.1)],
                            RGBColor(r, g, b_).mix(opacity).filled(),
                        ))
                        .map_err(draw_error)?;
                    }
                }
            }
            let mut major_positions = BTreeSet::new();
            let major_grid = Stroke::new(faded(opaque(foreground), 0.20), 1.0)
                .styled(&[&style.canvas.major_grid]);
            let minor_grid = Stroke::new(faded(opaque(foreground), 0.10), 1.0)
                .styled(&[&style.canvas.minor_grid]);
            // Gridlines would run through a heatmap's cells.
            if !heatmap && !panel_layout.marks_only && (canvas.major_grid || canvas.minor_grid) {
                coords.draw_mesh(BoldPoints(y_ticks), BoldPoints(x_ticks), |line| {
                    let (key, start, end) = endpoints(line);
                    let (start, end) = (local(start), local(end));
                    major_positions.insert(key);
                    // Categories get no vertical gridlines, which would run
                    // through their boxes and bars.
                    if canvas.major_grid && !(categorical && key.0) && !(rows_y && !key.0) {
                        major_grid.draw(area, &[start, end], pixel_scale)?;
                    }
                    Ok::<_, anyhow::Error>(())
                })?;
            }
            if !heatmap && canvas.minor_grid {
                coords.draw_mesh(
                    LightPoints::new(y_ticks, y_ticks * 4),
                    LightPoints::new(x_ticks, x_ticks * 4),
                    |line| {
                        let (key, start, end) = endpoints(line);
                        let (start, end) = (local(start), local(end));
                        if !major_positions.contains(&key) {
                            minor_grid.draw(area, &[start, end], pixel_scale)?;
                        }
                        Ok::<_, anyhow::Error>(())
                    },
                )?;
            }
            if !panel_layout.marks_only {
                // The frame's top and right edges, and the axes along the
                // left and bottom, just outside the plotting area as Plotters
                // draws them, so all four sides line up.
                let automatic = Stroke::new(opaque(foreground), 1.0);
                let frame = automatic.styled(&[&style.canvas.frame]);
                let x_line = automatic.styled(&[&style.x_axis.line, &style.canvas.frame]);
                let y_line = automatic.styled(&[&style.y_axis.line, &style.canvas.frame]);
                let x_tick = automatic.styled(&[
                    &style.x_axis.ticks,
                    &style.x_axis.line,
                    &style.canvas.frame,
                ]);
                let y_tick = automatic.styled(&[
                    &style.y_axis.ticks,
                    &style.y_axis.line,
                    &style.canvas.frame,
                ]);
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
                let plotting = chart.plotting_area();
                let at = |x: f64, y: f64| local(plotting.map_coordinate(&(x, y)));
                let x_text = TextStyle::from(x_tick_font.clone())
                    .color(&x_tick_color)
                    .pos(Pos::new(HPos::Center, VPos::Top));
                let upright_font = x_tick_font.clone().transform(FontTransform::Rotate270);
                let upright = TextStyle::from(upright_font)
                    .color(&x_tick_color)
                    .pos(Pos::new(HPos::Center, VPos::Center));
                for (tick, label) in x_ticks_at.iter().zip(&x_tick_labels) {
                    let x = at(*tick, y_range.start).0;
                    if !(x_pixels.start..=x_pixels.end).contains(&x) {
                        continue;
                    }
                    if x_tick_mark > 0 {
                        x_tick.draw(
                            area,
                            &[(x, bottom), (x, bottom + x_tick_mark)],
                            pixel_scale,
                        )?;
                    }
                    if panel_layout.hide_x_labels || label.is_empty() {
                        continue;
                    }
                    if vertical_x {
                        // Reading upwards, its end just below the tick.
                        let (width, _) = text_size(&x_tick_font, label)?;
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
                for value in &y_ticks_at {
                    let y = at(x_min, *value).1;
                    if !(y_pixels.start..=y_pixels.end).contains(&y) {
                        continue;
                    }
                    if y_tick_mark > 0 {
                        y_tick.draw(area, &[(left - y_tick_mark, y), (left, y)], pixel_scale)?;
                    }
                    let label = if rows_y {
                        geometry
                            .rows
                            .get(value.round() as usize)
                            .cloned()
                            .unwrap_or_default()
                    } else {
                        format_y(*value)
                    };
                    if let Some(drawn) = panel_layout.ticks {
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
                        &x_label,
                        &x_title,
                        (
                            (x_pixels.start + x_pixels.end) / 2,
                            y_pixels.end + x_title_top(shared_date.is_some(), label_row),
                        ),
                    )
                    .map_err(draw_error)?;
                }
                let y_title =
                    TextStyle::from(title_font.clone().transform(FontTransform::Rotate270))
                        .color(&title_color)
                        .pos(Pos::new(HPos::Center, VPos::Center));
                plot_text::draw(
                    area,
                    &y_label,
                    &y_title,
                    (
                        x_pixels.start
                            - label_distance
                            - widest_y_label
                            - title_gap
                            - y_title_height / 2,
                        (y_pixels.start + y_pixels.end) / 2,
                    ),
                )
                .map_err(draw_error)?;
            }
            let to_pixel =
                |x: f64, y: f64| local(chart.plotting_area().map_coordinate(&(x, y / scale)));
            if plot_type == PlotType::Events {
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
                // Every group's band, then every event's trace, so that no
                // group's band or traces cover another's summary line.
                for &index in &panel.series {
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
                for &index in panel.series.iter().filter(|_| components.events.traces) {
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
                            let piece: Vec<_> =
                                piece.iter().map(|&(x, y)| to_pixel(x, y)).collect();
                            trace_line.draw(area, &thin_to_columns(&piece), pixel_scale)?;
                        }
                    }
                }
            }
            for &index in &panel.series {
                let line = &series[index];
                let mark = &marks[index];
                let color = mark.color;
                records::check_cancelled()?;
                let (offset, slot) = geometry.slots[index];
                match &geometry.marks[index] {
                    Marks::Lines => {
                        let clip = !window.covers(geometry.extents[index]);
                        let line_color = mark.faded(1.0);
                        let line_stroke = (mark.width * pixel_scale).round().max(1.0) as u32;
                        // Draw contiguous chunks with one shared endpoint so
                        // cancellation can interrupt large paths without
                        // introducing visible breaks.
                        let draw_path = |path: &[(f64, f64)]| -> Result<()> {
                            for start in (0..path.len().saturating_sub(1)).step_by(8192) {
                                records::check_cancelled()?;
                                let mut points: Vec<_> = path
                                    [start..(start + 8193).min(path.len())]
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
                            let opacity =
                                style.series.band_opacity.unwrap_or(components.band_opacity);
                            let fill = color.mix(f64::from(opacity) / 100.0).filled();
                            for (path, spreads) in line.paths().iter().zip(band) {
                                records::check_cancelled()?;
                                for polygon in band_polygons(path, spreads, &window) {
                                    let polygon = envelope(
                                        polygon
                                            .iter()
                                            .map(|&(x, low, high)| {
                                                (to_pixel(x, low), to_pixel(x, high))
                                            })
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
                    }
                    Marks::Points(scatter) => {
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
                    }
                    Marks::Pairs {
                        centre,
                        lines,
                        summary,
                    } => {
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
                                let piece: Vec<_> =
                                    piece.iter().map(|&(x, y)| to_pixel(x, y)).collect();
                                pair_line.draw(area, &piece, pixel_scale)?;
                            }
                            for &point in line {
                                if window.contains(point) {
                                    draw_marker(
                                        area,
                                        to_pixel(point.0, point.1),
                                        radius,
                                        mark.marker,
                                        faint,
                                    )?;
                                }
                            }
                        }
                        let bold = Stroke {
                            color: opaque(color),
                            width: mark.width * 1.75,
                            dash: mark.dash,
                        };
                        for piece in window.polyline(summary) {
                            let piece: Vec<_> =
                                piece.iter().map(|&(x, y)| to_pixel(x, y)).collect();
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
                        if panel.series.len() > 1 && (window.x.0..=window.x.1).contains(centre) {
                            let (low, high) = lines
                                .iter()
                                .flatten()
                                .chain(summary)
                                .fold((*centre, *centre), |(low, high), &(x, _)| {
                                    (low.min(x), high.max(x))
                                });
                            let (left, _) = to_pixel(low - 0.9, window.y.1);
                            let (right, _) = to_pixel(high + 0.9, window.y.1);
                            let title = plot_legend::fit_text(
                                &font,
                                plot_text::one_line(&mark.label),
                                right - left,
                            )?;
                            let (x, _) = to_pixel(*centre, window.y.1);
                            let text = TextStyle::from(font.clone())
                                .color(&color)
                                .pos(Pos::new(HPos::Center, VPos::Top));
                            area.draw_text(&title, &text, (x, y_pixels.start + px(4)))
                                .map_err(draw_error)?;
                        }
                    }
                    Marks::Events { summary, .. } => {
                        // Bands and traces lie under every summary line,
                        // drawn for the whole panel first.
                        let bold = Stroke {
                            color: opaque(color),
                            width: mark.width * 1.25,
                            dash: mark.dash,
                        };
                        for run in summary.split(|point| point.1.is_none()) {
                            let run: Vec<(f64, f64)> =
                                run.iter().filter_map(|&(x, y)| Some((x, y?))).collect();
                            for piece in window.polyline(&run) {
                                let piece: Vec<_> =
                                    piece.iter().map(|&(x, y)| to_pixel(x, y)).collect();
                                bold.draw(area, &thin_to_columns(&piece), pixel_scale)?;
                            }
                        }
                    }
                    Marks::Curve(points) => {
                        let line = Stroke {
                            color: mark.faded(1.0),
                            width: mark.width,
                            dash: mark.dash,
                        };
                        for piece in window.polyline(points) {
                            records::check_cancelled()?;
                            let piece: Vec<_> =
                                piece.iter().map(|&(x, y)| to_pixel(x, y)).collect();
                            line.draw(area, &thin_to_columns(&piece), pixel_scale)?;
                        }
                    }
                    Marks::Bins { bottoms, tops } => {
                        let layout = components.histogram;
                        // Overlaid histograms show through each other.
                        let fill = match mark.opacity {
                            Some(opacity) => color.mix(opacity).filled(),
                            None if layout == HistogramLayout::Overlay
                                && panel.series.len() > 1 =>
                            {
                                color.mix(0.5).filled()
                            }
                            None => color.filled(),
                        };
                        let mut outline = Vec::new();
                        for ((edge, bottom), top) in
                            geometry.edges.windows(2).zip(bottoms).zip(tops)
                        {
                            if layout == HistogramLayout::Step {
                                outline.push((edge[0], *top));
                                outline.push((edge[1], *top));
                            } else if top > bottom {
                                if let Some([a, b]) =
                                    window.rectangle((edge[0], *top), (edge[1], *bottom))
                                {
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
                            let (first, last) =
                                (geometry.edges[0], geometry.edges[geometry.edges.len() - 1]);
                            outline.insert(0, (first, 0.0));
                            outline.push((last, 0.0));
                            for piece in window.polyline(&outline) {
                                let piece: Vec<_> =
                                    piece.into_iter().map(|(x, y)| to_pixel(x, y)).collect();
                                Stroke {
                                    color: mark.faded(1.0),
                                    width: mark.width,
                                    dash: mark.dash,
                                }
                                .draw(area, &piece, pixel_scale)?;
                            }
                        }
                    }
                    Marks::Bars(bars) => {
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
                            if let Some([a, b]) = window.rectangle(
                                at(centre - half, bar.top),
                                at(centre + half, bar.bottom),
                            ) {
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
                    }
                    Marks::Cells(cells) => {
                        let (low, high) = color_range.unwrap_or((0.0, 1.0));
                        let columns = match &geometry.x_axis {
                            XAxis::Categories(names) => names.len(),
                            _ => 0,
                        };
                        if let Some(grid) = panel_layout.grid.filter(|_| columns > 0) {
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
                        let cell_edges = (style.heatmap.edges != LineLook::default()).then(|| {
                            Stroke::new(opaque(foreground), 1.0).styled(&[&style.heatmap.edges])
                        });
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
                            let (width, height) = text_size(&value_font, text)?;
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
                            let Some([a, b]) =
                                window.rectangle((x - 0.5, y + 0.5), (x + 0.5, y - 0.5))
                            else {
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
                                    299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b_)
                                        >= 128_000;
                                let automatic = opaque(if light { BLACK } else { WHITE });
                                let value_color =
                                    style.heatmap.values.color.map_or(automatic, rgba);
                                let style = TextStyle::from(value_font.clone())
                                    .color(&value_color)
                                    .pos(Pos::new(HPos::Center, VPos::Center));
                                area.draw_text(&texts[number], &style, to_pixel(x, y))
                                    .map_err(draw_error)?;
                            }
                        }
                    }
                    Marks::Boxes(boxes) => {
                        // Boxes take most of their slot, leaving a gap between
                        // neighbours.
                        let half = slot * 0.4;
                        let edge = foreground.stroke_width(hairline);
                        let parts = &style.boxes;
                        let whiskers = (parts.whiskers != LineLook::default()).then(|| {
                            Stroke::new(opaque(foreground), 1.0).styled(&[&parts.whiskers])
                        });
                        let median = (parts.median != LineLook::default())
                            .then(|| Stroke::new(opaque(foreground), 2.0).styled(&[&parts.median]));
                        for (category, stats) in boxes {
                            let centre = *category as f64 + offset;
                            if let Some([a, b]) = window
                                .rectangle((centre - half, stats.q3), (centre + half, stats.q1))
                            {
                                let corners = [to_pixel(a.0, a.1), to_pixel(b.0, b.1)];
                                area.draw(&Rectangle::new(
                                    corners,
                                    color.mix(mark.opacity.unwrap_or(0.8)).filled(),
                                ))
                                .map_err(draw_error)?;
                                outline.draw_box(area, (corners[0], corners[1]), pixel_scale)?;
                            }
                            let cap = (to_pixel(centre + half / 2.0, 0.0).0
                                - to_pixel(centre, 0.0).0)
                                .max(1);
                            for (from, to) in [
                                (stats.q3, stats.high_whisker),
                                (stats.q1, stats.low_whisker),
                            ] {
                                let Some((shown_from, shown_to)) =
                                    window.segment((centre, from), (centre, to))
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
                            if window.contains((centre, stats.median)) {
                                let ends = [
                                    to_pixel(centre - half, stats.median),
                                    to_pixel(centre + half, stats.median),
                                ];
                                match median {
                                    Some(median) => median.draw(area, &ends, pixel_scale)?,
                                    None => area
                                        .draw(&PathElement::new(
                                            ends,
                                            foreground.stroke_width(stroke),
                                        ))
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
                    }
                }
            }
            if plot_type == PlotType::Scatter {
                let agreement_view = components.scatter_view == ScatterView::Agreement;
                if components.identity_line && axes.x_log != axes.y_log {
                    // Y = X with one log axis is a curve, drawn through many
                    // points across the window.
                    let points: Vec<(f64, f64)> = (0..=400)
                        .filter_map(|step| {
                            let x =
                                window.x.0 + (window.x.1 - window.x.0) * f64::from(step) / 400.0;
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
                for &index in &panel.series {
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
                            if let Some((a, b)) =
                                window.segment((window.x.0, value), (window.x.1, value))
                            {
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
                                    .draw(
                                        area,
                                        &ends,
                                        pixel_scale,
                                    )?;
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
            }
            // Lines first, then every label above them, each on a backing of
            // the background so that lines and points do not run through it.
            // Labels of vertical lines and ranges run up beside them, which
            // keeps neighbours from overlapping.
            let mut labels: Vec<(String, RGBColor, (i32, i32), bool)> = Vec::new();
            let nudge = px(4);
            let reference_stroke = style.references.width.map_or(stroke, |width| {
                (width.pixels() * pixel_scale).round().max(1.0) as u32
            });
            for (line, reference) in &references {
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
                    text_size(&reference_font, &label)?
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
                        &reference_font,
                        (color, background),
                        top_left,
                        rotated,
                        px(2),
                    )?;
                }
            }
            // Each group's share above each vertical line of an exceedance
            // curve, as for the fit summary below.
            let exceedance = plot_type == PlotType::Histogram
                && components.histogram_view == HistogramView::Exceedance;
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
            if (plot_type == PlotType::Scatter && components.fit_summary)
                || !levels.is_empty()
                || events
            {
                // Each group's fit and agreement, in its colour, in a corner
                // the legend does not take.
                let color_of = |index: usize| marks[index].color;
                let shares = panel.series.iter().flat_map(|&index| {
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
                                format!(
                                    "{label}: {}% above {text}",
                                    significant_figures(share_above(curve, *level), 3)
                                ),
                                color_of(index),
                            )
                        })
                });
                // How many events each group's summary is of, after its name.
                let counts: Vec<(String, String, RGBColor)> = panel
                    .series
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
                        panel
                            .series
                            .iter()
                            .filter_map(|&index| match &geometry.marks[index] {
                                Marks::Points(scatter) => Some((index, scatter)),
                                _ => None,
                            })
                            .flat_map(|(index, scatter)| {
                                [
                                    scatter.agreement.map(|agreement| agreement.summary()),
                                    scatter
                                        .fit
                                        .map(|fit| fit.summary_on(axes.x_log, axes.y_log)),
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
                                let room = limit - text_size(&font, count)?.0;
                                let label = plot_legend::fit_text(&font, label.clone(), room)?;
                                Ok((format!("{label}{count}"), *color))
                            })
                            .collect::<Result<Vec<_>>>()?
                    };
                    let sizes = rows
                        .iter()
                        .map(|(text, _)| text_size(&font, text))
                        .collect::<Result<Vec<_>>>()?;
                    let row_height = sizes.iter().map(|size| size.1).max().unwrap_or(0) + row_gap;
                    let padding = px(4);
                    let box_size = (
                        sizes.iter().map(|size| size.0).max().unwrap_or(0) + 2 * padding,
                        row_height * rows.len() as i32 - row_gap + 2 * padding,
                    );
                    let inset = px(legend_size / 2);
                    let inside = settings.show && settings.inside;
                    let legend_top_left =
                        inside && matches!(settings.position, TopLeft | Top | Left);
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
            if settings.inside && !heatmap {
                // Half an em in from the frame, as Matplotlib's borderaxespad.
                let inset = px(legend_size / 2);
                let rectangle = (
                    x_pixels.start + inset,
                    y_pixels.start + inset,
                    x_pixels.end - x_pixels.start - 2 * inset,
                    y_pixels.end - y_pixels.start - 2 * inset,
                );
                let entries = legend_entries(
                    plot,
                    &marks,
                    panel_variables,
                    panel.series.iter().copied(),
                    &style.series,
                );
                if let Some(legend) = LegendLayout::new(
                    entries.iter().map(|mark| mark.label.clone()),
                    settings,
                    &font,
                    (rectangle.2, rectangle.3),
                    (pixel_scale, legend_size),
                    !panel_variables.is_empty(),
                    style.legend.key_length,
                )? {
                    let position = plot_legend::align(settings.position, rectangle, legend.size());
                    legend.draw(
                        area,
                        position,
                        &font,
                        legend_look,
                        entries
                            .iter()
                            .map(|mark| (mark.swatch(patch_outline), legend_key)),
                    )?;
                }
            }
        }
        if let (Some((ticks, labels)), Some((low, high))) = (&color_bar, color_range) {
            // Matplotlib's colorbar: the scale from low (bottom) to high,
            // framed, with ticks and labels on its right and its title
            // beyond them.
            let (top, bottom) = plotted_rows;
            let left = chart_offset.0 + chart_size.0 + px(12);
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
            let bar_frame = (color_bar_style.frame != LineLook::default())
                .then(|| Stroke::new(opaque(foreground), 1.0).styled(&[&color_bar_style.frame]));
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
                widest = widest.max(text_size(&bar_font, label)?.0);
            }
            let title_height = text_size(&bar_title_font, &color_title)?.1;
            let title = TextStyle::from(bar_title_font.clone().transform(FontTransform::Rotate270))
                .color(&bar_title_color)
                .pos(Pos::new(HPos::Center, VPos::Center));
            area.draw_text(
                &color_title,
                &title,
                (
                    right + tick_mark + px(3) + widest + title_gap + title_height / 2,
                    (top + bottom) / 2,
                ),
            )
            .map_err(draw_error)?;
        }
        if let (Some(legend), Some(rectangle)) = (&legend, reserved) {
            let position = plot_legend::align(settings.position, rectangle, legend.size());
            legend.draw(
                area,
                position,
                &font,
                legend_look,
                all_entries
                    .iter()
                    .map(|mark| (mark.swatch(patch_outline), legend_key)),
            )?;
        }
    }
    Ok(plot_box)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sensor_workbench::{
        dataset::{Condition, Value},
        ingest,
        line_plot::prepare_plot,
        model::Config,
        plot_view::{PlotFont, PlotGeneral, PlotSettings},
        table_view::{OwnedFilter, TableEdit, TableHistory, TableLayout},
    };
    use std::path::Path;

    #[test]
    fn thick_hairpin_strokes_stay_near_the_data() -> Result<()> {
        let mut pixels = vec![255; 80 * 100 * 3];
        {
            let area = BitMapBackend::with_buffer(&mut pixels, (80, 100)).into_drawing_area();
            draw_line_chunk(
                &area,
                &[(40, 75), (40, 25), (41, 75), (43, 26)],
                RED.into(),
                2,
            )?;
        }
        let (colors, _) = pixels.as_chunks::<3>();
        assert!(colors
            .iter()
            .enumerate()
            .any(|(i, color)| i / 80 == 50 && *color == [255, 0, 0]));
        assert!(colors
            .iter()
            .enumerate()
            .all(|(i, color)| (23..=77).contains(&(i / 80)) || *color == [255, 255, 255]));
        Ok(())
    }

    #[test]
    fn plotters_draws_lines_and_keeps_surviving_group_colors_when_filtered() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("logs");
        for (site, room, data) in [("Site B", "Kitchen", "1"), ("Site A", "Bedroom", "3")] {
            let folder = root.join(site).join(room);
            std::fs::create_dir_all(&folder)?;
            std::fs::write(
                folder.join("measure.csv"),
                format!("timestamp,pm25\n2026-10-01T00:00:00Z,{data}\n2026-10-01T00:01:00Z,2\n"),
            )?;
        }
        let workspace = temp.path().join("cache");
        let config = Config::load(Path::new("demo/schemas.toml"))?;
        let revision = ingest::scan(&root, &workspace, &config)?;
        let settings = PlotSettings {
            general: PlotGeneral {
                x: vec!["timestamp".into()],
                y: vec!["particle-monitor_PM2.5".into()],
                ..PlotGeneral::default()
            },
            groups: ["room".into()].into(),
            ..PlotSettings::default()
        };
        let mut history = TableHistory::new(TableLayout::Full);
        let mut colors = SeriesColors::default();
        let lines = prepare_plot(&workspace, &revision, &history.settings()?, &settings)?;
        let both = PreparedPlot::new(lines, settings.general.clone(), Vec::new());
        let both_colors = series_colors(&both, &[], &mut colors)?;
        let image = render_line(
            &both,
            &settings.legend,
            &settings.visual,
            &settings.canvas,
            &[],
        )?;
        assert_eq!(both_colors.len(), 2);
        assert_ne!(both_colors[0], both_colors[1]);
        for RGBColor(r, g, b) in both_colors.iter().copied() {
            assert!(image.pixels.contains(&egui::Color32::from_rgb(r, g, b)));
        }
        let panel_groups = panels(&both.series, &["room".into()]);
        assert_eq!(panel_groups[0].title.as_deref(), Some("room = Bedroom"));
        assert_eq!(panel_groups[1].title.as_deref(), Some("room = Kitchen"));
        assert_eq!(
            panel_groups
                .iter()
                .map(|panel| panel.series.len())
                .collect::<Vec<_>>(),
            [1, 1]
        );
        let panel_visual = PlotVisual {
            width: 1000,
            height: 640,
            ..settings.visual.clone()
        };
        let outside = PlotLegend {
            position: LegendPosition::Right,
            ..settings.legend.clone()
        };
        let grouped = PlotSettings {
            groups: ["site".into(), "room".into()].into(),
            ..settings.clone()
        };
        let lines = prepare_plot(&workspace, &revision, &history.settings()?, &grouped)?;
        let faceted = PreparedPlot::new(lines, grouped.general, Vec::new());
        let variables = ["site".into(), "room".into()];
        let combinations = panels(&faceted.series, &variables);
        assert_eq!(
            combinations
                .iter()
                .filter_map(|panel| panel.title.as_deref())
                .collect::<Vec<_>>(),
            [
                "site = Site A, room = Bedroom",
                "site = Site B, room = Kitchen"
            ]
        );
        // Panels by room: colour and legend entries follow the remaining group.
        let by_room = ["room".into()];
        let faceted_colors = series_colors(&faceted, &by_room, &mut SeriesColors::default())?;
        assert_eq!(
            legend_entries(
                &faceted,
                &series_marks(&faceted, &faceted_colors, &by_room, &SeriesStyle::default()),
                &by_room,
                0..2,
                &SeriesStyle::default(),
            )
            .into_iter()
            .map(|mark| mark.label.clone())
            .collect::<Vec<_>>(),
            ["Site A", "Site B"]
        );
        let outside_image = render_line(
            &faceted,
            &outside,
            &panel_visual,
            &settings.canvas,
            &by_room,
        )?;
        // Each panel title is centred on its plotting box, whose top edge is the
        // first long dark run in the panel's half of the figure.
        let [width, height] = outside_image.size;
        let dark = |x: usize, y: usize| {
            let pixel = outside_image.pixels[y * width + x];
            u32::from(pixel.r()) + u32::from(pixel.g()) + u32::from(pixel.b()) < 3 * 128
        };
        // The second range starts a little left of centre so that it holds the
        // whole of the right-hand box.
        for half in [0..width / 2, width / 2 - 40..width] {
            let (frame_row, frame) = (0..height)
                .find_map(|y| {
                    // The first unbroken dark run: the top edge of this box,
                    // not the start of the next panel's.
                    let start = half.clone().find(|&x| dark(x, y))?;
                    let end = (start..half.end).take_while(|&x| dark(x, y)).last()?;
                    (end - start > 100).then_some((y, (start, end)))
                })
                .expect("a plotting box");
            // Rows well above the frame, clear of the top Y tick label.
            let title: Vec<_> = (0..frame_row.saturating_sub(12))
                .flat_map(|y| half.clone().filter(move |&x| dark(x, y)))
                .collect();
            let (left, right) = (title.iter().min().unwrap(), title.iter().max().unwrap());
            let (title_centre, box_centre) = ((left + right) / 2, (frame.0 + frame.1) / 2);
            assert!(
                title_centre.abs_diff(box_centre) <= 3,
                "title centred at {title_centre}, box at {box_centre}"
            );
        }
        let inside = PlotLegend {
            position: LegendPosition::TopLeft,
            inside: true,
            ..outside
        };
        let inside_image =
            render_line(&faceted, &inside, &panel_visual, &settings.canvas, &by_room)?;
        assert_eq!(outside_image.size, inside_image.size);
        assert_ne!(outside_image.pixels, inside_image.pixels);
        let width = outside_image.size[0];
        for (index, &RGBColor(r, g, b)) in faceted_colors.iter().enumerate() {
            let key = egui::Color32::from_rgb(r, g, b);
            assert!(outside_image
                .pixels
                .iter()
                .enumerate()
                .any(|(pixel, &color)| pixel % width > width * 3 / 4 && color == key));
            assert!(inside_image
                .pixels
                .iter()
                .enumerate()
                .any(
                    |(pixel, &color)| (pixel % width >= width / 2) == (index == 1) && color == key
                ));
        }
        let hidden = render_line(
            &both,
            &PlotLegend {
                show: false,
                ..settings.legend.clone()
            },
            &settings.visual,
            &settings.canvas,
            &[],
        )?;
        assert_eq!(hidden.size, [640, 480]);
        assert_eq!(
            both_colors,
            [RGBColor(31, 119, 180), RGBColor(255, 127, 14)]
        );
        for position in LegendPosition::ALL {
            use LegendPosition::*;
            let legend = PlotLegend {
                position,
                columns: 2,
                ..settings.legend.clone()
            };
            let outside = render_line(&both, &legend, &settings.visual, &settings.canvas, &[])?;
            assert_eq!(outside.size, hidden.size);
            let [width, height] = outside.size;
            for RGBColor(r, g, b) in both_colors.iter().copied() {
                let key = egui::Color32::from_rgb(r, g, b);
                let in_reserved = |x, y| match position {
                    Left => x < width / 3,
                    Right => x >= width * 2 / 3,
                    Top | TopLeft | TopRight => y < height / 8,
                    Bottom | BottomLeft | BottomRight => y >= height * 7 / 8,
                };
                assert!(
                    outside
                        .pixels
                        .iter()
                        .enumerate()
                        .any(|(index, &pixel)| pixel == key
                            && in_reserved(index % width, index / width)),
                    "missing legend key at {position:?}"
                );
            }
            let inside = render_line(
                &both,
                &PlotLegend {
                    inside: true,
                    ..legend
                },
                &settings.visual,
                &settings.canvas,
                &[],
            )?;
            assert_eq!(inside.size, hidden.size);
            assert_ne!(inside.pixels, hidden.pixels);
        }
        let no_legend = PlotLegend {
            show: false,
            ..settings.legend.clone()
        };
        let background = [20, 40, 60];
        let render_grid = |major_grid, minor_grid| {
            render_line(
                &both,
                &no_legend,
                &settings.visual,
                &PlotCanvas {
                    background,
                    major_grid,
                    minor_grid,
                },
                &[],
            )
        };
        let empty_canvas = render_grid(false, false)?;
        assert_eq!(empty_canvas.pixels[0], egui::Color32::from_rgb(20, 40, 60));
        let majors = render_grid(true, false)?;
        let minors = render_grid(false, true)?;
        assert_ne!(majors.pixels, empty_canvas.pixels);
        assert_ne!(minors.pixels, empty_canvas.pixels);
        assert_ne!(majors.pixels, minors.pixels);
        assert_ne!(render_grid(true, true)?.pixels, majors.pixels);
        let near_limit = PlotVisual {
            width: 1638,
            height: 320,
            dpi: 240,
            ..settings.visual.clone()
        };
        let large_legend = PlotLegend {
            position: LegendPosition::Right,
            ..settings.legend.clone()
        };
        assert_eq!(
            render_line(&both, &large_legend, &near_limit, &settings.canvas, &[])?.size,
            [4095, 800]
        );
        let visual = PlotVisual {
            width: 640,
            height: 400,
            dpi: 144,
            resize_preview: true,
            concise_dates: false,
            date_offset: true,
            font: PlotFont::Hack,
            axis_label_size: 30,
            tick_label_size: 24,
            legend_size: 28,
        };
        let inside = PlotLegend {
            inside: true,
            ..settings.legend.clone()
        };
        let high_dpi = render_line(&both, &inside, &visual, &settings.canvas, &[])?;
        assert_eq!(high_dpi.size, [960, 600]);
        let standard = render_line(
            &both,
            &inside,
            &PlotVisual {
                dpi: 96,
                ..visual.clone()
            },
            &settings.canvas,
            &[],
        )?;
        assert_eq!(standard.size, [640, 400]);
        let ubuntu = render_line(
            &both,
            &inside,
            &PlotVisual {
                font: PlotFont::Ubuntu,
                ..visual.clone()
            },
            &settings.canvas,
            &[],
        )?;
        assert_ne!(ubuntu.pixels, high_dpi.pixels);
        let large = PlotVisual {
            width: 2400,
            dpi: 240,
            ..visual
        };
        assert!(render_line(&both, &inside, &large, &settings.canvas, &[]).is_err());
        history.push(TableEdit::AddFilter {
            filter: OwnedFilter {
                field: "room".into(),
                condition: Condition::Eq(Value::Text("Kitchen".into())),
            },
        })?;
        let lines = prepare_plot(&workspace, &revision, &history.settings()?, &settings)?;
        let filtered = PreparedPlot::new(lines, settings.general.clone(), Vec::new());
        assert_eq!(
            series_colors(&filtered, &[], &mut colors)?,
            [both_colors[1]]
        );
        Ok(())
    }

    #[test]
    fn thinning_to_pixel_columns_draws_the_same_pixels() -> Result<()> {
        let (width, height) = (240, 120);
        let mut state = 7u64;
        let mut next = move || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as i32
        };
        // A dense, noisy series: about 80 readings per pixel column.
        let mut points: Vec<_> = (0..20_000)
            .map(|index| (10 + index / 90, 20 + next() % 80))
            .collect();
        points.dedup();
        let thinned = thin_to_columns(&points);
        assert!(thinned.len() <= 4 * 230 && thinned.len() < points.len() / 10);
        assert!(thinned.windows(2).all(|pair| pair[0] != pair[1]));
        for stroke in [1, 2, 3, 4, 5] {
            let draw = |points: &[(i32, i32)]| -> Result<Vec<u8>> {
                let mut pixels = vec![255; width * height * 3];
                {
                    let area =
                        BitMapBackend::with_buffer(&mut pixels, (width as u32, height as u32))
                            .into_drawing_area();
                    draw_line_chunk(&area, points, BLUE.into(), stroke)?;
                }
                Ok(pixels)
            };
            let (raw, thin) = (draw(&points)?, draw(&thinned)?);
            let differing = raw
                .chunks(3)
                .zip(thin.chunks(3))
                .filter(|(a, b)| a != b)
                .count();
            // Joins of odd-width strokes round differently by a pixel at some
            // column tips; everything else matches exactly.
            let allowed = if stroke <= 2 { 0 } else { width / 2 };
            assert!(
                differing <= allowed,
                "stroke {stroke}: {differing} pixels differ"
            );
        }
        Ok(())
    }

    #[test]
    fn downsampling_averages_blocks() {
        // A 4 × 2 image of black and white columns becomes two grey pixels.
        let pixels: Vec<u8> = [0u8, 255, 0, 255, 0, 255, 0, 255]
            .iter()
            .flat_map(|value| [*value; 3])
            .collect();
        assert_eq!(downsample(&pixels, (4, 2), 2), [128; 6]);
        assert_eq!(downsample(&pixels, (4, 2), 1), pixels);
    }

    #[test]
    fn previews_follow_the_screen_and_exports_follow_the_settings() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("logs");
        for (room, offset) in [("Kitchen", 0.0), ("Bedroom", 5.0)] {
            let folder = root.join("House").join(room);
            std::fs::create_dir_all(&folder)?;
            let mut body = String::from("timestamp,pm25\n");
            for minute in 0..600 {
                let value = offset + 10.0 + (f64::from(minute) / 40.0).sin() * 4.0;
                body.push_str(&format!(
                    "2026-10-01T{:02}:{:02}:00Z,{value:.2}\n",
                    minute / 60,
                    minute % 60
                ));
            }
            std::fs::write(folder.join("measure.csv"), body)?;
        }
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(
            &root,
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let settings = PlotSettings {
            general: PlotGeneral {
                x: vec!["timestamp".into()],
                y: vec!["particle-monitor_PM2.5".into()],
                ..PlotGeneral::default()
            },
            groups: ["room".into()].into(),
            ..PlotSettings::default()
        };
        let table = TableHistory::new(TableLayout::Full).settings()?;
        let lines = prepare_plot(&workspace, &revision, &table, &settings)?;
        let y_units = vec![sensor_workbench::line_plot::column_unit(
            &revision,
            &table,
            "particle-monitor_PM2.5",
        )];
        let plot = PreparedPlot::new(lines, settings.general.clone(), y_units);
        assert_eq!(plot.y_label(), "particle-monitor_PM2.5 (µg/m³)");
        let colors = series_colors(&plot, &[], &mut SeriesColors::default())?;

        // Grouped by site and room with panels by room, the one site keeps one
        // colour and one legend entry in both panels.
        let both_groups = PlotSettings {
            groups: ["site".into(), "room".into()].into(),
            ..settings.clone()
        };
        let lines = prepare_plot(&workspace, &revision, &table, &both_groups)?;
        let faceted = PreparedPlot::new(lines, both_groups.general.clone(), Vec::new());
        let by_room = ["room".to_owned()];
        let mut shared = SeriesColors::default();
        let combined = series_colors(&faceted, &[], &mut shared)?;
        assert_ne!(combined[0], combined[1]);
        let paneled = series_colors(&faceted, &by_room, &mut shared)?;
        assert_eq!(
            paneled,
            [RGBColor(31, 119, 180); 2],
            "a fresh palette for the site alone"
        );
        let marks = series_marks(&faceted, &paneled, &by_room, &SeriesStyle::default());
        let entries = legend_entries(&faceted, &marks, &by_room, 0..2, &SeriesStyle::default());
        assert_eq!(
            entries
                .iter()
                .map(|mark| (mark.label.as_str(), mark.color))
                .collect::<Vec<_>>(),
            [("House", paneled[0])]
        );

        let figure = Figure {
            plot: &plot,
            legend: &settings.legend,
            visual: &settings.visual,
            canvas: &settings.canvas,
            panel_variables: &[],
            panel_layout: PanelLayout::default(),
            colors: &colors,
            components: &PlotComponents::default(),
            axes: &PlotAxes::default(),
            references: &PlotReferences::default(),
            style: &PlotStyle::default(),
        };
        // The canvas is 614 × 461 reference pixels: a screen with two pixels per
        // point needs twice that, and a half-size preview half of it.
        assert_eq!(render_bitmap(&figure, 192.0)?.size, [1228, 922]);
        assert_eq!(render_bitmap(&figure, 48.0)?.size, [307, 231]);
        let image = render_bitmap(&figure, 96.0)?;
        // Axis titles sit just beyond the tick labels. Without the shared date,
        // the X labels take one row less, so the plotting box grows into it.
        let no_offset = PlotVisual {
            date_offset: false,
            ..settings.visual.clone()
        };
        let plain = render_bitmap(
            &Figure {
                visual: &no_offset,
                ..figure
            },
            96.0,
        )?;
        let layout = |image: &egui::ColorImage| {
            let [width, height] = image.size;
            let dark = |x: usize, y: usize| {
                let pixel = image.pixels[y * width + x];
                u32::from(pixel.r()) + u32::from(pixel.g()) + u32::from(pixel.b()) < 3 * 128
            };
            // The frame's bottom row and left column are the longest dark lines.
            let bottom = (0..height)
                .filter(|&y| (0..width).filter(|&x| dark(x, y)).count() > 200)
                .max()
                .unwrap();
            let left = (0..width)
                .filter(|&x| (0..height).filter(|&y| dark(x, y)).count() > 200)
                .min()
                .unwrap();
            // Runs of rows (or columns) holding any dark pixel: tick marks and
            // labels first, then the title furthest out.
            let runs = |lines: Vec<bool>| {
                let mut runs: Vec<(usize, usize)> = Vec::new();
                for (index, inked) in lines.into_iter().enumerate() {
                    match runs.last_mut() {
                        Some(run) if inked && run.1 + 1 == index => run.1 = index,
                        _ if inked => runs.push((index, index)),
                        _ => {}
                    }
                }
                runs
            };
            let below = runs(
                (bottom + 1..height)
                    .map(|y| (0..width).any(|x| dark(x, y)))
                    .collect(),
            );
            let beside = runs(
                (0..left)
                    .map(|x| (bottom / 4..bottom).any(|y| dark(x, y)))
                    .collect(),
            );
            let x_gap = below[below.len() - 1].0 - below[below.len() - 2].1;
            let y_gap = beside[1].0 - beside[0].1;
            (bottom, below.len(), x_gap, y_gap)
        };
        let (bottom, rows, x_gap, y_gap) = layout(&image);
        let (plain_bottom, plain_rows, plain_x_gap, plain_y_gap) = layout(&plain);
        // Tick marks, tick labels, shared date and title; one row less without.
        assert_eq!((rows, plain_rows), (4, 3));
        assert!(plain_bottom > bottom + 10, "{bottom} {plain_bottom}");
        for gap in [x_gap, y_gap, plain_x_gap, plain_y_gap] {
            assert!(
                (3..=12).contains(&gap),
                "{x_gap} {y_gap} {plain_x_gap} {plain_y_gap}"
            );
        }
        assert_eq!(image.size, [614, 461]);
        // Supersampling leaves blends between each line colour and the white
        // background, which a bitmap drawn without anti-aliasing never has.
        let RGBColor(r, g, b) = colors[0];
        let blends = image
            .pixels
            .iter()
            .filter(|pixel| {
                // How far each channel sits from the line colour towards white.
                let shares: Vec<f32> = [(pixel.r(), r), (pixel.g(), g), (pixel.b(), b)]
                    .iter()
                    .map(|&(value, line)| {
                        f32::from(value - line.min(value)) / f32::from(255 - line)
                    })
                    .collect();
                let (low, high) = shares.iter().fold((1.0f32, 0.0f32), |(low, high), &share| {
                    (low.min(share), high.max(share))
                });
                low > 0.1 && high < 0.9 && high - low < 0.08
            })
            .count();
        assert!(blends > 500, "{blends} blended pixels");

        let png_path = temp.path().join("plot.png");
        export(&figure, ExportFormat::Png, &png_path)?;
        let decoder = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(&png_path)?));
        let reader = decoder.read_info()?;
        let info = reader.info();
        assert_eq!((info.width, info.height), (640, 480));
        let dims = info.pixel_dims.expect("DPI is recorded");
        assert_eq!(dims.xppu, (100.0f64 / 0.0254).round() as u32);

        let svg_path = temp.path().join("plot.svg");
        export(&figure, ExportFormat::Svg, &svg_path)?;
        let svg = std::fs::read_to_string(&svg_path)?;
        assert!(
            svg.starts_with(r#"<svg width="614" height="461" viewBox="0 0 2456 1844""#),
            "{}",
            &svg[..200]
        );
        assert!(svg.contains("Kitchen") && svg.contains("<polyline"));

        // Exports refuse settings the Visual section would reject.
        let huge = PlotVisual {
            width: 2400,
            dpi: 240,
            ..settings.visual.clone()
        };
        let too_big = Figure {
            visual: &huge,
            ..figure
        };
        assert!(export(&too_big, ExportFormat::Png, &png_path).is_err());
        Ok(())
    }

    /// A style changes what it names and nothing it leaves unset: a plot with
    /// the default style draws as before, and each setting shows.
    #[test]
    fn styles_change_the_components_they_name() -> Result<()> {
        use sensor_workbench::plot_style::{Color, Dash, LineLook, TextLook, Width};
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("logs");
        for (room, offset) in [("Kitchen", 0.0), ("Bedroom", 5.0)] {
            let folder = root.join("House").join(room);
            std::fs::create_dir_all(&folder)?;
            let mut body = String::from("timestamp,pm25\n");
            for minute in 0..600 {
                let value = offset + 1000.0 + (f64::from(minute) / 40.0).sin() * 400.0;
                body.push_str(&format!(
                    "2026-10-01T{:02}:{:02}:00Z,{value:.2}\n",
                    minute / 60,
                    minute % 60
                ));
            }
            std::fs::write(folder.join("measure.csv"), body)?;
        }
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(
            &root,
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let settings = PlotSettings {
            general: PlotGeneral {
                x: vec!["timestamp".into()],
                y: vec!["particle-monitor_PM2.5".into()],
                ..PlotGeneral::default()
            },
            groups: ["room".into()].into(),
            ..PlotSettings::default()
        };
        let table = TableHistory::new(TableLayout::Full).settings()?;
        let lines = prepare_plot(&workspace, &revision, &table, &settings)?;
        let plot = PreparedPlot::new(lines, settings.general.clone(), vec![None]);
        let colors = series_colors(&plot, &[], &mut SeriesColors::default())?;
        let draw = |style: &PlotStyle| {
            render_bitmap(
                &Figure {
                    plot: &plot,
                    legend: &settings.legend,
                    visual: &settings.visual,
                    canvas: &settings.canvas,
                    panel_variables: &[],
                    panel_layout: PanelLayout::default(),
                    colors: &colors,
                    components: &settings.components,
                    axes: &settings.axes,
                    references: &settings.references,
                    style,
                },
                96.0,
            )
        };
        let save = |name: &str, image: &egui::ColorImage| -> Result<()> {
            if let Some(out) = std::env::var_os("REVIEW_OUT") {
                let [width, height] = image.size;
                let bytes: Vec<u8> = image
                    .pixels
                    .iter()
                    .flat_map(|p| [p.r(), p.g(), p.b()])
                    .collect();
                let file = std::fs::File::create(
                    std::path::PathBuf::from(out).join(format!("style-{name}.png")),
                )?;
                let mut encoder = png::Encoder::new(file, width as u32, height as u32);
                encoder.set_color(png::ColorType::Rgb);
                encoder.set_depth(png::BitDepth::Eight);
                encoder.write_header()?.write_image_data(&bytes)?;
            }
            Ok(())
        };
        let plain = draw(&PlotStyle::default())?;
        save("default", &plain)?;
        let count = |image: &egui::ColorImage, [r, g, b]: [u8; 3]| {
            image
                .pixels
                .iter()
                .filter(|p| p.r().abs_diff(r) < 8 && p.g().abs_diff(g) < 8 && p.b().abs_diff(b) < 8)
                .count()
        };
        let mut style = PlotStyle::default();
        style.canvas.plot_area = Some(Color::opaque([250, 240, 200]));
        style.canvas.frame = LineLook {
            color: Some(Color::opaque([200, 0, 0])),
            width: Some(Width::from_pixels(3.0)),
            dash: Some(Dash::Dashed),
        };
        style.title.text = "Kitchen and bedroom".into();
        style.title.look = TextLook {
            bold: true,
            size: Some(20),
            ..TextLook::default()
        };
        style.x_axis.rotation = Rotation::Vertical;
        style.x_axis.date_format = "%H:%M".into();
        style.y_axis.numbers.thousands = true;
        style.y_axis.numbers.decimals = Some(0);
        style.y_axis.labels.color = Some(Color::opaque([0, 120, 0]));
        style.legend.fill = Some(Color::opaque([220, 230, 255]));
        let styled = draw(&style)?;
        save("styled", &styled)?;
        assert!(count(&plain, [250, 240, 200]) == 0 && count(&styled, [250, 240, 200]) > 50_000);
        assert!(count(&styled, [200, 0, 0]) > 200, "the red frame");
        let greenish = |image: &egui::ColorImage| {
            image
                .pixels
                .iter()
                .filter(|p| p.g() > p.r().saturating_add(40) && p.g() > p.b().saturating_add(40))
                .count()
        };
        assert!(
            greenish(&plain) == 0 && greenish(&styled) > 20,
            "green Y labels"
        );
        assert!(count(&styled, [220, 230, 255]) > 500, "the legend's fill");
        // The title takes a row at the top, and upright labels a taller one
        // at the bottom: the plot area starts lower and ends higher.
        let rows = |image: &egui::ColorImage| {
            let [width, _] = image.size;
            let filled: Vec<usize> = image
                .pixels
                .chunks(width)
                .enumerate()
                .filter(|(_, row)| {
                    row.iter()
                        .filter(|p| {
                            p.r().abs_diff(250) < 8
                                && p.g().abs_diff(240) < 8
                                && p.b().abs_diff(200) < 8
                        })
                        .count()
                        > width / 3
                })
                .map(|(index, _)| index)
                .collect();
            (filled[0], *filled.last().unwrap())
        };
        let mut area_only = PlotStyle::default();
        area_only.canvas.plot_area = style.canvas.plot_area;
        let (top, bottom) = rows(&draw(&area_only)?);
        let (styled_top, styled_bottom) = rows(&styled);
        assert!(
            styled_top > top + 15 && styled_bottom + 5 < bottom,
            "{top}-{bottom} {styled_top}-{styled_bottom}"
        );
        // The default style draws as no style always has.
        assert_eq!(draw(&PlotStyle::default())?.pixels, plain.pixels);
        // Styled labels are written as asked.
        let formatted: String = style.y_axis.numbers.format(1234.4, format_number);
        assert_eq!(formatted, "1,234");
        Ok(())
    }

    /// Series styles reach the marks of every plot type with series, and
    /// their legend keys: palettes, a series' own colour, widths, markers,
    /// outlines, legend wording and order.
    #[test]
    fn series_styles_reach_every_plot_type() -> Result<()> {
        use sensor_workbench::plot_style::{Color, LineLook, SeriesLook, Width, OKABE_ITO};
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("logs");
        for (room, offset) in [("Kitchen", 0.0), ("Bedroom", 5.0), ("Hall", 9.0)] {
            let folder = root.join("House").join(room);
            std::fs::create_dir_all(&folder)?;
            let mut body = String::from("timestamp,pm25,temperature_c\n");
            for minute in 0..300 {
                let value = offset + 10.0 + f64::from(minute % 10);
                body.push_str(&format!(
                    "2026-10-01T{:02}:{:02}:00Z,{value:.2},{:.1}\n",
                    minute / 60,
                    minute % 60,
                    18.0 + f64::from((minute * 7 + room.len() as u32) % 13) / 2.0
                ));
            }
            std::fs::write(folder.join("measure.csv"), body)?;
        }
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(
            &root,
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let table = TableHistory::new(TableLayout::Full).settings()?;
        let pm = "particle-monitor_PM2.5".to_owned();
        let temperature = "particle-monitor_Temperature".to_owned();
        let settings = |plot_type, x: Vec<String>| PlotSettings {
            general: PlotGeneral {
                plot_type,
                x,
                y: vec![pm.clone()],
                rows: Vec::new(),
                marker: Vec::new(),
            },
            groups: ["room".to_owned()].into(),
            ..PlotSettings::default()
        };
        let cases = [
            ("line", settings(PlotType::Line, vec!["timestamp".into()])),
            (
                "scatter",
                settings(PlotType::Scatter, vec![temperature.clone()]),
            ),
            ("bar", settings(PlotType::Bar, vec!["site".into()])),
            ("histogram", settings(PlotType::Histogram, Vec::new())),
            ("box", settings(PlotType::Box, Vec::new())),
        ];
        let magenta = [200, 0, 200];
        let count = |image: &egui::ColorImage, [r, g, b]: [u8; 3]| {
            image
                .pixels
                .iter()
                .filter(|pixel| **pixel == egui::Color32::from_rgb(r, g, b))
                .count()
        };
        let colourful = |image: &egui::ColorImage| {
            image
                .pixels
                .iter()
                .filter(|pixel| {
                    let [r, g, b, _] = pixel.to_array();
                    r.max(g).max(b) - r.min(g).min(b) > 40
                })
                .count()
        };
        for (name, settings) in cases {
            let series = prepare_plot(&workspace, &revision, &table, &settings)?;
            let plot = PreparedPlot::new(series, settings.general.clone(), vec![None]);
            let colors = series_colors(&plot, &[], &mut SeriesColors::default())?;
            let draw = |style: &PlotStyle| {
                render_bitmap(
                    &Figure {
                        plot: &plot,
                        legend: &settings.legend,
                        visual: &settings.visual,
                        canvas: &settings.canvas,
                        panel_variables: &[],
                        panel_layout: PanelLayout::default(),
                        colors: &colors,
                        components: &settings.components,
                        axes: &settings.axes,
                        references: &settings.references,
                        style,
                    },
                    96.0,
                )
            };
            let save = |label: &str, image: &egui::ColorImage| -> Result<()> {
                if let Some(out) = std::env::var_os("REVIEW_OUT") {
                    let [width, height] = image.size;
                    let bytes: Vec<u8> = image
                        .pixels
                        .iter()
                        .flat_map(|p| [p.r(), p.g(), p.b()])
                        .collect();
                    let file = std::fs::File::create(
                        std::path::PathBuf::from(out).join(format!("series-{name}-{label}.png")),
                    )?;
                    let mut encoder = png::Encoder::new(file, width as u32, height as u32);
                    encoder.set_color(png::ColorType::Rgb);
                    encoder.set_depth(png::BitDepth::Eight);
                    encoder.write_header()?.write_image_data(&bytes)?;
                }
                Ok(())
            };
            let plain = draw(&PlotStyle::default())?;
            save("default", &plain)?;

            // Okabe–Ito takes the default colours' places; Kitchen has its own
            // colour, and comes first in the legend under its own name.
            let mut style = PlotStyle::default();
            style.series.palette = Palette::OkabeIto;
            style.series.each.insert(
                "Kitchen".into(),
                SeriesLook {
                    color: Some(Color::opaque(magenta)),
                    label: "Kitchen (north)".into(),
                    ..SeriesLook::default()
                },
            );
            style.series.order = vec!["Kitchen".into()];
            style.series.all.width = Some(Width::from_pixels(4.0));
            style.series.all.marker_size = Some(6);
            style.series.all.marker = Some(Marker::Square);
            style.series.outline = LineLook {
                color: Some(Color::opaque([200, 0, 0])),
                width: Some(Width::from_pixels(2.0)),
                dash: None,
            };
            let styled = draw(&style)?;
            save("styled", &styled)?;
            let marks = series_marks(&plot, &colors, &[], &style.series);
            let entries = legend_entries(&plot, &marks, &[], 0..marks.len(), &style.series);
            let labels: Vec<&str> = entries.iter().map(|mark| mark.label.as_str()).collect();
            assert_eq!(labels, ["Kitchen (north)", "Bedroom", "Hall"], "{name}");
            let automatic: Vec<String> = legend_series(&plot, &colors, &[], Palette::Default)
                .into_iter()
                .map(|(key, _)| key)
                .collect();
            assert_eq!(automatic, ["Bedroom", "Hall", "Kitchen"]);
            // Bedroom came first, so takes Okabe–Ito's first colour.
            let bedroom = entries[1].color;
            assert_eq!([bedroom.0, bedroom.1, bedroom.2], OKABE_ITO[0], "{name}");
            for color in [magenta, OKABE_ITO[0]] {
                assert!(
                    count(&styled, color) > 20,
                    "{name}: {color:?} in the plot or legend"
                );
            }
            assert_eq!(count(&plain, OKABE_ITO[0]), 0, "{name}");
            if matches!(name, "bar" | "histogram" | "box") {
                assert!(count(&styled, [200, 0, 0]) > 50, "{name}: the red outlines");
            } else {
                assert_eq!(count(&styled, [200, 0, 0]), 0, "{name}: no outlines");
                // Wider lines and larger markers cover more of the plot.
                assert!(
                    count(&styled, magenta) > 2 * count(&plain, [31, 119, 180]) / 3,
                    "{name}"
                );
            }

            // A greyscale palette leaves no colour in the figure.
            let mut grey = PlotStyle::default();
            grey.series.palette = Palette::Greyscale;
            let grey = draw(&grey)?;
            save("greyscale", &grey)?;
            assert!(colourful(&plain) > 200 && colourful(&grey) == 0, "{name}");
        }
        Ok(())
    }

    /// Each plot type's own parts take their styles: box parts, fit,
    /// identity and agreement lines, the fit summary, heatmap cells and the
    /// colour bar, and reference lines, ranges and labels. Left unset, each
    /// draws as before.
    #[test]
    fn plot_type_parts_take_their_styles() -> Result<()> {
        use sensor_workbench::{
            colormap::Colormap,
            plot_style::{Color, PointLook, Width},
            plot_view::{ReferenceAxis, ReferenceLine, ScatterFit, ScatterView},
        };
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("logs");
        for (room, offset) in [("Kitchen", 0.0), ("Bedroom", 6.0)] {
            let folder = root.join("House").join(room);
            std::fs::create_dir_all(&folder)?;
            let mut body = String::from("timestamp,pm25,temperature_c\n");
            for minute in 0..300u32 {
                // A few far readings, as outliers.
                let spike = if minute % 61 == 0 { 40.0 } else { 0.0 };
                let temperature = 18.0 + f64::from(minute % 13) / 2.0;
                let value = offset + 8.0 + temperature / 2.0 + f64::from(minute % 7) + spike;
                body.push_str(&format!(
                    "2026-10-01T{:02}:{:02}:00Z,{value:.2},{temperature:.1}\n",
                    minute / 60,
                    minute % 60,
                ));
            }
            std::fs::write(folder.join("measure.csv"), body)?;
        }
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(
            &root,
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let table = TableHistory::new(TableLayout::Full).settings()?;
        let pm = "particle-monitor_PM2.5".to_owned();
        let temperature = "particle-monitor_Temperature".to_owned();
        let red = Color::opaque([200, 0, 0]);
        let blue = Color::opaque([0, 0, 200]);
        let green = Color::opaque([0, 150, 0]);
        let magenta = Color::opaque([200, 0, 200]);
        let line = |color: Color, width: f64, dash: Option<Dash>| LineLook {
            color: Some(color),
            width: Some(Width::from_pixels(width)),
            dash,
        };
        let count = |image: &egui::ColorImage, color: Color| {
            let [r, g, b] = color.rgb;
            image
                .pixels
                .iter()
                .filter(|pixel| **pixel == egui::Color32::from_rgb(r, g, b))
                .count()
        };
        // Text is smoothed, so few of its pixels are exactly its colour.
        let near = |image: &egui::ColorImage, color: Color| {
            let [r, g, b] = color.rgb;
            image
                .pixels
                .iter()
                .filter(|pixel| {
                    pixel.r().abs_diff(r) < 60
                        && pixel.g().abs_diff(g) < 60
                        && pixel.b().abs_diff(b) < 60
                })
                .count()
        };
        let save = |name: &str, image: &egui::ColorImage| -> Result<()> {
            if let Some(out) = std::env::var_os("REVIEW_OUT") {
                let [width, height] = image.size;
                let bytes: Vec<u8> = image
                    .pixels
                    .iter()
                    .flat_map(|p| [p.r(), p.g(), p.b()])
                    .collect();
                let file = std::fs::File::create(
                    std::path::PathBuf::from(out).join(format!("parts-{name}.png")),
                )?;
                let mut encoder = png::Encoder::new(file, width as u32, height as u32);
                encoder.set_color(png::ColorType::Rgb);
                encoder.set_depth(png::BitDepth::Eight);
                encoder.write_header()?.write_image_data(&bytes)?;
            }
            Ok(())
        };
        let general = |plot_type, x: &str, rows: Vec<String>| PlotGeneral {
            plot_type,
            x: vec![x.to_owned()],
            y: vec![pm.clone()],
            rows,
            marker: Vec::new(),
        };
        let draw = |settings: &PlotSettings, style: &PlotStyle| -> Result<egui::ColorImage> {
            let series = prepare_plot(&workspace, &revision, &table, settings)?;
            let plot = PreparedPlot::new(series, settings.general.clone(), vec![None]);
            let colors = series_colors(&plot, &[], &mut SeriesColors::default())?;
            render_bitmap(
                &Figure {
                    plot: &plot,
                    legend: &settings.legend,
                    visual: &settings.visual,
                    canvas: &settings.canvas,
                    panel_variables: &[],
                    panel_layout: PanelLayout::default(),
                    colors: &colors,
                    components: &settings.components,
                    axes: &settings.axes,
                    references: &settings.references,
                    style,
                },
                96.0,
            )
        };
        let mut cases: Vec<(&str, PlotSettings, PlotStyle)> = Vec::new();

        let mut boxes = PlotSettings {
            general: general(PlotType::Box, "room", Vec::new()),
            ..PlotSettings::default()
        };
        boxes.components.outliers = true;
        boxes.components.means = true;
        let mut style = PlotStyle::default();
        style.boxes.whiskers = line(red, 2.0, Some(Dash::Dashed));
        style.boxes.median = line(blue, 3.0, None);
        style.boxes.outliers = PointLook {
            fill: Some(magenta),
            marker: Some(Marker::Square),
            size: Some(4),
            ..PointLook::default()
        };
        style.boxes.means = PointLook {
            fill: Some(green),
            marker: Some(Marker::Diamond),
            size: Some(5),
            ..PointLook::default()
        };
        cases.push(("box", boxes, style));

        let mut scatter = PlotSettings {
            general: general(PlotType::Scatter, &temperature, Vec::new()),
            groups: ["room".to_owned()].into(),
            ..PlotSettings::default()
        };
        scatter.components.fit = ScatterFit::Linear;
        scatter.components.identity_line = true;
        scatter.components.fit_summary = true;
        let mut style = PlotStyle::default();
        style.scatter.fit = line(red, 3.0, Some(Dash::Dashed));
        style.scatter.identity = line(blue, 2.0, Some(Dash::Solid));
        style.scatter.summary.color = Some(magenta);
        cases.push(("scatter", scatter.clone(), style));

        let mut agreement = scatter;
        agreement.components.scatter_view = ScatterView::Agreement;
        agreement.components.fit = ScatterFit::None;
        agreement.components.fit_summary = false;
        agreement.components.identity_line = false;
        let mut style = PlotStyle::default();
        style.scatter.bias = line(red, 3.0, None);
        style.scatter.limits = line(blue, 2.0, Some(Dash::Dotted));
        cases.push(("agreement", agreement, style));

        let mut heatmap = PlotSettings {
            general: general(PlotType::Heatmap, &temperature, vec!["room".into()]),
            ..PlotSettings::default()
        };
        heatmap.components.cell_values = true;
        heatmap.visual.width = 1400;
        let mut style = PlotStyle::default();
        style.heatmap.colormap = Some(Colormap::Greys);
        style.heatmap.edges = line(red, 1.0, None);
        style.heatmap.color_bar.frame = line(blue, 2.0, None);
        style.heatmap.values.color = Some(magenta);
        cases.push(("heatmap", heatmap, style));

        let mut references = PlotSettings {
            general: general(PlotType::Line, "timestamp", Vec::new()),
            groups: ["room".to_owned()].into(),
            ..PlotSettings::default()
        };
        references.references.lines = vec![
            ReferenceLine {
                axis: ReferenceAxis::Y,
                value: "35".into(),
                label: "Limit".into(),
                ..ReferenceLine::default()
            },
            ReferenceLine {
                axis: ReferenceAxis::Y,
                value: "10".into(),
                to: "12".into(),
                label: "Band".into(),
                ..ReferenceLine::default()
            },
        ];
        let mut style = PlotStyle::default();
        style.references.width = Some(Width::from_pixels(5.0));
        style.references.labels.color = Some(green);
        style.references.labels.bold = true;
        style.references.range_opacity = Some(60);
        cases.push(("references", references, style));

        for (name, settings, style) in cases {
            let plain = draw(&settings, &PlotStyle::default())?;
            let styled = draw(&settings, &style)?;
            save(&format!("{name}-default"), &plain)?;
            save(&format!("{name}-styled"), &styled)?;
            match name {
                "box" => {
                    for color in [red, blue, magenta, green] {
                        assert_eq!(count(&plain, color), 0, "{name} {color:?}");
                        assert!(count(&styled, color) > 20, "{name} {color:?}");
                    }
                }
                "scatter" => {
                    for color in [red, blue] {
                        assert!(
                            count(&plain, color) == 0 && count(&styled, color) > 100,
                            "{name} {color:?}"
                        );
                    }
                    assert!(
                        near(&plain, magenta) == 0 && near(&styled, magenta) > 30,
                        "{name}: the summary"
                    );
                }
                "agreement" => {
                    for color in [red, blue] {
                        assert!(
                            count(&plain, color) == 0 && count(&styled, color) > 100,
                            "{name} {color:?}"
                        );
                    }
                }
                "heatmap" => {
                    // Greys leaves none of Viridis's greens; colour stays only
                    // in the cells' edges, the colour bar's frame and the values.
                    let greenish = |image: &egui::ColorImage| {
                        image
                            .pixels
                            .iter()
                            .filter(|pixel| pixel.g() > pixel.r().saturating_add(20))
                            .count()
                    };
                    assert!(greenish(&plain) > 1000 && greenish(&styled) == 0, "{name}");
                    assert!(
                        count(&styled, red) > 100 && count(&styled, blue) > 100,
                        "{name}"
                    );
                    assert!(near(&styled, magenta) > 20, "{name}: the values");
                }
                "references" => {
                    let limit = Color::opaque([214, 39, 40]);
                    assert!(
                        count(&styled, limit) > 2 * count(&plain, limit),
                        "{name}: wider lines"
                    );
                    assert!(
                        near(&plain, green) == 0 && near(&styled, green) > 20,
                        "{name}: labels"
                    );
                    // A range at 20%, then at 60%, over white.
                    let shade = |opacity: f64| {
                        Color::opaque([214, 39, 40].map(|c: u8| {
                            (f64::from(c) * opacity + 255.0 * (1.0 - opacity)).round() as u8
                        }))
                    };
                    assert!(near(&plain, shade(0.2)) > 1000, "{name}: the plain range");
                    assert!(
                        count(&styled, shade(0.6)) > 1000,
                        "{name}: the deeper range"
                    );
                }
                _ => unreachable!(),
            }
        }
        Ok(())
    }

    /// Log scales put every plot type with numeric axes on powers of ten:
    /// lines and points by their values, histograms binned in log space,
    /// boxes and bars from statistics of the readings. Values at or below
    /// zero are left out; limits and reference lines must be above zero.
    #[test]
    fn log_scales_put_values_on_powers_of_ten() -> Result<()> {
        use sensor_workbench::plot_view::{ReferenceAxis, ReferenceLine, ScatterFit};
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("logs");
        for (room, scale) in [("Kitchen", 1.0), ("Bedroom", 3.0)] {
            let folder = root.join("House").join(room);
            std::fs::create_dir_all(&folder)?;
            let mut body = String::from("timestamp,pm25,temperature_c\n");
            for minute in 0..300u32 {
                // From 1 to about 800, with a zero now and then.
                let value = if minute % 50 == 7 {
                    0.0
                } else {
                    scale * 10f64.powf(f64::from(minute % 30) / 11.0)
                };
                let temperature = 2.0 * value.max(1.0).powf(0.8);
                body.push_str(&format!(
                    "2026-10-01T{:02}:{:02}:00Z,{value:.3},{temperature:.3}\n",
                    minute / 60,
                    minute % 60,
                ));
            }
            std::fs::write(folder.join("measure.csv"), body)?;
        }
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(
            &root,
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let table = TableHistory::new(TableLayout::Full).settings()?;
        let pm = "particle-monitor_PM2.5".to_owned();
        let temperature = "particle-monitor_Temperature".to_owned();
        let settings = |plot_type, x: &[&str], groups: &[&str]| PlotSettings {
            general: PlotGeneral {
                plot_type,
                x: x.iter().map(|x| x.to_string()).collect(),
                y: vec![pm.clone()],
                rows: Vec::new(),
                marker: Vec::new(),
            },
            groups: groups.iter().map(|group| group.to_string()).collect(),
            ..PlotSettings::default()
        };
        let prepare = |settings: &PlotSettings| -> Result<PreparedPlot> {
            Ok(PreparedPlot::new(
                prepare_plot(&workspace, &revision, &table, settings)?,
                settings.general.clone(),
                vec![None],
            ))
        };
        let svg = |name: &str, settings: &PlotSettings| -> Result<String> {
            let plot = prepare(settings)?;
            let colors = series_colors(&plot, &[], &mut SeriesColors::default())?;
            let figure = Figure {
                plot: &plot,
                legend: &settings.legend,
                visual: &settings.visual,
                canvas: &settings.canvas,
                panel_variables: &[],
                panel_layout: PanelLayout::default(),
                colors: &colors,
                components: &settings.components,
                axes: &settings.axes,
                references: &settings.references,
                style: &PlotStyle::default(),
            };
            let path = temp.path().join(format!("{name}.svg"));
            export(&figure, ExportFormat::Svg, &path)?;
            if let Some(out) = std::env::var_os("REVIEW_OUT") {
                std::fs::copy(
                    &path,
                    std::path::PathBuf::from(out).join(format!("log-{name}.svg")),
                )?;
            }
            if let Some(out) = std::env::var_os("REVIEW_OUT") {
                let image = render_bitmap(&figure, 96.0)?;
                let [width, height] = image.size;
                let bytes: Vec<u8> = image
                    .pixels
                    .iter()
                    .flat_map(|p| [p.r(), p.g(), p.b()])
                    .collect();
                let file = std::fs::File::create(
                    std::path::PathBuf::from(out).join(format!("log-{name}.png")),
                )?;
                let mut encoder = png::Encoder::new(file, width as u32, height as u32);
                encoder.set_color(png::ColorType::Rgb);
                encoder.set_depth(png::BitDepth::Eight);
                encoder.write_header()?.write_image_data(&bytes)?;
            }
            Ok(std::fs::read_to_string(path)?)
        };
        // An SVG's text runs, such as tick labels.
        let has = |svg: &str, text: &str| {
            svg.contains(&format!(">{text}<")) || svg.contains(&format!(">\n{text}\n</text>"))
        };

        let mut line = settings(PlotType::Line, &["timestamp"], &["room"]);
        line.axes.y_log = true;
        let drawn = svg("line", &line)?;
        for label in ["1", "10", "100", "1000"] {
            assert!(has(&drawn, label), "line: {label}");
        }

        let mut scatter = settings(PlotType::Scatter, &[&temperature], &["room"]);
        scatter.axes.x_log = true;
        scatter.axes.y_log = true;
        scatter.components.fit = ScatterFit::Linear;
        let drawn = svg("scatter", &scatter)?;
        assert!(
            drawn.contains("log₁₀ y = 1.25 log₁₀ x"),
            "a power law: log₁₀ y = 1.25 log₁₀ x …"
        );

        let mut histogram = settings(PlotType::Histogram, &[], &["room"]);
        histogram.axes.x_log = true;
        let plot = prepare(&histogram)?;
        let logged = plot.logged(true, false)?;
        let panels = plot_panels(&logged, &[]);
        let shape = logged.geometry(&histogram.components, &panels, &[], false)?;
        // Bins of equal width in log space, starting near log10(1).
        let widths: Vec<f64> = shape
            .edges
            .windows(2)
            .map(|edge| edge[1] - edge[0])
            .collect();
        assert!(widths.iter().all(|width| (width - widths[0]).abs() < 1e-9));
        assert!(shape.edges[0].abs() < 0.01, "{:?}", shape.edges[0]);
        svg("histogram", &histogram)?;

        let mut bars = settings(PlotType::Bar, &["room"], &[]);
        bars.axes.y_log = true;
        bars.components.error_bars = sensor_workbench::plot_view::ErrorBars::Sd;
        let plot = prepare(&bars)?;
        let shape = plot.geometry(&bars.components, &plot_panels(&plot, &[]), &[], true)?;
        let Marks::Bars(drawn) = &shape.marks[0] else {
            panic!("bars")
        };
        let raw = plot.geometry(&bars.components, &plot_panels(&plot, &[]), &[], false)?;
        let Marks::Bars(linear) = &raw.marks[0] else {
            panic!("bars")
        };
        for (logged, linear) in drawn.iter().zip(linear) {
            // The mean, then its log; error bars reach unequally.
            assert!((logged.top - linear.top.log10()).abs() < 1e-12);
            let (down, up) = logged.error.unwrap();
            assert!(
                logged.bottom == LOG_FLOOR && up < down || linear.error.unwrap().0 >= linear.top
            );
        }
        svg("bars", &bars)?;

        let mut boxes = settings(PlotType::Box, &["room"], &[]);
        boxes.axes.y_log = true;
        svg("boxes", &boxes)?;

        // Limits and reference lines must be above zero on a log axis.
        let mut limited = line.clone();
        limited.axes.y_min = "0".into();
        let error = svg("limited", &limited).unwrap_err().to_string();
        assert!(error.contains("above zero"), "{error}");
        let mut referenced = line.clone();
        referenced.references.lines = vec![ReferenceLine {
            axis: ReferenceAxis::Y,
            value: "-1".into(),
            ..ReferenceLine::default()
        }];
        let error = svg("referenced", &referenced).unwrap_err().to_string();
        assert!(error.contains("above zero"), "{error}");
        referenced.references.lines[0].value = "15".into();
        svg("referenced", &referenced)?;
        Ok(())
    }

    /// The exceedance curve steps down from 100% at each reading, and a
    /// vertical line at a guideline adds each group's share above it.
    #[test]
    fn exceedance_curves_give_the_share_above_each_value() -> Result<()> {
        let curve = exceedance_curve(&[1.0, 2.0, 2.0, 5.0]);
        assert_eq!(
            curve,
            [
                (1.0, 100.0),
                (1.0, 75.0),
                (2.0, 75.0),
                (2.0, 25.0),
                (5.0, 25.0),
                (5.0, 0.0)
            ]
        );
        assert_eq!(share_above(&curve, 0.5), 100.0);
        assert_eq!(share_above(&curve, 2.0), 25.0);
        assert_eq!(share_above(&curve, 3.0), 25.0);
        assert_eq!(share_above(&curve, 9.0), 0.0);

        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(
            Path::new("demo/logs"),
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let table = TableHistory::new(TableLayout::Full).settings()?;
        let mut settings = PlotSettings {
            general: PlotGeneral {
                plot_type: PlotType::Histogram,
                x: Vec::new(),
                y: vec!["particle-monitor_PM2.5".into()],
                rows: Vec::new(),
                marker: Vec::new(),
            },
            groups: ["room".to_owned()].into(),
            ..PlotSettings::default()
        };
        settings.components.histogram_view = HistogramView::Exceedance;
        settings.references.lines = vec![sensor_workbench::plot_view::ReferenceLine {
            axis: sensor_workbench::plot_view::ReferenceAxis::X,
            value: "15".into(),
            label: "WHO 24-h guideline".into(),
            ..Default::default()
        }];
        let plot = PreparedPlot::new(
            prepare_plot(&workspace, &revision, &table, &settings)?,
            settings.general.clone(),
            vec![None],
        );
        let colors = series_colors(&plot, &[], &mut SeriesColors::default())?;
        let figure = Figure {
            plot: &plot,
            legend: &settings.legend,
            visual: &settings.visual,
            canvas: &settings.canvas,
            panel_variables: &[],
            panel_layout: PanelLayout::default(),
            colors: &colors,
            components: &settings.components,
            axes: &settings.axes,
            references: &settings.references,
            style: &PlotStyle::default(),
        };
        let path = temp.path().join("exceedance.svg");
        export(&figure, ExportFormat::Svg, &path)?;
        let drawn = std::fs::read_to_string(&path)?;
        assert!(drawn.contains("Readings above (%)"));
        assert!(
            drawn.contains("% above 15"),
            "each group's share above the line"
        );
        if let Some(out) = std::env::var_os("REVIEW_OUT") {
            let image = render_bitmap(&figure, 96.0)?;
            let [width, height] = image.size;
            let bytes: Vec<u8> = image
                .pixels
                .iter()
                .flat_map(|p| [p.r(), p.g(), p.b()])
                .collect();
            let file = std::fs::File::create(std::path::PathBuf::from(out).join("exceedance.png"))?;
            let mut encoder = png::Encoder::new(file, width as u32, height as u32);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.write_header()?.write_image_data(&bytes)?;
        }
        Ok(())
    }

    /// Several category columns give one box or bar per combination of
    /// their values, sorted by the first column and then the next, named
    /// with their values joined and titled with the columns' names. The
    /// settings leave out categories and put others first.
    #[test]
    fn categories_combine_several_columns_and_may_be_hidden_or_moved() -> Result<()> {
        use sensor_workbench::plot_view::BarOrder;
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("logs");
        let households = [
            ("Intervention", "HH-04", 40.0),
            ("Control", "HH-02", 130.0),
            ("Control", "HH-01", 80.0),
            ("Intervention", "HH-03", 95.0),
        ];
        for (site, household, level) in households {
            let folder = root.join(site).join(household);
            std::fs::create_dir_all(&folder)?;
            let mut body = String::from("timestamp,pm25\n");
            for minute in 0..60u32 {
                let value = level * (0.7 + f64::from(minute % 7) * 0.1);
                body.push_str(&format!("2026-10-01T00:{minute:02}:00Z,{value:.2}\n"));
            }
            std::fs::write(folder.join("measure.csv"), body)?;
        }
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(
            &root,
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let table = TableHistory::new(TableLayout::Full).settings()?;
        let mut settings = PlotSettings {
            general: PlotGeneral {
                plot_type: PlotType::Box,
                x: vec!["site".into(), "room".into()],
                y: vec!["particle-monitor_PM2.5".into()],
                rows: Vec::new(),
                marker: Vec::new(),
            },
            ..PlotSettings::default()
        };
        let all = [
            "Control · HH-01",
            "Control · HH-02",
            "Intervention · HH-03",
            "Intervention · HH-04",
        ];
        let prepare = |settings: &PlotSettings| -> Result<PreparedPlot> {
            Ok(PreparedPlot::new(
                prepare_plot(&workspace, &revision, &table, settings)?,
                settings.general.clone(),
                vec![None],
            ))
        };
        let names = |plot: &PreparedPlot, settings: &PlotSettings| -> Result<Vec<String>> {
            let panels = plot_panels(plot, &[]);
            let shape = plot.geometry(&settings.components, &panels, &[], false)?;
            let XAxis::Categories(names) = &shape.x_axis else {
                panic!("categories")
            };
            // Every mark sits on a shown category.
            for marks in &shape.marks {
                match marks {
                    Marks::Boxes(boxes) => {
                        assert_eq!(boxes.len(), names.len());
                        assert!(boxes.iter().all(|(category, _)| *category < names.len()));
                    }
                    Marks::Bars(bars) => {
                        assert_eq!(bars.len(), names.len());
                        assert!(bars.iter().all(|bar| bar.category < names.len()));
                    }
                    _ => panic!("boxes or bars"),
                }
            }
            Ok(names.clone())
        };
        let plot = prepare(&settings)?;
        assert_eq!(
            plot_categories(&plot),
            (settings.general.x.clone(), all.map(String::from).to_vec())
        );
        assert_eq!(names(&plot, &settings)?, all);

        // Hidden categories are left out; ordered ones come first.
        settings.components.hidden_categories = ["Control · HH-02".to_owned()].into();
        settings.components.category_order =
            vec!["Intervention · HH-04".into(), "Nowhere · HH-09".into()];
        let order = [
            "Intervention · HH-04",
            "Control · HH-01",
            "Intervention · HH-03",
        ];
        assert_eq!(names(&plot, &settings)?, order);
        // The sidebar lists hidden ones too, in the settings' order.
        let listed: Vec<_> = ordered_categories(
            &plot_categories(&plot).1,
            &settings.components.category_order,
        )
        .into_iter()
        .map(|index| all[index])
        .collect();
        assert_eq!(
            listed,
            [
                "Intervention · HH-04",
                "Control · HH-01",
                "Control · HH-02",
                "Intervention · HH-03"
            ]
        );

        // Bars take the same order, unless sorted by value.
        settings.general.plot_type = PlotType::Bar;
        let bars = prepare(&settings)?;
        assert_eq!(names(&bars, &settings)?, order);
        settings.components.bar_order = BarOrder::Falling;
        assert_eq!(
            names(&bars, &settings)?,
            [
                "Intervention · HH-03",
                "Control · HH-01",
                "Intervention · HH-04"
            ]
        );

        // The axis is titled with both columns.
        settings.general.plot_type = PlotType::Box;
        let colors = series_colors(&plot, &[], &mut SeriesColors::default())?;
        let figure = Figure {
            plot: &plot,
            legend: &settings.legend,
            visual: &settings.visual,
            canvas: &settings.canvas,
            panel_variables: &[],
            panel_layout: PanelLayout::default(),
            colors: &colors,
            components: &settings.components,
            axes: &settings.axes,
            references: &settings.references,
            style: &PlotStyle::default(),
        };
        let path = temp.path().join("combinations.svg");
        export(&figure, ExportFormat::Svg, &path)?;
        let svg = std::fs::read_to_string(&path)?;
        assert!(
            svg.contains("Site · Room") || svg.contains("site · room"),
            "axis title"
        );
        assert!(svg.contains("Intervention · HH-04") && !svg.contains("HH-02"));
        if let Some(out) = std::env::var_os("REVIEW_OUT") {
            let image = render_bitmap(&figure, 96.0)?;
            let [width, height] = image.size;
            let bytes: Vec<u8> = image
                .pixels
                .iter()
                .flat_map(|p| [p.r(), p.g(), p.b()])
                .collect();
            let file =
                std::fs::File::create(std::path::PathBuf::from(out).join("box-combinations.png"))?;
            let mut encoder = png::Encoder::new(file, width as u32, height as u32);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.write_header()?.write_image_data(&bytes)?;
        }
        Ok(())
    }

    /// A bar plot of points lies on its side, sorted by value: households
    /// down the Y axis with the highest at the top, each point centred on its
    /// household as only its group has a value there, values along X with
    /// their limits, log scale and reference lines.
    #[test]
    fn bar_points_lie_horizontal_sorted_by_value() -> Result<()> {
        use sensor_workbench::plot_view::{
            BarOrder, BarStyle, ErrorBars, ReferenceAxis, ReferenceLine,
        };
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("logs");
        let households = [
            ("Control", "HH-01", 80.0),
            ("Control", "HH-02", 130.0),
            ("Control", "HH-03", 60.0),
            ("Intervention", "HH-04", 40.0),
            ("Intervention", "HH-05", 95.0),
            ("Intervention", "HH-06", 30.0),
        ];
        for (site, household, level) in households {
            let folder = root.join(site).join(household);
            std::fs::create_dir_all(&folder)?;
            let mut body = String::from("timestamp,pm25\n");
            for minute in 0..120u32 {
                let value = level * (0.7 + f64::from(minute % 7) * 0.1);
                body.push_str(&format!(
                    "2026-10-01T{:02}:{:02}:00Z,{value:.2}\n",
                    minute / 60,
                    minute % 60
                ));
            }
            std::fs::write(folder.join("measure.csv"), body)?;
        }
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(
            &root,
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let table = TableHistory::new(TableLayout::Full).settings()?;
        let mut settings = PlotSettings {
            general: PlotGeneral {
                plot_type: PlotType::Bar,
                x: vec!["room".into()],
                y: vec!["particle-monitor_PM2.5".into()],
                rows: Vec::new(),
                marker: Vec::new(),
            },
            groups: ["site".to_owned()].into(),
            ..PlotSettings::default()
        };
        settings.components.bar_style = BarStyle::Points;
        settings.components.horizontal = true;
        settings.components.bar_order = BarOrder::Falling;
        settings.components.error_bars = ErrorBars::Ci95;
        settings.references.lines = vec![ReferenceLine {
            axis: ReferenceAxis::Y,
            value: "15".into(),
            ..ReferenceLine::default()
        }];
        let plot = PreparedPlot::new(
            prepare_plot(&workspace, &revision, &table, &settings)?,
            settings.general.clone(),
            vec![None],
        );
        let panels = plot_panels(&plot, &[]);
        let shape = plot.geometry(&settings.components, &panels, &[], false)?;
        assert!(shape.horizontal && matches!(shape.x_axis, XAxis::Numeric));
        // From the bottom up: the lowest first, so the highest is at the top.
        assert_eq!(
            shape.rows,
            ["HH-06", "HH-04", "HH-03", "HH-01", "HH-05", "HH-02"]
        );
        for marks in &shape.marks {
            let Marks::Bars(points) = marks else {
                panic!("points")
            };
            assert!(
                points.iter().all(|point| point.place == Some((0.0, 0.6))),
                "centred"
            );
        }
        // Values along X, from the points and their error bars, not zero.
        let ranges = panel_ranges(PlotType::Bar, &shape, &panels, &settings.axes, &[])?;
        assert!(ranges[0].0 .0 > 15.0 && ranges[0].1 == (-0.5, 5.5));
        // Value limits, typed as Y, apply along X.
        let mut limited = settings.axes.clone();
        limited.y_min = "0".into();
        limited.y_max = "200".into();
        let ranges = panel_ranges(PlotType::Bar, &shape, &panels, &limited, &[])?;
        assert_eq!(ranges[0].0, (0.0, 200.0));

        let colors = series_colors(&plot, &[], &mut SeriesColors::default())?;
        let render = |settings: &PlotSettings, name: &str| -> Result<(egui::ColorImage, String)> {
            let figure = Figure {
                plot: &plot,
                legend: &settings.legend,
                visual: &settings.visual,
                canvas: &settings.canvas,
                panel_variables: &[],
                panel_layout: PanelLayout::default(),
                colors: &colors,
                components: &settings.components,
                axes: &settings.axes,
                references: &settings.references,
                style: &PlotStyle::default(),
            };
            let path = temp.path().join(format!("{name}.svg"));
            export(&figure, ExportFormat::Svg, &path)?;
            let image = render_bitmap(&figure, 96.0)?;
            if let Some(out) = std::env::var_os("REVIEW_OUT") {
                let [width, height] = image.size;
                let bytes: Vec<u8> = image
                    .pixels
                    .iter()
                    .flat_map(|p| [p.r(), p.g(), p.b()])
                    .collect();
                let file = std::fs::File::create(
                    std::path::PathBuf::from(out).join(format!("bars-{name}.png")),
                )?;
                let mut encoder = png::Encoder::new(file, width as u32, height as u32);
                encoder.set_color(png::ColorType::Rgb);
                encoder.set_depth(png::BitDepth::Eight);
                encoder.write_header()?.write_image_data(&bytes)?;
            }
            Ok((image, std::fs::read_to_string(path)?))
        };
        let (image, svg) = render(&settings, "points-horizontal")?;
        assert!(svg.contains("HH-02") && svg.contains("Mean particle-monitor_PM2.5"));
        // The line at 15 runs up the plot: a column of its red.
        let [width, height] = image.size;
        let red = egui::Color32::from_rgb(214, 39, 40);
        let tallest = (0..width)
            .map(|x| {
                (0..height)
                    .filter(|&y| image.pixels[y * width + x] == red)
                    .count()
            })
            .max()
            .unwrap_or(0);
        assert!(tallest > height / 2, "a vertical reference line: {tallest}");
        // The markers, in each group's colour.
        for RGBColor(r, g, b) in &colors {
            let count = image
                .pixels
                .iter()
                .filter(|pixel| **pixel == egui::Color32::from_rgb(*r, *g, *b))
                .count();
            assert!(count > 50, "points in {r},{g},{b}");
        }
        // Bars on their side, on a log value axis.
        let mut bars = settings.clone();
        bars.components.bar_style = BarStyle::Bars;
        bars.axes.y_log = true;
        let (_, svg) = render(&bars, "bars-horizontal-log")?;
        assert!(svg.contains(">\n100\n</text>"), "log ticks along X");
        // Upright again, in category order.
        let mut upright = settings.clone();
        upright.components.horizontal = false;
        upright.components.bar_order = BarOrder::Categories;
        render(&upright, "points-upright")?;
        Ok(())
    }

    /// A paired plot draws one line per household from baseline to
    /// follow-up, through the mean of its readings at each, with each arm's
    /// block side by side and a bold line through the arm's mean.
    #[test]
    fn long_titles_are_cut_to_fit() -> Result<()> {
        use plotters::style::IntoFont;
        let family = super::super::plot_fonts::render_family(PlotFont::DejaVuSans)?;
        let font = (family, 14).into_font();
        let width = |text: &str| font.box_size(text).map(|(w, _)| w as i32);
        let name = "2dfceda1-33cd-8647-93fd-7c1e0f5b2a90".to_owned();
        assert_eq!(plot_legend::fit_text(&font, name.clone(), 1000)?, name);
        let cut = plot_legend::fit_text(&font, name.clone(), 80)?;
        assert!(cut.starts_with("2dfc") && cut.ends_with('…'), "{cut}");
        assert!(width(&cut)? <= 80);
        // Longer by one character no longer fits.
        let next = name.chars().nth(cut.chars().count() - 1).unwrap();
        let longer = format!("{}{next}…", cut.trim_end_matches('…'));
        assert!(width(&longer)? > 80);
        assert_eq!(plot_legend::fit_text(&font, name, 2)?, "");
        Ok(())
    }

    /// A small line plot of one source, for tests of how text and lines are
    /// placed: readings at 0, 1.5 and 3 hours.
    fn three_readings(temp: &std::path::Path) -> Result<PreparedPlot> {
        let folder = temp.join("logs").join("Home").join("Kitchen");
        std::fs::create_dir_all(&folder)?;
        std::fs::write(
            folder.join("measure.csv"),
            "timestamp,pm25\n2026-10-01T08:00:00Z,10\n2026-10-01T09:30:00Z,20\n\
             2026-10-01T11:00:00Z,15\n",
        )?;
        let workspace = temp.join("cache");
        let config = Config::load(std::path::Path::new("demo/schemas.toml"))?;
        let revision = ingest::scan(&temp.join("logs"), &workspace, &config)?;
        let table = TableHistory::new(TableLayout::Full).settings()?;
        let general = PlotGeneral {
            plot_type: PlotType::Line,
            x: vec!["elapsed".into()],
            y: vec!["particle-monitor_PM2.5".into()],
            ..PlotGeneral::default()
        };
        let settings = PlotSettings {
            general: general.clone(),
            ..PlotSettings::default()
        };
        Ok(PreparedPlot::new(
            prepare_plot(&workspace, &revision, &table, &settings)?,
            general,
            vec![Some("µg/m³".into())],
        ))
    }

    /// The plot drawn as SVG with `style`, and the rest of its settings
    /// `settings`'.
    fn svg_of(plot: &PreparedPlot, settings: &PlotSettings, style: &PlotStyle) -> Result<String> {
        let temp = tempfile::tempdir()?;
        let colors = series_colors(plot, &[], &mut SeriesColors::default())?;
        let figure = Figure {
            plot,
            legend: &settings.legend,
            visual: &settings.visual,
            canvas: &settings.canvas,
            panel_variables: &[],
            panel_layout: PanelLayout::default(),
            colors: &colors,
            components: &settings.components,
            axes: &settings.axes,
            references: &settings.references,
            style,
        };
        let path = temp.path().join("plot.svg");
        export(&figure, ExportFormat::Svg, &path)?;
        Ok(std::fs::read_to_string(&path)?)
    }

    /// Each piece of text in an SVG drawing, with where it is drawn.
    fn svg_texts(svg: &str) -> Vec<(String, i32, i32)> {
        let mut texts = Vec::new();
        let mut rest = svg;
        while let Some(start) = rest.find("<text ") {
            rest = &rest[start..];
            let Some(close) = rest.find('>') else { break };
            let tag = &rest[..close];
            let attribute = |name: &str| -> Option<i32> {
                let start = tag.find(&format!(" {name}=\""))? + name.len() + 3;
                tag[start..start + tag[start..].find('"')?].parse().ok()
            };
            let Some(end) = rest.find("</text>") else {
                break;
            };
            let text = rest[close + 1..end].trim().to_owned();
            if let (Some(x), Some(y)) = (attribute("x"), attribute("y")) {
                texts.push((text, x, y));
            }
            rest = &rest[end..];
        }
        texts
    }

    #[test]
    fn typed_text_takes_escapes_and_runs_over_lines() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let plot = three_readings(temp.path())?;
        let settings = PlotSettings::default();
        let colors = series_colors(&plot, &[], &mut SeriesColors::default())?;
        // The tick labels a drawing reports are the automatic ones.
        let drawn = |style: &PlotStyle| -> Result<DrawnTicks> {
            let ticks = std::cell::RefCell::new(DrawnTicks::default());
            let figure = Figure {
                plot: &plot,
                legend: &settings.legend,
                visual: &settings.visual,
                canvas: &settings.canvas,
                panel_variables: &[],
                panel_layout: PanelLayout {
                    ticks: Some(&ticks),
                    ..PanelLayout::default()
                },
                colors: &colors,
                components: &settings.components,
                axes: &settings.axes,
                references: &settings.references,
                style,
            };
            render_bitmap(&figure, 96.0)?;
            Ok(ticks.into_inner())
        };
        let automatic = drawn(&PlotStyle::default())?;
        assert_eq!(automatic.x, ["0", "0.5", "1", "1.5", "2", "2.5", "3"]);
        assert!(automatic.y.contains(&"10".to_owned()), "{:?}", automatic.y);
        let plain = svg_texts(&svg_of(&plot, &settings, &PlotStyle::default())?);
        let find = |texts: &[(String, i32, i32)], text: &str| {
            texts
                .iter()
                .find(|(own, _, _)| own == text)
                .map(|(_, x, y)| (*x, *y))
                .unwrap_or_else(|| panic!("no {text:?} in {texts:?}"))
        };

        let mut style = PlotStyle::default();
        style.title.text = r"Kitchen\nOctober".into();
        style.x_axis.title_text = Some(r"Time since\nstart (h)".into());
        style.y_axis.title_text = Some(r"PM\u2082.\u2085\n(µg/m³)".into());
        style
            .x_axis
            .tick_labels
            .insert("1".into(), r"one\nhour".into());
        style.x_axis.tick_labels.insert("2".into(), "  ".into());
        style.y_axis.tick_labels.insert("10".into(), "ten".into());
        let key = legend_series(&plot, &colors, &[], Palette::Default)[0]
            .0
            .clone();
        style.series.each.insert(
            key.clone(),
            sensor_workbench::plot_style::SeriesLook {
                label: r"Kitchen\nwest wall".into(),
                ..sensor_workbench::plot_style::SeriesLook::default()
            },
        );
        let svg = svg_of(&plot, &settings, &style)?;
        let texts = svg_texts(&svg);
        // Each line on its own, the second a line below the first.
        let step = |first: &str, second: &str| {
            let (a, b) = (find(&texts, first), find(&texts, second));
            assert_eq!(a.0, b.0, "{first} and {second} share their centre");
            b.1 - a.1
        };
        let title_step = step("Kitchen", "October");
        assert!(title_step > 40, "{title_step}");
        assert!(step("Time since", "start (h)") > 30);
        assert!(step("one", "hour") > 30);
        // Read upwards, the Y title's lines stack across, the second nearer
        // the axis.
        let (pm, unit) = (find(&texts, "PM₂.₅"), find(&texts, "(µg/m³)"));
        assert_eq!(pm.1, unit.1);
        assert!(unit.0 - pm.0 > 30, "{pm:?} {unit:?}");
        find(&texts, "ten");
        // The legend's label, its lines starting where each other does, a
        // line apart.
        let wall = find(&texts, "west wall");
        let west = texts
            .iter()
            .find(|(text, x, _)| text == "Kitchen" && *x == wall.0)
            .map(|(_, x, y)| (*x, *y))
            .expect("the legend's first line");
        assert!(wall.1 - west.1 > 30, "{west:?} {wall:?}");
        assert!(!texts
            .iter()
            .any(|(text, _, _)| text.contains('\\') || text == "10"));
        // A blank wording keeps the automatic label.
        find(&texts, "2");
        // The tick labels of two lines push the X title down, below where
        // it would be.
        let (_, plain_tick) = find(&plain, "0");
        let (_, tick) = find(&texts, "0");
        let x_title = find(&texts, "Time since").1;
        assert!(
            x_title - tick > find(&texts, "hour").1 - tick,
            "title below the ticks"
        );
        assert!(x_title - tick > find(&plain, "Elapsed (h)").1 - plain_tick);
        // Still reported as drawn automatically, for rewording.
        assert_eq!(drawn(&style)?.x, automatic.x);
        if let Some(out) = std::env::var_os("REVIEW_OUT") {
            let colors = series_colors(&plot, &[], &mut SeriesColors::default())?;
            let figure = Figure {
                plot: &plot,
                legend: &settings.legend,
                visual: &settings.visual,
                canvas: &settings.canvas,
                panel_variables: &[],
                panel_layout: PanelLayout::default(),
                colors: &colors,
                components: &settings.components,
                axes: &settings.axes,
                references: &settings.references,
                style: &style,
            };
            let image = render_bitmap(&figure, 96.0)?;
            let [width, height] = image.size;
            let bytes: Vec<u8> = image
                .pixels
                .iter()
                .flat_map(|p| [p.r(), p.g(), p.b()])
                .collect();
            let file = std::fs::File::create(std::path::PathBuf::from(out).join("typed-text.png"))?;
            let mut encoder = png::Encoder::new(file, width as u32, height as u32);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.write_header()?.write_image_data(&bytes)?;
        }
        Ok(())
    }

    #[test]
    fn minor_gridlines_move_down_with_a_title() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let plot = three_readings(temp.path())?;
        let mut settings = PlotSettings::default();
        settings.canvas.minor_grid = true;
        // Each horizontal gridline's height, by its colour.
        let rows = |svg: &str| {
            let mut rows: BTreeMap<String, Vec<i64>> = BTreeMap::new();
            for line in svg.lines().filter(|line| line.contains("<polyline")) {
                let attribute = |name: &str| {
                    let start = line.find(&format!("{name}=\""))? + name.len() + 2;
                    Some(&line[start..start + line[start..].find('"')?])
                };
                let (Some(points), Some(stroke)) = (attribute("points"), attribute("stroke"))
                else {
                    continue;
                };
                let stroke = format!("{stroke} {}", attribute("opacity").unwrap_or("1"));
                let points: Vec<(f64, f64)> = points
                    .split_whitespace()
                    .filter_map(|point| {
                        let (x, y) = point.split_once(',')?;
                        Some((x.parse().ok()?, y.parse().ok()?))
                    })
                    .collect();
                if let [(x0, y0), (x1, y1)] = points[..] {
                    if y0 == y1 && (x1 - x0).abs() > 100.0 {
                        rows.entry(stroke).or_default().push(y0 as i64);
                    }
                }
            }
            rows
        };
        let plain = rows(&svg_of(&plot, &settings, &PlotStyle::default())?);
        let mut style = PlotStyle::default();
        style.title.text = "A title".into();
        let titled = rows(&svg_of(&plot, &settings, &style)?);
        // Major and minor gridlines, each in its own colour.
        assert!(plain.len() >= 2, "{plain:?}");
        assert_eq!(
            plain.keys().collect::<Vec<_>>(),
            titled.keys().collect::<Vec<_>>()
        );
        // The title moves the plotting area down and makes it shorter. The
        // minor gridlines keep their places between the major ones.
        // Major gridlines at 20% opacity, minor ones at 10%, as Matplotlib's
        // defaults draw them.
        let (major, minor) = ("#000000 0.2".to_owned(), "#000000 0.1".to_owned());
        assert!(
            plain.contains_key(&major) && plain.contains_key(&minor),
            "{plain:?}"
        );
        let places = |rows: &BTreeMap<String, Vec<i64>>| {
            let (low, high) = (
                *rows[&major].iter().min().unwrap() as f64,
                *rows[&major].iter().max().unwrap() as f64,
            );
            let mut places: Vec<f64> = rows[&minor]
                .iter()
                .map(|row| (*row as f64 - low) / (high - low))
                .collect();
            places.sort_by(f64::total_cmp);
            places
        };
        let (before, after) = (places(&plain), places(&titled));
        assert_eq!(before.len(), after.len());
        for (a, b) in before.iter().zip(&after) {
            assert!((a - b).abs() < 0.01, "{before:?} → {after:?}");
            assert!((0.0..=1.0).contains(b), "{after:?}");
        }
        // The title takes room at the top.
        let top = |rows: &BTreeMap<String, Vec<i64>>| *rows[&major].iter().min().unwrap();
        assert!(top(&titled) > top(&plain));
        Ok(())
    }

    #[test]
    fn lines_over_elapsed_hours_are_titled_in_hours() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("logs");
        let folder = root.join("Home").join("Kitchen");
        std::fs::create_dir_all(&folder)?;
        std::fs::write(
            folder.join("measure.csv"),
            "timestamp,pm25\n2026-10-01T08:00:00Z,10\n2026-10-01T09:30:00Z,20\n\
             2026-10-01T11:00:00Z,15\n",
        )?;
        let workspace = temp.path().join("cache");
        let config = Config::load(std::path::Path::new("demo/schemas.toml"))?;
        let revision = ingest::scan(&root, &workspace, &config)?;
        let table = TableHistory::new(TableLayout::Full).settings()?;
        let settings = PlotSettings {
            general: PlotGeneral {
                plot_type: PlotType::Line,
                x: vec!["elapsed".into()],
                y: vec!["particle-monitor_PM2.5".into()],
                ..PlotGeneral::default()
            },
            ..PlotSettings::default()
        };
        let plot = PreparedPlot::new(
            prepare_plot(&workspace, &revision, &table, &settings)?,
            settings.general.clone(),
            vec![Some("µg/m³".into())],
        );
        let colors = series_colors(&plot, &[], &mut SeriesColors::default())?;
        let figure = Figure {
            plot: &plot,
            legend: &settings.legend,
            visual: &settings.visual,
            canvas: &settings.canvas,
            panel_variables: &[],
            panel_layout: PanelLayout::default(),
            colors: &colors,
            components: &settings.components,
            axes: &settings.axes,
            references: &settings.references,
            style: &PlotStyle::default(),
        };
        let path = temp.path().join("elapsed.svg");
        export(&figure, ExportFormat::Svg, &path)?;
        let svg = std::fs::read_to_string(&path)?;
        let has = |text: &str| {
            svg.contains(&format!(">{text}<")) || svg.contains(&format!(">\n{text}\n<"))
        };
        assert!(has("Elapsed (h)"));
        // Three hours from the first reading, ticked as numbers.
        let shape = plot.geometry(&settings.components, &plot_panels(&plot, &[]), &[], false)?;
        assert!(matches!(shape.x_axis, XAxis::Numeric));
        assert_eq!(shape.extents[0].0, (0.0, 3.0));
        Ok(())
    }

    #[test]
    fn events_plots_line_readings_up_on_each_start() -> Result<()> {
        use sensor_workbench::plot_view::{ErrorBand, EventSource, PairSummary};
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("logs");
        // Readings each minute for twelve hours: cooking in the kitchen
        // three times, each clearing at its own rate, and a smaller rise in
        // the bedroom once, each marked in the status column while it lasts.
        for (room, events, status) in [
            (
                "Kitchen",
                &[(120, 90.0, 8.0), (360, 100.0, 14.0), (600, 110.0, 20.0)][..],
                "cooking",
            ),
            ("Bedroom", &[(300, 60.0, 15.0)][..], "heating"),
        ] {
            let folder = root.join("Home").join(room);
            std::fs::create_dir_all(&folder)?;
            let mut body = String::from("timestamp,pm25,status\n");
            for minute in 0..720u32 {
                let mut value = 10.0;
                let mut marked = "";
                for &(start, rise, clearing) in events {
                    if (start..start + 40).contains(&minute) {
                        value += rise * (-f64::from(minute - start) / clearing).exp();
                    }
                    if (start..start + 20).contains(&minute) {
                        marked = status;
                    }
                }
                body.push_str(&format!(
                    "2026-10-01T{:02}:{:02}:00Z,{value:.3},{marked}\n",
                    minute / 60,
                    minute % 60
                ));
            }
            std::fs::write(folder.join("measure.csv"), body)?;
        }
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(
            &root,
            &workspace,
            &Config::load(std::path::Path::new("demo/schemas.toml"))?,
        )?;
        let table = TableHistory::new(TableLayout::Full).settings()?;
        let mut settings = PlotSettings {
            general: PlotGeneral {
                plot_type: PlotType::Events,
                x: vec!["timestamp".into()],
                y: vec!["particle-monitor_PM2.5".into()],
                marker: vec!["particle-monitor_Status".into()],
                ..PlotGeneral::default()
            },
            groups: ["room".to_owned()].into(),
            ..PlotSettings::default()
        };
        let plot = PreparedPlot::new(
            prepare_plot(&workspace, &revision, &table, &settings)?,
            settings.general.clone(),
            vec![Some("µg/m³".into())],
        );
        let panels = plot_panels(&plot, &[]);
        // Rises need a level.
        let error = plot.geometry(&settings.components, &panels, &[], false);
        assert!(error.is_err_and(|error| error.to_string().contains("Set the level")));
        settings.components.events.level = "50".into();
        settings.components.events.before_minutes = 30;
        settings.components.events.after_minutes = 60;
        let shape = plot.geometry(&settings.components, &panels, &[], false)?;
        assert!(matches!(shape.x_axis, XAxis::Numeric));
        assert_eq!(shape.extents[1].0, (-30.0, 60.0));
        let events = |shape: &Geometry, index: usize| match &shape.marks[index] {
            Marks::Events {
                traces,
                summary,
                band,
            } => (traces.len(), summary.clone(), band.clone()),
            _ => panic!("events"),
        };
        let (count, summary, band) = events(&shape, 1);
        assert_eq!(count, 3, "the kitchen's three cookings");
        assert_eq!(events(&shape, 0).0, 1);
        // Readings every minute: a moment each minute, from 30 before.
        let start = summary.iter().position(|(minute, _)| *minute == 0.0);
        assert_eq!(start, Some(30));
        let near = |a: f64, b: f64, by: f64| (a - b).abs() < by;
        assert!(near(summary[30].1.unwrap(), 110.0, 1e-6));
        assert!(near(summary[0].1.unwrap(), 10.0, 1e-6));
        // 100, 110 and 120 at the start: a standard deviation of 10.
        let (low, high) = band[30].unwrap();
        let half = 4.302_652_73 * 10.0 / 3f64.sqrt();
        assert!(near(high - 110.0, half, 1e-4) && near(110.0 - low, half, 1e-4));
        // A quiet gap longer than the readings before the first cooking
        // leaves it out: what came before them is unknown.
        let mut components = settings.components.clone();
        components.events.gap_minutes = 150;
        assert_eq!(
            events(&*plot.geometry(&components, &panels, &[], false)?, 1).0,
            2
        );
        // The marker column's changes: to any set value, or to one.
        components.events.source = EventSource::Marker;
        let shape = plot.geometry(&components, &panels, &[], false)?;
        assert_eq!((events(&shape, 0).0, events(&shape, 1).0), (1, 3));
        components.events.marker_value = "Washing".into();
        let error = plot.geometry(&components, &panels, &[], false);
        assert!(error.is_err_and(|error| error.to_string().contains("never changes to Washing")));
        components.events.marker_value = "Heating".into();
        let shape = plot.geometry(&components, &panels, &[], false)?;
        assert_eq!((events(&shape, 0).0, events(&shape, 1).0), (1, 0));
        // A median with its interquartile range.
        components = settings.components.clone();
        components.events.summary = PairSummary::Median;
        components.events.band = ErrorBand::Iqr;
        let (_, summary, band) = events(&*plot.geometry(&components, &panels, &[], false)?, 1);
        assert!(near(summary[30].1.unwrap(), 110.0, 1e-6));
        let (low, high) = band[30].unwrap();
        assert!(near(low, 105.0, 1e-6) && near(high, 115.0, 1e-6));

        settings.axes.y_log = true;
        for (name, axes) in [
            ("linear", PlotAxes::default()),
            ("log", settings.axes.clone()),
        ] {
            let colors = series_colors(&plot, &[], &mut SeriesColors::default())?;
            let figure = Figure {
                plot: &plot,
                legend: &settings.legend,
                visual: &settings.visual,
                canvas: &settings.canvas,
                panel_variables: &[],
                panel_layout: PanelLayout::default(),
                colors: &colors,
                components: &settings.components,
                axes: &axes,
                references: &settings.references,
                style: &PlotStyle::default(),
            };
            let path = temp.path().join(format!("events-{name}.svg"));
            export(&figure, ExportFormat::Svg, &path)?;
            let svg = std::fs::read_to_string(&path)?;
            let has = |text: &str| {
                svg.contains(&format!(">{text}<")) || svg.contains(&format!(">\n{text}\n<"))
            };
            assert!(has("Minutes from event start"), "{name}");
            assert!(
                has("Kitchen: 3 events") && has("Bedroom: 1 event"),
                "{name}"
            );
            let image = render_bitmap(&figure, 96.0)?;
            // The summary lines, opaque in each room's colour.
            for RGBColor(r, g, b) in &colors {
                let count = image
                    .pixels
                    .iter()
                    .filter(|pixel| **pixel == egui::Color32::from_rgb(*r, *g, *b))
                    .count();
                assert!(count > 100, "{name}: summary in {r},{g},{b}");
            }
            if let Some(out) = std::env::var_os("REVIEW_OUT") {
                let [width, height] = image.size;
                let bytes: Vec<u8> = image
                    .pixels
                    .iter()
                    .flat_map(|p| [p.r(), p.g(), p.b()])
                    .collect();
                let file = std::fs::File::create(
                    std::path::PathBuf::from(out).join(format!("events-{name}.png")),
                )?;
                let mut encoder = png::Encoder::new(file, width as u32, height as u32);
                encoder.set_color(png::ColorType::Rgb);
                encoder.set_depth(png::BitDepth::Eight);
                encoder.write_header()?.write_image_data(&bytes)?;
            }
        }
        Ok(())
    }

    #[test]
    fn paired_plots_draw_a_line_for_each_pair() -> Result<()> {
        use sensor_workbench::plot_view::PairSummary;
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("logs");
        // Arms, then periods, then households, as folder levels.
        let schemas = std::fs::read_to_string("demo/schemas.toml")?.replacen(
            r#"tag_levels = ["site", "room"]"#,
            r#"tag_levels = ["arm", "period", "household"]"#,
            1,
        );
        let schema_path = temp.path().join("schemas.toml");
        std::fs::write(&schema_path, schemas)?;
        let households = [
            ("Control", "HH-01", 120.0, 115.0),
            ("Control", "HH-02", 80.0, 95.0),
            ("Control", "HH-03", 150.0, 160.0),
            ("Intervention", "HH-04", 110.0, 50.0),
            ("Intervention", "HH-05", 90.0, 40.0),
            ("Intervention", "HH-06", 200.0, 70.0),
        ];
        for (arm, household, baseline, follow_up) in households {
            for (period, level) in [("Baseline", baseline), ("Follow-up", follow_up)] {
                let folder = root.join(arm).join(period).join(household);
                std::fs::create_dir_all(&folder)?;
                let mut body = String::from("timestamp,pm25\n");
                for minute in 0..60u32 {
                    // Readings around the level, averaging to it.
                    let value = level + f64::from(minute % 5) - 2.0;
                    body.push_str(&format!("2026-10-01T00:{minute:02}:00Z,{value:.2}\n"));
                }
                std::fs::write(folder.join("measure.csv"), body)?;
            }
        }
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(&root, &workspace, &Config::load(&schema_path)?)?;
        let table = TableHistory::new(TableLayout::Full).settings()?;
        let mut settings = PlotSettings {
            general: PlotGeneral {
                plot_type: PlotType::Paired,
                x: vec!["period".into()],
                y: vec!["particle-monitor_PM2.5".into()],
                rows: vec!["household".into()],
                marker: Vec::new(),
            },
            groups: ["arm".to_owned()].into(),
            ..PlotSettings::default()
        };
        let plot = PreparedPlot::new(
            prepare_plot(&workspace, &revision, &table, &settings)?,
            settings.general.clone(),
            vec![None],
        );
        let panels = plot_panels(&plot, &[]);
        let shape = plot.geometry(&settings.components, &panels, &[], false)?;
        let XAxis::Categories(names) = &shape.x_axis else {
            panic!("conditions")
        };
        // Two blocks of conditions with a gap between.
        assert_eq!(
            names,
            &["Baseline", "Follow-up", "", "Baseline", "Follow-up"]
        );
        let blocks: Vec<_> = shape
            .marks
            .iter()
            .map(|marks| match marks {
                Marks::Pairs {
                    centre,
                    lines,
                    summary,
                } => (*centre, lines.clone(), summary.clone()),
                _ => panic!("pairs"),
            })
            .collect();
        let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
        let (centre, lines, summary) = &blocks[0];
        assert!(near(*centre, 0.5));
        assert_eq!(lines.len(), 3, "a line for each control household");
        assert!(near(lines[0][0].1, 120.0) && near(lines[0][1].1, 115.0));
        // The control arm's mean at each period.
        assert!(near(summary[0].1, 350.0 / 3.0) && near(summary[1].1, 370.0 / 3.0));
        let (centre, lines, summary) = &blocks[1];
        assert!(near(*centre, 3.5) && near(lines[0][0].0, 3.0));
        assert!(near(summary[1].1, 160.0 / 3.0));
        // Medians, or no summary line.
        let mut median = settings.components.clone();
        median.pair_summary = PairSummary::Median;
        let shape = plot.geometry(&median, &panels, &[], false)?;
        let Marks::Pairs { summary, .. } = &shape.marks[1] else {
            panic!("pairs")
        };
        assert!(near(summary[0].1, 110.0) && near(summary[1].1, 50.0));
        median.pair_summary = PairSummary::None;
        let shape = plot.geometry(&median, &panels, &[], false)?;
        assert!(matches!(&shape.marks[0], Marks::Pairs { summary, .. } if summary.is_empty()));

        settings.axes.y_log = true;
        for (name, axes) in [
            ("linear", PlotAxes::default()),
            ("log", settings.axes.clone()),
        ] {
            let colors = series_colors(&plot, &[], &mut SeriesColors::default())?;
            let figure = Figure {
                plot: &plot,
                legend: &settings.legend,
                visual: &settings.visual,
                canvas: &settings.canvas,
                panel_variables: &[],
                panel_layout: PanelLayout::default(),
                colors: &colors,
                components: &settings.components,
                axes: &axes,
                references: &settings.references,
                style: &PlotStyle::default(),
            };
            let path = temp.path().join(format!("paired-{name}.svg"));
            export(&figure, ExportFormat::Svg, &path)?;
            let svg = std::fs::read_to_string(&path)?;
            // Each arm named over its block, and the statistic in the title.
            assert!(svg.contains("Mean particle-monitor_PM2.5"));
            assert!(
                svg.matches(">\nControl\n</text>").count() >= 2,
                "block title and legend"
            );
            let image = render_bitmap(&figure, 96.0)?;
            // The bold summary lines, opaque in each arm's colour.
            for RGBColor(r, g, b) in &colors {
                let count = image
                    .pixels
                    .iter()
                    .filter(|pixel| **pixel == egui::Color32::from_rgb(*r, *g, *b))
                    .count();
                assert!(count > 100, "{name}: summary in {r},{g},{b}");
            }
            if let Some(out) = std::env::var_os("REVIEW_OUT") {
                let [width, height] = image.size;
                let bytes: Vec<u8> = image
                    .pixels
                    .iter()
                    .flat_map(|p| [p.r(), p.g(), p.b()])
                    .collect();
                let file = std::fs::File::create(
                    std::path::PathBuf::from(out).join(format!("paired-{name}.png")),
                )?;
                let mut encoder = png::Encoder::new(file, width as u32, height as u32);
                encoder.set_color(png::ColorType::Rgb);
                encoder.set_depth(png::BitDepth::Eight);
                encoder.write_header()?.write_image_data(&bytes)?;
            }
        }
        Ok(())
    }

    #[test]
    fn every_plot_type_draws_its_marks() -> Result<()> {
        use sensor_workbench::{
            line_plot::SeriesData,
            plot_view::{ErrorBars, HistogramLayout, PlotType},
        };
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("logs");
        for (room, offset) in [("Kitchen", 0.0), ("Bedroom", 5.0)] {
            let folder = root.join("House").join(room);
            std::fs::create_dir_all(&folder)?;
            let mut body = String::from("timestamp,pm25,temperature_c\n");
            for minute in 0..300 {
                let value = offset + 10.0 + f64::from(minute % 10);
                body.push_str(&format!(
                    "2026-10-01T{:02}:{:02}:00Z,{value:.2},{:.1}\n",
                    minute / 60,
                    minute % 60,
                    18.0 + f64::from(minute % 7)
                ));
            }
            std::fs::write(folder.join("measure.csv"), body)?;
        }
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(
            &root,
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let table = TableHistory::new(TableLayout::Full).settings()?;
        let pm = "particle-monitor_PM2.5".to_owned();
        let temperature = "particle-monitor_Temperature".to_owned();
        let settings = |plot_type, x: Vec<String>, groups: &[&str]| PlotSettings {
            general: PlotGeneral {
                plot_type,
                x,
                y: vec![pm.clone()],
                rows: Vec::new(),
                marker: Vec::new(),
            },
            groups: groups.iter().map(|group| group.to_string()).collect(),
            ..PlotSettings::default()
        };

        // Box and bar plots read the readings in each category.
        let boxes = settings(PlotType::Box, vec!["room".into()], &[]);
        let series = prepare_plot(&workspace, &revision, &table, &boxes)?;
        let [line] = series.as_slice() else {
            panic!("one series without groups")
        };
        let SeriesData::Values(categories) = &line.data else {
            panic!("box plots read values")
        };
        let names: Vec<_> = categories.iter().map(|(name, _)| name.clone()).collect();
        assert_eq!(
            names,
            [Value::Text("Bedroom".into()), Value::Text("Kitchen".into())]
        );
        assert!(categories.iter().all(|(_, values)| values.len() == 300));

        let cases = [
            (boxes, PlotComponents::default()),
            (
                settings(PlotType::Bar, vec!["room".into()], &["site"]),
                PlotComponents {
                    error_bars: ErrorBars::Sd,
                    ..PlotComponents::default()
                },
            ),
            (
                settings(PlotType::Scatter, vec![temperature.clone()], &["room"]),
                PlotComponents::default(),
            ),
            (
                settings(PlotType::Histogram, Vec::new(), &["room"]),
                PlotComponents {
                    histogram: HistogramLayout::Stacked,
                    ..PlotComponents::default()
                },
            ),
            (
                settings(PlotType::Box, Vec::new(), &["room"]),
                PlotComponents::default(),
            ),
        ];
        for (settings, components) in cases {
            let series = prepare_plot(&workspace, &revision, &table, &settings)?;
            assert!(!series.is_empty());
            let plot = PreparedPlot::new(series, settings.general.clone(), vec![None]);
            let colors = series_colors(&plot, &[], &mut SeriesColors::default())?;
            let figure = Figure {
                plot: &plot,
                legend: &settings.legend,
                visual: &settings.visual,
                canvas: &settings.canvas,
                panel_variables: &[],
                panel_layout: PanelLayout::default(),
                colors: &colors,
                components: &components,
                axes: &PlotAxes::default(),
                references: &PlotReferences::default(),
                style: &PlotStyle::default(),
            };
            let image = render_bitmap(&figure, 96.0)?;
            // Every series shows in its colour, in the plot and the legend.
            for RGBColor(r, g, b) in colors {
                let solid = image
                    .pixels
                    .iter()
                    .filter(|pixel| **pixel == egui::Color32::from_rgb(r, g, b))
                    .count();
                assert!(
                    solid > 20,
                    "{:?}: {solid} pixels",
                    settings.general.plot_type
                );
            }
        }

        // Bars show the mean of each category and start from zero.
        let bars = settings(PlotType::Bar, vec!["room".into()], &[]);
        let plot = PreparedPlot::new(
            prepare_plot(&workspace, &revision, &table, &bars)?,
            bars.general.clone(),
            vec![None],
        );
        let panels = panels(&plot.series, &[]);
        let shape = geometry(&plot, &PlotComponents::default(), &panels)?;
        let Marks::Bars(bars) = &shape.marks[0] else {
            panic!("bars")
        };
        let tops: Vec<_> = bars.iter().map(|bar| bar.top).collect();
        assert_eq!(tops, [19.5, 14.5]);
        assert!(shape.zero_based);
        assert_eq!(union(shape.extents.iter().map(|extent| extent.1)).0, 0.0);
        Ok(())
    }

    #[test]
    fn windows_clip_marks_to_the_plotting_box() {
        let window = Window {
            x: (0.0, 10.0),
            y: (0.0, 10.0),
        };
        // A line through the box keeps its middle; one beside it shows nothing.
        assert_eq!(
            window.segment((-5.0, 5.0), (15.0, 5.0)),
            Some(((0.0, 5.0), (10.0, 5.0)))
        );
        assert_eq!(window.segment((-5.0, 11.0), (15.0, 11.0)), None);
        assert_eq!(
            window.segment((2.0, 2.0), (4.0, 4.0)),
            Some(((2.0, 2.0), (4.0, 4.0)))
        );
        // A polyline that leaves and comes back splits in two.
        let pieces = window.polyline(&[(1.0, 1.0), (5.0, 20.0), (9.0, 1.0)]);
        assert_eq!(pieces.len(), 2);
        assert_eq!(pieces[0][0], (1.0, 1.0));
        assert_eq!(pieces[1].last(), Some(&(9.0, 1.0)));
        assert_eq!(
            window.polyline(&[(1.0, 1.0), (2.0, 2.0), (3.0, 1.0)]),
            [vec![(1.0, 1.0), (2.0, 2.0), (3.0, 1.0)]]
        );
        assert_eq!(
            window.rectangle((-1.0, 20.0), (3.0, 4.0)),
            Some([(0.0, 10.0), (3.0, 4.0)])
        );
        assert_eq!(window.rectangle((11.0, 1.0), (12.0, 2.0)), None);
        assert!(window.covers(((1.0, 9.0), (0.0, 10.0))));
        assert!(!window.covers(((1.0, 11.0), (0.0, 10.0))));
        // Translucent markers build up as Matplotlib's do.
        assert!((stacked_opacity(0.8, 1) - 0.8).abs() < 1e-12);
        assert!((stacked_opacity(0.5, 2) - 0.75).abs() < 1e-12);
        assert!(stacked_opacity(0.2, 100) > 0.999);
    }

    #[test]
    fn axes_basis_density_and_cached_geometry() -> Result<()> {
        use sensor_workbench::plot_view::{
            HistogramBasis, HistogramLayout, HistogramScale, PlotType,
        };
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("logs");
        for (room, offset) in [("Kitchen", 0.0), ("Bedroom", 50.0)] {
            let folder = root.join("House").join(room);
            std::fs::create_dir_all(&folder)?;
            let mut body = String::from("timestamp,pm25,temperature_c\n");
            // The kitchen has twice the readings of the bedroom.
            let minutes = if room == "Kitchen" { 200 } else { 100 };
            for minute in 0..minutes {
                let value = offset + 10.0 + f64::from(minute % 10);
                body.push_str(&format!(
                    "2026-10-01T{:02}:{:02}:00Z,{value:.2},{:.1}\n",
                    minute / 60,
                    minute % 60,
                    18.0 + f64::from(minute % 7)
                ));
            }
            std::fs::write(folder.join("measure.csv"), body)?;
        }
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(
            &root,
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let table = TableHistory::new(TableLayout::Full).settings()?;
        let pm = "particle-monitor_PM2.5".to_owned();
        let temperature = "particle-monitor_Temperature".to_owned();
        let settings = |plot_type, x: Vec<String>| PlotSettings {
            general: PlotGeneral {
                plot_type,
                x,
                y: vec![pm.clone()],
                rows: Vec::new(),
                marker: Vec::new(),
            },
            groups: ["room".to_owned()].into(),
            ..PlotSettings::default()
        };

        // Stacked percentages are of the whole panel, so the stack reaches
        // 100%; per group, each group's bars add to 100% on their own.
        let histogram = settings(PlotType::Histogram, Vec::new());
        let plot = PreparedPlot::new(
            prepare_plot(&workspace, &revision, &table, &histogram)?,
            histogram.general.clone(),
            vec![None],
        );
        assert_eq!(plot.series.len(), 2);
        let single = panels(&plot.series, &[]);
        let totals = |components: &PlotComponents| -> Result<Vec<f64>> {
            let shape = plot.geometry(components, &single, &[], false)?;
            Ok(shape
                .marks
                .iter()
                .map(|marks| match marks {
                    Marks::Bins { bottoms, tops } => tops
                        .iter()
                        .zip(bottoms)
                        .map(|(top, bottom)| top - bottom)
                        .sum(),
                    _ => f64::NAN,
                })
                .collect())
        };
        let stacked = PlotComponents {
            histogram: HistogramLayout::Stacked,
            scale: HistogramScale::Percent,
            ..PlotComponents::default()
        };
        let shares = totals(&stacked)?;
        assert!(
            (shares.iter().sum::<f64>() - 100.0).abs() < 1e-9,
            "{shares:?}"
        );
        let per_group = totals(&PlotComponents {
            basis: HistogramBasis::Group,
            ..stacked.clone()
        })?;
        assert!(per_group.iter().all(|sum| (sum - 100.0).abs() < 1e-9));
        // Overlaid histograms compare each group's shape by default.
        let overlaid = totals(&PlotComponents {
            histogram: HistogramLayout::Overlay,
            ..stacked.clone()
        })?;
        assert_eq!(overlaid, per_group);
        // A stacked density has unit area in all.
        let density = PlotComponents {
            scale: HistogramScale::Density,
            ..stacked.clone()
        };
        let shape = plot.geometry(&density, &single, &[], false)?;
        let width = shape.edges[1] - shape.edges[0];
        let Marks::Bins { tops, .. } = shape.marks.last().unwrap() else {
            panic!("bins")
        };
        assert!((tops.iter().sum::<f64>() * width - 1.0).abs() < 1e-9);

        // Geometry is cached by its statistical settings, and rebuilt when
        // they change.
        let first = plot.geometry(&stacked, &single, &[], false)?;
        assert!(std::sync::Arc::ptr_eq(
            &first,
            &plot.geometry(&stacked, &single, &[], false)?
        ));
        let more_bins = PlotComponents {
            bins: 10,
            ..stacked.clone()
        };
        assert!(!std::sync::Arc::ptr_eq(
            &first,
            &plot.geometry(&more_bins, &single, &[], false)?
        ));

        // Panels share their ranges, or fit their own; typed limits apply to
        // every panel.
        let scatter = settings(PlotType::Scatter, vec![temperature.clone()]);
        let plot = PreparedPlot::new(
            prepare_plot(&workspace, &revision, &table, &scatter)?,
            scatter.general.clone(),
            vec![None],
        );
        let by_room = vec!["room".to_owned()];
        let rooms = panels(&plot.series, &by_room);
        assert_eq!(rooms.len(), 2);
        let shape = plot.geometry(&PlotComponents::default(), &rooms, &by_room, false)?;
        let ranges = |axes: &PlotAxes| panel_ranges(PlotType::Scatter, &shape, &rooms, axes, &[]);
        let shared = ranges(&PlotAxes::default())?;
        assert_eq!(shared[0], shared[1]);
        let own = ranges(&PlotAxes {
            share_y: false,
            ..PlotAxes::default()
        })?;
        assert_eq!(own[0].0, own[1].0);
        assert!(own[0].1 .1 < 30.0 || own[1].1 .1 < 30.0, "{own:?}");
        assert_ne!(own[0].1, own[1].1);
        let typed = ranges(&PlotAxes {
            y_min: "12".into(),
            y_max: "15".into(),
            x_max: "20".into(),
            share_y: false,
            ..PlotAxes::default()
        })?;
        assert!(typed.iter().all(|(x, y)| x.1 == 20.0 && *y == (12.0, 15.0)));
        assert!(ranges(&PlotAxes {
            y_min: "1000".into(),
            ..PlotAxes::default()
        })
        .is_err());

        // Clipped marks and typed titles still draw, and translucent markers
        // that coincide darken: each position holds several readings here.
        let colors = series_colors(&plot, &[], &mut SeriesColors::default())?;
        let components = PlotComponents {
            marker_opacity: 40,
            ..PlotComponents::default()
        };
        // Without the legend, whose markers are solid.
        let legend = PlotLegend {
            show: false,
            ..scatter.legend.clone()
        };
        let draw = |axes: &PlotAxes, components: &PlotComponents| {
            render_bitmap(
                &Figure {
                    plot: &plot,
                    legend: &legend,
                    visual: &scatter.visual,
                    canvas: &scatter.canvas,
                    panel_variables: &[],
                    panel_layout: PanelLayout::default(),
                    colors: &colors,
                    components,
                    axes,
                    references: &PlotReferences::default(),
                    style: &PlotStyle::default(),
                },
                96.0,
            )
        };
        let image = draw(&PlotAxes::default(), &components)?;
        let darkest = image
            .pixels
            .iter()
            .flat_map(|pixel| {
                colors.iter().map(|RGBColor(r, g, b)| {
                    (i32::from(pixel.r()) - i32::from(*r)).abs()
                        + (i32::from(pixel.g()) - i32::from(*g)).abs()
                        + (i32::from(pixel.b()) - i32::from(*b)).abs()
                })
            })
            .min()
            .unwrap();
        // One marker at 40% leaves 60% of the white showing, about 260 away
        // from the series colour, and neighbours overlapping it about 120;
        // three readings at one position leave a fifth of it.
        assert!(darkest < 80, "closest pixel is {darkest} away");
        draw(
            &PlotAxes {
                x_title: "Temperature (°C)".into(),
                y_min: "12".into(),
                y_max: "15".into(),
                ..PlotAxes::default()
            },
            &components,
        )?;

        // A designed layout: the second room first, a blank cell, then the
        // first room, in three columns, leaves the middle third empty.
        let keys = panel_keys(&plot, &by_room);
        assert_eq!(keys.len(), 2);
        let by_values = |key: &PanelKey| {
            Some(sensor_workbench::plot_view::PanelRef::Values {
                values: key.values.clone(),
                title: None,
            })
        };
        let order = [by_values(&keys[1]), None, by_values(&keys[0])];
        let panelled = |layout: PanelLayout<'_>, visual: &PlotVisual| {
            let colors = series_colors(&plot, &by_room, &mut SeriesColors::default())?;
            render_bitmap(
                &Figure {
                    plot: &plot,
                    legend: &legend,
                    visual,
                    canvas: &scatter.canvas,
                    panel_variables: &by_room,
                    panel_layout: layout,
                    colors: &colors,
                    components: &components,
                    axes: &PlotAxes::default(),
                    references: &PlotReferences::default(),
                    style: &PlotStyle::default(),
                },
                96.0,
            )
        };
        let inked = |image: &egui::ColorImage, from: f64, to: f64| {
            let [width, height] = image.size;
            (0..height).any(|y| {
                ((from * width as f64) as usize..(to * width as f64) as usize).any(|x| {
                    let pixel = image.pixels[y * width + x];
                    pixel.r() < 200 || pixel.g() < 200 || pixel.b() < 200
                })
            })
        };
        let designed = panelled(
            PanelLayout {
                columns: Some(3),
                order: &order,
                ..PanelLayout::default()
            },
            &scatter.visual,
        )?;
        assert!(inked(&designed, 0.05, 0.3) && inked(&designed, 0.7, 0.95));
        assert!(!inked(&designed, 0.4, 0.6));
        // Without a design, the two panels fill two halves of the canvas.
        let automatic = panelled(PanelLayout::default(), &scatter.visual)?;
        assert!(inked(&automatic, 0.4, 0.6));
        // Fixed columns the canvas cannot fit say so.
        let narrow = PlotVisual {
            width: 200,
            ..scatter.visual.clone()
        };
        let error = panelled(
            PanelLayout {
                columns: Some(2),
                order: &[],
                ..PanelLayout::default()
            },
            &narrow,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("use fewer columns"), "{error}");

        // A renamed panel keeps its title when a filter leaves it alone.
        let titled = |key: &PanelKey, title: &str| {
            Some(sensor_workbench::plot_view::PanelRef::Values {
                values: key.values.clone(),
                title: Some(title.into()),
            })
        };
        let kitchen = keys
            .iter()
            .position(|key| key.title.contains("Kitchen"))
            .unwrap();
        let order = [
            titled(&keys[kitchen], "Cooking area"),
            titled(&keys[1 - kitchen], "Sleeping area"),
        ];
        let mut filtered = TableHistory::new(TableLayout::Full);
        filtered.push(sensor_workbench::table_view::TableEdit::SetFilter {
            field: "room".into(),
            condition: Some(sensor_workbench::dataset::Condition::Eq(
                sensor_workbench::dataset::Value::Text("Kitchen".into()),
            )),
        })?;
        let alone = PreparedPlot::new(
            prepare_plot(&workspace, &revision, &filtered.settings()?, &scatter)?,
            scatter.general.clone(),
            vec![None],
        );
        assert_eq!(plot_panels(&alone, &by_room).len(), 1);
        let colors = series_colors(&alone, &by_room, &mut SeriesColors::default())?;
        let path = temp.path().join("alone.svg");
        export(
            &Figure {
                plot: &alone,
                legend: &legend,
                visual: &scatter.visual,
                canvas: &scatter.canvas,
                panel_variables: &by_room,
                panel_layout: PanelLayout {
                    order: &order,
                    ..PanelLayout::default()
                },
                colors: &colors,
                components: &components,
                axes: &PlotAxes::default(),
                references: &PlotReferences::default(),
                style: &PlotStyle::default(),
            },
            ExportFormat::Svg,
            &path,
        )?;
        let svg = std::fs::read_to_string(&path)?;
        assert!(
            svg.contains("Cooking area"),
            "the lone panel lost its title"
        );
        assert!(!svg.contains("Sleeping area"));
        Ok(())
    }

    #[test]
    fn line_plots_shade_bands_from_aggregated_columns() -> Result<()> {
        use sensor_workbench::{
            plot_view::{ErrorBand, PlotType},
            table_view::{
                Aggregation, Statistic, TableEdit, TableHistory, TableLayout, TimeBin, TimeUnit,
            },
        };
        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(
            Path::new("demo/logs"),
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let pm = "particle-monitor_PM2.5";
        let mut history = TableHistory::new(TableLayout::Full);
        history.push(TableEdit::Aggregate {
            specification: Aggregation {
                confidence: 95,
                time_basis: Default::default(),
                group_by: vec!["room".into()],
                values: vec![pm.into()],
                statistics: vec![
                    Statistic::Mean,
                    Statistic::Std,
                    Statistic::CiLow,
                    Statistic::CiHigh,
                ],
                time: Some(TimeBin {
                    field: "timestamp".into(),
                    amount: 1,
                    unit: TimeUnit::Hour,
                }),
                calendar: None,
                completeness: None,
            },
        })?;
        let table = history.settings()?;
        let settings = PlotSettings {
            general: PlotGeneral {
                plot_type: PlotType::Line,
                x: vec!["window_start".into()],
                y: vec![format!("{pm}_mean")],
                rows: Vec::new(),
                marker: Vec::new(),
            },
            groups: ["room".to_owned()].into(),
            ..PlotSettings::default()
        };
        let plot = PreparedPlot::new(
            prepare_plot(&workspace, &revision, &table, &settings)?,
            settings.general.clone(),
            vec![None],
        );
        let single = panels(&plot.series, &[]);
        let y_range = |band| -> Result<(f64, f64)> {
            let components = PlotComponents {
                band,
                ..PlotComponents::default()
            };
            let shape = plot.geometry(&components, &single, &[], false)?;
            Ok(union(shape.extents.iter().map(|extent| extent.1)))
        };
        // A band widens the range it is drawn in.
        let (line, sd) = (y_range(ErrorBand::None)?, y_range(ErrorBand::Sd)?);
        assert!(sd.0 < line.0 && sd.1 > line.1, "{line:?} {sd:?}");
        // The table has no standard errors, so that band draws nothing.
        assert_eq!(y_range(ErrorBand::Se)?, line);

        let colors = series_colors(&plot, &[], &mut SeriesColors::default())?;
        let legend = PlotLegend {
            show: false,
            ..settings.legend.clone()
        };
        let tinted = |band| -> Result<usize> {
            let components = PlotComponents {
                band,
                ..PlotComponents::default()
            };
            let image = render_bitmap(
                &Figure {
                    plot: &plot,
                    legend: &legend,
                    visual: &settings.visual,
                    canvas: &settings.canvas,
                    panel_variables: &[],
                    panel_layout: PanelLayout::default(),
                    colors: &colors,
                    components: &components,
                    axes: &PlotAxes::default(),
                    references: &PlotReferences::default(),
                    style: &PlotStyle::default(),
                },
                96.0,
            )?;
            // Light pixels of a series' hue: a band over white.
            Ok(image
                .pixels
                .iter()
                .filter(|pixel| {
                    let (r, g, b) = (pixel.r(), pixel.g(), pixel.b());
                    r.min(g).min(b) > 150
                        && r.max(g).max(b) < 250
                        && r.max(g).max(b) - r.min(g).min(b) > 15
                })
                .count())
        };
        let (plain, banded) = (tinted(ErrorBand::None)?, tinted(ErrorBand::Ci)?);
        assert!(
            banded > plain * 3 + 1000,
            "{plain} tinted pixels without a band, {banded} with"
        );
        Ok(())
    }

    #[test]
    fn lines_over_calendar_parts_use_numeric_or_named_axes() -> Result<()> {
        use sensor_workbench::{
            plot_view::{ErrorBand, PlotType},
            table_view::{
                Aggregation, CalendarComponent, CalendarGrouping, Statistic, TableEdit,
                TableHistory, TableLayout,
            },
        };
        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(
            Path::new("demo/logs"),
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let pm = "particle-monitor_PM2.5";
        let mut history = TableHistory::new(TableLayout::Full);
        history.push(TableEdit::Aggregate {
            specification: Aggregation {
                confidence: 95,
                time_basis: Default::default(),
                group_by: vec![],
                values: vec![pm.into()],
                statistics: vec![Statistic::Mean, Statistic::CiLow, Statistic::CiHigh],
                time: None,
                calendar: Some(CalendarGrouping {
                    field: "timestamp".into(),
                    components: vec![CalendarComponent::Weekday, CalendarComponent::HourOfDay],
                }),
                completeness: None,
            },
        })?;
        let table = history.settings()?;
        for (x, group, named) in [
            ("hour_of_day", "weekday", false),
            ("weekday", "hour_of_day", true),
        ] {
            let settings = PlotSettings {
                general: PlotGeneral {
                    plot_type: PlotType::Line,
                    x: vec![x.into()],
                    y: vec![format!("{pm}_mean")],
                    rows: Vec::new(),
                    marker: Vec::new(),
                },
                groups: [group.to_owned()].into(),
                ..PlotSettings::default()
            };
            let plot = PreparedPlot::new(
                prepare_plot(&workspace, &revision, &table, &settings)?,
                settings.general.clone(),
                vec![None],
            );
            let components = PlotComponents {
                band: ErrorBand::Ci,
                ..PlotComponents::default()
            };
            let shape = plot.geometry(&components, &panels(&plot.series, &[]), &[], false)?;
            match (&shape.x_axis, named) {
                (XAxis::Named(names), true) => assert_eq!(names[6], (6.0, "Sun")),
                (XAxis::Numeric, false) => {}
                (axis, _) => panic!("{x}: {}", matches!(axis, XAxis::Time)),
            }
            let colors = series_colors(&plot, &[], &mut SeriesColors::default())?;
            render_bitmap(
                &Figure {
                    plot: &plot,
                    legend: &settings.legend,
                    visual: &settings.visual,
                    canvas: &settings.canvas,
                    panel_variables: &[],
                    panel_layout: PanelLayout::default(),
                    colors: &colors,
                    components: &components,
                    axes: &PlotAxes {
                        x_min: "1".into(),
                        x_max: "5".into(),
                        ..PlotAxes::default()
                    },
                    references: &PlotReferences::default(),
                    style: &PlotStyle::default(),
                },
                96.0,
            )?;
        }
        Ok(())
    }

    #[test]
    fn scatter_fits_agreement_and_reference_lines() -> Result<()> {
        use sensor_workbench::plot_view::{PlotType, ReferenceLine};
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("logs");
        // PM is a straight function of temperature in each room.
        for (room, slope, intercept) in [("Kitchen", 2.0, 1.0), ("Bedroom", 1.0, 5.0)] {
            let folder = root.join("House").join(room);
            std::fs::create_dir_all(&folder)?;
            let mut body = String::from("timestamp,pm25,temperature_c\n");
            for minute in 0..120 {
                let temperature = 18.0 + f64::from(minute % 12) / 2.0;
                body.push_str(&format!(
                    "2026-10-01T{:02}:{:02}:00Z,{:.2},{temperature:.1}\n",
                    minute / 60,
                    minute % 60,
                    slope * temperature + intercept
                ));
            }
            std::fs::write(folder.join("measure.csv"), body)?;
        }
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(
            &root,
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let table = TableHistory::new(TableLayout::Full).settings()?;
        let pm = "particle-monitor_PM2.5".to_owned();
        let temperature = "particle-monitor_Temperature".to_owned();
        let settings = |plot_type, x: &str| PlotSettings {
            general: PlotGeneral {
                plot_type,
                x: vec![x.to_owned()],
                y: vec![pm.clone()],
                rows: Vec::new(),
                marker: Vec::new(),
            },
            groups: ["room".to_owned()].into(),
            ..PlotSettings::default()
        };
        let scatter = settings(PlotType::Scatter, &temperature);
        let plot = PreparedPlot::new(
            prepare_plot(&workspace, &revision, &table, &scatter)?,
            scatter.general.clone(),
            vec![None],
        );
        let rooms = panels(&plot.series, &[]);
        let fitted = PlotComponents {
            fit: ScatterFit::Linear,
            identity_line: true,
            ..PlotComponents::default()
        };
        let shape = geometry(&plot, &fitted, &rooms)?;
        let mut fits: Vec<_> = shape
            .marks
            .iter()
            .map(|marks| match marks {
                Marks::Points(scatter) => scatter.fit.expect("a fit for each room"),
                _ => panic!("scatter marks"),
            })
            .map(|fit| {
                (
                    (fit.slope * 1e6).round() / 1e6,
                    (fit.intercept * 1e6).round() / 1e6,
                )
            })
            .collect();
        fits.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(fits, [(1.0, 5.0), (2.0, 1.0)]);

        // Bland–Altman moves the points to (mean, difference) and keeps the
        // limits of agreement in view.
        let agreement = PlotComponents {
            scatter_view: ScatterView::Agreement,
            ..fitted.clone()
        };
        let shape = geometry(&plot, &agreement, &rooms)?;
        for (line, marks) in plot.series.iter().zip(&shape.marks) {
            let (Marks::Points(scatter), SeriesData::Points(raw)) = (marks, &line.data) else {
                panic!("scatter marks");
            };
            let moved = scatter.moved.as_ref().unwrap();
            assert_eq!(moved[0], agreement_point(raw[0]));
            let limits = scatter.agreement.unwrap().limits();
            let extent = shape.extents[plot
                .series
                .iter()
                .position(|l| std::ptr::eq(l, line))
                .unwrap()];
            assert!(extent.1 .0 <= limits.0 && extent.1 .1 >= limits.1);
        }

        // Reference lines widen the range they sit on and are drawn in
        // their colour; a range is shaded.
        let blue = [0, 0, 255];
        let references = PlotReferences {
            lines: vec![
                ReferenceLine {
                    value: "100".into(),
                    label: "Guideline".into(),
                    color: blue,
                    style: LineStyle::Solid,
                    ..ReferenceLine::default()
                },
                ReferenceLine {
                    axis: ReferenceAxis::X,
                    value: "20".into(),
                    to: "22".into(),
                    color: [0, 160, 0],
                    ..ReferenceLine::default()
                },
            ],
        };
        let resolved = references.resolve(PlotType::Scatter, false)?;
        let shape = geometry(&plot, &fitted, &rooms)?;
        let ranges = panel_ranges(
            PlotType::Scatter,
            &shape,
            &rooms,
            &PlotAxes::default(),
            &resolved,
        )?;
        assert!(ranges[0].1 .1 > 100.0, "{ranges:?}");
        let colors = series_colors(&plot, &[], &mut SeriesColors::default())?;
        let draw = |components: &PlotComponents, references: &PlotReferences| {
            render_bitmap(
                &Figure {
                    plot: &plot,
                    legend: &scatter.legend,
                    visual: &scatter.visual,
                    canvas: &scatter.canvas,
                    panel_variables: &[],
                    panel_layout: PanelLayout::default(),
                    colors: &colors,
                    components,
                    axes: &PlotAxes::default(),
                    references,
                    style: &PlotStyle::default(),
                },
                96.0,
            )
        };
        let count = |image: &egui::ColorImage, [r, g, b]: [u8; 3]| {
            image
                .pixels
                .iter()
                .filter(|pixel| **pixel == egui::Color32::from_rgb(r, g, b))
                .count()
        };
        let plain = draw(&PlotComponents::default(), &PlotReferences::default())?;
        let image = draw(&fitted, &references)?;
        assert_eq!(count(&plain, blue), 0);
        assert!(count(&image, blue) > 200, "{}", count(&image, blue));
        // The shaded range: a fifth of green over white.
        assert!(count(&image, [204, 236, 204]) > 1000);
        // The 1:1 line and the fits change the plot; so does Bland–Altman.
        let differing = |a: &egui::ColorImage, b: &egui::ColorImage| {
            a.pixels
                .iter()
                .zip(&b.pixels)
                .filter(|(a, b)| a != b)
                .count()
        };
        let fitted_only = draw(&fitted, &PlotReferences::default())?;
        assert!(differing(&plain, &fitted_only) > 500);
        let agreement_image = draw(&agreement, &PlotReferences::default())?;
        assert!(differing(&fitted_only, &agreement_image) > 500);

        // Vertical lines on a time axis take dates; a bad value says where
        // to change it, and box plots leave vertical lines out.
        let line = settings(PlotType::Line, "timestamp");
        let line_plot = PreparedPlot::new(
            prepare_plot(&workspace, &revision, &table, &line)?,
            line.general.clone(),
            vec![None],
        );
        let line_colors = series_colors(&line_plot, &[], &mut SeriesColors::default())?;
        let at = |value: &str| PlotReferences {
            lines: vec![ReferenceLine {
                axis: ReferenceAxis::X,
                value: value.into(),
                color: blue,
                ..ReferenceLine::default()
            }],
        };
        let draw_line = |references: &PlotReferences| {
            render_bitmap(
                &Figure {
                    plot: &line_plot,
                    legend: &line.legend,
                    visual: &line.visual,
                    canvas: &line.canvas,
                    panel_variables: &[],
                    panel_layout: PanelLayout::default(),
                    colors: &line_colors,
                    components: &PlotComponents::default(),
                    axes: &PlotAxes::default(),
                    references,
                    style: &PlotStyle::default(),
                },
                96.0,
            )
        };
        let image = draw_line(&at("2026-10-01 01:00"))?;
        assert!(count(&image, blue) > 100);
        let error = draw_line(&at("noon")).unwrap_err().to_string();
        assert!(error.contains("Change it under Reference lines"), "{error}");
        assert!(at("2").resolve(PlotType::Box, false)?.is_empty());
        Ok(())
    }

    #[test]
    fn heatmaps_colour_cells_by_a_statistic_with_a_colour_bar() -> Result<()> {
        use sensor_workbench::plot_view::{Colormap, PlotType};
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("logs");
        for (room, offset) in [("Kitchen", 0.0), ("Bedroom", 20.0)] {
            let folder = root.join("House").join(room);
            std::fs::create_dir_all(&folder)?;
            let mut body = String::from("timestamp,pm25,temperature_c\n");
            for minute in 0..240 {
                let temperature = 18.0 + f64::from(minute % 12) / 2.0;
                body.push_str(&format!(
                    "2026-10-01T{:02}:{:02}:00Z,{:.2},{temperature:.1}\n",
                    minute / 60,
                    minute % 60,
                    offset + temperature + f64::from(minute % 5)
                ));
            }
            std::fs::write(folder.join("measure.csv"), body)?;
        }
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(
            &root,
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let table = TableHistory::new(TableLayout::Full).settings()?;
        let pm = "particle-monitor_PM2.5".to_owned();
        let temperature = "particle-monitor_Temperature".to_owned();
        let settings = PlotSettings {
            general: PlotGeneral {
                plot_type: PlotType::Heatmap,
                x: vec![temperature.clone()],
                y: vec![pm.clone()],
                rows: vec!["room".into()],
                marker: Vec::new(),
            },
            ..PlotSettings::default()
        };
        let plot = PreparedPlot::new(
            prepare_plot(&workspace, &revision, &table, &settings)?,
            settings.general.clone(),
            vec![Some("µg/m³".into())],
        );
        let shape = geometry(
            &plot,
            &PlotComponents::default(),
            &heatmap_panels(&plot.series),
        )?;
        // Rows run down from the first; columns are the 12 temperatures.
        assert_eq!(shape.rows, ["Kitchen", "Bedroom"]);
        let XAxis::Categories(columns) = &shape.x_axis else {
            panic!("heatmap columns are categories")
        };
        assert_eq!(columns.len(), 12);
        assert_eq!((columns[0].as_str(), columns[11].as_str()), ("18", "23.5"));
        let Marks::Cells(cells) = &shape.marks[0] else {
            panic!("cells")
        };
        assert_eq!(cells.len(), 24);
        // The kitchen at 18 °C read 18 + (minute % 5) for minutes 0, 12, 24…,
        // whose remainders cycle through 0, 2, 4, 1, 3: a mean of 20.
        let kitchen_coldest = cells
            .iter()
            .find(|(column, row, _)| (*column, *row) == (0, 0))
            .unwrap();
        assert!(
            (kitchen_coldest.2 - 20.0).abs() < 1e-9,
            "{kitchen_coldest:?}"
        );
        let (low, high) = shape.cell_range.unwrap();
        assert!((low - 20.0).abs() < 1e-9 && high > 40.0);
        let counts = PlotComponents {
            cell_statistic: BarStatistic::Count,
            ..PlotComponents::default()
        };
        let counted = geometry(&plot, &counts, &heatmap_panels(&plot.series))?;
        assert_eq!(counted.cell_range, Some((20.0, 20.0)));

        let colors = series_colors(&plot, &[], &mut SeriesColors::default())?;
        let draw = |components: &PlotComponents| {
            render_bitmap(
                &Figure {
                    plot: &plot,
                    legend: &settings.legend,
                    visual: &settings.visual,
                    canvas: &settings.canvas,
                    panel_variables: &[],
                    panel_layout: PanelLayout::default(),
                    colors: &colors,
                    components,
                    axes: &PlotAxes::default(),
                    references: &PlotReferences::default(),
                    style: &PlotStyle::default(),
                },
                96.0,
            )
        };
        let count = |image: &egui::ColorImage, [r, g, b]: [u8; 3]| {
            image
                .pixels
                .iter()
                .filter(|pixel| **pixel == egui::Color32::from_rgb(r, g, b))
                .count()
        };
        let top = Colormap::Viridis.color(1.0);
        let image = draw(&PlotComponents::default())?;
        // The hottest bedroom cell is the top of the scale.
        let hottest = count(&image, top);
        assert!(hottest > 500, "{hottest}");
        // A lower top limit turns more cells to the top colour.
        let capped = PlotComponents {
            color_max: "30".into(),
            ..PlotComponents::default()
        };
        assert!(count(&draw(&capped)?, top) > 4 * hottest);
        // Values are written in the cells where they fit.
        let written = PlotComponents {
            cell_values: true,
            ..PlotComponents::default()
        };
        let with_values = draw(&written)?;
        assert!(
            image
                .pixels
                .iter()
                .zip(&with_values.pixels)
                .filter(|(a, b)| a != b)
                .count()
                > 500
        );
        // Another colour map colours the same cells differently.
        let magma = PlotComponents {
            colormap: Colormap::Magma,
            ..PlotComponents::default()
        };
        assert!(count(&draw(&magma)?, Colormap::Magma.color(1.0)) > 500);
        let inverted = PlotComponents {
            color_min: "40".into(),
            color_max: "30".into(),
            ..PlotComponents::default()
        };
        assert!(draw(&inverted).is_err());

        // Grouped heatmaps draw one panel each.
        let grouped = PlotSettings {
            groups: ["room".to_owned()].into(),
            ..settings.clone()
        };
        let series = prepare_plot(&workspace, &revision, &table, &grouped)?;
        let panels = heatmap_panels(&series);
        assert_eq!(panels.len(), 2);
        assert!(panels.iter().all(|panel| panel.title.is_some()));
        // Each room coloured by two measurements is four panels, each with
        // its own key, so a design names each one.
        let measured = PlotSettings {
            general: PlotGeneral {
                y: vec![pm.clone(), temperature.clone()],
                ..grouped.general.clone()
            },
            ..grouped.clone()
        };
        let plot = PreparedPlot::new(
            prepare_plot(&workspace, &revision, &table, &measured)?,
            measured.general.clone(),
            vec![Some("µg/m³".into()), Some("°C".into())],
        );
        let keys = panel_keys(&plot, &[]);
        assert_eq!(keys.len(), 4);
        for (index, key) in keys.iter().enumerate() {
            assert!(
                keys[index + 1..].iter().all(|other| other != key),
                "{keys:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn isolated_line_values_are_dots_unless_hidden() -> Result<()> {
        use sensor_workbench::plot_view::PlotType;
        let temp = tempfile::tempdir()?;
        let folder = temp.path().join("logs/House/Kitchen");
        std::fs::create_dir_all(&folder)?;
        // One reading a minute, with minute 40 alone between two gaps.
        let mut body = String::from("timestamp,pm25,temperature_c\n");
        for minute in (0..30).chain([40]).chain(50..80) {
            body.push_str(&format!(
                "2026-10-01T{:02}:{:02}:00Z,{},20\n",
                minute / 60,
                minute % 60,
                if minute == 40 { 30.0 } else { 10.0 }
            ));
        }
        std::fs::write(folder.join("measure.csv"), body)?;
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(
            &temp.path().join("logs"),
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let table = TableHistory::new(TableLayout::Full).settings()?;
        let settings = PlotSettings {
            general: PlotGeneral {
                plot_type: PlotType::Line,
                x: vec!["timestamp".into()],
                y: vec!["particle-monitor_PM2.5".into()],
                rows: Vec::new(),
                marker: Vec::new(),
            },
            ..PlotSettings::default()
        };
        let plot = PreparedPlot::new(
            prepare_plot(&workspace, &revision, &table, &settings)?,
            settings.general.clone(),
            vec![None],
        );
        let colors = series_colors(&plot, &[], &mut SeriesColors::default())?;
        let draw = |hide_isolated| {
            render_bitmap(
                &Figure {
                    plot: &plot,
                    legend: &settings.legend,
                    visual: &settings.visual,
                    canvas: &settings.canvas,
                    panel_variables: &[],
                    panel_layout: PanelLayout::default(),
                    colors: &colors,
                    components: &PlotComponents {
                        hide_isolated,
                        ..PlotComponents::default()
                    },
                    axes: &PlotAxes::default(),
                    references: &PlotReferences::default(),
                    style: &PlotStyle::default(),
                },
                96.0,
            )
        };
        let (shown, hidden) = (draw(false)?, draw(true)?);
        // Only the dot differs: the lines and the axis range, which still
        // reaches the isolated value, are the same.
        let differing = shown
            .pixels
            .iter()
            .zip(&hidden.pixels)
            .filter(|(a, b)| a != b)
            .count();
        assert!((10..200).contains(&differing), "{differing}");
        let RGBColor(r, g, b) = colors[0];
        let blue = egui::Color32::from_rgb(r, g, b);
        let count = |image: &egui::ColorImage| image.pixels.iter().filter(|p| **p == blue).count();
        assert!(count(&shown) > count(&hidden));
        Ok(())
    }
}
