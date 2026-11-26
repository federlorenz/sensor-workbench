use super::*;
use crate::table_view::CompletenessScreen;
use polars::prelude::DataType;
use rayon::slice::ParallelSliceMut;
use rustc_hash::FxHashMap as HashMap;
use std::collections::hash_map::Entry;

type MonitorWindow = (usize, i64, Option<SourceTimeZone>);

/// The monitor windows with at least one measurement complete enough, and
/// which of the screened measurements are, in their order.
pub(super) struct ScreenedWindows<'a> {
    monitor_ids: HashMap<&'a str, usize>,
    allowed: HashMap<MonitorWindow, Box<[bool]>>,
}

impl ScreenedWindows<'_> {
    pub fn key(
        &self,
        identifier: &Value,
        time: &Value,
        interval: &TimeBin,
        zone: Option<SourceTimeZone>,
    ) -> Result<Option<MonitorWindow>> {
        let (Value::Text(id), Value::Timestamp(time)) = (identifier, time) else {
            return Ok(None);
        };
        self.monitor_ids
            .get(id.as_str())
            .map(|&monitor| Ok((monitor, interval.start(*time)?, zone)))
            .transpose()
    }

    /// For each row, which measurements count in its window, or None when
    /// none does.
    pub(super) fn batch(
        &self,
        monitors: &Column,
        times: &Column,
        interval: &TimeBin,
        zone: Option<SourceTimeZone>,
    ) -> Result<Vec<Option<&[bool]>>> {
        let times = times.cast(&DataType::Int64)?;
        let monitors = monitors.cast(&DataType::String)?;
        // Monitors usually repeat through a batch: look each up once.
        let mut last: Option<(&str, Option<usize>)> = None;
        monitors
            .str()?
            .into_iter()
            .zip(times.i64()?)
            .map(|(monitor, time)| {
                let Some((name, time)) = monitor.zip(time) else {
                    return Ok(None);
                };
                let monitor = match last {
                    Some((previous, monitor)) if previous == name => monitor,
                    _ => {
                        let monitor = self.monitor_ids.get(name).copied();
                        last = Some((name, monitor));
                        monitor
                    }
                };
                let Some(monitor) = monitor else {
                    return Ok(None);
                };
                Ok(self.allows((monitor, interval.start(time)?, zone)))
            })
            .collect()
    }

    /// Which measurements count in a monitor window, if any does.
    pub fn allows(&self, key: MonitorWindow) -> Option<&[bool]> {
        self.allowed.get(&key).map(|mask| &**mask)
    }
}

pub(super) fn screen<'a>(
    workspace: &Path,
    revision: &'a Revision,
    index: &ViewIndex,
    specification: &CompletenessScreen,
    monitor_column: usize,
    time_column: usize,
    absolute_time_column: usize,
    measurements: &[usize],
    local: bool,
) -> Result<ScreenedWindows<'a>> {
    if measurements.len() <= 64 {
        match screen_sorted(
            workspace,
            revision,
            index,
            specification,
            monitor_column,
            time_column,
            absolute_time_column,
            measurements,
            local,
        ) {
            Err(error) if error.is::<columnar::UnsupportedProjection>() => {}
            result => return result,
        }
    }
    match screen_batches(
        workspace,
        revision,
        index,
        specification,
        monitor_column,
        time_column,
        absolute_time_column,
        measurements,
        local,
        true,
    ) {
        Err(error) if error.is::<columnar::UnsupportedProjection>() => screen_batches(
            workspace,
            revision,
            index,
            specification,
            monitor_column,
            time_column,
            absolute_time_column,
            measurements,
            local,
            false,
        ),
        result => result,
    }
}

