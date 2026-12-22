//! Prepare grouped plot series from the same view used by the table: line
//! paths, scatter points, or the values in each category for box, bar and
//! histogram plots.
use crate::{
    dataset::{FieldKind, Value},
    model::{catalog, DatasetColumns, Kind, Revision, Source, ELAPSED, IDENTIFIER},
    plot_view::{heatmap_axis, numerical, ErrorBand, PlotGeneral, PlotSettings, PlotType},
    query::{display_view_cell, table_field_kinds, view_columns, ViewIndex},
    records::check_cancelled,
    table_view::{Statistic, TableSettings, WINDOW_START},
};
use anyhow::{ensure, Result};
use std::{collections::BTreeMap, path::Path};

#[derive(Default)]
pub struct PlotIssues {
    pub general: Vec<String>,
    pub grouping: Vec<String>,
}

impl PlotIssues {
    pub fn is_empty(&self) -> bool {
        self.general.is_empty() && self.grouping.is_empty()
    }
}

/// Why a plot has nothing to draw when the reason isn't plain: its axes
/// use reading times, and none of the dataset's rows has one, as when every
/// source was imported from a table without a timestamp column.
pub fn untimed_plot(revision: &Revision, plot: &PlotSettings) -> Option<&'static str> {
    let general = &plot.general;
    let uses_time = general
        .x
        .iter()
        .chain(&general.y)
        .chain(&general.rows)
        .chain(&general.marker)
        .any(|field| matches!(field.as_str(), "timestamp" | "timestamp_utc" | ELAPSED));
    let untimed = !revision.sources.is_empty()
        && revision
            .sources
            .iter()
            .all(|source| source.bounds().is_none());
    (uses_time && untimed).then_some(
        "its axes use reading times, and the dataset's rows have none (they were imported \
         without a timestamp column)",
    )
}

pub fn validate_plot(names: &[String], kinds: &[FieldKind], plot: &PlotSettings) -> PlotIssues {
    let kind = |column: &str| {
        names
            .iter()
            .position(|name| name == column)
            .map(|index| kinds[index])
    };
    let mut issues = PlotIssues::default();
    let plot_type = plot.general.plot_type;
    let x_expected = match plot_type {
        PlotType::Line => "datetime or numeric",
        PlotType::Scatter => "numeric",
        PlotType::Map => "numeric (longitude)",
        PlotType::Box | PlotType::Bar => "text",
        PlotType::Histogram => "",
        PlotType::Heatmap | PlotType::Paired => "text, numeric or datetime",
        PlotType::Events => "datetime",
    };
    let x_count = plot_type.x_columns();
    // Histograms ignore any X columns kept from another plot type.
    let x_columns: &[String] = if plot_type == PlotType::Histogram {
        &[]
    } else {
        &plot.general.x
    };
    if x_columns.len() < *x_count.start() {
        issues
            .general
            .push(format!("Select a {x_expected} X-axis column."));
    }
    if x_columns.len() > *x_count.end() {
        issues.general.push(format!(
            "{} plots take at most one X-axis column.",
            plot_type.label()
        ));
    }
    for column in x_columns {
        match kind(column) {
            None => issues.general.push(format!(
                "X axis: {column} is unavailable in the current view."
            )),
            Some(kind) if !plot_type.allows_x(kind) => issues
                .general
                .push(format!("X axis: {column} must be {x_expected}.")),
            _ => {}
        }
    }
    let times = x_columns
        .iter()
        .filter_map(|column| kind(column))
        .map(|kind| kind == FieldKind::Timestamp)
        .collect::<std::collections::BTreeSet<_>>();
    if plot_type == PlotType::Line && times.len() > 1 {
        issues
            .general
            .push("Line plot X columns must all be datetimes, or all numbers.".to_owned());
    }
    let heatmap = plot_type == PlotType::Heatmap;
    // Heatmap rows, or the column whose values pair readings, one line each.
    let (role, take) = if heatmap {
        ("Rows", "row column (Y axis)")
    } else {
        ("Pairs", "column to pair readings by, such as a household")
    };
    if heatmap || plot_type == PlotType::Paired {
        match plot.general.rows.as_slice() {
            [] => issues
                .general
                .push(format!("Select a {x_expected} {take}.")),
            [column] => match kind(column) {
                None => issues.general.push(format!(
                    "{role}: {column} is unavailable in the current view."
                )),
                Some(kind) if !heatmap_axis(kind) => issues
                    .general
                    .push(format!("{role}: {column} must be {x_expected}.")),
                _ => {}
            },
            _ => issues.general.push(format!("{role}: select one column.")),
        }
    }
    if plot_type == PlotType::Map {
        if plot.general.y.len() > 1 {
            issues
                .general
                .push("Latitude: select one column.".to_owned());
        }
        match plot.general.color.as_slice() {
            [] => {}
            [column] => match kind(column) {
                None => issues.general.push(format!(
                    "Colour: {column} is unavailable in the current view."
                )),
                Some(kind) if !numerical(kind) => issues
                    .general
                    .push(format!("Colour: {column} must be numeric.")),
                _ => {}
            },
            _ => issues
                .general
                .push("Colour: select at most one column.".to_owned()),
        }
    }
    // An events plot's marker column may hold any kind of value.
    if plot_type == PlotType::Events {
        match plot.general.marker.as_slice() {
            [] => {}
            [column] if kind(column).is_none() => issues.general.push(format!(
                "Marker column: {column} is unavailable in the current view."
            )),
            [_] => {}
            _ => issues
                .general
                .push("Marker column: select at most one column.".to_owned()),
        }
    }
    // A heatmap colours its cells by its Y columns.
    let values = if heatmap { "Colour" } else { "Y axis" };
    if plot.general.y.is_empty() {
        issues.general.push(if heatmap {
            "Select a numeric column to colour the cells by.".to_owned()
        } else if plot_type == PlotType::Map {
            "Select a numeric latitude column.".to_owned()
        } else {
            "Select a numeric Y-axis column.".to_owned()
        });
    }
    for column in &plot.general.y {
        match kind(column) {
            None => issues.general.push(format!(
                "{values}: {column} is unavailable in the current view."
            )),
            Some(kind) if !numerical(kind) => issues
                .general
                .push(format!("{values}: {column} must be numeric.")),
            _ => {}
        }
    }
    for column in &plot.groups {
        if kind(column).is_none() {
            issues
                .grouping
                .push(format!("{column} is unavailable in the current view."));
        }
    }
    issues
}

/// An identity excludes the source so all paths in a group share a legend entry.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct LineIdentity {
    x: String,
    y: String,
    groups: Vec<(String, Value)>,
}

#[derive(Debug)]
pub enum SeriesData {
    /// Line paths, each using None entries to mark breaks between segments.
    /// X is a time in milliseconds (exact in an f64) or a number; see
    /// [`PlotSeries::time_x`].
    Paths(Vec<Vec<(f64, Option<f64>)>>),
    /// Scatter points.
    Points(Vec<(f64, f64)>),
    /// The readings in each category, in category order, for box, bar and
    /// histogram plots. Histograms, and plots without a category column, have
    /// one category: `Value::Missing`.
    Values(Vec<(Value, Vec<f64>)>),
    /// The readings in each heatmap cell, keyed by its column (X) and row
    /// values, in that order. Cells without readings are left out.
    Cells(Vec<((Value, Value), Vec<f64>)>),
    /// A map's readings with usable coordinates, in table order.
    Map(Vec<MapPoint>),
}

/// A reading on a map.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MapPoint {
    pub lon: f64,
    pub lat: f64,
    /// The colour column's value, NaN where it is missing or there is none.
    pub value: f64,
    /// The reading's real time in milliseconds, for tracks; None without.
    pub time: Option<i64>,
    /// Its source within the series, for tracks.
    pub track: u32,
}

impl MapPoint {
    /// Whether a longitude and latitude can be a place: on the globe, and
    /// not exactly 0, 0, which GPS receivers report without a fix.
    pub fn usable(lon: f64, lat: f64) -> bool {
        lon.is_finite()
            && lat.is_finite()
            && (-180.0..=180.0).contains(&lon)
            && (-90.0..=90.0).contains(&lat)
            && !(lon == 0.0 && lat == 0.0)
    }
}

impl SeriesData {
    /// Roughly how much memory the series' readings take.
    pub fn memory_bytes(&self) -> usize {
        use std::mem::size_of;
        let readings = |values: &Vec<f64>| size_of::<Vec<f64>>() + values.len() * 8;
        match self {
            Self::Paths(paths) => paths
                .iter()
                .map(|path| size_of::<Vec<()>>() + path.len() * size_of::<(f64, Option<f64>)>())
                .sum(),
            Self::Points(points) => points.len() * size_of::<(f64, f64)>(),
            Self::Map(points) => points.len() * size_of::<MapPoint>(),
            Self::Values(values) => values
                .iter()
                .map(|(category, values)| category.memory_bytes() + readings(values))
                .sum(),
            Self::Cells(cells) => cells
                .iter()
                .map(|((column, row), values)| {
                    column.memory_bytes() + row.memory_bytes() + readings(values)
                })
                .sum(),
        }
    }
}

