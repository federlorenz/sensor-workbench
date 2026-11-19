use super::{
    plot_fonts,
    plot_legend::{self, LegendKey, LegendLayout},
    plot_marks::{
        bar_value, bin_edges, category_ticks, error_bar, format_number, histogram, numeric_ticks,
        BoxStats,
    },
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
    line_plot::{LineIdentity, PlotSeries as PreparedSeries, SeriesData},
    plot_view::{
        BarStatistic, HistogramLayout, LegendPosition, PlotCanvas, PlotComponents, PlotGeneral,
        PlotLegend, PlotType, PlotVisual,
    },
    query::display_view_cell,
    records,
};
use std::collections::{BTreeMap, BTreeSet};

const PALETTE: [[u8; 3]; 10] = [
    [31, 119, 180],
    [255, 127, 14],
    [44, 160, 44],
    [214, 39, 40],
    [148, 103, 189],
    [140, 86, 75],
    [227, 119, 194],
    [127, 127, 127],
    [188, 189, 34],
    [23, 190, 207],
];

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

pub(super) struct PreparedPlot {
    general: PlotGeneral,
    series: Vec<PreparedSeries>,
    /// The unit of each Y column, where the schema gives one.
    y_units: Vec<Option<String>>,
}

impl PreparedPlot {
    pub fn new(
        series: Vec<PreparedSeries>,
        general: PlotGeneral,
        y_units: Vec<Option<String>>,
    ) -> Self {
        Self {
            general,
            series,
            y_units,
        }
    }

