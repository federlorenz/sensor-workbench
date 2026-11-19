use crate::dataset::FieldKind;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlotType {
    #[default]
    Line,
    Box,
    Scatter,
    Histogram,
    Bar,
}

impl PlotType {
    pub const ALL: [Self; 5] = [
        Self::Line,
        Self::Box,
        Self::Scatter,
        Self::Histogram,
        Self::Bar,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Line => "Line",
            Self::Box => "Box",
            Self::Scatter => "Scatter",
            Self::Histogram => "Histogram",
            Self::Bar => "Bar",
        }
    }

    pub fn allows_x(self, kind: FieldKind) -> bool {
        match self {
            // Datetimes, or numbers such as calendar parts.
            Self::Line => kind == FieldKind::Timestamp || numerical(kind),
            Self::Scatter => numerical(kind),
            Self::Box | Self::Bar => kind == FieldKind::Text,
            Self::Histogram => false,
        }
    }

    /// Box and bar plots take at most one category column, which may be left
    /// out to draw one box or bar per Y column; histograms take none.
    pub fn x_columns(self) -> std::ops::RangeInclusive<usize> {
        match self {
            Self::Line | Self::Scatter => 1..=usize::MAX,
            Self::Box | Self::Bar => 0..=1,
            Self::Histogram => 0..=0,
        }
    }
}

macro_rules! choice {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $label:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name {
            #[default]
            $($variant),+
        }

        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            pub fn label(self) -> &'static str {
                match self {
                    $(Self::$variant => $label),+
                }
            }
        }
    };
}

choice! {
    /// How several histograms share an axis.
    HistogramLayout { Overlay => "Overlay", Stacked => "Stacked", Step => "Step" }
}

choice! {
    /// What histogram bar heights measure.
    HistogramScale { Count => "Count", Percent => "Percent", Density => "Density" }
}

choice! {
    /// What percentages and densities in a histogram are of.
    HistogramBasis {
        Automatic => "Panel when stacked, else each group",
        Panel => "All readings in the panel",
        Group => "Each group's readings",
    }
}

impl HistogramBasis {
    /// Whether to divide by the panel's readings: Matplotlib normalises
    /// stacked histograms together, and others one by one.
    pub fn whole_panel(self, layout: HistogramLayout) -> bool {
        match self {
            Self::Automatic => layout == HistogramLayout::Stacked,
            Self::Panel => true,
            Self::Group => false,
        }
    }
}

choice! {
    /// The statistic a bar shows for its category.
    BarStatistic {
        Mean => "Mean",
        Median => "Median",
        Sum => "Sum",
        Count => "Count",
        Min => "Minimum",
        Max => "Maximum",
    }
}

choice! {
    /// Error bars on bars that show means.
    ErrorBars {
        None => "None",
        Sd => "Standard deviation",
        Se => "Standard error",
        Ci95 => "95% confidence interval",
    }
}

choice! {
    /// A shaded band around each line, from columns an aggregation adds next
    /// to the line's mean: `_std`, `_se`, or `_ci95_low` and `_ci95_high`.
    ErrorBand {
        None => "None",
        Sd => "± standard deviation",
        Se => "± standard error",
        Ci => "Confidence interval",
    }
}

/// Settings for the marks of each plot type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlotComponents {
    /// Scatter marker radius in reference pixels.
    pub marker_size: u32,
    /// Scatter marker opacity, in percent.
    pub marker_opacity: u32,
    pub bins: u32,
    pub histogram: HistogramLayout,
    pub scale: HistogramScale,
    pub basis: HistogramBasis,
    pub statistic: BarStatistic,
    pub error_bars: ErrorBars,
    pub stacked_bars: bool,
    /// Draw readings beyond the whiskers, which reach 1.5 times the
    /// interquartile range past the box.
    pub outliers: bool,
    pub means: bool,
    /// Shaded band around each line.
    pub band: ErrorBand,
    /// Band opacity, in percent.
    pub band_opacity: u32,
}