impl Bands {
    /// Roughly how much memory the bands' paths take.
    pub fn memory_bytes(&self) -> usize {
        [&self.sd, &self.se, &self.ci, &self.iqr]
            .into_iter()
            .flatten()
            .map(|path| path.len() * std::mem::size_of::<Option<(f64, f64)>>())
            .sum()
    }
}

/// The most distinct values a heatmap axis shows: more cells than this
/// would be thinner than a pixel on a typical canvas.
pub const MAX_HEATMAP_VALUES: usize = 1000;

#[derive(Debug)]
pub struct PlotSeries {
    pub identity: LineIdentity,
    pub label: String,
    pub data: SeriesData,
    /// Lower and upper ends of each band around a line, aligned with its
    /// paths. Empty for other plot types, and for bands the table lacks.
    pub bands: Bands,
    /// Whether a line's X values are times rather than numbers.
    pub time_x: bool,
    /// For an events plot with a marker column: along each path, the times
    /// the marker's value changes and the value it changes to. Empty
    /// otherwise.
    pub marker_changes: Vec<Vec<(f64, Value)>>,
}

impl PlotSeries {
    /// A heatmap's one series: its cells' readings, keyed by column and row.
    pub fn cells(cells: Vec<((Value, Value), Vec<f64>)>) -> Self {
        Self {
            identity: LineIdentity {
                x: String::new(),
                y: String::new(),
                groups: Vec::new(),
            },
            label: String::new(),
            data: SeriesData::Cells(cells),
            bands: Bands::default(),
            time_x: false,
            marker_changes: Vec::new(),
        }
    }
}

/// A band's (lower, upper) ends for each point of one path of a line.
pub type BandPath = Vec<Option<(f64, f64)>>;

/// Bands around a line, each with one path per path of the line.
#[derive(Debug, Default)]
pub struct Bands {
    pub sd: Vec<BandPath>,
    pub se: Vec<BandPath>,
    pub ci: Vec<BandPath>,
    /// First to third quartile, around a median.
    pub iqr: Vec<BandPath>,
}

impl Bands {
    /// The band to draw, if the line has it.
    pub fn get(&self, band: ErrorBand) -> Option<&[BandPath]> {
        let paths = match band {
            ErrorBand::None => return None,
            ErrorBand::Sd => &self.sd,
            ErrorBand::Se => &self.se,
            ErrorBand::Ci => &self.ci,
            ErrorBand::Iqr => &self.iqr,
        };
        (!paths.is_empty()).then_some(paths.as_slice())
    }
}

/// The columns bands around a line of `y` read: the spread an aggregation
/// adds next to the statistic the line shows. A mean line has `pm25_std`,
/// `pm25_se`, and `pm25_ci95_low` with `pm25_ci95_high`, all of which
/// describe a mean; a median line has its quartiles, `pm25_q1` with
/// `pm25_q3`.
#[derive(Debug, Default, PartialEq)]
pub struct BandColumns {
    pub sd: Option<String>,
    pub se: Option<String>,
    pub ci: Option<(String, String)>,
    pub iqr: Option<(String, String)>,
}

pub fn band_columns(y: &str, names: &[String]) -> BandColumns {
    let present = |name: String| names.contains(&name).then_some(name);
    if let Some(base) = y.strip_suffix("_median") {
        return BandColumns {
            iqr: present(format!("{base}_q1")).zip(present(format!("{base}_q3"))),
            ..BandColumns::default()
        };
    }
    let Some(base) = y.strip_suffix("_mean") else {
        return BandColumns::default();
    };
    // The interval at 95% when there are several levels, else the first.
    let mut intervals: Vec<_> = names
        .iter()
        .filter_map(|name| {
            let level = name
                .strip_prefix(&format!("{base}_ci"))?
                .strip_suffix("_low")?;
            (!level.is_empty() && level.bytes().all(|byte| byte.is_ascii_digit())).then(|| {
                (
                    level != "95",
                    name.clone(),
                    format!("{base}_ci{level}_high"),
                )
            })
        })
        .filter(|(_, _, high)| names.contains(high))
        .collect();
    intervals.sort();
    BandColumns {
        sd: present(format!("{base}_std")),
        se: present(format!("{base}_se")),
        ci: intervals
            .into_iter()
            .next()
            .map(|(_, low, high)| (low, high)),
        iqr: None,
    }
}

/// Why a band cannot be drawn around some lines, if it cannot.
pub fn band_issue(names: &[String], y: &[String], band: ErrorBand) -> Option<String> {
    let (statistic, wanted, line) = match band {
        ErrorBand::None => return None,
        ErrorBand::Sd => ("std", "_std", "_mean"),
        ErrorBand::Se => ("se", "_se", "_mean"),
        ErrorBand::Ci => ("ci", "_ci95_low and _ci95_high", "_mean"),
        ErrorBand::Iqr => ("q1 and q3", "_q1 and _q3", "_median"),
    };
    let lacking: Vec<_> = y
        .iter()
        .filter(|y| {
            let columns = band_columns(y, names);
            match band {
                ErrorBand::Sd => columns.sd.is_none(),
                ErrorBand::Se => columns.se.is_none(),
                ErrorBand::Iqr => columns.iqr.is_none(),
                _ => columns.ci.is_none(),
            }
        })
        .map(String::as_str)
        .collect();
    (!lacking.is_empty()).then(|| {
        let kind = if line == "_mean" {
            "Standard deviation, standard error and confidence bands describe a mean, and go \
             around a line of an aggregation's _mean column"
        } else {
            "An interquartile band goes around a line of an aggregation's _median column"
        };
        format!(
            "No band for {}. {kind}; add {statistic} to the aggregation for its {wanted} \
             columns.",
            lacking.join(", ")
        )
    })
}

impl PlotSeries {
    /// Line paths, or none for other plot types.
    pub fn paths(&self) -> &[Vec<(f64, Option<f64>)>] {
        match &self.data {
            SeriesData::Paths(paths) => paths,
            _ => &[],
        }
    }
}

fn axis_label(field: &str) -> &str {
    match field {
        "timestamp" => "Datetime",
        "timestamp_utc" => "Datetime (UTC)",
        "window_start" => "Window start",
        crate::model::ELAPSED => "Elapsed",
        _ => calendar_title(field).unwrap_or(field),
    }
}

/// A calendar part's axis title, such as "Hour of day" for `hour_of_day`.
pub fn calendar_title(field: &str) -> Option<&'static str> {
    crate::table_view::CalendarComponent::ALL
        .into_iter()
        .find(|component| component.field() == field)
        .map(|component| component.axis_label())
}

/// Names for the values of a calendar part on an axis: weekdays (Monday is 0)
/// and months (January is 1). Other parts are labelled with their numbers.
pub fn calendar_names(field: &str) -> Option<Vec<(f64, &'static str)>> {
    const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    match field {
        "weekday" => Some((0..).map(f64::from).zip(WEEKDAYS).collect()),
        "month_of_year" => Some((1..).map(f64::from).zip(MONTHS).collect()),
        _ => None,
    }
}

impl LineIdentity {
    pub fn group_value(&self, field: &str) -> Option<&Value> {
        self.groups
            .iter()
            .find_map(|(name, value)| (name == field).then_some(value))
    }

    /// The Y column the series plots.
    pub fn y(&self) -> &str {
        &self.y
    }

    /// The grouping columns and their values, in order.
    pub fn groups(&self) -> &[(String, Value)] {
        &self.groups
    }

    /// The grouping columns this identity distinguishes, in order.
    pub fn group_fields(&self) -> Vec<&str> {
        self.groups
            .iter()
            .map(|(field, _)| field.as_str())
            .collect()
    }

    /// The same line without the given grouping columns, such as the columns
    /// that already split a plot into panels.
    pub fn without(&self, fields: &[String]) -> Self {
        Self {
            x: self.x.clone(),
            y: self.y.clone(),
            groups: self
                .groups
                .iter()
                .filter(|(field, _)| !fields.contains(field))
                .cloned()
                .collect(),
        }
    }