fn screen_batches<'a>(
    workspace: &Path,
    revision: &'a Revision,
    index: &ViewIndex,
    specification: &CompletenessScreen,
    monitor_column: usize,
    time_column: usize,
    absolute_time_column: usize,
    measurements: &[usize],
    local: bool,
    columnar: bool,
) -> Result<ScreenedWindows<'a>> {
    let names: Vec<String> = measurements
        .iter()
        .map(|&column| index.fields()[column].clone())
        .collect();
    let (mut result, mut cadences, fields) = monitors(revision, &names);

    // One bit per measurement and distinct (monitor, timestamp). A duplicate
    // contributes only measurements that were missing on earlier records at that time.
    let words = measurements.len().div_ceil(64);
    let mut seen = HashMap::<(usize, i64), usize>::default();
    let mut masks = Vec::<u64>::new();
    let mut observed = HashMap::<MonitorWindow, Vec<u64>>::default();

    let mut timing = vec![Vec::new(); cadences.len()];
    let mut observe = |window: MonitorWindow, timestamp, present: &dyn Fn(usize) -> bool| {
        let start = *seen.entry((window.0, timestamp)).or_insert_with(|| {
            if cadences[window.0].is_none() {
                timing[window.0].push(timestamp);
            }
            let start = masks.len();
            masks.resize(start + words, 0);
            start
        });
        let counts = observed
            .entry(window)
            .or_insert_with(|| vec![0; measurements.len()]);
        for (position, count) in counts.iter_mut().enumerate() {
            let word = &mut masks[start + position / 64];
            let bit = 1 << (position % 64);
            if *word & bit == 0 && present(position) {
                *count += 1;
                *word |= bit;
            }
        }
    };
    if columnar {
        index.for_each_column_batch(workspace, revision, |source, columns, len| {
            let zone = source.filter(|_| local).map(Source::time_zone);
            let monitors = columns[monitor_column].cast(&DataType::String)?;
            let times = columns[time_column].cast(&DataType::Int64)?;
            let absolute = columns[absolute_time_column].cast(&DataType::Int64)?;
            let valid: Vec<_> = measurements
                .iter()
                .map(|&index| Ok(columns[index].cast(&DataType::Float64)?.f64()?.is_finite()))
                .collect::<Result<_>>()?;
            for (offset, ((monitor, time), timestamp)) in monitors
                .str()?
                .into_iter()
                .zip(times.i64()?)
                .zip(absolute.i64()?)
                .enumerate()
                .take(len)
            {
                if offset % 1024 == 0 {
                    check_cancelled()?;
                }
                let Some(((monitor, time), timestamp)) = monitor.zip(time).zip(timestamp) else {
                    continue;
                };
                let Some(&monitor) = result.monitor_ids.get(monitor) else {
                    continue;
                };
                let window = (monitor, specification.interval.start(time)?, zone);
                observe(window, timestamp, &|position| {
                    valid[position].get(offset) == Some(true)
                });
            }
            Ok(())
        })?;
    } else {
        index.for_each_batch(workspace, revision, |source, rows| {
            let zone = source.filter(|_| local).map(Source::time_zone);
            for (offset, row) in rows.into_iter().enumerate() {
                if offset % 1024 == 0 {
                    check_cancelled()?;
                }
                let Some(window) = result.key(
                    &row[monitor_column],
                    &row[time_column],
                    &specification.interval,
                    zone,
                )?
                else {
                    continue;
                };
                let Value::Timestamp(timestamp) = row[absolute_time_column] else {
                    continue;
                };
                observe(window, timestamp, &|position| {
                    numeric(&row[measurements[position]]).is_some()
                });
            }
            Ok(())
        })?;
    }

    finish(
        &mut result,
        &mut cadences,
        &fields,
        timing,
        observed,
        specification,
    )?;
    Ok(result)
}

/// One reading as the screen sees it: its monitor, window and absolute time,
/// and a bit for each measurement it has.
#[derive(Clone, Copy)]
struct Reading {
    monitor: u32,
    zone: Option<SourceTimeZone>,
    window: i64,
    timestamp: i64,
    present: u64,
}

