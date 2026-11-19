use super::*;
use crate::table_view::CompletenessScreen;
use polars::prelude::DataType;
use rayon::slice::ParallelSliceMut;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::collections::hash_map::Entry;

type MonitorWindow = (usize, i64, Option<SourceTimeZone>);

pub(super) struct ScreenedWindows<'a> {
    monitor_ids: HashMap<&'a str, usize>,
    allowed: HashSet<MonitorWindow>,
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

    pub(super) fn batch(
        &self,
        monitors: &Column,
        times: &Column,
        interval: &TimeBin,
        zone: Option<SourceTimeZone>,
    ) -> Result<Vec<bool>> {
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
                    return Ok(false);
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
                    return Ok(false);
                };
                Ok(self.allows((monitor, interval.start(time)?, zone)))
            })
            .collect()
    }

    pub fn allows(&self, key: MonitorWindow) -> bool {
        self.allowed.contains(&key)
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
    let (mut result, mut cadences) = monitors(revision);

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

    finish(&mut result, &mut cadences, timing, observed, specification)?;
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
    let (mut result, mut cadences) = monitors(revision);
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
    finish(&mut result, &mut cadences, timing, observed, specification)?;
    Ok(result)
}

/// The monitors and their cadences: declared by the schema, else measured.
fn monitors(revision: &Revision) -> (ScreenedWindows<'_>, Vec<Option<i64>>) {
    let mut result = ScreenedWindows {
        monitor_ids: HashMap::default(),
        allowed: HashSet::default(),
    };
    let mut cadences = Vec::new();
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
        match result.monitor_ids.entry(id.as_str()) {
            Entry::Vacant(entry) => {
                entry.insert(cadences.len());
                cadences.push(cadence);
            }
            Entry::Occupied(entry) => {
                let stored = &mut cadences[*entry.get()];
                *stored = declared.or(*stored).or(measured);
            }
        }
    }
    (result, cadences)
}

/// Fill in cadences measured from the readings, then allow each window
/// whose measurements reach the minimum share of the expected readings.
fn finish(
    result: &mut ScreenedWindows<'_>,
    cadences: &mut [Option<i64>],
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
        if let Some(cadence) = cadences[window.0] {
            let width = match window.2 {
                Some(zone) => zone
                    .wall_interval_width(window.1, nominal_width)
                    .context("Completeness window is outside the supported time range")?,
                None => nominal_width,
            };
            let expected = (width as f64 / cadence as f64).round_ties_even().max(1.0);
            if counts
                .iter()
                .all(|&count| count as f64 * 100.0 >= expected * percent)
            {
                result.allowed.insert(window);
            }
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