    pub fn label(&self, general: &PlotGeneral) -> String {
        let mut parts = Vec::new();
        // Several box or bar X columns combine into one category axis.
        let several_x =
            general.x.len() > 1 && matches!(general.plot_type, PlotType::Line | PlotType::Scatter);
        match (several_x, general.y.len() > 1) {
            (true, true) => parts.push(format!(
                "{} vs {}",
                axis_label(&self.y),
                axis_label(&self.x)
            )),
            (true, false) => parts.push(axis_label(&self.x).into()),
            (false, true) => parts.push(axis_label(&self.y).into()),
            // A map's one series is its readings, not its latitude column.
            (false, false) if self.groups.is_empty() && general.plot_type == PlotType::Map => {
                parts.push("Readings".into())
            }
            (false, false) if self.groups.is_empty() => parts.push(axis_label(&self.y).into()),
            _ => {}
        }
        parts.extend(self.groups.iter().map(|(field, value)| {
            if *value == Value::Missing {
                "Missing".into()
            } else {
                display_view_cell(field, value.clone())
            }
        }));
        parts.join(" - ")
    }
}

/// Read the series a plot draws from the table view.
pub fn prepare_plot(
    workspace: &Path,
    revision: &Revision,
    table: &TableSettings,
    plot: &PlotSettings,
) -> Result<Vec<PlotSeries>> {
    let view = view_columns(revision, table);
    let kinds = table_field_kinds(revision, table, &view.selected)?;
    let issues = validate_plot(&view.selected, &kinds, plot);
    ensure!(
        issues.is_empty(),
        "{}",
        issues
            .general
            .into_iter()
            .chain(issues.grouping)
            .collect::<Vec<_>>()
            .join("\n"),
    );
    let events = plot.general.plot_type == PlotType::Events;
    if plot.general.plot_type == PlotType::Map {
        return prepare_map(workspace, revision, table, plot, &view.available);
    }
    if plot.general.plot_type != PlotType::Line && !events {
        return prepare_values(workspace, revision, table, plot);
    }
    // Lines are drawn over datetimes, or over numbers such as calendar parts.
    let time_x = plot.general.x.iter().all(|x| {
        view.selected
            .iter()
            .position(|name| name == x)
            .is_some_and(|index| kinds[index] == FieldKind::Timestamp)
    });

    let mut fields = Vec::new();
    let mut include = |name: &str| {
        if let Some(position) = fields.iter().position(|column| column == name) {
            return position;
        }
        let position = fields.len();
        fields.push(name.to_owned());
        position
    };
    let group_slots: Vec<_> = plot.groups.iter().map(|name| include(name)).collect();
    let x_slots: Vec<_> = plot.general.x.iter().map(|name| include(name)).collect();
    let y_slots: Vec<_> = plot.general.y.iter().map(|name| include(name)).collect();
    // Band columns are read whenever the table has them, so choosing a band
    // only redraws the plot.
    let band_slots: Vec<[Option<usize>; 6]> = plot
        .general
        .y
        .iter()
        .map(|y| {
            let columns = band_columns(y, &view.selected);
            [
                columns.sd.as_deref().map(&mut include),
                columns.se.as_deref().map(&mut include),
                columns.ci.as_ref().map(|(low, _)| include(low)),
                columns.ci.as_ref().map(|(_, high)| include(high)),
                columns.iqr.as_ref().map(|(low, _)| include(low)),
                columns.iqr.as_ref().map(|(_, high)| include(high)),
            ]
        })
        .collect();
    // An events plot reads its marker column to find where it changes.
    let marker_slot = events
        .then(|| plot.general.marker.first())
        .flatten()
        .map(|name| include(name));
    let id_slot = view
        .available
        .iter()
        .any(|name| name == IDENTIFIER)
        .then(|| include(IDENTIFIER));
    // Readings over source-local time follow the clock of their source, which
    // goes back an hour once a year and forward once: lines follow them in
    // real (UTC) time, so the repeated hour is a second trace rather than a
    // zigzag between two hours, and the skipped hour is no gap.
    let real_slot = (time_x
        && !table.is_aggregated()
        && table.time_basis == crate::table_view::TimeBasis::SourceLocal
        && revision.has_local_time()
        && plot.general.x.iter().any(|x| x == "timestamp"))
    .then(|| include("timestamp_utc"));
    let mut projection = table.clone();
    projection.sort = None;
    projection.fields = Some(fields);
    let index = ViewIndex::new(workspace, revision, &projection)?;

    let columns = DatasetColumns::new(revision);
    let mut legacy_cache = None;
    let mut source_intervals = BTreeMap::<String, (usize, Vec<Option<i64>>)>::new();
    let window_ms = table.aggregation_time_bin().map(|bin| bin.width_ms());
    /// Each path's points, their bands, the real times of readings over
    /// source-local time, and an events plot's marker values.
    type Paths = BTreeMap<
        (Value, Option<usize>, Option<i64>),
        (Vec<(f64, Option<f64>)>, Vec<Band>, Vec<f64>, Vec<Value>),
    >;
    // Intern grouping values once per row and retain an independent path map
    // for each axis pairing. Rows without valid measurements never form a legend item.
    let mut groups: BTreeMap<Vec<Value>, Vec<Paths>> = BTreeMap::new();
    let pair_count = x_slots.len() * y_slots.len();
    index.for_each_batch(workspace, revision, |source, batch| {
        let fallback_id = source
            .and_then(|source| source.tags.get(IDENTIFIER))
            .map_or(Value::Missing, |id| Value::Text(id.clone()));
        let intervals = if let Some(source) = source {
            let next_id = source_intervals.len();
            let entry = match source_intervals.entry(source.key.clone()) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => entry.insert((
                    next_id,
                    field_intervals(
                        workspace,
                        &mut legacy_cache,
                        &columns,
                        source,
                        table,
                        &plot.general.y,
                    )?,
                )),
            };
            Some(&*entry)
        } else {
            None
        };
        for (offset, row) in batch.into_iter().enumerate() {
            if offset % 1024 == 0 {
                check_cancelled()?;
            }
            let x_value = |value: &Value| match *value {
                Value::Timestamp(time) if time_x => Some(time as f64),
                Value::Number(number) if !time_x && number.is_finite() => Some(number),
                Value::Record(number) if !time_x => Some(number as f64),
                Value::Duration(millis) if !time_x => Some(crate::duration::hours(millis)),
                _ => None,
            };
            if !x_slots.iter().any(|&slot| x_value(&row[slot]).is_some()) {
                continue;
            }
            let key = group_slots.iter().map(|&slot| row[slot].clone()).collect();
            let pairs = groups
                .entry(key)
                .or_insert_with(|| vec![Paths::new(); pair_count]);
            let identifier = id_slot.map_or(&fallback_id, |slot| &row[slot]);
            for ((x, &x_slot), pairs) in plot
                .general
                .x
                .iter()
                .zip(&x_slots)
                .zip(pairs.chunks_mut(y_slots.len()))
            {
                let Some(time) = x_value(&row[x_slot]) else {
                    continue;
                };
                let real = match (real_slot, x.as_str()) {
                    (Some(slot), "timestamp") => match row[slot] {
                        Value::Timestamp(utc) => utc as f64,
                        _ => time,
                    },
                    _ => time,
                };
                for (y_index, (&y_slot, paths)) in y_slots.iter().zip(pairs).enumerate() {
                    let number = match row[y_slot] {
                        Value::Number(n) if n.is_finite() => Some(n),
                        Value::Record(n) => Some(n as f64),
                        Value::Duration(millis) => Some(crate::duration::hours(millis)),
                        _ => None,
                    };
                    let interval = match x.as_str() {
                        _ if !time_x => None,
                        WINDOW_START => window_ms,
                        "timestamp" | "timestamp_utc" => {
                            intervals.and_then(|(_, intervals)| intervals[y_index])
                        }
                        _ => None,
                    };
                    if number.is_none() && interval.is_some() {
                        continue;
                    }
                    // Known cadences are measured per source. Keep those paths independent
                    // even when a user assigns several sources the same identifier.
                    let source_key = interval.and(intervals).map(|(id, _)| *id);
                    let [sd, se, low, high, q1, q3] = band_slots[y_index]
                        .map(|slot| slot.and_then(|slot| self::number(&row[slot])));
                    let spread = |spread: Option<f64>| {
                        number
                            .zip(spread)
                            .map(|(value, spread)| (value - spread, value + spread))
                    };
                    let path = paths
                        .entry((identifier.clone(), source_key, interval))
                        .or_default();
                    path.0.push((time, number));
                    path.1
                        .push([spread(sd), spread(se), low.zip(high), q1.zip(q3)]);
                    path.2.push(real);
                    if let Some(slot) = marker_slot {
                        path.3.push(row[slot].clone());
                    }
                }
            }
        }
        Ok(())
    })?;

    let mut series = Vec::new();
    for (values, pairs) in groups {
        let groups: Vec<_> = plot.groups.iter().cloned().zip(values).collect();
        let columns = plot
            .general
            .x
            .iter()
            .flat_map(|x| plot.general.y.iter().map(move |y| (x, y)));
        for ((x, y), paths) in columns.zip(pairs) {
            check_cancelled()?;
            let identity = LineIdentity {
                x: x.clone(),
                y: y.clone(),
                groups: groups.clone(),
            };
            let ((paths, bands), marker_changes): ((Vec<_>, Vec<_>), Vec<_>) = paths
                .into_iter()
                .filter(|(_, (path, _, _, _))| path.iter().any(|point| point.1.is_some()))
                .map(
                    |((_, _, interval), (mut path, mut band, mut real, mut markers))| {
                        // In real time order: the readings' own times, or their X.
                        let follows_clock = real_slot.is_some() && x == "timestamp";
                        if !real.is_sorted() {
                            let mut order: Vec<_> = path
                                .into_iter()
                                .zip(band)
                                .zip(real)
                                .enumerate()
                                .map(|(index, ((point, spread), real))| {
                                    (point, spread, real, index)
                                })
                                .collect();
                            // Stable, so readings at one time keep their table order.
                            order.sort_by(|(_, _, a, _), (_, _, b, _)| a.total_cmp(b));
                            let mut unsorted = std::mem::take(&mut markers);
                            (path, band, real) = (Vec::new(), Vec::new(), Vec::new());
                            for (point, spread, time, index) in order {
                                path.push(point);
                                band.push(spread);
                                real.push(time);
                                if let Some(marker) = unsorted.get_mut(index) {
                                    markers.push(std::mem::replace(marker, Value::Missing));
                                }
                            }
                        }
                        // Where the marker changes, after its first reading, whose
                        // value may have started before the readings did.
                        let changes: Vec<(f64, Value)> = markers
                            .windows(2)
                            .zip(&path[1..])
                            .filter(|(pair, _)| pair[0] != pair[1])
                            .map(|(pair, point)| (point.0, pair[1].clone()))
                            .collect();
                        let (path, band) = with_gaps(path, band, real, interval, follows_clock);
                        ((path, band), changes)
                    },
                )
                .unzip();
            if !paths.is_empty() {
                let y_index = plot
                    .general
                    .y
                    .iter()
                    .position(|other| other == y)
                    .unwrap_or(0);
                let slots = band_slots[y_index];
                let band = |kind: usize, available: bool| -> Vec<BandPath> {
                    if !available {
                        return Vec::new();
                    }
                    bands
                        .iter()
                        .map(|band: &Vec<Band>| band.iter().map(|spread| spread[kind]).collect())
                        .collect()
                };
                series.push(PlotSeries {
                    label: identity.label(&plot.general),
                    identity,
                    data: SeriesData::Paths(paths),
                    time_x,
                    marker_changes,
                    bands: Bands {
                        sd: band(0, slots[0].is_some()),
                        se: band(1, slots[1].is_some()),
                        ci: band(2, slots[2].is_some()),
                        iqr: band(3, slots[4].is_some()),
                    },
                });
            }
        }
    }
    Ok(series)
}