/// The screen for up to 64 measurements, as [`screen_batches`] computes it,
/// without a hash-map entry per reading. Readings are extracted on all cores,
/// then sorted by monitor and time (keeping table order among duplicates) so
/// that duplicates sit together and each window's readings are adjacent.
fn screen_sorted<'a>(
    workspace: &Path,
    revision: &'a Revision,
    index: &ViewIndex,
    specification: &CompletenessScreen,
    monitor_column: usize,
    time_column: usize,
    absolute_time_column: usize,
    measurements: &[usize],
    local: bool,
) -> Result<ScreenedWindows<'a>> {
    let names: Vec<String> = measurements
        .iter()
        .map(|&column| index.fields()[column].clone())
        .collect();
    let (mut result, mut cadences, fields) = monitors(revision, &names);
    let monitor_ids = &result.monitor_ids;
    let mut readings = Vec::<Reading>::new();
    index.map_column_batches(
        workspace,
        revision,
        |source, columns, len| {
            let zone = source.filter(|_| local).map(Source::time_zone);
            let monitors = columns[monitor_column].cast(&DataType::String)?;
            let times = columns[time_column].cast(&DataType::Int64)?;
            let absolute = columns[absolute_time_column].cast(&DataType::Int64)?;
            let mut present = vec![0_u64; len];
            for (position, &index) in measurements.iter().enumerate() {
                let finite = columns[index].cast(&DataType::Float64)?.f64()?.is_finite();
                for (bits, finite) in present.iter_mut().zip(&finite) {
                    if finite == Some(true) {
                        *bits |= 1 << position;
                    }
                }
            }
            let mut batch = Vec::with_capacity(len);
            // Monitors usually repeat through a batch: look each up once.
            let mut last: Option<(&str, Option<usize>)> = None;
            for (offset, ((monitor, time), timestamp)) in monitors
                .str()?
                .into_iter()
                .zip(times.i64()?)
                .zip(absolute.i64()?)
                .enumerate()
                .take(len)
            {
                if offset % 4096 == 0 {
                    check_cancelled()?;
                }
                let Some(((name, time), timestamp)) = monitor.zip(time).zip(timestamp) else {
                    continue;
                };
                let monitor = match last {
                    Some((previous, monitor)) if previous == name => monitor,
                    _ => {
                        let monitor = monitor_ids.get(name).copied();
                        last = Some((name, monitor));
                        monitor
                    }
                };
                let Some(monitor) = monitor else {
                    continue;
                };
                batch.push(Reading {
                    monitor: u32::try_from(monitor)?,
                    zone,
                    window: specification.interval.start(time)?,
                    timestamp,
                    present: present[offset],
                });
            }
            Ok(batch)
        },
        |batch| {
            readings.extend(batch);
            Ok(())
        },
    )?;
    check_cancelled()?;
    // A stable sort, so duplicates keep their table order.
    readings.par_sort_by_key(|reading| (reading.monitor, reading.timestamp));
    check_cancelled()?;

    let mut timing = vec![Vec::new(); cadences.len()];
    let mut observed = HashMap::<MonitorWindow, Vec<u64>>::default();
    let mut current: Option<MonitorWindow> = None;
    let mut counts = vec![0_u64; measurements.len()];
    let mut flush = |window: Option<MonitorWindow>, counts: &mut Vec<u64>| {
        if let Some(window) = window {
            let total = observed
                .entry(window)
                .or_insert_with(|| vec![0; counts.len()]);
            for (total, count) in total.iter_mut().zip(counts.iter_mut()) {
                *total += std::mem::take(count);
            }
        }
    };
    for (position, group) in readings
        .chunk_by(|a, b| (a.monitor, a.timestamp) == (b.monitor, b.timestamp))
        .enumerate()
    {
        if position % 4096 == 0 {
            check_cancelled()?;
        }
        let first = group[0];
        if cadences[first.monitor as usize].is_none() {
            timing[first.monitor as usize].push(first.timestamp);
        }
        // A duplicate contributes only measurements missing on earlier
        // records at that time, to its own window.
        let mut mask = 0_u64;
        for reading in group {
            let window = (reading.monitor as usize, reading.window, reading.zone);
            if current != Some(window) {
                flush(current, &mut counts);
                current = Some(window);
            }
            let new = reading.present & !mask;
            mask |= new;
            for (bit, count) in counts.iter_mut().enumerate() {
                *count += (new >> bit) & 1;
            }
        }
    }
    flush(current, &mut counts);
    drop(readings);
    finish(
        &mut result,
        &mut cadences,
        &fields,
        timing,
        observed,
        specification,
    )?;
    Ok(result)
}

