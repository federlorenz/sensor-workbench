//! Coverage: how completely each monitor recorded a measurement, window by
//! window, against the readings it was expected to have: one per cadence
//! from its first reading to its last, as Aggregate's completeness
//! statistic counts them.
use crate::{
    dataset::{Condition, Value},
    line_plot::PlotSeries,
    model::{Revision, ELAPSED, IDENTIFIER},
    query::{CadenceOrigin, Expectation, ViewIndex},
    table_view::{
        Aggregation, OwnedFilter, Statistic, TableEdit, TableHistory, TableLayout, TimeBasis,
        TimeBin, TimeUnit,
    },
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

/// The most windows a coverage map shows, so it stays legible and quick.
pub const MAX_WINDOWS: usize = 5_000;

/// What a coverage view measures and how it shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CoverageSettings {
    /// The value column whose readings count; empty for any reading, a row
    /// logged at all.
    pub measurement: String,
    /// Each window's width: an amount of a unit, a day by default.
    pub window_amount: u32,
    pub window_unit: TimeUnit,
    /// The share of its expected readings a window needs to be complete.
    pub minimum_percent: u8,
    /// Source columns that name each monitor's row, such as a room.
    pub label_by: Vec<String>,
    /// The clock windows follow: each source's own, or UTC.
    pub time_basis: TimeBasis,
    /// Only monitors whose `filter_column` holds one of `filter_values`;
    /// every monitor when either is empty.
    pub filter_column: String,
    pub filter_values: Vec<String>,
}

impl Default for CoverageSettings {
    fn default() -> Self {
        Self {
            measurement: String::new(),
            window_amount: 1,
            window_unit: TimeUnit::Day,
            minimum_percent: 75,
            label_by: Vec::new(),
            time_basis: TimeBasis::default(),
            filter_column: String::new(),
            filter_values: Vec::new(),
        }
    }
}

impl CoverageSettings {
    pub fn validate(&self) -> Result<()> {
        ensure!(self.window_amount > 0, "The window must be positive");
        ensure!(
            self.minimum_percent <= 100,
            "The minimum completeness must be between 0 and 100 percent"
        );
        Ok(())
    }

    /// The column whose readings count: the measurement, or, for any
    /// reading, the elapsed time each row has.
    pub fn counted(&self) -> &str {
        match self.measurement.trim() {
            "" => ELAPSED,
            measurement => measurement,
        }
    }

    fn window(&self) -> TimeBin {
        TimeBin {
            field: "timestamp".into(),
            amount: self.window_amount,
            unit: self.window_unit,
        }
    }
}

/// One monitor's coverage.
#[derive(Clone, Debug, PartialEq)]
pub struct MonitorCoverage {
    pub identifier: String,
    /// Its row's name: its label columns' values, else its identifier.
    pub label: String,
    /// Its first and last readings, UTC milliseconds.
    pub first: i64,
    pub last: i64,
    /// Its first and last readings on the map's clock, as shown.
    pub first_shown: String,
    pub last_shown: String,
    /// The measurement's cadence, in milliseconds, and where it comes from.
    pub cadence: Option<(i64, CadenceOrigin)>,
    pub readings: i64,
    pub expected: Option<f64>,
    /// Its readings as a share of those expected, in percent.
    pub percent: Option<f64>,
    /// Each window's completeness, in the coverage's window order; None
    /// outside the monitor's span.
    pub cells: Vec<Option<f64>>,
    /// Each window's readings, alongside the cells.
    pub counts: Vec<i64>,
    /// Each window's expected readings, alongside the cells.
    pub expected_in: Vec<f64>,
}

impl MonitorCoverage {
    /// The windows within its span, and those complete enough.
    pub fn windows(&self, minimum_percent: u8) -> (usize, usize) {
        let spanned = self.cells.iter().flatten().count();
        let complete = self
            .cells
            .iter()
            .flatten()
            .filter(|percent| **percent >= f64::from(minimum_percent))
            .count();
        (spanned, complete)
    }
}

/// Each monitor's coverage, window by window.
#[derive(Clone, Debug, PartialEq)]
pub struct Coverage {
    pub settings: CoverageSettings,
    /// Each window's start on the table's clock, in order.
    pub windows: Vec<i64>,
    /// Each window's name, as the map labels it: in the same order, which
    /// is also their order as text.
    pub window_names: Vec<String>,
    /// The monitors, in their rows' order.
    pub monitors: Vec<MonitorCoverage>,
}

impl Coverage {
    /// The map as a heatmap's cells: each window by each monitor's row, its
    /// completeness the one reading.
    pub fn heatmap_series(&self) -> PlotSeries {
        let cells = self
            .monitors
            .iter()
            .flat_map(|monitor| {
                monitor
                    .cells
                    .iter()
                    .zip(&self.window_names)
                    .filter_map(|(cell, window)| {
                        cell.map(|percent| {
                            (
                                (
                                    Value::Text(window.clone()),
                                    Value::Text(monitor.label.clone()),
                                ),
                                vec![percent],
                            )
                        })
                    })
            })
            .collect();
        PlotSeries::cells(cells)
    }
}