/// The spreads of a line's bands at one reading: SD, SE, CI and IQR.
type Band = [Option<(f64, f64)>; 4];

/// A path with breaks where a reading comes too late after the one before
/// it for its known interval, and where the clock goes back, as readings
/// over source-local time do when the repeated hour starts again.
fn with_gaps(
    path: Vec<(f64, Option<f64>)>,
    band: Vec<Band>,
    real: Vec<f64>,
    interval: Option<i64>,
    follows_clock: bool,
) -> (Vec<(f64, Option<f64>)>, Vec<Band>) {
    let max_gap = interval.map(|interval| interval.saturating_add((interval / 4).max(1)) as f64);
    if max_gap.is_none() && !follows_clock {
        return (path, band);
    }
    let mut previous: Option<(f64, f64)> = None;
    let mut with_breaks = Vec::with_capacity(path.len());
    let mut band_breaks = Vec::with_capacity(band.len());
    for ((point, spread), time) in path.into_iter().zip(band).zip(real) {
        let broken = previous.is_some_and(|(x, previous)| {
            max_gap.is_some_and(|gap| time - previous > gap) || (follows_clock && point.0 < x)
        });
        if broken {
            with_breaks.push((point.0, None));
            band_breaks.push([None; 4]);
        }
        previous = Some((point.0, time));
        with_breaks.push(point);
        band_breaks.push(spread);
    }
    (with_breaks, band_breaks)
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) if number.is_finite() => Some(*number),
        Value::Record(number) => Some(*number as f64),
        // Durations are drawn in hours.
        Value::Duration(millis) => Some(crate::duration::hours(*millis)),
        _ => None,
    }
}

/// Between the values of a box or bar category made of several X columns.
/// It sorts before any character a value shows, so categories sort by their
/// first column's value and then the next.
pub const CATEGORY_SEPARATOR: char = '\u{1}';

/// Scatter points, or the readings in each category, for each group and pair
/// of columns. Rows without a category are left out, as without a reading.
/// Several box or bar X columns make one category of each combination of
/// values.
/// A map's readings: each series' usable coordinates, with the colour
/// column's value, the reading's real time and its source, for tracks.
fn prepare_map(
    workspace: &Path,
    revision: &Revision,
    table: &TableSettings,
    plot: &PlotSettings,
    available: &[String],
) -> Result<Vec<PlotSeries>> {
    let mut fields = Vec::new();
    let mut include = |name: &str| {
        if let Some(position) = fields.iter().position(|column| column == name) {
            return position;
        }
        fields.push(name.to_owned());
        fields.len() - 1
    };
    let group_slots: Vec<_> = plot.groups.iter().map(|name| include(name)).collect();
    let (Some(lon), Some(lat)) = (plot.general.x.first(), plot.general.y.first()) else {
        anyhow::bail!("Select the longitude (X) and latitude (Y) columns");
    };
    let lon_slot = include(lon);
    let lat_slot = include(lat);
    let value_slot = plot.general.color.first().map(|name| include(name));
    // Tracks follow real time: UTC where sources keep their own clocks,
    // and each window's start after an aggregation.
    let has = |name: &str| available.iter().any(|field| field == name);
    let time_field = if table.is_aggregated() {
        has(WINDOW_START).then_some(WINDOW_START)
    } else if revision.has_local_time() && has("timestamp_utc") {
        Some("timestamp_utc")
    } else {
        has("timestamp").then_some("timestamp")
    };
    let time_slot = time_field.map(&mut include);
    let id_slot = has(IDENTIFIER).then(|| include(IDENTIFIER));
    let mut projection = table.clone();
    projection.sort = None;
    projection.fields = Some(fields);
    let index = ViewIndex::new(workspace, revision, &projection)?;
    // Each group's readings, and its sources' track numbers.
    type Tracks = BTreeMap<Value, u32>;
    let mut groups: BTreeMap<Vec<Value>, (Vec<MapPoint>, Tracks)> = BTreeMap::new();
    index.for_each_batch(workspace, revision, |source, batch| {
        let fallback = source.map_or(Value::Missing, |source| Value::Text(source.key.clone()));
        for (offset, row) in batch.into_iter().enumerate() {
            if offset % 4096 == 0 {
                check_cancelled()?;
            }
            let (Some(lon), Some(lat)) = (number(&row[lon_slot]), number(&row[lat_slot])) else {
                continue;
            };
            if !MapPoint::usable(lon, lat) {
                continue;
            }
            let key: Vec<Value> = group_slots.iter().map(|&slot| row[slot].clone()).collect();
            let (points, tracks) = groups.entry(key).or_default();
            let source = id_slot.map_or_else(|| fallback.clone(), |slot| row[slot].clone());
            let next = tracks.len() as u32;
            let track = *tracks.entry(source).or_insert(next);
            points.push(MapPoint {
                lon,
                lat,
                value: value_slot
                    .and_then(|slot| number(&row[slot]))
                    .unwrap_or(f64::NAN),
                time: time_slot.and_then(|slot| match row[slot] {
                    Value::Timestamp(time) => Some(time),
                    _ => None,
                }),
                track,
            });
        }
        Ok(())
    })?;
    Ok(groups
        .into_iter()
        .filter(|(_, (points, _))| !points.is_empty())
        .map(|(key, (points, _))| {
            let identity = LineIdentity {
                x: lon.clone(),
                y: lat.clone(),
                groups: plot.groups.iter().cloned().zip(key).collect(),
            };
            PlotSeries {
                bands: Bands::default(),
                time_x: false,
                marker_changes: Vec::new(),
                label: identity.label(&plot.general),
                identity,
                data: SeriesData::Map(points),
            }
        })
        .collect())
}