    /// The Y axis title: the column and its unit, or "Value" with the unit
    /// that several columns share.
    fn y_label(&self) -> String {
        let shared = match self.y_units.as_slice() {
            [first, rest @ ..] if rest.iter().all(|unit| unit == first) => first.as_deref(),
            _ => None,
        };
        let name = match self.general.y.as_slice() {
            [field] => heading(field),
            _ => "Value",
        };
        match shared {
            Some(unit) => format!("{name} ({unit})"),
            None => name.to_owned(),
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

/// One legend entry per colour among the given series, in group order.
fn legend_entries(
    plot: &PreparedPlot,
    colors: &[RGBColor],
    panel_variables: &[String],
    series: impl Iterator<Item = usize>,
) -> Vec<(String, RGBColor)> {
    let mut entries = BTreeMap::new();
    for index in series {
        let identity = plot.series[index].identity.without(panel_variables);
        entries
            .entry(identity)
            .or_insert_with_key(|identity| (identity.label(&plot.general), colors[index]));
    }
    entries.into_values().collect()
}

struct Panel {
    title: Option<String>,
    series: Vec<usize>,
}

fn panels(series: &[PreparedSeries], variables: &[String]) -> Vec<Panel> {
    if variables.is_empty() {
        return vec![Panel {
            title: None,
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
                series,
            }
        })
        .collect()
}

fn draw_line_chunk<DB: DrawingBackend>(
    area: &DrawingArea<DB, Shift>,
    points: &[(i32, i32)],
    color: RGBColor,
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
pub(super) struct Figure<'a> {
    pub plot: &'a PreparedPlot,
    pub legend: &'a PlotLegend,
    pub visual: &'a PlotVisual,
    pub canvas: &'a PlotCanvas,
    pub panel_variables: &'a [String],
    /// A colour for each series, from [`series_colors`].
    pub colors: &'a [RGBColor],
    pub components: &'a PlotComponents,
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
        colors: &colors,
        components: &PlotComponents::default(),
    };
    render_bitmap(&figure, f64::from(visual.dpi))
}

/// Draw the figure into a bitmap at `dpi`, where 96 DPI draws one pixel per
/// reference pixel of the canvas. The figure is drawn at twice the size and
/// averaged down, which smooths lines and text: Plotters' bitmap backend draws
/// lines without anti-aliasing.
pub(super) fn render_bitmap(figure: &Figure<'_>, dpi: f64) -> Result<egui::ColorImage> {
    let scale = dpi / f64::from(PlotVisual::REFERENCE_DPI);
    let side = |pixels: u32| ((f64::from(pixels) * scale).round() as usize).max(1);
    let (width, height) = (side(figure.visual.width), side(figure.visual.height));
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
        draw_figure(&area, figure, scale * factor as f64)?;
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
    figure: &Figure<'_>,
    format: ExportFormat,
    path: &std::path::Path,
) -> Result<()> {
    figure.visual.validate()?;
    match format {
        ExportFormat::Png => {
            let image = render_bitmap(figure, f64::from(figure.visual.dpi))?;
            let [width, height] = image.size;
            let file = std::io::BufWriter::new(
                std::fs::File::create(path)
                    .with_context(|| format!("Could not create {}", path.display()))?,
            );
            let mut encoder = png::Encoder::new(file, width as u32, height as u32);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_depth(png::BitDepth::Eight);
            // Record the DPI so that documents place the image at the canvas size.
            let per_metre = (f64::from(figure.visual.dpi) / 0.0254).round() as u32;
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
            let (width, height) = (figure.visual.width, figure.visual.height);
            let mut svg = String::new();
            {
                let area = SVGBackend::with_string(&mut svg, (width * DETAIL, height * DETAIL))
                    .into_drawing_area();
                draw_figure(&area, figure, f64::from(DETAIL))?;
            }
            let drawn = format!(r#"width="{}" height="{}""#, width * DETAIL, height * DETAIL);
            let svg = svg.replacen(&drawn, &format!(r#"width="{width}" height="{height}""#), 1);
            std::fs::write(path, svg)
                .with_context(|| format!("Could not write {}", path.display()))?;
        }
    }
    Ok(())
}

/// What a series draws beyond its readings, in data units.
enum Marks {
    Lines,
    Points,
    /// A box for each category that has readings.
    Boxes(Vec<(usize, BoxStats)>),
    Bars(Vec<Bar>),
    /// Histogram bars over the shared bin edges, from their bottoms (non-zero
    /// when stacked) to their tops.
    Bins {
        bottoms: Vec<f64>,
        tops: Vec<f64>,
    },
}

struct Bar {
    category: usize,
    bottom: f64,
    top: f64,
    error: Option<f64>,
}

enum XAxis {
    /// Times in milliseconds, ticked as `AutoDateLocator` does.
    Time {
        first: i64,
        last: i64,
    },
    Numeric,
    /// Categories at 0, 1, 2…, named in order.
    Categories(Vec<String>),
}

/// The axes and marks of a figure, shared by all its panels.
struct Geometry {
    x_axis: XAxis,
    /// The X range shown.
    x: (f64, f64),
    /// The extent of the marks along Y, before padding.
    y: (f64, f64),
    /// Bars and histograms rest on zero, so Y is not padded past it.
    zero_based: bool,
    marks: Vec<Marks>,
    /// Each series' offset from its category's centre, and the width it may
    /// use, for side-by-side boxes and bars.
    slots: Vec<(f64, f64)>,
    edges: Vec<f64>,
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

fn geometry(
    plot: &PreparedPlot,
    components: &PlotComponents,
    panels: &[Panel],
) -> Result<Geometry> {
    let series = &plot.series;
    let mut y = (f64::INFINITY, f64::NEG_INFINITY);
    let mut extend = |value: f64| {
        y.0 = y.0.min(value);
        y.1 = y.1.max(value);
    };
    fn values(line: &PreparedSeries) -> &[(Value, Vec<f64>)] {
        match &line.data {
            SeriesData::Values(categories) => categories,
            _ => &[],
        }
    }
    // Categories in order across every series, for box and bar plots.
    let category_values: BTreeSet<&Value> = series
        .iter()
        .flat_map(|line| values(line).iter().map(|(category, _)| category))
        .collect();
    let category_index = |value: &Value| {
        category_values
            .iter()
            .position(|category| *category == value)
            .unwrap_or_default()
    };
    let category_field = plot.general.x.first();
    let category_names: Vec<String> = category_values
        .iter()
        .map(|value| match (category_field, value) {
            (None, _) => String::new(),
            (Some(_), Value::Missing) => "Missing".into(),
            (Some(field), value) => display_view_cell(field, (*value).clone()),
        })
        .collect();
    // Side-by-side slots within each category, among a panel's series.
    let mut slots = vec![(0.0, 0.8); series.len()];
    let stacked = match plot.general.plot_type {
        PlotType::Bar => components.stacked_bars,
        _ => false,
    };
    if matches!(plot.general.plot_type, PlotType::Box | PlotType::Bar) && !stacked {
        for panel in panels {
            let width = 0.8 / panel.series.len() as f64;
            for (position, &index) in panel.series.iter().enumerate() {
                slots[index] = (-0.4 + width * (position as f64 + 0.5), width);
            }
        }
    }
    let mut edges = Vec::new();
    let mut marks: Vec<Marks> = Vec::with_capacity(series.len());
    let (x_axis, x, zero_based) = match plot.general.plot_type {
        PlotType::Line => {
            let mut x = (i64::MAX, i64::MIN);
            for (index, (time, value)) in series
                .iter()
                .flat_map(|line| line.paths())
                .flatten()
                .enumerate()
            {
                if index % 8192 == 0 {
                    records::check_cancelled()?;
                }
                if let Some(value) = value {
                    x = (x.0.min(*time), x.1.max(*time));
                    extend(*value);
                }
            }
            marks.extend(series.iter().map(|_| Marks::Lines));
            let (first, last) = x;
            let shown = if first == last {
                (first.saturating_sub(1000), last.saturating_add(1000))
            } else {
                x
            };
            (
                XAxis::Time { first, last },
                (shown.0 as f64, shown.1 as f64),
                false,
            )
        }
        PlotType::Scatter => {
            let mut x = (f64::INFINITY, f64::NEG_INFINITY);
            for line in series {
                if let SeriesData::Points(points) = &line.data {
                    for (px, py) in points {
                        x = (x.0.min(*px), x.1.max(*px));
                        extend(*py);
                    }
                }
                marks.push(Marks::Points);
            }
            (XAxis::Numeric, padded(x), false)
        }
        PlotType::Histogram => {
            let mut range = (f64::INFINITY, f64::NEG_INFINITY);
            for (_, readings) in series.iter().flat_map(values) {
                for value in readings {
                    range = (range.0.min(*value), range.1.max(*value));
                }
            }
            anyhow::ensure!(range.0.is_finite(), "No data to plot");
            edges = bin_edges(range.0, range.1, components.bins as usize);
            let heights: Vec<Vec<f64>> = series
                .iter()
                .map(|line| {
                    let readings: Vec<f64> = values(line)
                        .iter()
                        .flat_map(|(_, readings)| readings.iter().copied())
                        .collect();
                    histogram(&readings, &edges, components.scale)
                })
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
            extend(0.0);
            for (bottoms, heights) in bottoms.into_iter().zip(heights) {
                let tops: Vec<f64> = bottoms.iter().zip(&heights).map(|(b, h)| b + h).collect();
                tops.iter().copied().for_each(&mut extend);
                marks.push(Marks::Bins { bottoms, tops });
            }
            (
                XAxis::Numeric,
                padded((edges[0], edges[edges.len() - 1])),
                true,
            )
        }
        PlotType::Box => {
            for line in series {
                let mut boxes = Vec::new();
                for (category, readings) in values(line) {
                    if let Some(stats) = BoxStats::new(readings) {
                        extend(stats.low_whisker);
                        extend(stats.high_whisker);
                        if components.outliers {
                            stats.outliers.iter().copied().for_each(&mut extend);
                        }
                        if components.means {
                            extend(stats.mean);
                        }
                        boxes.push((category_index(category), stats));
                    }
                }
                marks.push(Marks::Boxes(boxes));
            }
            let count = category_names.len() as f64;
            (
                XAxis::Categories(category_names),
                (-0.5, count - 0.5),
                false,
            )
        }
        PlotType::Bar => {
            let mut bars: Vec<Vec<Bar>> = series
                .iter()
                .map(|line| {
                    values(line)
                        .iter()
                        .filter_map(|(category, readings)| {
                            let value = bar_value(readings, components.statistic)?;
                            let error = components
                                .shows_error_bars()
                                .then(|| error_bar(readings, components.error_bars))
                                .flatten();
                            Some(Bar {
                                category: category_index(category),
                                bottom: 0.0,
                                top: value,
                                error,
                            })
                        })
                        .collect()
                })
                .collect();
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
            extend(0.0);
            for bars in bars {
                for bar in &bars {
                    extend(bar.top);
                    if let Some(error) = bar.error {
                        extend(bar.top - error);
                        extend(bar.top + error);
                    }
                }
                marks.push(Marks::Bars(bars));
            }
            let count = category_names.len() as f64;
            (XAxis::Categories(category_names), (-0.5, count - 0.5), true)
        }
    };
    anyhow::ensure!(y.0.is_finite() && x.0.is_finite(), "No data to plot");
    Ok(Geometry {
        x_axis,
        x,
        y,
        zero_based,
        marks,
        slots,
        edges,
    })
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
fn draw_error_bar<DB: DrawingBackend>(
    area: &DrawingArea<DB, Shift>,
    [from, to]: [(i32, i32); 2],
    cap: i32,
    style: ShapeStyle,
) -> Result<()> {
    let draw_error = |error| anyhow!("{error}");
    area.draw(&PathElement::new([from, to], style))
        .map_err(draw_error)?;
    if cap > 0 {
        for (x, y) in [from, to] {
            area.draw(&PathElement::new([(x - cap, y), (x + cap, y)], style))
                .map_err(draw_error)?;
        }
    }
    Ok(())
}

/// Draw the figure on any Plotters backend, with `pixel_scale` backend pixels
/// per reference pixel of the canvas.
fn draw_figure<DB: DrawingBackend>(
    area: &DrawingArea<DB, Shift>,
    figure: &Figure<'_>,
    pixel_scale: f64,
) -> Result<()> {
    let Figure {
        plot,
        legend: settings,
        visual,
        canvas,
        panel_variables,
        colors,
        components,
    } = *figure;
    let [r, g, b] = canvas.background;
    let background = RGBColor(r, g, b);
    let luminance = 299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b);
    let foreground = if luminance < 128_000 { WHITE } else { BLACK };
    let series = &plot.series;
    let panels = panels(series, panel_variables);
    let family = plot_fonts::render_family(visual.font)?;
    let px = |pixels: u32| (f64::from(pixels) * pixel_scale).round() as i32;
    let (width, height) = area.dim_in_pixel();
    let (width, height) = (width as i32, height as i32);
    let gap = px(10);
    let stroke = px(2).max(1) as u32;
    let hairline = px(1).max(1) as u32;
    let geometry = geometry(plot, components, &panels)?;
    let (x_min, x_max) = geometry.x;
    let (y_min, y_max) = geometry.y;
    let magnitude = y_min.abs().max(y_max.abs());
    anyhow::ensure!(magnitude.is_finite(), "No data to plot");
    // Keep tick generation in range for extreme magnitudes.
    let scale = if magnitude != 0.0 && !(1.0e-250..1.0e280).contains(&magnitude) {
        magnitude
    } else {
        1.0
    };
    let (low, high) = (y_min / scale, y_max / scale);
    let padding = if low == high {
        (low.abs() * 0.05).max(0.01)
    } else {
        (high - low) * 0.04
    };
    let plot_type = plot.general.plot_type;
    let single = |fields: &[String], several: &str| match fields {
        [field] => heading(field).to_owned(),
        _ => several.to_owned(),
    };
    let x_label = match plot_type {
        PlotType::Line => single(&plot.general.x, "Datetime"),
        PlotType::Scatter => single(&plot.general.x, "Value"),
        PlotType::Box | PlotType::Bar => single(&plot.general.x, ""),
        // A histogram's X axis holds the readings.
        PlotType::Histogram => plot.y_label(),
    };
    let y_label = match plot_type {
        PlotType::Histogram => components.scale.label().to_owned(),
        PlotType::Bar if components.statistic == BarStatistic::Count => "Count".to_owned(),
        PlotType::Bar => format!("{} {}", components.statistic.label(), plot.y_label()),
        _ => plot.y_label(),
    };
    let legend_key = match plot_type {
        PlotType::Line => LegendKey::Line,
        PlotType::Scatter => LegendKey::Marker,
        PlotType::Box | PlotType::Bar | PlotType::Histogram => LegendKey::Patch,
    };

    // Axis layout, measured from the text it holds. Plotters puts tick labels
    // two tick lengths from the axis; below the X tick labels comes the shared
    // date when it is shown, then the axis title, each a small gap apart.
    let tick_font = (family, px(visual.tick_label_size)).into_font();
    let title_font = (family, px(visual.axis_label_size)).into_font();
    let text_size = |font: &FontDesc, text: &str| {
        font.box_size(text)
            .map(|(width, height)| (width as i32, height as i32))
            .map_err(|error| anyhow!("Could not measure axis text. {error:?}"))
    };
    let tick_mark = px(5);
    let label_distance = 2 * tick_mark;
    let title_gap = px(6);
    let row_gap = px(3);
    let tick_height = text_size(&tick_font, "0123456789:-")?.1;
    let format_y = |value: f64| format_number(value * scale);
    // Bars and histograms start at zero, as Matplotlib's sticky edges keep them.
    let y_range = {
        let lower = if geometry.zero_based && low >= 0.0 {
            low
        } else {
            low - padding
        };
        let upper = if geometry.zero_based && high <= 0.0 {
            high
        } else {
            high + padding
        };
        lower..upper
    };
    let y_ticks = 6;
    let widest_y_label = RangedCoordf64::from(y_range.clone())
        .key_points(y_ticks)
        .into_iter()
        .map(|value| text_size(&tick_font, &format_y(value)).map(|(width, _)| width))
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .max()
        .unwrap_or(0);
    let x_title_height = if x_label.is_empty() {
        0
    } else {
        text_size(&title_font, &x_label)?.1
    };
    let y_title_height = text_size(&title_font, &y_label)?.1;
    // Where the X title starts below the axis, with or without the shared date.
    let x_title_top = |offset_row: bool| {
        label_distance
            + tick_height
            + if offset_row { row_gap + tick_height } else { 0 }
            + title_gap
    };
    let x_area_for = |offset_row: bool| x_title_top(offset_row) + x_title_height + px(2);
    let x_area = x_area_for(visual.concise_dates && visual.date_offset);
    let y_area = label_distance + widest_y_label + title_gap + y_title_height + px(2);
    let all_entries = legend_entries(plot, colors, panel_variables, 0..series.len());
    let font = (family, px(visual.legend_size)).into_font();
    use LegendPosition::*;
    let side = matches!(settings.position, Left | Right);
    let legend = if settings.inside {
        None
    } else {
        let bounds = if side {
            ((width / 3).min(width - y_area - px(90)), height - 2 * gap)
        } else {
            (width - 2 * gap, height / 3)
        };
        LegendLayout::new(
            all_entries.iter().map(|(label, _)| label.clone()),
            settings,
            &font,
            bounds,
            (pixel_scale, visual.legend_size),
            !panel_variables.is_empty(),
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
    let count = panels.len();
    let title_space = if !panel_variables.is_empty() {
        px(visual.axis_label_size + 10)
    } else {
        0
    };
    let min_width = y_area + px(90);
    let min_height = x_area + title_space + px(80);
    let columns = if count == 1 {
        1
    } else {
        (1..=count.min((chart_size.0 / min_width).max(0) as usize))
            .filter(|columns| chart_size.1 / count.div_ceil(*columns) as i32 >= min_height)
            .min_by_key(|columns| {
                let rows = count.div_ceil(*columns) as i32;
                (chart_size.0 / *columns as i32 - chart_size.1 / rows).abs()
            })
            .ok_or_else(|| {
                anyhow!("Increase the canvas width or height to fit all {count} panels")
            })?
    };
    let rows = count.div_ceil(columns);
    {
        let draw_error = |error| anyhow!("{error}");
        area.fill(&background).map_err(draw_error)?;
        let cell_width = chart_size.0 / columns as i32;
        let cell_height = chart_size.1 / rows as i32;
        for (index, panel) in panels.iter().enumerate() {
            records::check_cancelled()?;
            let offset = (
                chart_offset.0 + (index % columns) as i32 * cell_width,
                chart_offset.1 + (index / columns) as i32 * cell_height,
            );
            let mut chart_area = area.clone().shrink(offset, (cell_width, cell_height));
            // A panel title is drawn once the plotting box is known, so that it
            // can be centred on the box rather than on the whole cell, which
            // includes the Y-axis labels. Here its row is reserved.
            let mut title_row = None;
            if let Some(title) = &panel.title {
                let size = px(visual.axis_label_size);
                let title_font = (family, size).into_font();
                let (title_width, _) = title_font
                    .box_size(title)
                    .map_err(|error| anyhow!("Could not measure panel title. {error:?}"))?;
                let available = (cell_width - 2 * gap).max(1);
                let scale = (f64::from(available) / f64::from(title_width.max(1))).min(1.0);
                let font = (family, f64::from(size) * scale).into_font();
                let (width, height) = font
                    .box_size(title)
                    .map_err(|error| anyhow!("Could not measure panel title. {error:?}"))?;
                let padding = (height as i32 / 2).min(px(5));
                // Leave a gap above the title, as below it.
                let top = px(8) + padding;
                chart_area = chart_area.margin(top + height as i32 + padding, 0, 0, 0);
                title_row = Some((title, font, width as i32, offset.1 + top));
            }
            let chart_builder = |x_axis, x_area| {
                ChartBuilder::on(&chart_area)
                    .margin_top(px(18))
                    .margin_right(px(18))
                    .margin_left(px(6))
                    .margin_bottom(px(6))
                    .x_label_area_size(x_area)
                    .y_label_area_size(y_area)
                    .build_cartesian_2d(x_axis, y_range.clone())
                    .map_err(draw_error)
            };
            // Measure the plotting width first, then choose the ticks.
            let given = |major: Vec<f64>, minor: Vec<f64>| GivenTicks {
                range: (x_min..x_max).into(),
                major,
                minor,
            };
            let (x_pixels, _) = chart_builder(given(Vec::new(), Vec::new()), x_area)?
                .plotting_area()
                .get_pixel_range();
            let axis_width = x_pixels.end - x_pixels.start;
            let label_width = |label: &String| {
                tick_font
                    .box_size(label)
                    .map_or(i32::MAX / 64, |(width, _)| width as i32)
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
            let (x_ticks_at, x_minor, x_tick_labels, shared_offset) = match &geometry.x_axis {
                XAxis::Time { first, last } => {
                    let choose = if visual.concise_dates {
                        TimeAxis::new
                    } else {
                        TimeAxis::full
                    };
                    let axis = choose(*first, *last, |ticks: &[i64], labels: &[String]| {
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
                XAxis::Numeric => {
                    let (ticks, minor, labels) = numeric_ticks(x_min, x_max, fits);
                    (ticks, minor, labels, None)
                }
                XAxis::Categories(names) => {
                    let (ticks, labels) = category_ticks(names, fits);
                    (ticks, Vec::new(), labels, None)
                }
            };
            let categorical = matches!(geometry.x_axis, XAxis::Categories(_));
            let x_ticks = x_ticks_at.len().max(1);
            // The X label area holds a row for the shared date only when
            // there is one to show.
            let shared_date = shared_offset.as_ref().filter(|_| visual.date_offset);
            let mut chart = chart_builder(
                given(x_ticks_at.clone(), x_minor),
                x_area_for(shared_date.is_some()),
            )?;
            let (x_pixels, y_pixels) = chart.plotting_area().get_pixel_range();
            if let Some((title, font, width, top)) = title_row {
                // Centred on the plotting box, but kept inside the cell when the
                // title is wider than the box.
                let half = width / 2;
                let low = offset.0 + gap + half;
                let high = (offset.0 + cell_width - gap - half).max(low);
                let centre = ((x_pixels.start + x_pixels.end) / 2).clamp(low, high);
                let style = TextStyle::from(font)
                    .color(&foreground)
                    .pos(Pos::new(HPos::Center, VPos::Top));
                area.draw_text(title, &style, (centre, top))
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
            let mut major_positions = BTreeSet::new();
            if canvas.major_grid || canvas.minor_grid {
                coords.draw_mesh(BoldPoints(y_ticks), BoldPoints(x_ticks), |line| {
                    let (key, start, end) = endpoints(line);
                    major_positions.insert(key);
                    // Categories get no vertical gridlines, which would run
                    // through their boxes and bars.
                    if canvas.major_grid && !(categorical && key.0) {
                        area.draw(&PathElement::new(
                            [start, end],
                            foreground.mix(0.20).stroke_width(hairline),
                        ))
                        .map_err(draw_error)?;
                    }
                    Ok::<_, anyhow::Error>(())
                })?;
            }
            if canvas.minor_grid {
                coords.draw_mesh(
                    LightPoints::new(y_ticks, y_ticks * 4),
                    LightPoints::new(x_ticks, x_ticks * 4),
                    |line| {
                        let (key, start, end) = endpoints(line);
                        if !major_positions.contains(&key) {
                            area.draw(&PathElement::new(
                                [start, end],
                                foreground.mix(0.10).stroke_width(hairline),
                            ))
                            .map_err(draw_error)?;
                        }
                        Ok::<_, anyhow::Error>(())
                    },
                )?;
            }
            // Plotters draws the left and bottom axes just outside the plotting
            // area. Close the frame with the top and right edges on the same
            // lines, so all four sides have one width.
            area.draw(&PathElement::new(
                [
                    (x_pixels.start - 1, y_pixels.start - 1),
                    (x_pixels.end, y_pixels.start - 1),
                    (x_pixels.end, y_pixels.end),
                ],
                foreground.stroke_width(hairline),
            ))
            .map_err(draw_error)?;
            chart
                .configure_mesh()
                .x_labels(x_ticks)
                .y_labels(y_ticks)
                .label_style(tick_font.color(&foreground))
                .disable_mesh()
                // Plotters sizes tick marks in backend pixels; scale them with
                // the rest of the figure so they keep their length at any DPI.
                .set_all_tick_mark_size(tick_mark)
                .axis_style(foreground.stroke_width(hairline))
                .x_label_formatter(&|value| {
                    x_ticks_at
                        .iter()
                        .position(|tick| tick == value)
                        .map_or_else(String::new, |index| x_tick_labels[index].clone())
                })
                .y_label_formatter(&|value| format_y(*value))
                .draw()
                .map_err(draw_error)?;
            if let Some(shared_date) = shared_date {
                // The shared date, under the right end of the tick labels.
                let style = TextStyle::from(tick_font.clone())
                    .color(&foreground)
                    .pos(Pos::new(HPos::Right, VPos::Top));
                let top = y_pixels.end + label_distance + tick_height + row_gap;
                area.draw_text(shared_date, &style, (x_pixels.end, top))
                    .map_err(draw_error)?;
            }
            // Axis titles sit just beyond the tick labels, centred on the box.
            let x_title = TextStyle::from(title_font.clone())
                .color(&foreground)
                .pos(Pos::new(HPos::Center, VPos::Top));
            if !x_label.is_empty() {
                area.draw_text(
                    &x_label,
                    &x_title,
                    (
                        (x_pixels.start + x_pixels.end) / 2,
                        y_pixels.end + x_title_top(shared_date.is_some()),
                    ),
                )
                .map_err(draw_error)?;
            }
            let y_title = TextStyle::from(title_font.clone().transform(FontTransform::Rotate270))
                .color(&foreground)
                .pos(Pos::new(HPos::Center, VPos::Center));
            area.draw_text(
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
            let to_pixel = |x: f64, y: f64| chart.plotting_area().map_coordinate(&(x, y / scale));
            for &index in &panel.series {
                let line = &series[index];
                let color = colors[index];
                records::check_cancelled()?;
                let (offset, slot) = geometry.slots[index];
                match &geometry.marks[index] {
                    Marks::Lines => {
                        for path in line.paths() {
                            // Split at missing readings as well as between source identifiers.
                            for segment in path.split(|point| point.1.is_none()) {
                                if let [(x, Some(y))] = segment {
                                    area.draw(&Circle::new(
                                        to_pixel(*x as f64, *y),
                                        px(3),
                                        color.filled(),
                                    ))
                                    .map_err(draw_error)?;
                                } else if !segment.is_empty() {
                                    // Draw contiguous chunks with one shared endpoint so cancellation
                                    // can interrupt large paths without introducing visible breaks.
                                    for start in (0..segment.len() - 1).step_by(8192) {
                                        records::check_cancelled()?;
                                        let mut points: Vec<_> = segment
                                            [start..(start + 8193).min(segment.len())]
                                            .iter()
                                            .filter_map(|(x, y)| {
                                                y.map(|y| {
                                                    chart
                                                        .plotting_area()
                                                        .map_coordinate(&(*x as f64, y / scale))
                                                })
                                            })
                                            .collect();
                                        points.dedup();
                                        draw_line_chunk(
                                            area,
                                            &thin_to_columns(&points),
                                            color,
                                            stroke,
                                        )?;
                                    }
                                }
                            }
                        }
                    }
                    Marks::Points => {
                        // One marker per screen position: denser readings would
                        // only paint over it.
                        let radius = px(components.marker_size).max(1);
                        let style = color
                            .mix(f64::from(components.marker_opacity) / 100.0)
                            .filled();
                        let mut drawn = std::collections::HashSet::new();
                        if let SeriesData::Points(points) = &line.data {
                            for (count, (x, y)) in points.iter().enumerate() {
                                if count % 8192 == 0 {
                                    records::check_cancelled()?;
                                }
                                let point = to_pixel(*x, *y);
                                if drawn.insert(point) {
                                    area.draw(&Circle::new(point, radius, style))
                                        .map_err(draw_error)?;
                                }
                            }
                        }
                    }
                    Marks::Bins { bottoms, tops } => {
                        let layout = components.histogram;
                        // Overlaid histograms show through each other.
                        let fill = if layout == HistogramLayout::Overlay && panel.series.len() > 1 {
                            color.mix(0.5).filled()
                        } else {
                            color.filled()
                        };
                        let mut outline = Vec::new();
                        for ((edge, bottom), top) in
                            geometry.edges.windows(2).zip(bottoms).zip(tops)
                        {
                            if layout == HistogramLayout::Step {
                                outline.push(to_pixel(edge[0], *top));
                                outline.push(to_pixel(edge[1], *top));
                            } else if top > bottom {
                                area.draw(&Rectangle::new(
                                    [to_pixel(edge[0], *top), to_pixel(edge[1], *bottom)],
                                    fill,
                                ))
                                .map_err(draw_error)?;
                            }
                        }
                        if layout == HistogramLayout::Step {
                            let (first, last) =
                                (geometry.edges[0], geometry.edges[geometry.edges.len() - 1]);
                            outline.insert(0, to_pixel(first, 0.0));
                            outline.push(to_pixel(last, 0.0));
                            area.draw(&PathElement::new(outline, color.stroke_width(stroke)))
                                .map_err(draw_error)?;
                        }
                    }
                    Marks::Bars(bars) => {
                        let half = slot / 2.0;
                        for bar in bars {
                            let centre = bar.category as f64 + offset;
                            area.draw(&Rectangle::new(
                                [
                                    to_pixel(centre - half, bar.top),
                                    to_pixel(centre + half, bar.bottom),
                                ],
                                color.filled(),
                            ))
                            .map_err(draw_error)?;
                            if let Some(error) = bar.error {
                                draw_error_bar(
                                    area,
                                    [
                                        to_pixel(centre, bar.top - error),
                                        to_pixel(centre, bar.top + error),
                                    ],
                                    px(4),
                                    foreground.stroke_width(hairline),
                                )?;
                            }
                        }
                    }
                    Marks::Boxes(boxes) => {
                        // Boxes take most of their slot, leaving a gap between
                        // neighbours.
                        let half = slot * 0.4;
                        let edge = foreground.stroke_width(hairline);
                        for (category, stats) in boxes {
                            let centre = *category as f64 + offset;
                            let corners = [
                                to_pixel(centre - half, stats.q3),
                                to_pixel(centre + half, stats.q1),
                            ];
                            area.draw(&Rectangle::new(corners, color.mix(0.8).filled()))
                                .map_err(draw_error)?;
                            area.draw(&Rectangle::new(corners, edge))
                                .map_err(draw_error)?;
                            let cap = (to_pixel(centre + half / 2.0, 0.0).0
                                - to_pixel(centre, 0.0).0)
                                .max(1);
                            for (from, to) in [
                                (stats.q3, stats.high_whisker),
                                (stats.q1, stats.low_whisker),
                            ] {
                                draw_error_bar(
                                    area,
                                    [to_pixel(centre, from), to_pixel(centre, to)],
                                    0,
                                    edge,
                                )?;
                                let end = to_pixel(centre, to);
                                area.draw(&PathElement::new(
                                    [(end.0 - cap, end.1), (end.0 + cap, end.1)],
                                    edge,
                                ))
                                .map_err(draw_error)?;
                            }
                            area.draw(&PathElement::new(
                                [
                                    to_pixel(centre - half, stats.median),
                                    to_pixel(centre + half, stats.median),
                                ],
                                foreground.stroke_width(stroke),
                            ))
                            .map_err(draw_error)?;
                            if components.outliers {
                                for value in &stats.outliers {
                                    area.draw(&Circle::new(to_pixel(centre, *value), px(3), edge))
                                        .map_err(draw_error)?;
                                }
                            }
                            if components.means {
                                let point = to_pixel(centre, stats.mean);
                                area.draw(&Circle::new(point, px(3), background.filled()))
                                    .map_err(draw_error)?;
                                area.draw(&Circle::new(point, px(3), edge))
                                    .map_err(draw_error)?;
                            }
                        }
                    }
                }
            }
            if settings.inside {
                // Half an em in from the frame, as Matplotlib's borderaxespad.
                let inset = px(visual.legend_size / 2);
                let rectangle = (
                    x_pixels.start + inset,
                    y_pixels.start + inset,
                    x_pixels.end - x_pixels.start - 2 * inset,
                    y_pixels.end - y_pixels.start - 2 * inset,
                );
                let entries =
                    legend_entries(plot, colors, panel_variables, panel.series.iter().copied());
                if let Some(legend) = LegendLayout::new(
                    entries.iter().map(|(label, _)| label.clone()),
                    settings,
                    &font,
                    (rectangle.2, rectangle.3),
                    (pixel_scale, visual.legend_size),
                    !panel_variables.is_empty(),
                )? {
                    let position = plot_legend::align(settings.position, rectangle, legend.size());
                    legend.draw(
                        area,
                        position,
                        &font,
                        (background, foreground),
                        entries.iter().map(|(_, color)| *color),
                        legend_key,
                    )?;
                }
            }
        }
        if let (Some(legend), Some(rectangle)) = (&legend, reserved) {
            let position = plot_legend::align(settings.position, rectangle, legend.size());
            legend.draw(
                area,
                position,
                &font,
                (background, foreground),
                all_entries.iter().map(|(_, color)| *color),
                legend_key,
            )?;
        }
        area.present()
            .map_err(draw_error)
            .context("Could not draw the line plot")?;
    }
    Ok(())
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
            draw_line_chunk(&area, &[(40, 75), (40, 25), (41, 75), (43, 26)], RED, 2)?;
        }
        assert!(pixels
            .chunks_exact(3)
            .enumerate()
            .any(|(i, color)| i / 80 == 50 && color == [255, 0, 0]));
        assert!(pixels
            .chunks_exact(3)
            .enumerate()
            .all(|(i, color)| (23..=77).contains(&(i / 80)) || color == [255, 255, 255]));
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
            legend_entries(&faceted, &faceted_colors, &by_room, 0..2)
                .into_iter()
                .map(|(label, _)| label)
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
                    draw_line_chunk(&area, points, BLUE, stroke)?;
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
        assert_eq!(
            legend_entries(&faceted, &paneled, &by_room, 0..2),
            [("House".to_owned(), paneled[0])]
        );

        let figure = Figure {
            plot: &plot,
            legend: &settings.legend,
            visual: &settings.visual,
            canvas: &settings.canvas,
            panel_variables: &[],
            colors: &colors,
            components: &PlotComponents::default(),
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
                colors: &colors,
                components: &components,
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
        assert!(shape.zero_based && shape.y.0 == 0.0);
        Ok(())
    }
}