/// How often a measurement is expected in a source: declared by its field
/// in the schema, else measured for the field when the source was scanned.
/// A per-reading calculated column follows the measurement it reads.
/// Columns made by table steps have none, and use the monitor's.
fn field_cadence(
    columns: &DatasetColumns,
    source: &Source,
    name: &str,
) -> (Option<i64>, Option<i64>) {
    let original = columns
        .original_field(source, name)
        .map(str::to_owned)
        .or_else(|| {
            crate::calculated::measured_input(source, columns.calculated_field(source, name)?)
        });
    let Some(field) = original.and_then(|original| {
        source
            .schema
            .fields
            .iter()
            .find(|field| field.name == original && field.kind == crate::model::Kind::Number)
    }) else {
        return (None, None);
    };
    let declared = field
        .sampling_seconds
        .filter(|seconds| *seconds > 0)
        .map(|seconds| i64::from(seconds) * 1000);
    let measured = source
        .field_cadence_ms
        .as_ref()
        .and_then(|cadence| cadence.get(&field.name).copied())
        .filter(|interval| *interval > 0);
    (declared, measured)
}

/// Each measurement's cadence for each monitor, where its field has one:
/// declared in a source's schema before measured, as for monitors.
type FieldCadences = Vec<Vec<Option<i64>>>;

/// The monitors and their cadences: declared by the schema, else measured.
/// With them, each screened measurement's own cadence where known.
fn monitors<'a>(
    revision: &'a Revision,
    measurements: &[String],
) -> (ScreenedWindows<'a>, Vec<Option<i64>>, FieldCadences) {
    let mut result = ScreenedWindows {
        monitor_ids: HashMap::default(),
        allowed: HashMap::default(),
    };
    let columns = DatasetColumns::new(revision);
    let mut cadences = Vec::new();
    let mut fields: Vec<Vec<(Option<i64>, Option<i64>)>> = Vec::new();
    for source in &revision.sources {
        let Some(id) = source.tags.get(IDENTIFIER).filter(|id| !id.is_empty()) else {
            continue;
        };
        let declared = source
            .schema
            .sampling_seconds
            .map(|seconds| i64::from(seconds) * 1000);
        let measured = source.median_gap_ms.filter(|gap| *gap > 0);
        let cadence = declared.or(measured);
        let source_fields: Vec<_> = measurements
            .iter()
            .map(|name| field_cadence(&columns, source, name))
            .collect();
        match result.monitor_ids.entry(id.as_str()) {
            Entry::Vacant(entry) => {
                entry.insert(cadences.len());
                cadences.push(cadence);
                fields.push(source_fields);
            }
            Entry::Occupied(entry) => {
                let monitor = *entry.get();
                let stored = &mut cadences[monitor];
                *stored = declared.or(*stored).or(measured);
                for (stored, (declared, measured)) in fields[monitor].iter_mut().zip(source_fields)
                {
                    stored.0 = stored.0.or(declared);
                    stored.1 = stored.1.or(measured);
                }
            }
        }
    }
    let fields = fields
        .into_iter()
        .map(|monitor| {
            monitor
                .into_iter()
                .map(|(declared, measured)| declared.or(measured))
                .collect()
        })
        .collect();
    (result, cadences, fields)
}