impl Coverage {
    /// The summary as CSV: a row per monitor, its times in UTC.
    pub fn summary_csv(&self) -> Result<String> {
        let mut writer = csv::Writer::from_writer(Vec::new());
        writer.write_record([
            "monitor",
            "identifier",
            "first_reading_utc",
            "last_reading_utc",
            "cadence_s",
            "cadence_from",
            "readings",
            "expected",
            "completeness_percent",
            "windows",
            "complete_windows",
        ])?;
        for monitor in &self.monitors {
            let (windows, complete) = monitor.windows(self.settings.minimum_percent);
            writer.write_record([
                monitor.label.clone(),
                monitor.identifier.clone(),
                utc(monitor.first),
                utc(monitor.last),
                monitor.cadence.map_or(String::new(), |(cadence, _)| {
                    (cadence as f64 / 1000.0).to_string()
                }),
                monitor
                    .cadence
                    .map_or(String::new(), |(_, origin)| origin.label().to_owned()),
                monitor.readings.to_string(),
                monitor
                    .expected
                    .map_or(String::new(), |expected| expected.to_string()),
                monitor
                    .percent
                    .map_or(String::new(), |percent| percent.to_string()),
                windows.to_string(),
                complete.to_string(),
            ])?;
        }
        Ok(String::from_utf8(writer.into_inner()?)?)
    }

    /// Every window of every monitor's span as CSV: its readings, those
    /// expected and whether it is complete, its start on the map's clock.
    pub fn windows_csv(&self) -> Result<String> {
        let mut writer = csv::Writer::from_writer(Vec::new());
        writer.write_record([
            "monitor",
            "identifier",
            "window_start",
            "readings",
            "expected",
            "completeness_percent",
            "complete",
        ])?;
        let minimum = f64::from(self.settings.minimum_percent);
        for monitor in &self.monitors {
            for (index, cell) in monitor.cells.iter().enumerate() {
                let Some(percent) = cell else {
                    continue;
                };
                writer.write_record([
                    monitor.label.clone(),
                    monitor.identifier.clone(),
                    window_name(self.windows[index], TimeUnit::Second),
                    monitor.counts[index].to_string(),
                    monitor.expected_in[index].to_string(),
                    percent.to_string(),
                    (*percent >= minimum).to_string(),
                ])?;
            }
        }
        Ok(String::from_utf8(writer.into_inner()?)?)
    }
}

fn utc(time: i64) -> String {
    chrono::DateTime::from_timestamp_millis(time).map_or_else(
        || time.to_string(),
        |time| time.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
    )
}

/// The table of readings coverage counts: the dataset's measurements, in
/// the chosen clock, of the chosen monitors.
fn readings_table(settings: &CoverageSettings) -> Result<TableHistory> {
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(TableEdit::TimeBasis {
        basis: settings.time_basis,
    })?;
    if !settings.filter_column.trim().is_empty() && !settings.filter_values.is_empty() {
        history.push(TableEdit::AddFilter {
            filter: OwnedFilter {
                field: settings.filter_column.clone(),
                condition: Condition::In(
                    settings
                        .filter_values
                        .iter()
                        .map(|value| Value::Text(value.clone()))
                        .collect(),
                ),
            },
        })?;
    }
    Ok(history)
}

/// Each row's group values and its readings and completeness, by an
/// aggregation of the readings by monitor (and window).
fn aggregate(
    workspace: &Path,
    revision: &Revision,
    settings: &CoverageSettings,
    time: Option<TimeBin>,
) -> Result<Vec<Vec<Value>>> {
    let mut history = readings_table(settings)?;
    let mut group_by = vec![IDENTIFIER.to_owned()];
    group_by.extend(settings.label_by.iter().cloned());
    history.push(TableEdit::Aggregate {
        specification: Aggregation {
            confidence: Aggregation::DEFAULT_CONFIDENCE,
            time_basis: settings.time_basis,
            group_by,
            values: vec![settings.counted().to_owned()],
            statistics: vec![Statistic::Count, Statistic::Completeness],
            time,
            calendar: None,
            completeness: None,
        },
    })?;
    let index = ViewIndex::new(workspace, revision, &history.settings()?)?;
    index.read(workspace, revision, 0..index.row_count())
}

fn text(value: &Value) -> String {
    match value {
        Value::Text(text) => text.clone(),
        Value::Missing => String::new(),
        other => crate::query::display_view_value(other.clone()),
    }
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => Some(*number),
        Value::Record(number) => Some(*number as f64),
        _ => None,
    }
}

/// A window's name: its start, to the day for days and weeks, else to the
/// minute (or second), in an order that sorts as text as in time.
fn window_name(start: i64, unit: TimeUnit) -> String {
    let format = match unit {
        TimeUnit::Day | TimeUnit::Week => "%Y-%m-%d",
        TimeUnit::Hour | TimeUnit::Minute => "%Y-%m-%d %H:%M",
        TimeUnit::Second => "%Y-%m-%d %H:%M:%S",
    };
    chrono::DateTime::from_timestamp_millis(start)
        .map_or_else(|| start.to_string(), |time| time.format(format).to_string())
}

