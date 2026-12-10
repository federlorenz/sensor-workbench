pub use crate::colormap::Colormap;
use crate::dataset::FieldKind;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum PlotType {
    #[default]
    Line,
    Box,
    Scatter,
    Histogram,
    Bar,
    Heatmap,
    /// One line for each pair, such as a household, across the values of a
    /// condition column, such as baseline and follow-up.
    Paired,
    /// Readings around events, such as cooking starting: each event's trace
    /// over time from its start, and their mean.
    Events,
    /// Readings at their longitude (X) and latitude (Y), at true map
    /// proportions: as points, as each source's track, or as a grid.
    Map,
}

impl PlotType {
    pub const ALL: [Self; 9] = [
        Self::Line,
        Self::Box,
        Self::Scatter,
        Self::Histogram,
        Self::Bar,
        Self::Heatmap,
        Self::Paired,
        Self::Events,
        Self::Map,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Line => "Line",
            Self::Box => "Box",
            Self::Scatter => "Scatter",
            Self::Histogram => "Histogram",
            Self::Bar => "Bar",
            Self::Heatmap => "Heatmap",
            Self::Paired => "Paired",
            Self::Events => "Events",
            Self::Map => "Map",
        }
    }

    pub fn allows_x(self, kind: FieldKind) -> bool {
        match self {
            // Datetimes, or numbers such as calendar parts.
            Self::Line => kind == FieldKind::Timestamp || numerical(kind),
            Self::Scatter | Self::Map => numerical(kind),
            Self::Box | Self::Bar => kind == FieldKind::Text,
            Self::Histogram => false,
            Self::Heatmap | Self::Paired => heatmap_axis(kind),
            // Events are found along time.
            Self::Events => kind == FieldKind::Timestamp,
        }
    }

    /// Whether X takes categories, which show in full without limits.
    pub fn categorical_x(self) -> bool {
        matches!(self, Self::Box | Self::Bar | Self::Heatmap | Self::Paired)
    }

    /// Box and bar plots take any number of category columns, with one box
    /// or bar per combination of their values; they may be left out to draw
    /// one box or bar per Y column. Histograms take none.
    pub fn x_columns(self) -> std::ops::RangeInclusive<usize> {
        match self {
            Self::Line | Self::Scatter => 1..=usize::MAX,
            Self::Box | Self::Bar => 0..=usize::MAX,
            Self::Heatmap | Self::Paired | Self::Events | Self::Map => 1..=1,
            Self::Histogram => 0..=0,
        }
    }
}

/// Heatmap rows and columns are the distinct values of a text, number or
/// datetime column, such as a site, an hour of day or a day.
pub fn heatmap_axis(kind: FieldKind) -> bool {
    matches!(
        kind,
        FieldKind::Text
            | FieldKind::Number
            | FieldKind::Record
            | FieldKind::Timestamp
            | FieldKind::Duration
    )
}

macro_rules! choice {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $label:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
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
    /// How a map shows its readings.
    MapMarks { Points => "Points", Tracks => "Tracks", Grid => "Grid" }
}

choice! {
    /// How several histograms share an axis.
    HistogramLayout { Overlay => "Overlay", Stacked => "Stacked", Step => "Step" }
}

choice! {
    /// What a histogram shows of each group's readings.
    HistogramView {
        Bins => "Histogram",
        Exceedance => "Exceedance curve",
        Ecdf => "Cumulative distribution (ECDF)",
    }
}

impl HistogramView {
    /// Whether this view draws each group as a curve rather than bins.
    pub fn is_curve(self) -> bool {
        matches!(self, Self::Exceedance | Self::Ecdf)
    }
}

choice! {
    /// What starts an event in an events plot.
    EventSource {
        Level => "Rise above a level",
        Marker => "Marker column changes",
    }
}

/// How an events plot finds its events and draws the readings around them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct EventSettings {
    pub source: EventSource,
    /// The level a reading rises above to start an event; empty until set.
    pub level: String,
    /// How long readings stay at or below the level before a rise counts
    /// as a new event, in minutes.
    pub gap_minutes: u32,
    /// The marker value that starts an event; empty for any change to a
    /// value that is set (not missing, empty, zero or false).
    pub marker_value: String,
    /// The window drawn around each event's start, in minutes.
    pub before_minutes: u32,
    pub after_minutes: u32,
    /// Draw each event's own trace, faint, under the summary.
    pub traces: bool,
    /// The line through the events at each moment: mean, median or none.
    pub summary: PairSummary,
    /// The band around a mean line: standard deviation, standard error or
    /// 95% confidence interval; a median line takes the interquartile range.
    pub band: ErrorBand,
}

impl Default for EventSettings {
    fn default() -> Self {
        Self {
            source: EventSource::default(),
            level: String::new(),
            gap_minutes: 60,
            marker_value: String::new(),
            before_minutes: 30,
            after_minutes: 120,
            traces: true,
            summary: PairSummary::default(),
            band: ErrorBand::Ci,
        }
    }
}

impl EventSettings {
    /// The longest window or gap, a week, in minutes.
    pub const MINUTES: std::ops::RangeInclusive<u32> = 0..=10_080;

    /// The typed level, or None while it is empty.
    pub fn level(&self) -> anyhow::Result<Option<f64>> {
        let text = self.level.trim();
        if text.is_empty() {
            return Ok(None);
        }
        let level: f64 = text
            .parse()
            .map_err(|_| anyhow::anyhow!("The event level '{text}' is not a number"))?;
        anyhow::ensure!(level.is_finite(), "The event level must be a finite number");
        Ok(Some(level))
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        for (name, minutes) in [
            ("gap", self.gap_minutes),
            ("window before", self.before_minutes),
            ("window after", self.after_minutes),
        ] {
            anyhow::ensure!(
                Self::MINUTES.contains(&minutes),
                "The event {name} must be at most a week (10080 minutes)"
            );
        }
        anyhow::ensure!(
            self.before_minutes + self.after_minutes > 0,
            "The event window must span some time before or after each start"
        );
        self.level()?;
        Ok(())
    }
}

