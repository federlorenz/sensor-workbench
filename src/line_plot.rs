//! Prepare grouped plot series from the same view used by the table: line
//! paths, scatter points, or the values in each category for box, bar and
//! histogram plots.
use crate::{
    dataset::{FieldKind, Value},
    model::{catalog, DatasetColumns, Kind, Revision, Source, IDENTIFIER},
    plot_view::{numerical, PlotGeneral, PlotSettings, PlotType},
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
        PlotType::Line => "datetime",
        PlotType::Scatter => "numeric",
        PlotType::Box | PlotType::Bar => "text",
        PlotType::Histogram => "",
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
    if plot.general.y.is_empty() {
        issues
            .general
            .push("Select a numeric Y-axis column.".to_owned());
    }
    for column in &plot.general.y {
        match kind(column) {
            None => issues.general.push(format!(
                "Y axis: {column} is unavailable in the current view."
            )),
            Some(kind) if !numerical(kind) => issues
                .general
                .push(format!("Y axis: {column} must be numeric.")),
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
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
pub struct LineIdentity {
    x: String,
    y: String,
    groups: Vec<(String, Value)>,
}

#[derive(Debug)]
pub enum SeriesData {
    /// Line paths, each using None entries to mark breaks between segments.
    Paths(Vec<Vec<(i64, Option<f64>)>>),
    /// Scatter points.
    Points(Vec<(f64, f64)>),
    /// The readings in each category, in category order, for box, bar and
    /// histogram plots. Histograms, and plots without a category column, have
    /// one category: `Value::Missing`.
    Values(Vec<(Value, Vec<f64>)>),
}

#[derive(Debug)]
pub struct PlotSeries {
    pub identity: LineIdentity,
    pub label: String,
    pub data: SeriesData,
}

impl PlotSeries {
    /// Line paths, or none for other plot types.
    pub fn paths(&self) -> &[Vec<(i64, Option<f64>)>] {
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
        _ => field,
    }
}

impl LineIdentity {
    pub fn group_value(&self, field: &str) -> Option<&Value> {
        self.groups
            .iter()
            .find_map(|(name, value)| (name == field).then_some(value))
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
        match (general.x.len() > 1, general.y.len() > 1) {
            (true, true) => parts.push(format!(
                "{} vs {}",
                axis_label(&self.y),
                axis_label(&self.x)
            )),
            (true, false) => parts.push(axis_label(&self.x).into()),
            (false, true) => parts.push(axis_label(&self.y).into()),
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
    if plot.general.plot_type != PlotType::Line {
        return prepare_values(workspace, revision, table, plot);
    }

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
    let id_slot = view
        .available
        .iter()
        .any(|name| name == IDENTIFIER)
        .then(|| include(IDENTIFIER));
    let mut projection = table.clone();
    projection.sort = None;
    projection.fields = Some(fields);
    let index = ViewIndex::new(workspace, revision, &projection)?;

    let columns = DatasetColumns::new(revision);
    let mut legacy_cache = None;
    let mut source_intervals = BTreeMap::<String, (usize, Vec<Option<i64>>)>::new();
    let window_ms = table.aggregation_time_bin().map(|bin| bin.width_ms());
    type Paths = BTreeMap<(Value, Option<usize>, Option<i64>), Vec<(i64, Option<f64>)>>;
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
            if !x_slots
                .iter()
                .any(|&slot| matches!(row[slot], Value::Timestamp(_)))
            {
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
                let Value::Timestamp(time) = row[x_slot] else {
                    continue;
                };
                for (y_index, (&y_slot, paths)) in y_slots.iter().zip(pairs).enumerate() {
                    let number = match row[y_slot] {
                        Value::Number(n) if n.is_finite() => Some(n),
                        Value::Record(n) => Some(n as f64),
                        _ => None,
                    };
                    let interval = match x.as_str() {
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
                    paths
                        .entry((identifier.clone(), source_key, interval))
                        .or_default()
                        .push((time, number));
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
            let paths: Vec<_> = paths
                .into_iter()
                .filter(|(_, path)| path.iter().any(|point| point.1.is_some()))
                .map(|((_, _, interval), mut path)| {
                    if !path.is_sorted_by_key(|point| point.0) {
                        path.sort_by_key(|point| point.0);
                    }
                    if let Some(interval) = interval {
                        let max_gap = interval.saturating_add((interval / 4).max(1));
                        let mut previous: Option<i64> = None;
                        let mut with_breaks = Vec::with_capacity(path.len());
                        for point in path {
                            if previous.is_some_and(|time| point.0.saturating_sub(time) > max_gap) {
                                with_breaks.push((point.0, None));
                            }
                            previous = Some(point.0);
                            with_breaks.push(point);
                        }
                        with_breaks
                    } else {
                        path
                    }
                })
                .collect();
            if !paths.is_empty() {
                series.push(PlotSeries {
                    label: identity.label(&plot.general),
                    identity,
                    data: SeriesData::Paths(paths),
                });
            }
        }
    }
    Ok(series)
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) if number.is_finite() => Some(*number),
        Value::Record(number) => Some(*number as f64),
        _ => None,
    }
}

/// Scatter points, or the readings in each category, for each group and pair
/// of columns. Rows without a category are left out, as without a reading.
fn prepare_values(
    workspace: &Path,
    revision: &Revision,
    table: &TableSettings,
    plot: &PlotSettings,
) -> Result<Vec<PlotSeries>> {
    let scatter = plot.general.plot_type == PlotType::Scatter;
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
    index.for_each_batch(workspace, revision, |_, batch| {
        for (offset, row) in batch.into_iter().enumerate() {
            if offset % 1024 == 0 {
                check_cancelled()?;
            }
            let key: Vec<_> = group_slots.iter().map(|&slot| row[slot].clone()).collect();
            if scatter {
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
                let category = match x_slots.first() {
                    Some(&slot) if row[slot] == Value::Missing => continue,
                    Some(&slot) => row[slot].clone(),
                    None => Value::Missing,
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
                    label: identity.label(&plot.general),
                    identity,
                    data: SeriesData::Points(points),
                });
            }
        }
    }
    for (key, pairs) in values {
        for (y, categories) in plot.general.y.iter().zip(pairs) {
            if !categories.is_empty() {
                let identity = identity(&key, category_field, y);
                series.push(PlotSeries {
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
    let schema = DatasetColumns::new(revision).schema;
    let units: BTreeMap<_, _> = schema
        .fields
        .iter()
        .filter(|field| !field.unit.is_empty())
        .map(|field| (field.name.as_str(), field.unit.as_str()))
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
                .and_then(|statistic| {
                    (*statistic != Statistic::Count)
                        .then(|| resolve(units, &stage.input, value))
                        .flatten()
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
                group_by: vec!["room".into()],
                values: vec![pm.into()],
                statistics: vec![Statistic::Mean, Statistic::Count],
                time: None,
                calendar: None,
                completeness: None,
                time_basis: Default::default(),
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
                },
                ..PlotSettings::default()
            };
            validate_plot(&names, &kinds, &plot).general
        };
        assert!(issues(PlotType::Line, &["timestamp"]).is_empty());
        assert!(issues(PlotType::Scatter, &["pm"]).is_empty());
        assert!(issues(PlotType::Box, &["room"]).is_empty());
        // Box and bar plots may leave out the category column, but take one at most.
        assert!(issues(PlotType::Bar, &[]).is_empty());
        assert_eq!(
            issues(PlotType::Bar, &["room", "site"]),
            ["Bar plots take at most one X-axis column."]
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