/// Fill in cadences measured from the readings, then allow each window
/// whose measurements reach the minimum share of the expected readings.
/// Each measurement is screened on its own, against its own cadence (else
/// its monitor's), so a measurement logged less often than its monitor's
/// rows is not judged by the rows' count, and an incomplete measurement does
/// not remove the others in its window.
fn finish(
    result: &mut ScreenedWindows<'_>,
    cadences: &mut [Option<i64>],
    fields: &FieldCadences,
    timing: Vec<Vec<i64>>,
    observed: HashMap<MonitorWindow, Vec<u64>>,
    specification: &CompletenessScreen,
) -> Result<()> {
    for (cadence, timestamps) in cadences.iter_mut().zip(timing) {
        if cadence.is_none() {
            check_cancelled()?;
            *cadence = median_gap(timestamps);
        }
    }

    let percent = f64::from(specification.minimum_percent);
    let nominal_width = specification.interval.width_ms();
    for (index, (window, counts)) in observed.into_iter().enumerate() {
        if index % 1024 == 0 {
            check_cancelled()?;
        }
        let width = match window.2 {
            Some(zone) => zone
                .wall_interval_width(window.1, nominal_width)
                .context("Completeness window is outside the supported time range")?,
            None => nominal_width,
        };
        let monitor = cadences[window.0];
        let mask: Box<[bool]> = counts
            .iter()
            .zip(&fields[window.0])
            .map(|(&count, field)| {
                field.or(monitor).is_some_and(|cadence| {
                    let expected = (width as f64 / cadence as f64).round_ties_even().max(1.0);
                    count as f64 * 100.0 >= expected * percent
                })
            })
            .collect();
        if mask.iter().any(|&complete| complete) {
            result.allowed.insert(window, mask);
        }
    }
    Ok(())
}

fn median_gap(mut times: Vec<i64>) -> Option<i64> {
    times.sort_unstable();
    let mut gaps: Vec<_> = times
        .windows(2)
        .filter_map(|pair| pair[1].checked_sub(pair[0]))
        .filter(|gap| *gap > 0)
        .collect();
    crate::length::median(&mut gaps)
}

/// The readings each monitor is expected to have: one at each step of a
/// measurement's cadence (else the monitor's) from its first reading until
/// one step past its last, so a monitor that misses nothing has all it is
/// expected to. Sources sharing an identifier are one monitor, spanning
/// from the first's first reading to the last's last.
pub(crate) struct Expectation {
    monitors: HashMap<String, Monitor>,
}

/// Where a measurement's cadence comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CadenceOrigin {
    /// The field's `sampling_seconds` in the schema.
    Declared,
    /// Measured for the field when its source was scanned.
    Measured,
    /// The monitor's own: its schema's `sampling_seconds`, else the gap
    /// between its rows measured at scan.
    Monitor,
}

impl CadenceOrigin {
    pub fn label(self) -> &'static str {
        match self {
            Self::Declared => "schema",
            Self::Measured => "measured",
            Self::Monitor => "monitor's",
        }
    }
}

struct Monitor {
    first: i64,
    last: i64,
    zone: SourceTimeZone,
    /// Each measurement's cadence and where it comes from, in its order.
    cadences: Vec<Option<(i64, CadenceOrigin)>>,
}