fn is_default_events(events: &EventSettings) -> bool {
    *events == EventSettings::default()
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
    /// How a bar plot shows each category's statistic.
    BarStyle {
        Bars => "Bars",
        Points => "Points",
    }
}

choice! {
    /// The order of a bar plot's categories.
    BarOrder {
        Categories => "Category order",
        Rising => "By value, rising",
        Falling => "By value, falling",
    }
}

choice! {
    /// The bold line over a paired plot's pairs, through their mean or
    /// median at each condition.
    PairSummary {
        Mean => "Mean",
        Median => "Median",
        None => "None",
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
    /// to the line's statistic: around a mean, `_std`, `_se`, or `_ci95_low`
    /// and `_ci95_high`; around a median, `_q1` and `_q3`.
    ErrorBand {
        None => "None",
        Sd => "± standard deviation",
        Se => "± standard error",
        Ci => "Confidence interval",
        Iqr => "Interquartile range",
    }
}

choice! {
    /// A straight line fitted to each group's scatter points.
    ScatterFit {
        None => "None",
        Linear => "Least squares",
        Origin => "Least squares through zero",
    }
}

choice! {
    /// What a scatter plot's axes show.
    ScatterView {
        Values => "Y against X",
        Agreement => "Bland–Altman: Y − X against their mean",
    }
}

fn is_default_choice<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

fn is_bins(view: &HistogramView) -> bool {
    *view == HistogramView::Bins
}

/// Settings for the marks of each plot type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct PlotComponents {
    /// Scatter marker radius in reference pixels.
    pub marker_size: u32,
    /// Scatter marker opacity, in percent.
    pub marker_opacity: u32,
    /// How many bins a histogram has.
    pub bins: u32,
    /// Bins, or for each group the share of readings above each value.
    #[serde(skip_serializing_if = "is_bins")]
    pub histogram_view: HistogramView,
    pub histogram: HistogramLayout,
    pub scale: HistogramScale,
    pub basis: HistogramBasis,
    pub statistic: BarStatistic,
    pub error_bars: ErrorBars,
    /// Stack a bar plot's groups rather than set them side by side.
    pub stacked_bars: bool,
    /// Bars, or a point with its error bar for each category.
    #[serde(skip_serializing_if = "is_default_choice")]
    pub bar_style: BarStyle,
    /// Categories down the Y axis, with values along X: the bar plot on its
    /// side. Value limits, the value axis's log scale and reference lines
    /// at values turn with it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub horizontal: bool,
    #[serde(skip_serializing_if = "is_default_choice")]
    pub bar_order: BarOrder,
    /// A paired plot's summary line across its pairs.
    #[serde(skip_serializing_if = "is_default_choice")]
    pub pair_summary: PairSummary,
    /// How an events plot finds its events and draws them.
    #[serde(skip_serializing_if = "is_default_events")]
    pub events: EventSettings,
    /// Draw readings beyond the whiskers, which reach 1.5 times the
    /// interquartile range past the box.
    pub outliers: bool,
    /// Mark each box's mean.
    pub means: bool,
    /// Draw each box as a violin: the shape of its readings' distribution,
    /// a kernel density estimate, around a slim box.
    pub violin: bool,
    /// Shaded band around each line.
    pub band: ErrorBand,
    /// Band opacity, in percent.
    pub band_opacity: u32,
    /// Leave out line values with no neighbour within the expected interval,
    /// as Matplotlib's plain line style does, rather than marking each with a
    /// dot.
    pub hide_isolated: bool,
    /// Scatter points as they are, or as a Bland–Altman plot of agreement.
    pub scatter_view: ScatterView,
    /// The line where Y equals X, or where the difference is zero in a
    /// Bland–Altman plot.
    pub identity_line: bool,
    pub fit: ScatterFit,
    /// Write each fit's equation, R² and count in the plot.
    pub fit_summary: bool,
    /// Write each group's bias, mean absolute error and root mean square
    /// error of Y − X in the plot, such as a sensor against a reference.
    pub error_metrics: bool,
    /// What each heatmap cell's colour shows of the readings in it.
    pub cell_statistic: BarStatistic,
    pub colormap: Colormap,
    /// Colour scale limits; empty for the cells' own range.
    pub color_min: String,
    pub color_max: String,
    /// Write each cell's value in it, where it fits.
    pub cell_values: bool,
    /// Outline the heatmap cells whose value is below this; empty for none.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cell_below: String,
    /// How a map shows its readings.
    pub map_marks: MapMarks,
    /// A map grid's cell size in metres; empty for about 40 cells across.
    pub map_cell: String,
    /// Draw a scale bar and a north arrow on maps.
    pub map_scale_bar: bool,
    /// Boundaries, roads and sites drawn beneath a map's readings. Loaded
    /// from files in the app, so not offered to assistants.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schemars(skip)]
    pub map_overlays: Vec<crate::map_overlay::MapOverlay>,
    /// An image beneath a map's gridlines, overlays and readings. Loaded
    /// or fetched in the app, so not offered to assistants.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    pub map_background: Option<crate::map_background::MapBackground>,
    /// Box and bar categories, by the name the axis shows, in the order
    /// they are drawn; categories not listed follow in their own order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub category_order: Vec<String>,
    /// Box and bar categories left out of the plot, by the name the axis
    /// shows.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub hidden_categories: BTreeSet<String>,
}