fn prepare_values(
    workspace: &Path,
    revision: &Revision,
    table: &TableSettings,
    plot: &PlotSettings,
) -> Result<Vec<PlotSeries>> {
    let scatter = plot.general.plot_type == PlotType::Scatter;
    // Heatmaps and paired plots gather the readings of each column and
    // row (or pair) value.
    let heatmap = matches!(plot.general.plot_type, PlotType::Heatmap | PlotType::Paired);
    // Histograms ignore any X columns kept from another plot type.
    let x_fields: &[String] = if plot.general.plot_type == PlotType::Histogram {
        &[]
    } else {
        &plot.general.x
    };
    let mut fields = Vec::new();
    let mut include = |name: &str| {
        if let Some(position) = fields.iter().position(|column| column == name) {
            return position;
        }
        fields.push(name.to_owned());
        fields.len() - 1
    };
    let group_slots: Vec<_> = plot.groups.iter().map(|name| include(name)).collect();
    let x_slots: Vec<_> = x_fields.iter().map(|name| include(name)).collect();
    let y_slots: Vec<_> = plot.general.y.iter().map(|name| include(name)).collect();
    let row_slot = heatmap
        .then(|| plot.general.rows.first().map(|name| include(name)))
        .flatten();
    let mut projection = table.clone();
    projection.sort = None;
    projection.fields = Some(fields);
    let index = ViewIndex::new(workspace, revision, &projection)?;

    // Scatter plots pair every X column with every Y column; the others pair
    // their one category column, or none, with each Y column.
    let x_count = if scatter { x_slots.len() } else { 1 };
    let pairs = x_count * y_slots.len();
    type Points = Vec<(f64, f64)>;
    type Categories = BTreeMap<Value, Vec<f64>>;
    let mut points: BTreeMap<Vec<Value>, Vec<Points>> = BTreeMap::new();
    let mut values: BTreeMap<Vec<Value>, Vec<Categories>> = BTreeMap::new();
    type Cells = BTreeMap<(Value, Value), Vec<f64>>;
    let mut cells: BTreeMap<Vec<Value>, Vec<Cells>> = BTreeMap::new();
    index.for_each_batch(workspace, revision, |_, batch| {
        for (offset, row) in batch.into_iter().enumerate() {
            if offset % 1024 == 0 {
                check_cancelled()?;
            }
            let key: Vec<_> = group_slots.iter().map(|&slot| row[slot].clone()).collect();
            if let (Some(row_slot), Some(&x_slot)) = (row_slot, x_slots.first()) {
                // Rows without a column or row value fall in no cell.
                if row[x_slot] == Value::Missing || row[row_slot] == Value::Missing {
                    continue;
                }
                let series = cells
                    .entry(key)
                    .or_insert_with(|| vec![Cells::new(); y_slots.len()]);
                for (y_index, &y_slot) in y_slots.iter().enumerate() {
                    if let Some(y) = number(&row[y_slot]) {
                        series[y_index]
                            .entry((row[x_slot].clone(), row[row_slot].clone()))
                            .or_default()
                            .push(y);
                    }
                }
            } else if scatter {
                let series = points
                    .entry(key)
                    .or_insert_with(|| vec![Points::new(); pairs]);
                for (x_index, &x_slot) in x_slots.iter().enumerate() {
                    let Some(x) = number(&row[x_slot]) else {
                        continue;
                    };
                    for (y_index, &y_slot) in y_slots.iter().enumerate() {
                        if let Some(y) = number(&row[y_slot]) {
                            series[x_index * y_slots.len() + y_index].push((x, y));
                        }
                    }
                }
            } else {
                let category = match x_slots.as_slice() {
                    [] => Value::Missing,
                    [slot] if row[*slot] == Value::Missing => continue,
                    [slot] => row[*slot].clone(),
                    // A combination of several columns' values, which sorts
                    // by the first column's value and then the next.
                    slots => {
                        if slots.iter().any(|&slot| row[slot] == Value::Missing) {
                            continue;
                        }
                        Value::Text(
                            slots
                                .iter()
                                .zip(x_fields)
                                .map(|(&slot, field)| display_view_cell(field, row[slot].clone()))
                                .collect::<Vec<_>>()
                                .join(&CATEGORY_SEPARATOR.to_string()),
                        )
                    }
                };
                let series = values
                    .entry(key)
                    .or_insert_with(|| vec![Categories::new(); pairs]);
                for (y_index, &y_slot) in y_slots.iter().enumerate() {
                    if let Some(y) = number(&row[y_slot]) {
                        series[y_index].entry(category.clone()).or_default().push(y);
                    }
                }
            }
        }
        Ok(())
    })?;

    // Heatmap axes: the distinct values across every series and panel.
    for (axis, field, pick) in [
        (
            "columns",
            x_fields.first(),
            (|key| &key.0) as fn(&(Value, Value)) -> &Value,
        ),
        ("rows", plot.general.rows.first(), |key| &key.1),
    ] {
        let distinct: std::collections::BTreeSet<&Value> = cells
            .values()
            .flatten()
            .flat_map(|series| series.keys().map(pick))
            .collect();
        ensure!(
            distinct.len() <= MAX_HEATMAP_VALUES,
            "The plot has {} {axis} ({} distinct values of {}); it shows at most {}. \
             Aggregate first, such as by a time bin or calendar parts.",
            distinct.len(),
            distinct.len(),
            field.map_or("", String::as_str),
            MAX_HEATMAP_VALUES
        );
    }
    let category_field = if scatter { None } else { x_fields.first() };
    let identity = |values: &[Value], x: Option<&String>, y: &String| LineIdentity {
        x: x.cloned().unwrap_or_default(),
        y: y.clone(),
        groups: plot
            .groups
            .iter()
            .cloned()
            .zip(values.iter().cloned())
            .collect(),
    };
    let mut series = Vec::new();
    for (key, pairs) in points {
        let columns = x_fields
            .iter()
            .flat_map(|x| plot.general.y.iter().map(move |y| (x, y)));
        for ((x, y), points) in columns.zip(pairs) {
            if !points.is_empty() {
                let identity = identity(&key, Some(x), y);
                series.push(PlotSeries {
                    bands: Bands::default(),
                    time_x: false,
                    marker_changes: Vec::new(),
                    label: identity.label(&plot.general),
                    identity,
                    data: SeriesData::Points(points),
                });
            }
        }
    }
    for (key, pairs) in cells {
        for (y, cells) in plot.general.y.iter().zip(pairs) {
            if !cells.is_empty() {
                let identity = identity(&key, category_field, y);
                series.push(PlotSeries {
                    bands: Bands::default(),
                    time_x: false,
                    marker_changes: Vec::new(),
                    label: identity.label(&plot.general),
                    identity,
                    data: SeriesData::Cells(cells.into_iter().collect()),
                });
            }
        }
    }
    for (key, pairs) in values {
        for (y, categories) in plot.general.y.iter().zip(pairs) {
            if !categories.is_empty() {
                let identity = identity(&key, category_field, y);
                series.push(PlotSeries {
                    bands: Bands::default(),
                    time_x: false,
                    marker_changes: Vec::new(),
                    label: identity.label(&plot.general),
                    identity,
                    data: SeriesData::Values(categories.into_iter().collect()),
                });
            }
        }
    }
    Ok(series)
}

/// The unit of a table column from the dataset schema. Aggregated statistics
/// keep the unit of their value column, apart from counts, and grouping columns
/// keep theirs. A column replaced by a column edit has no known unit.
pub fn column_unit(revision: &Revision, table: &TableSettings, field: &str) -> Option<String> {
    // Durations are drawn in hours, whatever column they are in.
    if crate::query::table_filter_kind(revision, table, field)
        .is_ok_and(|kind| kind == FieldKind::Duration)
    {
        return Some("h".to_owned());
    }
    let schema = DatasetColumns::new(revision).schema;
    let units: BTreeMap<_, _> = schema
        .fields
        .iter()
        .filter(|field| !field.unit.is_empty())
        .map(|field| (field.name.as_str(), field.unit.as_str()))
        .chain([(crate::model::ELAPSED, "h")])
        .collect();
    fn resolve(units: &BTreeMap<&str, &str>, table: &TableSettings, field: &str) -> Option<String> {
        if table.column_edits.iter().any(|edit| edit.target() == field) {
            return None;
        }
        let Some(stage) = table.aggregate.as_deref() else {
            return units.get(field).map(|unit| (*unit).to_owned());
        };
        let specification = &stage.specification;
        if specification.group_by.iter().any(|name| name == field) {
            return resolve(units, &stage.input, field);
        }
        specification.values.iter().find_map(|value| {
            specification
                .statistics
                .iter()
                .find(|statistic| format!("{value}_{}", statistic.name()) == field)
                .and_then(|statistic| match statistic {
                    Statistic::Count => None,
                    Statistic::Completeness | Statistic::PctAbove => Some("%".to_owned()),
                    // A duration, whatever the value's unit.
                    Statistic::TimeAbove => None,
                    _ => resolve(units, &stage.input, value),
                })
        })
    }
    resolve(&units, table, field)
}