impl Default for PlotComponents {
    fn default() -> Self {
        Self {
            marker_size: 3,
            marker_opacity: 80,
            bins: 20,
            histogram: HistogramLayout::default(),
            scale: HistogramScale::default(),
            basis: HistogramBasis::default(),
            statistic: BarStatistic::default(),
            error_bars: ErrorBars::default(),
            stacked_bars: false,
            outliers: true,
            means: false,
            band: ErrorBand::default(),
            band_opacity: 20,
        }
    }
}

impl PlotComponents {
    pub const MARKER_SIZE: std::ops::RangeInclusive<u32> = 1..=20;
    pub const OPACITY: std::ops::RangeInclusive<u32> = 5..=100;
    pub const BINS: std::ops::RangeInclusive<u32> = 1..=500;

    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            Self::MARKER_SIZE.contains(&self.marker_size),
            "Marker size must be between 1 and 20"
        );
        anyhow::ensure!(
            Self::OPACITY.contains(&self.marker_opacity),
            "Marker opacity must be between 5 and 100 percent"
        );
        anyhow::ensure!(
            Self::BINS.contains(&self.bins),
            "Histograms take between 1 and 500 bins"
        );
        anyhow::ensure!(
            Self::OPACITY.contains(&self.band_opacity),
            "Band opacity must be between 5 and 100 percent"
        );
        Ok(())
    }

    /// Error bars apply to unstacked bars of means.
    pub fn shows_error_bars(&self) -> bool {
        self.error_bars != ErrorBars::None
            && self.statistic == BarStatistic::Mean
            && !self.stacked_bars
    }
}