impl Expectation {
    /// The monitors' spans and their measurements' cadences, as the
    /// completeness screen takes them: a field's declared cadence, else its
    /// measured one, else the monitor's (declared, else measured).
    pub(crate) fn new(revision: &Revision, measurements: &[String]) -> Self {
        let columns = DatasetColumns::new(revision);
        type Pair = (Option<i64>, Option<i64>);
        let mut found: HashMap<String, (i64, i64, SourceTimeZone, Pair, Vec<Pair>)> =
            HashMap::default();
        let mut order = Vec::new();
        for source in &revision.sources {
            let Some(id) = source.tags.get(IDENTIFIER).filter(|id| !id.is_empty()) else {
                continue;
            };
            let Some((first, last)) = source.bounds() else {
                continue;
            };
            let declared = source
                .schema
                .sampling_seconds
                .filter(|seconds| *seconds > 0)
                .map(|seconds| i64::from(seconds) * 1000);
            let measured = source.median_gap_ms.filter(|gap| *gap > 0);
            let fields: Vec<Pair> = measurements
                .iter()
                .map(|name| field_cadence(&columns, source, name))
                .collect();
            match found.entry(id.clone()) {
                Entry::Vacant(entry) => {
                    order.push(id.clone());
                    entry.insert((
                        first,
                        last,
                        source.time_zone(),
                        (declared, measured),
                        fields,
                    ));
                }
                Entry::Occupied(mut entry) => {
                    let monitor = entry.get_mut();
                    monitor.0 = monitor.0.min(first);
                    monitor.1 = monitor.1.max(last);
                    monitor.3 = (monitor.3 .0.or(declared), monitor.3 .1.or(measured));
                    for (stored, (declared, measured)) in monitor.4.iter_mut().zip(fields) {
                        *stored = (stored.0.or(declared), stored.1.or(measured));
                    }
                }
            }
        }
        let monitors = found
            .into_iter()
            .map(|(id, (first, last, zone, monitor, fields))| {
                let own = monitor.0.or(monitor.1);
                let cadences = fields
                    .into_iter()
                    .map(|(declared, measured)| {
                        declared
                            .map(|cadence| (cadence, CadenceOrigin::Declared))
                            .or(measured.map(|cadence| (cadence, CadenceOrigin::Measured)))
                            .or(own.map(|cadence| (cadence, CadenceOrigin::Monitor)))
                    })
                    .collect();
                (
                    id,
                    Monitor {
                        first,
                        last,
                        zone,
                        cadences,
                    },
                )
            })
            .collect();
        Self { monitors }
    }

    /// A monitor's first and last readings, in UTC milliseconds.
    pub(crate) fn span(&self, monitor: &str) -> Option<(i64, i64)> {
        self.monitors
            .get(monitor)
            .map(|monitor| (monitor.first, monitor.last))
    }

    /// A measurement's cadence for a monitor and where it comes from.
    pub(crate) fn cadence(
        &self,
        monitor: &str,
        measurement: usize,
    ) -> Option<(i64, CadenceOrigin)> {
        *self.monitors.get(monitor)?.cadences.get(measurement)?
    }

    /// A time of a monitor's, UTC milliseconds, on the table's clock.
    pub(crate) fn clock(&self, monitor: &str, utc: i64, local: bool) -> i64 {
        match self.monitors.get(monitor) {
            Some(monitor) if local => monitor.zone.wall_time(utc),
            _ => utc,
        }
    }

    /// The readings of a measurement a monitor is expected to have in a
    /// window `(start, width)` of the table's clock, or over its whole span
    /// without one; None where its cadence is unknown. A window in the
    /// sources' local clock (`local`) takes its true length where it lies
    /// within the span, as one the clock goes back in is an hour longer.
    pub(crate) fn readings(
        &self,
        monitor: &str,
        measurement: usize,
        window: Option<(i64, i64)>,
        local: bool,
    ) -> Option<f64> {
        let monitor = self.monitors.get(monitor)?;
        let (cadence, _) =
            (*monitor.cadences.get(measurement)?).filter(|(cadence, _)| *cadence > 0)?;
        let end = monitor.last.saturating_add(cadence);
        let duration = match window {
            None => end - monitor.first,
            Some((start, width)) => {
                let clock = |utc: i64| {
                    if local {
                        monitor.zone.wall_time(utc)
                    } else {
                        utc
                    }
                };
                let (first, end) = (clock(monitor.first), clock(end));
                let stop = start.saturating_add(width);
                let (low, high) = (start.max(first), stop.min(end));
                if high <= low {
                    0
                } else if local && low == start && high == stop {
                    monitor.zone.wall_interval_width(start, width)?
                } else {
                    high - low
                }
            }
        };
        Some(if duration <= 0 {
            0.0
        } else {
            (duration as f64 / cadence as f64)
                .round_ties_even()
                .max(1.0)
        })
    }
}