impl Default for PlotComponents {
    fn default() -> Self {
        Self {
            marker_size: 3,
            marker_opacity: 80,
            bins: 20,
            histogram_view: HistogramView::default(),
            histogram: HistogramLayout::default(),
            scale: HistogramScale::default(),
            basis: HistogramBasis::default(),
            statistic: BarStatistic::default(),
            error_bars: ErrorBars::default(),
            stacked_bars: false,
            bar_style: BarStyle::default(),
            horizontal: false,
            bar_order: BarOrder::default(),
            pair_summary: PairSummary::default(),
            events: EventSettings::default(),
            outliers: true,
            means: false,
            violin: false,
            band: ErrorBand::default(),
            band_opacity: 20,
            hide_isolated: false,
            scatter_view: ScatterView::default(),
            identity_line: false,
            fit: ScatterFit::default(),
            fit_summary: true,
            error_metrics: false,
            cell_statistic: BarStatistic::default(),
            colormap: Colormap::default(),
            color_min: String::new(),
            color_max: String::new(),
            cell_below: String::new(),
            map_marks: MapMarks::default(),
            map_cell: String::new(),
            map_scale_bar: true,
            map_overlays: Vec::new(),
            map_background: None,
            cell_values: false,
            category_order: Vec::new(),
            hidden_categories: BTreeSet::new(),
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
        self.color_limits()?;
        self.cell_below()?;
        self.events.validate()?;
        Ok(())
    }

    /// The typed ends of a heatmap's colour scale.
    pub fn color_limits(&self) -> anyhow::Result<Limits> {
        PlotAxes::limits("Colour", &self.color_min, &self.color_max, false)
    }

    /// The value below which heatmap cells are outlined, if any.
    pub fn cell_below(&self) -> anyhow::Result<Option<f64>> {
        let text = self.cell_below.trim();
        if text.is_empty() {
            return Ok(None);
        }
        let value: f64 = text
            .parse()
            .map_err(|_| anyhow::anyhow!("'{text}' is not a number to mark cells below"))?;
        anyhow::ensure!(value.is_finite(), "Mark cells below a finite number");
        Ok(Some(value))
    }

    /// Error bars apply to unstacked bars of means.
    pub fn shows_error_bars(&self) -> bool {
        self.error_bars != ErrorBars::None
            && self.statistic == BarStatistic::Mean
            && !self.stacks_bars()
    }

    /// Whether groups' bars stack: points never do.
    pub fn stacks_bars(&self) -> bool {
        self.stacked_bars && self.bar_style == BarStyle::Bars
    }

    /// Whether a plot type lies on its side: bar plots set horizontal.
    pub fn lies_horizontal(&self, plot_type: PlotType) -> bool {
        plot_type == PlotType::Bar && self.horizontal
    }
}

/// Numbers, whole numbers, and durations (drawn in hours).
pub fn numerical(kind: FieldKind) -> bool {
    matches!(
        kind,
        FieldKind::Number | FieldKind::Record | FieldKind::Duration
    )
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct PlotLegend {
    /// Whether the legend shows.
    pub show: bool,
    pub position: LegendPosition,
    /// Inside the plot area rather than beside it.
    pub inside: bool,
    /// How many columns of entries.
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

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct PlotGeneral {
    pub plot_type: PlotType,
    /// The X axis: time or a number for line, scatter and events plots; the
    /// category columns of box and bar plots; a heatmap's columns; a paired
    /// plot's conditions; a map's longitude. Histograms leave it unused.
    #[serde(default, deserialize_with = "axis_columns")]
    pub x: Vec<String>,
    /// The numeric columns plotted: each gets its own line, box, bar or
    /// histogram. A heatmap's coloured values; a map's latitude.
    #[serde(default, deserialize_with = "axis_columns")]
    pub y: Vec<String>,
    /// A heatmap's row column (its Y axis), or a paired plot's pairs (one
    /// line each); `y` holds the values.
    #[serde(
        default,
        deserialize_with = "axis_columns",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub rows: Vec<String>,
    /// An events plot's marker column, whose changes start events.
    #[serde(
        default,
        deserialize_with = "axis_columns",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub marker: Vec<String>,
    /// A map's colour column: its values colour points, tracks and grid
    /// cells. Empty to colour by group.
    #[serde(
        default,
        deserialize_with = "axis_columns",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub color: Vec<String>,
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

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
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
    pub const DPI: std::ops::RangeInclusive<u32> = 72..=300;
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct PlotAxes {
    /// The axis titles; empty for the column names (with units).
    pub x_title: String,
    pub y_title: String,
    /// Axis limits, written as the axis shows them, such as `0`, `2.5` or
    /// `2026-01-05 12:00`; empty to fit the data.
    pub x_min: String,
    pub x_max: String,
    pub y_min: String,
    pub y_max: String,
    /// Panels share the X (or Y) range of all their data, or each fits its own.
    pub share_x: bool,
    pub share_y: bool,
    /// A logarithmic scale on a numeric axis: values at or below zero are
    /// left out, as Matplotlib masks them.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub x_log: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub y_log: bool,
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
            x_log: false,
            y_log: false,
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
    /// Whether a plot type's X axis can take a log scale: numbers, not times
    /// or categories.
    pub fn x_log_applies(plot_type: PlotType, time_x: bool) -> bool {
        match plot_type {
            PlotType::Line => !time_x,
            PlotType::Scatter | PlotType::Histogram => true,
            PlotType::Box
            | PlotType::Bar
            | PlotType::Heatmap
            | PlotType::Paired
            | PlotType::Events
            // Maps keep degrees on both axes.
            | PlotType::Map => false,
        }
    }

    /// Whether a plot type's Y axis can take a log scale: all but a
    /// heatmap's rows.
    pub fn y_log_applies(plot_type: PlotType) -> bool {
        !matches!(plot_type, PlotType::Heatmap | PlotType::Map)
    }

    /// The X limits for a plot type: times for line plots over datetimes
    /// (`time_x`); numbers for other line plots, scatter plots, histograms,
    /// event plots (minutes from each start) and maps (longitude); none for
    /// categories. On a log scale, log10 of the typed values.
    pub fn x_limits(&self, plot_type: PlotType, time_x: bool) -> anyhow::Result<Limits> {
        let time = match plot_type {
            PlotType::Line => time_x,
            // Events run over minutes from their start.
            PlotType::Scatter | PlotType::Histogram | PlotType::Events | PlotType::Map => false,
            PlotType::Box | PlotType::Bar | PlotType::Heatmap | PlotType::Paired => {
                return Ok((None, None))
            }
        };
        let log = self.x_log && Self::x_log_applies(plot_type, time_x);
        Self::logged("X", Self::limits("X", &self.x_min, &self.x_max, time)?, log)
    }

    pub fn y_limits(&self) -> anyhow::Result<Limits> {
        Self::limits("Y", &self.y_min, &self.y_max, false)
    }

    /// The Y limits for a plot type: none for a heatmap's rows, which show
    /// in full; log10 of the typed values on a log scale.
    pub fn y_limits_for(&self, plot_type: PlotType) -> anyhow::Result<Limits> {
        if plot_type == PlotType::Heatmap {
            return Ok((None, None));
        }
        let log = self.y_log && Self::y_log_applies(plot_type);
        Self::logged("Y", self.y_limits()?, log)
    }

    fn logged(axis: &str, limits: Limits, log: bool) -> anyhow::Result<Limits> {
        if !log {
            return Ok(limits);
        }
        let log10 = |limit: Option<f64>| {
            limit
                .map(|value| {
                    anyhow::ensure!(
                        value > 0.0,
                        "{axis} limits on a log scale must be above zero"
                    );
                    Ok(value.log10())
                })
                .transpose()
        };
        Ok((log10(limits.0)?, log10(limits.1)?))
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

choice! {
    /// Which way a reference line runs.
    ReferenceAxis {
        Y => "Horizontal, at a Y value",
        X => "Vertical, at an X value",
    }
}

choice! {
    LineStyle { Dashed => "Dashed", Solid => "Solid", Dotted => "Dotted" }
}

/// A line at a fixed value, such as a guideline level, or with a second
/// value a shaded range between the two. Values are typed as axis limits are:
/// numbers, or dates and times on a time X axis.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct ReferenceLine {
    /// `y` for a horizontal line at a Y value, `x` for a vertical one.
    pub axis: ReferenceAxis,
    /// Where the line is, written as the axis shows it, such as `15`.
    pub value: String,
    /// Empty for a line; a second value for a shaded range.
    pub to: String,
    /// Written beside the line or range in the plot.
    pub label: String,
    /// The colour, as red, green and blue from 0 to 255.
    pub color: [u8; 3],
    pub style: LineStyle,
}

impl Default for ReferenceLine {
    fn default() -> Self {
        Self {
            axis: ReferenceAxis::default(),
            value: String::new(),
            to: String::new(),
            label: String::new(),
            color: [214, 39, 40],
            style: LineStyle::default(),
        }
    }
}

/// Where a reference line or range sits, in plot units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reference {
    Line(f64),
    Range(f64, f64),
}

impl Reference {
    /// The values it covers, low then high.
    pub fn span(self) -> (f64, f64) {
        match self {
            Self::Line(value) => (value, value),
            Self::Range(low, high) => (low, high),
        }
    }
}

impl ReferenceLine {
    /// Where the line sits for a plot type, or None where it does not apply:
    /// vertical lines need a numeric or time X axis, which box and bar plots
    /// lack.
    pub fn resolve(&self, plot_type: PlotType, time_x: bool) -> anyhow::Result<Option<Reference>> {
        if plot_type == PlotType::Heatmap {
            // Heatmap axes hold categories.
            return Ok(None);
        }
        let (axis, time) = match self.axis {
            ReferenceAxis::Y => ("Y", false),
            ReferenceAxis::X => match plot_type {
                PlotType::Box | PlotType::Bar | PlotType::Heatmap | PlotType::Paired => {
                    return Ok(None)
                }
                PlotType::Line => ("X", time_x),
                PlotType::Scatter | PlotType::Histogram | PlotType::Events | PlotType::Map => {
                    ("X", false)
                }
            },
        };
        let parse = |text: &str| {
            parse_limit(text, time).map_err(|error| anyhow::anyhow!("{axis} reference: {error}"))
        };
        let value = parse(&self.value)?
            .ok_or_else(|| anyhow::anyhow!("Enter a value for each reference line"))?;
        Ok(Some(match parse(&self.to)? {
            None => Reference::Line(value),
            Some(to) => {
                anyhow::ensure!(to != value, "A reference range needs two different values");
                Reference::Range(value.min(to), value.max(to))
            }
        }))
    }
}

/// Lines and ranges drawn at fixed values on every panel.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct PlotReferences {
    /// Every reference line and range of the plot.
    pub lines: Vec<ReferenceLine>,
}

impl PlotReferences {
    /// Each line's position, for a plot type. Vertical lines are checked
    /// when drawn, as X limits are, because their values depend on the X
    /// axis.
    pub fn resolve(
        &self,
        plot_type: PlotType,
        time_x: bool,
    ) -> anyhow::Result<Vec<(&ReferenceLine, Reference)>> {
        let mut resolved = Vec::new();
        for line in &self.lines {
            if let Some(reference) = line.resolve(plot_type, time_x)? {
                resolved.push((line, reference));
            }
        }
        Ok(resolved)
    }

    fn validate(&self) -> anyhow::Result<()> {
        for line in &self.lines {
            match line.axis {
                // Scatter X values are numbers too, but a time X axis would
                // read dates, so only Y values are checked here.
                ReferenceAxis::Y => {
                    line.resolve(PlotType::Scatter, false)?;
                }
                ReferenceAxis::X => anyhow::ensure!(
                    !line.value.trim().is_empty(),
                    "Enter a value for each reference line"
                ),
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct PlotPanel {
    /// Whether the plot is split into panels.
    pub enabled: bool,
    /// The columns whose values each get a panel, such as `site`.
    #[serde(alias = "variable", deserialize_with = "axis_columns", default)]
    pub variables: Vec<String>,
    /// Panels per row, or None to choose the columns that fit the canvas.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub columns: Option<u32>,
    /// Panels in the order they fill the grid, left to right and then down,
    /// with None for a blank cell. Empty for sorted order and own titles.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<Option<PanelRef>>,
}

/// A panel in a designed order: by its grouping values, with a title of
/// its own if one was typed. Orders saved before panels had values name
/// them by title.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum PanelRef {
    Values {
        /// Each panel variable's value, as the table holds it, so a missing
        /// value and the text "Missing" are told apart.
        values: Vec<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    Title(String),
}

/// A panel as drawn, for arranging: its grouping values and its title.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelKey {
    pub values: Vec<serde_json::Value>,
    pub title: String,
}

impl PlotPanel {
    /// The most columns a panel grid can be given.
    pub const MAX_COLUMNS: u32 = 50;

    /// The title typed for a panel, if any.
    pub fn title_for(&self, panel: &PanelKey) -> Option<&str> {
        typed_title(&self.order, panel)
    }
}

/// The title typed for a panel in a designed order, if any: by its values,
/// or by its group in a heatmap design saved before panels were known by
/// their measurement.
pub fn typed_title<'a>(order: &'a [Option<PanelRef>], panel: &PanelKey) -> Option<&'a str> {
    let title = |by_group: bool| {
        order
            .iter()
            .flatten()
            .find_map(|reference| match reference {
                PanelRef::Values { values, title }
                    if if by_group {
                        reference.names_group_of(panel)
                    } else {
                        *values == panel.values
                    } =>
                {
                    title.as_deref()
                }
                _ => None,
            })
    };
    title(false).or_else(|| title(true))
}

impl PanelRef {
    /// Whether this names the panel: by its values, or by an older title.
    pub fn names(&self, panel: &PanelKey) -> bool {
        match self {
            Self::Values { values, .. } => *values == panel.values,
            Self::Title(title) => *title == panel.title,
        }
    }

    /// Whether this names the panel's group in a heatmap design saved before
    /// heatmap panels were known by their measurement as well: the panel's
    /// values are this entry's, then the measurement.
    pub fn names_group_of(&self, panel: &PanelKey) -> bool {
        match (self, panel.values.split_last()) {
            (Self::Values { values, .. }, Some((last, group))) => {
                values.as_slice() == group
                    && last
                        .as_object()
                        .is_some_and(|last| last.len() == 1 && last.contains_key("measurement"))
            }
            _ => false,
        }
    }

    /// Whether this names the panel, as [`Self::names`] or by its group.
    pub fn names_any(&self, panel: &PanelKey) -> bool {
        self.names(panel) || self.names_group_of(panel)
    }
}

/// The grid cells of `panels` (in their sorted order), in `order`: each cell
/// holds a panel's index, or None when blank. Panels are found by their
/// values, or by title in older orders. Panels the order names but the plot
/// lacks are skipped, those it does not name follow in sorted order, and
/// blank cells at the end are dropped. An entry of a heatmap design saved
/// before panels were known by their measurement places its group's
/// panels together, in sorted order.
pub fn arrange_panels(panels: &[PanelKey], order: &[Option<PanelRef>]) -> Vec<Option<usize>> {
    let mut placed = vec![false; panels.len()];
    let mut cells = Vec::with_capacity(panels.len());
    for entry in order {
        match entry {
            None => cells.push(None),
            Some(reference) => {
                if let Some(index) = (0..panels.len())
                    .find(|&index| !placed[index] && reference.names(&panels[index]))
                {
                    placed[index] = true;
                    cells.push(Some(index));
                } else {
                    for index in 0..panels.len() {
                        if !placed[index] && reference.names_group_of(&panels[index]) {
                            placed[index] = true;
                            cells.push(Some(index));
                        }
                    }
                }
            }
        }
    }
    cells.extend((0..panels.len()).filter(|&index| !placed[index]).map(Some));
    while cells.last() == Some(&None) {
        cells.pop();
    }
    cells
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
    pub references: PlotReferences,
    pub style: crate::plot_style::PlotStyle,
}

impl PlotSettings {
    pub fn panel_variables(&self) -> impl Iterator<Item = &String> {
        self.panel
            .variables
            .iter()
            .filter(|field| self.panel.enabled && self.groups.contains(*field))
    }
}

/// A plot's look, kept under a name to give other plots and figures the
/// same look: its style, without the words that belong to one plot, its
/// canvas, and its size, resolution and text sizes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct StylePreset {
    pub style: crate::plot_style::PlotStyle,
    pub visual: PlotVisual,
    pub canvas: PlotCanvas,
}

impl StylePreset {
    /// The look of a plot or figure with this style, visual and canvas.
    pub fn new(
        style: &crate::plot_style::PlotStyle,
        visual: &PlotVisual,
        canvas: &PlotCanvas,
    ) -> Self {
        Self {
            style: style.without_words(),
            visual: visual.clone(),
            canvas: canvas.clone(),
        }
    }

    /// `style` with this look, keeping its own words: titles, tick label
    /// wording, and each series' own settings and order.
    pub fn style_over(&self, style: &crate::plot_style::PlotStyle) -> crate::plot_style::PlotStyle {
        self.style.with_words_of(style)
    }

    /// `visual` with this look's fonts, text sizes and date labelling, and
    /// with its size and resolution when `size` is set. Whether the
    /// preview resizes stays the plot's own.
    pub fn visual_over(&self, visual: &PlotVisual, size: bool) -> PlotVisual {
        let mut look = PlotVisual {
            resize_preview: visual.resize_preview,
            ..self.visual.clone()
        };
        if !size {
            look.width = visual.width;
            look.height = visual.height;
            look.dpi = visual.dpi;
        }
        look
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        self.visual.validate()?;
        self.style.validate()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "section", rename_all = "snake_case")]
pub enum PlotEdit {
    /// The plot type and the columns on its axes.
    General { settings: PlotGeneral },
    /// The columns whose values split the readings into groups, each with
    /// its own line, box, bar or colour, such as `site`.
    Grouping { columns: BTreeSet<String> },
    /// Whether and where the legend shows.
    Legend { settings: PlotLegend },
    /// Line, marker and fill details.
    Visual { settings: PlotVisual },
    /// The figure's size, resolution, title and grid.
    Canvas { settings: PlotCanvas },
    /// Small multiples: one panel for each value of the panel columns.
    Panel { settings: PlotPanel },
    /// What each plot type shows: statistics, error bars, bins, fits, map
    /// marks and the like. Settings left out take their defaults.
    Components { settings: Box<PlotComponents> },
    /// Axis titles, limits, log scales and shared axes.
    Axes { settings: PlotAxes },
    /// Reference lines, such as a guideline level.
    References { settings: PlotReferences },
    /// Fonts, colours and line styles of each part of the plot.
    Style {
        style: Box<crate::plot_style::PlotStyle>,
    },
    /// A style preset's look, laid over the plot's style, canvas and
    /// visual settings, and over its size and resolution when `size` is set.
    Look {
        preset: Box<StylePreset>,
        size: bool,
    },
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
            Self::References { .. } => "Set reference lines",
            Self::Style { .. } => "Set plot style",
            Self::Look { .. } => "Apply a style preset",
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
        if let Self::References { settings } = self {
            settings.validate()?;
        }
        if let Self::Style { style } = self {
            style.validate()?;
        }
        if let Self::Look { preset, .. } = self {
            preset.validate()?;
        }
        if let Self::Panel { settings } = self {
            anyhow::ensure!(
                !settings.enabled || settings.variables.iter().any(|field| !field.is_empty()),
                "Select at least one panel variable"
            );
            anyhow::ensure!(
                settings
                    .columns
                    .is_none_or(|columns| (1..=PlotPanel::MAX_COLUMNS).contains(&columns)),
                "Enter between 1 and {} panel columns",
                PlotPanel::MAX_COLUMNS
            );
        }
        Ok(())
    }

    /// Set the section of `plot` this edit applies to.
    pub fn apply(&self, plot: &mut PlotSettings) {
        match self {
            Self::General { settings } => plot.general.clone_from(settings),
            Self::Grouping { columns } => plot.groups.clone_from(columns),
            Self::Legend { settings } => plot.legend.clone_from(settings),
            Self::Visual { settings } => plot.visual.clone_from(settings),
            Self::Canvas { settings } => plot.canvas.clone_from(settings),
            Self::Panel { settings } => plot.panel.clone_from(settings),
            Self::Components { settings } => plot.components.clone_from(settings),
            Self::Axes { settings } => plot.axes.clone_from(settings),
            Self::References { settings } => plot.references.clone_from(settings),
            Self::Style { style } => plot.style.clone_from(style),
            Self::Look { preset, size } => {
                plot.style = preset.style_over(&plot.style);
                plot.visual = preset.visual_over(&plot.visual, *size);
                plot.canvas.clone_from(&preset.canvas);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panels_fill_the_designed_order_with_blanks() -> anyhow::Result<()> {
        // Four rooms; the last is missing, and the third is the text "Missing",
        // which shares its title with the missing one.
        let text = |name: &str| serde_json::json!({ "Text": name });
        let panels: Vec<PanelKey> = [
            (text("a"), "Room = a"),
            (text("b"), "Room = b"),
            (text("Missing"), "Room = Missing"),
            (serde_json::json!("Missing"), "Room = Missing"),
        ]
        .into_iter()
        .map(|(value, title)| PanelKey {
            values: vec![value],
            title: title.into(),
        })
        .collect();
        let by_value = |index: usize| {
            Some(PanelRef::Values {
                values: panels[index].values.clone(),
                title: None,
            })
        };
        // Sorted order without a design.
        assert_eq!(
            arrange_panels(&panels, &[]),
            [Some(0), Some(1), Some(2), Some(3)]
        );
        // Designed panels first, with their blanks; a panel the plot no
        // longer has is skipped, and new ones follow in sorted order. The
        // missing room and the room called "Missing" are told apart.
        let gone = Some(PanelRef::Values {
            values: vec![text("gone")],
            title: None,
        });
        let order = [by_value(3), None, gone, by_value(0), None, None];
        assert_eq!(
            arrange_panels(&panels, &order),
            [Some(3), None, Some(0), None, None, Some(1), Some(2)]
        );
        // Older orders name panels by title. A blank stays where panels the
        // order does not name follow it.
        assert_eq!(
            arrange_panels(
                &panels,
                &[Some(PanelRef::Title("Room = b".into())), by_value(0), None]
            ),
            [Some(1), Some(0), None, Some(2), Some(3)]
        );
        assert_eq!(
            arrange_panels(
                &panels,
                &[by_value(3), by_value(2), by_value(1), by_value(0), None]
            ),
            [Some(3), Some(2), Some(1), Some(0)]
        );

        // The design round-trips with a typed title; older title orders read
        // too, and older panel settings read as automatic and sorted.
        let titled = Some(PanelRef::Values {
            values: panels[0].values.clone(),
            title: Some("Kitchen".into()),
        });
        let panel = PlotPanel {
            enabled: true,
            variables: vec!["room".into()],
            columns: Some(3),
            order: vec![by_value(3), None, titled],
        };
        assert_eq!(panel.title_for(&panels[0]), Some("Kitchen"));
        assert_eq!(panel.title_for(&panels[1]), None);
        let text = serde_json::to_string(&panel)?;
        assert!(
            text.contains(r#""order":[{"values":["Missing"]},null,{"values":[{"Text":"a"}],"title":"Kitchen"}]"#),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<PlotPanel>(&text)?, panel);
        let older_order: PlotPanel = serde_json::from_str(
            r#"{"enabled":true,"variables":["room"],"order":["Room = b",null]}"#,
        )?;
        assert_eq!(
            older_order.order,
            [Some(PanelRef::Title("Room = b".into())), None]
        );

        // A heatmap design saved when its panels were known by their group
        // alone: the group's panels, now known by their measurement too, get
        // its title and place, together.
        let text = |name: &str| serde_json::json!({ "Text": name });
        let heatmap = |room: &str, measurement: &str| PanelKey {
            values: vec![
                text(room),
                serde_json::json!({ "measurement": measurement }),
            ],
            title: format!("{room} · {measurement}"),
        };
        let one = [heatmap("a", "pm25"), heatmap("b", "pm25")];
        let saved = [
            Some(PanelRef::Values {
                values: vec![text("b")],
                title: Some("Bedroom".into()),
            }),
            None,
        ];
        assert_eq!(arrange_panels(&one, &saved), [Some(1), None, Some(0)]);
        assert_eq!(typed_title(&saved, &one[1]), Some("Bedroom"));
        assert_eq!(typed_title(&saved, &one[0]), None);
        let two = [
            heatmap("a", "pm25"),
            heatmap("a", "temperature"),
            heatmap("b", "pm25"),
            heatmap("b", "temperature"),
        ];
        assert_eq!(
            arrange_panels(&two, &saved),
            [Some(2), Some(3), None, Some(0), Some(1)]
        );
        assert!([&two[2], &two[3]]
            .iter()
            .all(|panel| typed_title(&saved, panel) == Some("Bedroom")));
        // A title saved for the panel itself comes first, and other panels'
        // values are not taken for a group.
        let own = [
            Some(PanelRef::Values {
                values: two[3].values.clone(),
                title: Some("Bedroom temperature".into()),
            }),
            saved[0].clone(),
        ];
        assert_eq!(typed_title(&own, &two[3]), Some("Bedroom temperature"));
        assert_eq!(typed_title(&own, &two[2]), Some("Bedroom"));
        assert!(!saved[0].as_ref().unwrap().names_group_of(&panels[1]));
        let older: PlotPanel = serde_json::from_str(r#"{"enabled":true,"variable":"room"}"#)?;
        assert_eq!((older.columns, older.order.len()), (None, 0));
        assert_eq!(
            serde_json::to_string(&older)?,
            r#"{"enabled":true,"variables":["room"]}"#
        );
        for (columns, valid) in [
            (Some(0), false),
            (Some(1), true),
            (Some(51), false),
            (None, true),
        ] {
            let edit = PlotEdit::Panel {
                settings: PlotPanel {
                    columns,
                    ..panel.clone()
                },
            };
            assert_eq!(edit.validate().is_ok(), valid, "{columns:?}");
        }
        Ok(())
    }

    #[test]
    fn reference_lines_check_their_values() -> anyhow::Result<()> {
        let line = |axis, value: &str, to: &str| ReferenceLine {
            axis,
            value: value.into(),
            to: to.into(),
            ..ReferenceLine::default()
        };
        let references = PlotReferences {
            lines: vec![
                line(ReferenceAxis::Y, "15", ""),
                line(ReferenceAxis::Y, "35", "25"),
                line(ReferenceAxis::X, "2026-03-01 06:30", ""),
            ],
        };
        let edit = PlotEdit::References {
            settings: references.clone(),
        };
        edit.validate()?;
        // Times are milliseconds on a time axis; ranges run low to high.
        let resolved = references.resolve(PlotType::Line, true)?;
        assert_eq!(resolved[0].1, Reference::Line(15.0));
        assert_eq!(resolved[1].1, Reference::Range(25.0, 35.0));
        assert_eq!(resolved[2].1, Reference::Line(1_772_346_600_000.0));
        // A date is not a number on a numeric axis, and categories take no
        // vertical lines.
        assert!(references.resolve(PlotType::Scatter, false).is_err());
        assert_eq!(references.resolve(PlotType::Bar, false)?.len(), 2);

        let invalid = |line| {
            PlotEdit::References {
                settings: PlotReferences { lines: vec![line] },
            }
            .validate()
            .unwrap_err()
            .to_string()
        };
        assert!(invalid(line(ReferenceAxis::Y, "", "")).contains("Enter a value"));
        assert!(invalid(line(ReferenceAxis::Y, "ten", "")).contains("not a number"));
        assert!(invalid(line(ReferenceAxis::Y, "5", "5")).contains("two different values"));
        assert!(invalid(line(ReferenceAxis::X, " ", "")).contains("Enter a value"));

        // Saved steps from before these settings read with the defaults.
        let edit: PlotEdit =
            serde_json::from_str(r#"{"section": "components", "settings": {"bins": 30}}"#)?;
        let PlotEdit::Components { settings } = edit else {
            panic!("components")
        };
        assert_eq!(settings.fit, ScatterFit::None);
        assert!(settings.fit_summary && !settings.identity_line);
        assert!(settings.category_order.is_empty() && settings.hidden_categories.is_empty());
        // Categories are saved only once chosen, and read back.
        assert!(!serde_json::to_string(&settings)?.contains("categories"));
        let chosen = PlotComponents {
            category_order: vec!["b · 2".into(), "a · 1".into()],
            hidden_categories: ["c · 3".to_owned()].into(),
            ..*settings
        };
        assert_eq!(
            serde_json::from_str::<PlotComponents>(&serde_json::to_string(&chosen)?)?,
            chosen
        );
        let round_trip: PlotEdit =
            serde_json::from_str(&serde_json::to_string(&PlotEdit::References {
                settings: references.clone(),
            })?)?;
        assert_eq!(
            round_trip,
            PlotEdit::References {
                settings: references
            }
        );
        Ok(())
    }

    /// PNGs export at up to 300 DPI, as journals ask, while the bitmap
    /// stays within 4096 pixels a side.
    #[test]
    fn png_exports_reach_300_dpi() {
        let visual = |width, dpi| PlotVisual {
            width,
            dpi,
            ..PlotVisual::default()
        };
        // A double-column figure, 7 inches wide.
        assert!(visual(672, 300).validate().is_ok());
        assert!(visual(672, 301).validate().is_err());
        assert!(visual(672, 71).validate().is_err());
        let wide = visual(1400, 300).validate().unwrap_err().to_string();
        assert!(wide.contains("4096 pixels per side"), "{wide}");
    }

    /// A preset keeps a plot's look without its words, and applying it as a
    /// step gives another plot that look while it keeps its own words.
    #[test]
    fn style_presets_carry_the_look_not_the_words() -> anyhow::Result<()> {
        use crate::plot_style::{Color, Palette, PlotStyle, SeriesLook, TextLook};
        let mut source = PlotStyle::default();
        source.text.font = Some(PlotFont::DejaVuSans);
        source.x_axis.labels = TextLook {
            size: Some(14),
            bold: true,
            ..TextLook::default()
        };
        source.series.palette = Palette::Greyscale;
        source.canvas.plot_area = Some(Color::opaque([250, 250, 240]));
        // Words that belong to the plot they were written for.
        source.title.text = "Kitchen PM2.5".into();
        source.x_axis.title_text = Some("Time".into());
        source.y_axis.tick_labels.insert("10".into(), "ten".into());
        source.series.each.insert(
            "site-a".into(),
            SeriesLook {
                color: Some(Color::opaque([200, 0, 0])),
                ..SeriesLook::default()
            },
        );
        source.series.order = vec!["site-b".into()];
        let visual = PlotVisual {
            width: 672,
            height: 480,
            dpi: 300,
            legend_size: 9,
            resize_preview: false,
            ..PlotVisual::default()
        };
        let canvas = PlotCanvas {
            minor_grid: true,
            ..PlotCanvas::default()
        };
        let preset = StylePreset::new(&source, &visual, &canvas);
        assert!(preset.style.title.text.is_empty());
        assert!(preset.style.x_axis.title_text.is_none());
        assert!(preset.style.y_axis.tick_labels.is_empty());
        assert!(preset.style.series.each.is_empty() && preset.style.series.order.is_empty());
        assert_eq!(preset.style.series.palette, Palette::Greyscale);
        // Saved and read back whole.
        let saved: StylePreset = serde_json::from_str(&serde_json::to_string(&preset)?)?;
        assert_eq!(saved, preset);

        // Another plot, with words of its own.
        let mut plot = PlotSettings::default();
        plot.style.title.text = "Living room".into();
        plot.style.y_axis.title_text = Some("PM2.5".into());
        plot.style.series.order = vec!["room-2".into()];
        plot.style.x_axis.labels.italic = true;
        plot.visual.resize_preview = true;
        let mut applied = plot.clone();
        let edit = PlotEdit::Look {
            preset: Box::new(preset.clone()),
            size: true,
        };
        edit.validate()?;
        edit.apply(&mut applied);
        assert_eq!(edit.label(), "Apply a style preset");
        // The preset's look replaces the plot's, its italic labels included.
        assert_eq!(applied.style.x_axis.labels, source.x_axis.labels);
        assert_eq!(applied.style.series.palette, Palette::Greyscale);
        assert_eq!(applied.style.canvas, source.canvas);
        assert_eq!(applied.canvas, canvas);
        assert_eq!((applied.visual.width, applied.visual.dpi), (672, 300));
        assert_eq!(applied.visual.legend_size, 9);
        // The plot keeps its words, and its own preview setting.
        assert_eq!(applied.style.title.text, "Living room");
        assert_eq!(applied.style.y_axis.title_text.as_deref(), Some("PM2.5"));
        assert_eq!(applied.style.series.order, ["room-2"]);
        assert!(applied.style.x_axis.title_text.is_none());
        assert!(applied.visual.resize_preview);

        // Without the size, the plot keeps its canvas size and DPI.
        let mut kept = plot.clone();
        PlotEdit::Look {
            preset: Box::new(preset.clone()),
            size: false,
        }
        .apply(&mut kept);
        assert_eq!(
            (kept.visual.width, kept.visual.height, kept.visual.dpi),
            (plot.visual.width, plot.visual.height, plot.visual.dpi)
        );
        assert_eq!(kept.visual.legend_size, 9);

        // A preset that could not be drawn is refused.
        let broken = PlotEdit::Look {
            preset: Box::new(StylePreset {
                visual: PlotVisual {
                    dpi: 1000,
                    ..PlotVisual::default()
                },
                ..preset
            }),
            size: true,
        };
        assert!(broken.validate().is_err());
        Ok(())
    }
}