pub fn numerical(kind: FieldKind) -> bool {
    matches!(kind, FieldKind::Number | FieldKind::Record)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LegendPosition {
    Left,
    #[default]
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl LegendPosition {
    pub const ALL: [Self; 8] = [
        Self::Left,
        Self::Right,
        Self::Top,
        Self::Bottom,
        Self::TopLeft,
        Self::TopRight,
        Self::BottomLeft,
        Self::BottomRight,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Left => "Left",
            Self::Right => "Right",
            Self::Top => "Top",
            Self::Bottom => "Bottom",
            Self::TopLeft => "Top-left",
            Self::TopRight => "Top-right",
            Self::BottomLeft => "Bottom-left",
            Self::BottomRight => "Bottom-right",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlotLegend {
    pub show: bool,
    pub position: LegendPosition,
    pub inside: bool,
    pub columns: u32,
}

impl Default for PlotLegend {
    fn default() -> Self {
        Self {
            show: true,
            position: LegendPosition::default(),
            inside: false,
            columns: 1,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlotGeneral {
    pub plot_type: PlotType,
    #[serde(default, deserialize_with = "axis_columns")]
    pub x: Vec<String>,
    #[serde(default, deserialize_with = "axis_columns")]
    pub y: Vec<String>,
}

fn axis_columns<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum SavedAxis {
        Single(String),
        Multiple(Vec<String>),
    }

    let columns = match Option::<SavedAxis>::deserialize(deserializer)? {
        Some(SavedAxis::Single(column)) => vec![column],
        Some(SavedAxis::Multiple(columns)) => columns,
        None => Vec::new(),
    };
    let mut seen = BTreeSet::new();
    Ok(columns
        .into_iter()
        .filter(|name| !name.is_empty() && seen.insert(name.clone()))
        .collect())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlotFont {
    #[default]
    DejaVuSans,
    Ubuntu,
    Hack,
    Helvetica,
    Arial,
}

impl PlotFont {
    pub const ALL: [Self; 5] = [
        Self::DejaVuSans,
        Self::Ubuntu,
        Self::Hack,
        Self::Helvetica,
        Self::Arial,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::DejaVuSans => "DejaVu Sans",
            Self::Ubuntu => "Ubuntu Light",
            Self::Hack => "Hack Regular",
            Self::Helvetica => "Helvetica",
            Self::Arial => "Arial",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlotVisual {
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    pub resize_preview: bool,
    /// Short date labels with the shared date under the end of the axis, as
    /// Matplotlib's concise date formatter draws them. Off, each label names
    /// the whole date and time.
    pub concise_dates: bool,
    /// With concise labels, draw the shared date under the right end of the
    /// axis, as `ConciseDateFormatter`'s `show_offset` does. Ticks and labels
    /// are the same either way.
    pub date_offset: bool,
    pub font: PlotFont,
    pub axis_label_size: u32,
    pub tick_label_size: u32,
    pub legend_size: u32,
}

impl Default for PlotVisual {
    fn default() -> Self {
        Self {
            width: 614,
            height: 461,
            dpi: 100,
            resize_preview: true,
            concise_dates: true,
            date_offset: true,
            font: PlotFont::default(),
            axis_label_size: 13,
            tick_label_size: 13,
            legend_size: 13,
        }
    }
}

impl PlotVisual {
    pub const WIDTH: std::ops::RangeInclusive<u32> = 480..=2400;
    pub const HEIGHT: std::ops::RangeInclusive<u32> = 320..=1600;
    pub const DPI: std::ops::RangeInclusive<u32> = 72..=240;
    pub const TEXT_SIZE: std::ops::RangeInclusive<u32> = 8..=40;
    pub const REFERENCE_DPI: u32 = 96;
    pub const MAX_BITMAP_SIDE: u32 = 4096;

    pub fn scaled(&self, pixels: u32) -> u32 {
        ((u64::from(pixels) * u64::from(self.dpi) + 48) / u64::from(Self::REFERENCE_DPI)) as u32
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            Self::WIDTH.contains(&self.width)
                && Self::HEIGHT.contains(&self.height)
                && Self::DPI.contains(&self.dpi),
            "Canvas width, height, or DPI is out of range"
        );
        anyhow::ensure!(
            self.scaled(self.width).max(self.scaled(self.height)) <= Self::MAX_BITMAP_SIDE,
            "Reduce the canvas size or DPI to fit within 4096 pixels per side"
        );
        anyhow::ensure!(
            [self.axis_label_size, self.tick_label_size, self.legend_size]
                .iter()
                .all(|size| Self::TEXT_SIZE.contains(size)),
            "Text sizes must be between 8 and 40"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlotCanvas {
    pub background: [u8; 3],
    pub major_grid: bool,
    pub minor_grid: bool,
}

impl Default for PlotCanvas {
    fn default() -> Self {
        Self {
            background: [255; 3],
            major_grid: true,
            minor_grid: false,
        }
    }
}

/// Axis titles and limits. Empty text keeps the automatic title or limit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlotAxes {
    pub x_title: String,
    pub y_title: String,
    pub x_min: String,
    pub x_max: String,
    pub y_min: String,
    pub y_max: String,
    /// Panels share the X (or Y) range of all their data, or each fits its own.
    pub share_x: bool,
    pub share_y: bool,
}

impl Default for PlotAxes {
    fn default() -> Self {
        Self {
            x_title: String::new(),
            y_title: String::new(),
            x_min: String::new(),
            x_max: String::new(),
            y_min: String::new(),
            y_max: String::new(),
            share_x: true,
            share_y: true,
        }
    }
}

/// Parse a typed axis limit: a number, or for time axes a date and time on
/// the table's clock, such as `2026-03-01 06:30`. Times become milliseconds.
fn parse_limit(text: &str, time: bool) -> anyhow::Result<Option<f64>> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    if !time {
        return text
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())
            .map(Some)
            .ok_or_else(|| anyhow::anyhow!("'{text}' is not a number"));
    }
    for format in [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(time) = chrono::NaiveDateTime::parse_from_str(text, format) {
            return Ok(Some(time.and_utc().timestamp_millis() as f64));
        }
    }
    chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .map(|date| {
            Some(
                date.and_time(chrono::NaiveTime::MIN)
                    .and_utc()
                    .timestamp_millis() as f64,
            )
        })
        .map_err(|_| anyhow::anyhow!("'{text}' is not a date and time such as 2026-03-01 06:30"))
}

/// Typed limits for one axis, each None where it is automatic.
pub type Limits = (Option<f64>, Option<f64>);

impl PlotAxes {
    /// The X limits for a plot type: times for line plots over datetimes
    /// (`time_x`), numbers for other line plots, scatter plots and
    /// histograms, and none for categories.
    pub fn x_limits(&self, plot_type: PlotType, time_x: bool) -> anyhow::Result<Limits> {
        let time = match plot_type {
            PlotType::Line => time_x,
            PlotType::Scatter | PlotType::Histogram => false,
            PlotType::Box | PlotType::Bar => return Ok((None, None)),
        };
        Self::limits("X", &self.x_min, &self.x_max, time)
    }

    pub fn y_limits(&self) -> anyhow::Result<Limits> {
        Self::limits("Y", &self.y_min, &self.y_max, false)
    }

    fn limits(axis: &str, min: &str, max: &str, time: bool) -> anyhow::Result<Limits> {
        let parse = |text, bound| {
            parse_limit(text, time).map_err(|error| anyhow::anyhow!("{axis} {bound}: {error}"))
        };
        let limits = (parse(min, "minimum")?, parse(max, "maximum")?);
        if let (Some(low), Some(high)) = limits {
            anyhow::ensure!(low < high, "The {axis} minimum must be below the maximum");
        }
        Ok(limits)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlotPanel {
    pub enabled: bool,
    #[serde(alias = "variable", deserialize_with = "axis_columns", default)]
    pub variables: Vec<String>,
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct PlotSettings {
    pub general: PlotGeneral,
    pub groups: BTreeSet<String>,
    pub legend: PlotLegend,
    pub visual: PlotVisual,
    pub canvas: PlotCanvas,
    pub panel: PlotPanel,
    pub components: PlotComponents,
    pub axes: PlotAxes,
}

impl PlotSettings {
    pub fn panel_variables(&self) -> impl Iterator<Item = &String> {
        self.panel
            .variables
            .iter()
            .filter(|field| self.panel.enabled && self.groups.contains(*field))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "section", rename_all = "snake_case")]
pub enum PlotEdit {
    General { settings: PlotGeneral },
    Grouping { columns: BTreeSet<String> },
    Legend { settings: PlotLegend },
    Visual { settings: PlotVisual },
    Canvas { settings: PlotCanvas },
    Panel { settings: PlotPanel },
    Components { settings: PlotComponents },
    Axes { settings: PlotAxes },
}

impl PlotEdit {
    pub fn label(&self) -> &'static str {
        match self {
            Self::General { .. } => "Set plot type and axes",
            Self::Grouping { .. } => "Set plot grouping",
            Self::Legend { .. } => "Set plot legend",
            Self::Visual { .. } => "Set plot appearance",
            Self::Canvas { .. } => "Set plot canvas",
            Self::Panel { .. } => "Set plot panels",
            Self::Components { .. } => "Set plot components",
            Self::Axes { .. } => "Set plot axes",
        }
    }

    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        if let Self::Legend { settings } = self {
            anyhow::ensure!(settings.columns > 0, "Enter at least one legend column");
        }
        if let Self::Visual { settings } = self {
            settings.validate()?;
        }
        if let Self::Components { settings } = self {
            settings.validate()?;
        }
        if let Self::Axes { settings } = self {
            // X limits depend on the plot type and are checked when drawn.
            settings.y_limits()?;
        }
        if let Self::Panel { settings } = self {
            anyhow::ensure!(
                !settings.enabled || settings.variables.iter().any(|field| !field.is_empty()),
                "Select at least one panel variable"
            );
        }
        Ok(())
    }

    pub(crate) fn apply(&self, plot: &mut PlotSettings) {
        match self {
            Self::General { settings } => plot.general.clone_from(settings),
            Self::Grouping { columns } => plot.groups.clone_from(columns),
            Self::Legend { settings } => plot.legend.clone_from(settings),
            Self::Visual { settings } => plot.visual.clone_from(settings),
            Self::Canvas { settings } => plot.canvas.clone_from(settings),
            Self::Panel { settings } => plot.panel.clone_from(settings),
            Self::Components { settings } => plot.components.clone_from(settings),
            Self::Axes { settings } => plot.axes.clone_from(settings),
        }
    }
}