fn field_intervals(
    workspace: &Path,
    legacy_cache: &mut Option<rusqlite::Connection>,
    columns: &DatasetColumns,
    source: &Source,
    table: &TableSettings,
    y_fields: &[String],
) -> Result<Vec<Option<i64>>> {
    let fields: Vec<_> = y_fields
        .iter()
        .map(|y| {
            if table.column_edits.iter().any(|edit| edit.target() == y) {
                return None;
            }
            // A per-reading calculated column follows the cadence of the
            // measurement it is calculated from.
            let original = columns
                .original_field(source, y)
                .map(str::to_owned)
                .or_else(|| {
                    crate::calculated::measured_input(source, columns.calculated_field(source, y)?)
                })?;
            source
                .schema
                .fields
                .iter()
                .find(|field| field.name == original && field.kind == Kind::Number)
        })
        .collect();
    let inferred;
    let cadence = if let Some(cadence) = &source.field_cadence_ms {
        cadence
    } else {
        let mut unresolved = fields
            .iter()
            .flatten()
            .filter(|field| field.sampling_seconds.is_none())
            .map(|field| field.name.as_str())
            .peekable();
        if unresolved.peek().is_none() {
            inferred = BTreeMap::new();
        } else {
            if legacy_cache.is_none() {
                *legacy_cache = Some(catalog(workspace)?);
            }
            inferred = crate::cadence::load(
                legacy_cache.as_ref().unwrap(),
                workspace,
                source,
                unresolved,
                check_cancelled,
            )?;
        }
        &inferred
    };
    Ok(fields
        .into_iter()
        .map(|field| {
            let field = field?;
            field
                .sampling_seconds
                .filter(|seconds| *seconds > 0)
                .map(|seconds| i64::from(seconds) * 1000)
                .or_else(|| {
                    cadence
                        .get(&field.name)
                        .copied()
                        .filter(|interval| *interval > 0)
                })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ingest,
        model::Config,
        plot_view::PlotGeneral,
        table_view::{Aggregation, OwnedFilter, Statistic, TableEdit, TableHistory, TableLayout},
    };
    use std::fs;

    #[test]
    fn line_groups_share_a_label_but_paths_stay_separate_and_empty_pairs_are_omitted() -> Result<()>
    {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("logs");
        let kitchen = root.join("House").join("Kitchen");
        let bedroom = root.join("House").join("Bedroom");
        fs::create_dir_all(&kitchen)?;
        fs::create_dir_all(&bedroom)?;
        fs::write(kitchen.join("a.csv"),
            "timestamp,pm25,temperature_c,status\n2026-10-01T00:00:00Z,1,20,Near\n2026-10-01T00:01:00Z,NA,20,Near\n2026-10-01T00:02:00Z,2,20,Near\n2026-10-01T00:03:00Z,NA,NA,Empty\n")?;
        fs::write(
            kitchen.join("b.csv"),
            "timestamp,pm25,temperature_c,status\n2026-10-01T00:03:00Z,4,21,Near\n",
        )?;
        fs::write(
            bedroom.join("c.csv"),
            "timestamp,pm25,temperature_c,status\n2026-10-01T00:00:00Z,3,NA,Far\n",
        )?;
        let workspace = temp.path().join("cache");
        let config = Config::load(Path::new("demo/schemas.toml"))?;
        let revision = ingest::scan(&root, &workspace, &config)?;
        assert_eq!(revision.sources.len(), 3);
        let pm = "particle-monitor_PM2.5";
        let temperature = "particle-monitor_Temperature";
        let status = "particle-monitor_Status";
        let mut plot = PlotSettings {
            general: PlotGeneral {
                plot_type: PlotType::Line,
                x: vec!["timestamp".into()],
                y: vec![pm.into()],
                rows: Vec::new(),
                marker: Vec::new(),
                color: Vec::new(),
            },
            groups: [status.into(), "room".into()].into(),
            ..PlotSettings::default()
        };
        let mut history = TableHistory::new(TableLayout::Full);
        let lines = prepare_plot(&workspace, &revision, &history.settings()?, &plot)?;
        assert_eq!(lines.len(), 2);
        let kitchen_line = lines
            .iter()
            .find(|line| line.label == "Near - Kitchen")
            .unwrap();
        assert_eq!(kitchen_line.paths().len(), 2);
        assert!(kitchen_line.paths().iter().any(|path| path
            .iter()
            .map(|point| point.1)
            .collect::<Vec<_>>()
            == [Some(1.0), None, Some(2.0)]));
        assert!(kitchen_line
            .paths()
            .iter()
            .any(|path| path[0].1 == Some(4.0)));
        plot.general.y.push(temperature.into());
        let lines = prepare_plot(&workspace, &revision, &history.settings()?, &plot)?;
        assert_eq!(lines.len(), 3);
        assert!(lines
            .iter()
            .any(|line| line.label == format!("{temperature} - Near - Kitchen")));
        assert!(!lines
            .iter()
            .any(|line| line.label == format!("{temperature} - Far - Bedroom")));

        history.push(TableEdit::AddFilter {
            filter: OwnedFilter {
                field: "room".into(),
                condition: crate::dataset::Condition::Eq(Value::Text("Outside".into())),
            },
        })?;
        assert!(prepare_plot(&workspace, &revision, &history.settings()?, &plot)?.is_empty());
        history.undo();
        history.push(TableEdit::Aggregate {
            specification: Aggregation {
                confidence: 95,
                group_by: vec!["room".into()],
                values: vec![pm.into()],
                statistics: vec![Statistic::Mean, Statistic::Count],
                time: None,
                calendar: None,
                completeness: None,
                events: None,
                threshold: None,
                time_basis: Default::default(),
                empty_windows: false,
            },
        })?;
        let table = history.settings()?;
        assert_eq!(
            column_unit(&revision, &table, &format!("{pm}_mean")).as_deref(),
            Some("µg/m³")
        );
        assert_eq!(column_unit(&revision, &table, &format!("{pm}_count")), None);
        let raw = TableHistory::new(TableLayout::Full).settings()?;
        assert_eq!(
            column_unit(&revision, &raw, temperature).as_deref(),
            Some("°C")
        );
        assert_eq!(column_unit(&revision, &raw, "room"), None);
        let fields = view_columns(&revision, &table).selected;
        let kinds = table_field_kinds(&revision, &table, &fields)?;
        let problems = validate_plot(&fields, &kinds, &plot);
        assert!(problems.general.iter().any(|issue| issue.contains(pm)));
        assert!(problems.grouping.iter().any(|issue| issue.contains(status)));
        Ok(())
    }

    #[test]
    fn bands_read_the_spread_an_aggregation_adds_next_to_a_mean() -> Result<()> {
        let names: Vec<String> = [
            "window_start",
            "pm_mean",
            "pm_std",
            "pm_se",
            "pm_ci90_low",
            "pm_ci90_high",
            "pm_ci95_low",
            "pm_ci95_high",
            "pm_median",
            "pm_q1",
            "pm_q3",
            "t_mean",
            "t_median",
            "t_q1",
            "t_ci80_low",
        ]
        .map(str::to_owned)
        .into();
        assert_eq!(
            band_columns("pm_mean", &names),
            BandColumns {
                sd: Some("pm_std".into()),
                se: Some("pm_se".into()),
                ci: Some(("pm_ci95_low".into(), "pm_ci95_high".into())),
                iqr: None,
            }
        );
        // A median line has only its quartiles: the spread and interval
        // describe the mean, not the median.
        assert_eq!(
            band_columns("pm_median", &names),
            BandColumns {
                iqr: Some(("pm_q1".into(), "pm_q3".into())),
                ..BandColumns::default()
            }
        );
        // An interval or quartile range needs both ends; a raw column has no
        // band.
        assert_eq!(band_columns("t_mean", &names), BandColumns::default());
        assert_eq!(band_columns("t_median", &names), BandColumns::default());
        assert_eq!(band_columns("pm", &names), BandColumns::default());
        assert!(band_issue(&names, &["pm_median".into()], ErrorBand::Iqr).is_none());
        let issue = band_issue(&names, &["pm_median".into()], ErrorBand::Ci).unwrap();
        assert!(issue.contains("describe a mean"), "{issue}");
        let issue = band_issue(&names, &["pm_mean".into()], ErrorBand::Iqr).unwrap();
        assert!(
            issue.contains("_median column") && issue.contains("add q1 and q3"),
            "{issue}"
        );
        assert!(band_issue(&names, &["pm_mean".into()], ErrorBand::Ci).is_none());
        let issue = band_issue(
            &names,
            &["pm_mean".into(), "t_median".into()],
            ErrorBand::Se,
        )
        .unwrap();
        assert!(
            issue.contains("No band for t_median") && issue.contains("add se"),
            "{issue}"
        );
        assert!(band_issue(&names, &["pm".into()], ErrorBand::None).is_none());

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
                    Statistic::Median,
                    Statistic::Q1,
                    Statistic::Q3,
                ],
                time: Some(crate::table_view::TimeBin {
                    field: "timestamp".into(),
                    amount: 1,
                    unit: crate::table_view::TimeUnit::Hour,
                }),
                calendar: None,
                completeness: None,
                events: None,
                threshold: None,
                empty_windows: false,
            },
        })?;
        let table = history.settings()?;
        let plot = PlotSettings {
            general: PlotGeneral {
                plot_type: PlotType::Line,
                x: vec![WINDOW_START.into()],
                y: vec![format!("{pm}_mean")],
                rows: Vec::new(),
                marker: Vec::new(),
                color: Vec::new(),
            },
            groups: ["room".to_owned()].into(),
            ..PlotSettings::default()
        };
        let series = prepare_plot(&workspace, &revision, &table, &plot)?;
        assert!(!series.is_empty());
        let index = ViewIndex::new(&workspace, &revision, &table)?;
        let fields = index.fields().to_vec();
        let column = |name: String| fields.iter().position(|field| *field == name).unwrap();
        let (mean, std, low, high) = (
            column(format!("{pm}_mean")),
            column(format!("{pm}_std")),
            column(format!("{pm}_ci95_low")),
            column(format!("{pm}_ci95_high")),
        );
        let rows =
            index.read_columns(&workspace, &revision, 0..index.row_count(), 0..fields.len())?;
        let mut checked = 0;
        for line in &series {
            assert!(line.bands.get(ErrorBand::Se).is_none());
            let sd = line.bands.get(ErrorBand::Sd).expect("sd band");
            let ci = line.bands.get(ErrorBand::Ci).expect("ci band");
            for ((path, sd), ci) in line.paths().iter().zip(sd).zip(ci) {
                assert_eq!((path.len(), sd.len()), (ci.len(), path.len()));
                for ((&(time, value), sd), ci) in path.iter().zip(sd).zip(ci) {
                    let Some(value) = value else {
                        assert!(sd.is_none() && ci.is_none());
                        continue;
                    };
                    let row = rows
                        .iter()
                        .find(|row| {
                            row[0] == *line.identity.group_value("room").unwrap()
                                && row[1] == Value::Timestamp(time as i64)
                        })
                        .unwrap();
                    assert_eq!(row[mean], Value::Number(value));
                    if let (Value::Number(std), Some((below, above))) = (&row[std], sd) {
                        assert!((below - (value - std)).abs() < 1e-9);
                        assert!((above - (value + std)).abs() < 1e-9);
                        checked += 1;
                    }
                    if let Some(ci) = ci {
                        assert_eq!(
                            (Value::Number(ci.0), Value::Number(ci.1)),
                            (row[low].clone(), row[high].clone())
                        );
                    }
                }
            }
        }
        assert!(checked > 10);

        // A median line takes its quartiles, never the mean's spread.
        let mut median_plot = plot.clone();
        median_plot.general.y = vec![format!("{pm}_median")];
        let series = prepare_plot(&workspace, &revision, &table, &median_plot)?;
        let (median, q1, q3) = (
            column(format!("{pm}_median")),
            column(format!("{pm}_q1")),
            column(format!("{pm}_q3")),
        );
        let mut checked = 0;
        for line in &series {
            for band in [ErrorBand::Sd, ErrorBand::Se, ErrorBand::Ci] {
                assert!(line.bands.get(band).is_none());
            }
            let iqr = line.bands.get(ErrorBand::Iqr).expect("interquartile band");
            for (path, iqr) in line.paths().iter().zip(iqr) {
                for (&(time, value), iqr) in path.iter().zip(iqr) {
                    let Some(value) = value else { continue };
                    let row = rows
                        .iter()
                        .find(|row| {
                            row[0] == *line.identity.group_value("room").unwrap()
                                && row[1] == Value::Timestamp(time as i64)
                        })
                        .unwrap();
                    assert_eq!(row[median], Value::Number(value));
                    let (low, high) = iqr.unwrap();
                    assert_eq!(
                        (row[q1].clone(), row[q3].clone()),
                        (Value::Number(low), Value::Number(high))
                    );
                    assert!(low <= value && value <= high);
                    checked += 1;
                }
            }
        }
        assert!(checked > 10);
        Ok(())
    }

    #[test]
    fn lines_can_run_over_calendar_parts_and_other_numbers() -> Result<()> {
        use crate::table_view::{CalendarComponent, CalendarGrouping};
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
                statistics: vec![Statistic::Mean, Statistic::CiLow, Statistic::CiHigh],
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
        })?;
        let table = history.settings()?;
        let plot = |x: &str| PlotSettings {
            general: PlotGeneral {
                plot_type: PlotType::Line,
                x: vec![x.into()],
                y: vec![format!("{pm}_mean")],
                rows: Vec::new(),
                marker: Vec::new(),
                color: Vec::new(),
            },
            groups: ["room".to_owned()].into(),
            ..PlotSettings::default()
        };
        let series = prepare_plot(&workspace, &revision, &table, &plot("hour_of_day"))?;
        assert!(!series.is_empty());
        for line in &series {
            assert!(!line.time_x);
            for path in line.paths() {
                // Joined in order of the hour, without gaps for missing hours.
                assert!(path.windows(2).all(|pair| pair[0].0 < pair[1].0));
                assert!(path
                    .iter()
                    .all(|(hour, value)| (0.0..24.0).contains(hour) && value.is_some()));
            }
            assert!(line.bands.get(ErrorBand::Ci).is_some());
        }
        assert_eq!(axis_label("hour_of_day"), "Hour of day");
        assert_eq!(calendar_names("weekday").unwrap()[0], (0.0, "Mon"));
        assert_eq!(calendar_names("month_of_year").unwrap()[11], (12.0, "Dec"));
        assert!(calendar_names("hour_of_day").is_none());

        // Datetimes still draw as times; mixing the two is refused.
        let raw = TableHistory::new(TableLayout::Full).settings()?;
        let mut readings = plot("timestamp");
        readings.general.y = vec![pm.into()];
        let over_time = prepare_plot(&workspace, &revision, &raw, &readings)?;
        assert!(!over_time.is_empty() && over_time.iter().all(|line| line.time_x));
        let mut mixed = readings.clone();
        mixed.general.x.push(pm.into());
        let view = view_columns(&revision, &raw);
        let kinds = table_field_kinds(&revision, &raw, &view.selected)?;
        let issues = validate_plot(&view.selected, &kinds, &mixed);
        assert!(issues
            .general
            .iter()
            .any(|issue| issue.contains("all be datetimes, or all numbers")));
        Ok(())
    }

    #[test]
    fn heatmap_cells_hold_the_readings_of_each_column_and_row() -> Result<()> {
        use crate::table_view::{CalendarComponent, CalendarGrouping};
        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(
            Path::new("demo/logs"),
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let pm = "particle-monitor_PM2.5";
        let heatmap = |x: &str, rows: &str, y: &str, groups: &[&str]| PlotSettings {
            general: PlotGeneral {
                plot_type: PlotType::Heatmap,
                x: vec![x.into()],
                y: vec![y.into()],
                rows: vec![rows.into()],
                marker: Vec::new(),
                color: Vec::new(),
            },
            groups: groups.iter().map(|group| group.to_string()).collect(),
            ..PlotSettings::default()
        };

        // Over the raw readings, each cell holds every reading of its room and
        // site, and together they hold all of them.
        let raw = TableHistory::new(TableLayout::Full).settings()?;
        let series = prepare_plot(
            &workspace,
            &revision,
            &raw,
            &heatmap("room", "site", pm, &[]),
        )?;
        let [series] = series.as_slice() else {
            panic!("one heatmap without groups")
        };
        let SeriesData::Cells(cells) = &series.data else {
            panic!("heatmap cells")
        };
        let in_cells: usize = cells.iter().map(|(_, readings)| readings.len()).sum();
        let points = prepare_plot(
            &workspace,
            &revision,
            &raw,
            &PlotSettings {
                general: PlotGeneral {
                    plot_type: PlotType::Histogram,
                    x: Vec::new(),
                    y: vec![pm.into()],
                    rows: Vec::new(),
                    marker: Vec::new(),
                    color: Vec::new(),
                },
                ..PlotSettings::default()
            },
        )?;
        let readings: usize = points
            .iter()
            .map(|line| match &line.data {
                SeriesData::Values(values) => values.iter().map(|(_, v)| v.len()).sum(),
                _ => 0,
            })
            .sum();
        assert_eq!(in_cells, readings);
        assert!(cells
            .iter()
            .all(|((room, site), _)| matches!((room, site), (Value::Text(_), Value::Text(_)))));

        // After aggregating by weekday and hour, each cell holds one mean,
        // with a heatmap for each room.
        let mut history = TableHistory::new(TableLayout::Full);
        history.push(TableEdit::Aggregate {
            specification: Aggregation {
                confidence: 95,
                time_basis: Default::default(),
                group_by: vec!["room".into()],
                values: vec![pm.into()],
                statistics: vec![Statistic::Mean],
                time: None,
                calendar: Some(CalendarGrouping {
                    field: "timestamp".into(),
                    components: vec![CalendarComponent::Weekday, CalendarComponent::HourOfDay],
                }),
                completeness: None,
                events: None,
                threshold: None,
                empty_windows: false,
            },
        })?;
        let table = history.settings()?;
        let mean = format!("{pm}_mean");
        let series = prepare_plot(
            &workspace,
            &revision,
            &table,
            &heatmap("hour_of_day", "weekday", &mean, &["room"]),
        )?;
        assert!(!series.is_empty());
        for line in &series {
            let SeriesData::Cells(cells) = &line.data else {
                panic!("heatmap cells")
            };
            for ((hour, weekday), readings) in cells {
                assert_eq!(readings.len(), 1);
                let (Value::Record(hour), Value::Record(weekday)) = (hour, weekday) else {
                    panic!("calendar parts are whole numbers: {hour:?} {weekday:?}")
                };
                assert!((0..24).contains(hour) && (0..7).contains(weekday));
            }
        }

        // A heatmap needs one row column of a kind it can show.
        let view = view_columns(&revision, &table);
        let kinds = table_field_kinds(&revision, &table, &view.selected)?;
        let mut no_rows = heatmap("hour_of_day", "weekday", &mean, &[]);
        no_rows.general.rows.clear();
        let issues = validate_plot(&view.selected, &kinds, &no_rows);
        assert!(issues
            .general
            .iter()
            .any(|issue| issue.contains("row column")));
        let missing = heatmap("hour_of_day", "nowhere", &mean, &[]);
        let issues = validate_plot(&view.selected, &kinds, &missing);
        assert!(issues
            .general
            .iter()
            .any(|issue| issue.starts_with("Rows: nowhere")));
        let text_values = heatmap("hour_of_day", "weekday", "room", &[]);
        let issues = validate_plot(&view.selected, &kinds, &text_values);
        assert!(issues
            .general
            .iter()
            .any(|issue| issue.starts_with("Colour: room")));
        Ok(())
    }

    #[test]
    fn each_plot_type_takes_its_own_x_columns() {
        use crate::plot_view::PlotType;
        use FieldKind::*;
        let names = ["timestamp", "room", "site", "pm"].map(str::to_owned);
        let kinds = [Timestamp, Text, Text, Number];
        let issues = |plot_type, x: &[&str]| {
            let plot = PlotSettings {
                general: PlotGeneral {
                    plot_type,
                    x: x.iter().map(|field| field.to_string()).collect(),
                    y: vec!["pm".into()],
                    rows: Vec::new(),
                    marker: Vec::new(),
                    color: Vec::new(),
                },
                ..PlotSettings::default()
            };
            validate_plot(&names, &kinds, &plot).general
        };
        assert!(issues(PlotType::Line, &["timestamp"]).is_empty());
        assert!(issues(PlotType::Scatter, &["pm"]).is_empty());
        assert!(issues(PlotType::Box, &["room"]).is_empty());
        // Box and bar plots may leave out the category column, or combine
        // several.
        assert!(issues(PlotType::Bar, &[]).is_empty());
        assert!(issues(PlotType::Bar, &["room", "site"]).is_empty());
        // Their series are named as with one category column.
        let identity = LineIdentity {
            x: "room".into(),
            y: "pm".into(),
            groups: Vec::new(),
        };
        let general = |plot_type| PlotGeneral {
            plot_type,
            x: vec!["room".into(), "site".into()],
            y: vec!["pm".into()],
            rows: Vec::new(),
            marker: Vec::new(),
            color: Vec::new(),
        };
        assert_eq!(identity.label(&general(PlotType::Box)), "pm");
        assert_eq!(identity.label(&general(PlotType::Scatter)), "room");
        assert_eq!(
            issues(PlotType::Box, &["room", "timestamp"]),
            ["X axis: timestamp must be text."]
        );
        assert_eq!(
            issues(PlotType::Box, &["timestamp"]),
            ["X axis: timestamp must be text."]
        );
        assert_eq!(
            issues(PlotType::Scatter, &[]),
            ["Select a numeric X-axis column."]
        );
        // Histograms ignore X columns kept from another plot type.
        assert!(issues(PlotType::Histogram, &["timestamp"]).is_empty());
    }

    #[test]
    fn source_cadence_bridges_scheduled_blanks_but_preserves_missed_readings() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("logs");
        fs::create_dir(&root)?;
        let schema = temp.path().join("schemas.toml");
        let schema_text = r#"
tag_levels = []
[[schemas]]
id = "test"
version = 1
timestamp = "timestamp"
sampling_seconds = 30

[[schemas.fields]]
name = "inferred"
source = "inferred"
kind = "number"

[[schemas.fields]]
name = "configured"
source = "configured"
kind = "number"
sampling_seconds = 120
"#;
        fs::write(&schema, schema_text.replace("120", "0"))?;
        assert!(Config::load(&schema).is_err());
        fs::write(&schema, schema_text)?;
        let mut csv = String::from("timestamp,inferred,configured\n");
        for i in 0..=14 {
            let inferred = if i % 2 == 0 && i != 10 { "12" } else { "" };
            let configured = if [0, 4, 12].contains(&i) { "22" } else { "" };
            csv.push_str(&format!(
                "2026-10-01T00:{:02}:{:02}Z,{inferred},{configured}\n",
                i / 2,
                (i % 2) * 30
            ));
        }
        fs::write(root.join("measurements.csv"), csv)?;
        let workspace = temp.path().join("cache");
        let mut revision = ingest::scan(&root, &workspace, &Config::load(&schema)?)?;
        let inferred = revision.sources[0].field_cadence_ms.as_ref().unwrap();
        assert_eq!(inferred.get("inferred"), Some(&60_000));
        assert!(!inferred.contains_key("configured"));
        let plot = PlotSettings {
            general: PlotGeneral {
                plot_type: PlotType::Line,
                x: vec!["timestamp".into()],
                y: vec!["test_inferred".into(), "test_configured".into()],
                rows: Vec::new(),
                marker: Vec::new(),
                color: Vec::new(),
            },
            ..PlotSettings::default()
        };
        let table = TableHistory::new(TableLayout::Full).settings()?;
        let path_values = |revision: &Revision| -> Result<Vec<Vec<Option<f64>>>> {
            Ok(prepare_plot(&workspace, revision, &table, &plot)?
                .iter()
                .map(|series| series.paths()[0].iter().map(|point| point.1).collect())
                .collect())
        };
        let values = path_values(&revision)?;
        assert_eq!(
            values[0],
            [Some(12.0); 5]
                .into_iter()
                .chain([None, Some(12.0), Some(12.0)])
                .collect::<Vec<_>>()
        );
        assert_eq!(values[1], [Some(22.0), Some(22.0), None, Some(22.0)]);
        // Older revisions lack the saved field cadence.
        revision.sources[0].field_cadence_ms = None;
        catalog(&workspace)?.execute("DELETE FROM field_cadence", [])?;
        assert_eq!(path_values(&revision)?, values);
        Ok(())
    }

    #[test]
    fn old_single_axis_settings_upgrade_and_multiple_axes_label_each_pair() -> Result<()> {
        let old = r#"{"plot_type":"line","x":"timestamp","y":"pm"}"#;
        let general: PlotGeneral = serde_json::from_str(old)?;
        assert_eq!(general.x, ["timestamp"]);
        assert_eq!(general.y, ["pm"]);
        let settings = PlotSettings {
            general: PlotGeneral {
                x: vec!["timestamp".into(), "timestamp_utc".into()],
                y: vec!["pm".into(), "temperature".into()],
                ..general
            },
            ..PlotSettings::default()
        };
        let identity = LineIdentity {
            x: "timestamp_utc".into(),
            y: "pm".into(),
            groups: vec![("room".into(), Value::Text("Kitchen".into()))],
        };
        assert_eq!(
            identity.label(&settings.general),
            "pm vs Datetime (UTC) - Kitchen"
        );
        assert_eq!(
            identity.without(&["room".into()]).label(&settings.general),
            "pm vs Datetime (UTC)"
        );
        Ok(())
    }
}