/// Each monitor's coverage of the measurement: its readings in each window
/// of its span as a share of those expected, with 0% for a window it has no
/// reading in, and over its whole span.
pub fn compute(
    workspace: &Path,
    revision: &Revision,
    settings: &CoverageSettings,
) -> Result<Coverage> {
    settings.validate()?;
    let bin = settings.window();
    let labels = settings.label_by.len();
    let local = revision.has_local_time() && settings.time_basis == TimeBasis::SourceLocal;
    let expectation = Expectation::new(revision, &[settings.counted().to_owned()]);
    // Over each monitor's span: its readings and completeness, and which
    // monitors the filter keeps.
    let overall = aggregate(workspace, revision, settings, None)?;
    // Window by window, keyed by monitor and window start.
    let mut by_window: BTreeMap<(String, i64), (i64, Option<f64>)> = BTreeMap::new();
    for row in aggregate(workspace, revision, settings, Some(bin.clone()))? {
        let Value::Timestamp(start) = row[1 + labels] else {
            continue;
        };
        let count = number(&row[2 + labels]).unwrap_or(0.0) as i64;
        by_window.insert((text(&row[0]), start), (count, number(&row[3 + labels])));
    }
    let width = bin.width_ms();
    struct Found {
        identifier: String,
        label: String,
        readings: i64,
        percent: Option<f64>,
        span: (i64, i64),
        cadence: Option<(i64, CadenceOrigin)>,
    }
    let mut found: Vec<Found> = Vec::new();
    let mut windows = BTreeSet::new();
    for row in &overall {
        let identifier = text(&row[0]);
        if identifier.is_empty() {
            continue;
        }
        let Some(span) = expectation.span(&identifier) else {
            continue;
        };
        let cadence = expectation.cadence(&identifier, 0);
        let label = row[1..=labels]
            .iter()
            .map(text)
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        // The windows the monitor's span reaches into, on the table's clock.
        let end = span
            .1
            .saturating_add(cadence.map_or(1, |(cadence, _)| cadence));
        let (from, to) = (
            expectation.clock(&identifier, span.0, local),
            expectation.clock(&identifier, end, local),
        );
        let mut start = bin.start(from)?;
        while start < to {
            windows.insert(start);
            ensure!(
                windows.len() <= MAX_WINDOWS,
                "The map would have more than {MAX_WINDOWS} windows: choose a wider window"
            );
            start = start
                .checked_add(width)
                .context("A window is out of range")?;
        }
        found.push(Found {
            label: if label.is_empty() {
                identifier.clone()
            } else {
                label
            },
            identifier,
            readings: number(&row[1 + labels]).unwrap_or(0.0) as i64,
            percent: number(&row[2 + labels]),
            span,
            cadence,
        });
    }
    // Monitors sharing a name are told apart by their identifiers.
    let mut names: BTreeMap<String, usize> = BTreeMap::new();
    for monitor in &found {
        *names.entry(monitor.label.clone()).or_default() += 1;
    }
    for monitor in &mut found {
        if names[&monitor.label] > 1 && monitor.label != monitor.identifier {
            let short: String = monitor.identifier.chars().take(8).collect();
            monitor.label = format!("{} ({short})", monitor.label);
        }
    }
    found.sort_by(|a, b| a.label.cmp(&b.label).then(a.identifier.cmp(&b.identifier)));
    let windows: Vec<i64> = windows.into_iter().collect();
    let monitors = found
        .into_iter()
        .map(|monitor| {
            let mut cells = Vec::with_capacity(windows.len());
            let mut counts = Vec::with_capacity(windows.len());
            let mut expected_in = Vec::with_capacity(windows.len());
            for &start in &windows {
                let expected = expectation
                    .readings(&monitor.identifier, 0, Some((start, width)), local)
                    .unwrap_or(0.0);
                let (count, percent) = by_window
                    .get(&(monitor.identifier.clone(), start))
                    .copied()
                    .unwrap_or((0, None));
                expected_in.push(expected);
                counts.push(count);
                cells.push(if expected > 0.0 {
                    Some(percent.unwrap_or(0.0))
                } else {
                    None
                });
            }
            let shown = |time: i64| {
                window_name(
                    expectation.clock(&monitor.identifier, time, local),
                    TimeUnit::Second,
                )
            };
            MonitorCoverage {
                expected: expectation.readings(&monitor.identifier, 0, None, local),
                first_shown: shown(monitor.span.0),
                last_shown: shown(monitor.span.1),
                identifier: monitor.identifier,
                label: monitor.label,
                first: monitor.span.0,
                last: monitor.span.1,
                cadence: monitor.cadence,
                readings: monitor.readings,
                percent: monitor.percent,
                cells,
                counts,
                expected_in,
            }
        })
        .collect();
    Ok(Coverage {
        settings: settings.clone(),
        window_names: windows
            .iter()
            .map(|start| window_name(*start, settings.window_unit))
            .collect(),
        windows,
        monitors,
    })
}
