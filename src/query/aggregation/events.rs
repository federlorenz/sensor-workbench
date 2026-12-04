//! Aggregation by events: one row per event, such as each time PM2.5 rose
//! above a level, with the statistics of the readings during it.
//!
//! Events are found along each timeline, as the Events plot finds them:
//! each source before an aggregation (within each group), or each group of
//! an aggregated table. Readings are read twice: once for the times and
//! values that find the events, then for the statistics of the readings in
//! each, so readings outside events are never kept.
use super::*;
use crate::table_view::{EventRule, EVENT_DURATION, EVENT_END, EVENT_START};

/// An event: the indices of its first and last reading above the level,
/// among a timeline's readings in time order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Span {
    pub first: usize,
    pub last: usize,
}

/// Events along `readings`, (time, value) in time order, as the Events
/// plot finds their starts: a reading above `level`, after one at or below
/// it, with none above it in the `gap` before. A rise sooner than that
/// continues the event before it. An event ends at its last reading above
/// the level, and events shorter than `minimum` are left out. Missing
/// values (NaN) are passed over.
pub(crate) fn find(readings: &[(i64, f64)], level: f64, gap: i64, minimum: i64) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut first_time = None;
    let mut was_above = None;
    let mut last_above: Option<i64> = None;
    let mut current: Option<Span> = None;
    for (index, &(time, value)) in readings.iter().enumerate() {
        if value.is_nan() {
            continue;
        }
        let first = *first_time.get_or_insert(time);
        let above = value > level;
        let quiet = time - last_above.unwrap_or(first) >= gap;
        if above && was_above == Some(false) && quiet {
            spans.extend(current.take());
            current = Some(Span {
                first: index,
                last: index,
            });
        } else if above {
            if let Some(span) = &mut current {
                span.last = index;
            }
        }
        if above {
            last_above = Some(time);
        }
        was_above = Some(above);
    }
    spans.extend(current);
    spans.retain(|span| readings[span.last].0 - readings[span.first].0 >= minimum);
    spans
}

/// An event found on a timeline, with its times as instants (for lengths)
/// and as shown.
struct Found {
    start: i64,
    end: i64,
    shown_start: i64,
    shown_end: i64,
}

/// A timeline: the group's values, and the source (empty after an
/// aggregation, where rows are groups already).
type Timeline = (Vec<Value>, String);

pub(super) fn compute(
    workspace: &Path,
    revision: &Revision,
    columns: &DatasetColumns,
    stage: &AggregateStage,
    rule: &EventRule,
) -> Result<Rows> {
    let spec = &stage.specification;
    let selected = view_columns_with_schema(revision, columns, &stage.input).selected;
    let mut projection: Vec<String> = Vec::new();
    let mut include = |name: &String, hidden: bool| -> Result<usize> {
        ensure!(
            hidden || selected.contains(name),
            "Column {name:?} is unavailable in the input table"
        );
        if let Some(index) = projection.iter().position(|field| field == name) {
            return Ok(index);
        }
        projection.push(name.clone());
        Ok(projection.len() - 1)
    };
    let keys = spec
        .group_by
        .iter()
        .map(|field| include(field, false))
        .collect::<Result<Vec<_>>>()?;
    let time = include(&rule.time, false)?;
    let event = include(&rule.column, false)?;
    let values = spec
        .values
        .iter()
        .map(|field| include(field, false))
        .collect::<Result<Vec<_>>>()?;
    // Gaps and lengths are real time: in source-local tables, from the
    // readings' UTC times.
    let local = revision.has_local_time()
        && stage.input.time_basis == TimeBasis::SourceLocal
        && rule.time == "timestamp";
    let utc = local
        .then(|| include(&"timestamp_utc".to_owned(), true))
        .transpose()?;
    let mut input = stage.input.clone();
    input.fields = Some(projection);
    input.sort = None;
    let index = ViewIndex::new(workspace, revision, &input)?;
    let timeline = |source: Option<&Source>, row: &[Value]| -> Timeline {
        (
            keys.iter().map(|&key| row[key].clone()).collect(),
            source.map_or_else(String::new, |source| source.key.clone()),
        )
    };
    let instant = |row: &[Value]| -> Option<(i64, i64)> {
        let Value::Timestamp(shown) = row[time] else {
            return None;
        };
        let at = match utc.map(|slot| &row[slot]) {
            Some(Value::Timestamp(utc)) => *utc,
            Some(_) => return None,
            None => shown,
        };
        Some((at, shown))
    };

    // The times and values that find the events.
    let mut readings = BTreeMap::<Timeline, Vec<(i64, i64, f64)>>::new();
    index.for_each_batch(workspace, revision, |source, rows| {
        for row in &rows {
            if let Some((at, shown)) = instant(row) {
                let value = numeric(&row[event]).unwrap_or(f64::NAN);
                readings
                    .entry(timeline(source, row))
                    .or_default()
                    .push((at, shown, value));
            }
        }
        Ok(())
    })?;
    let gap = i64::from(rule.gap_minutes) * 60_000;
    let minimum = i64::from(rule.minimum_minutes) * 60_000;
    let mut events = BTreeMap::<Timeline, Vec<Found>>::new();
    for (line, mut found) in readings {
        check_cancelled()?;
        found.sort_by_key(|&(at, _, _)| at);
        let times: Vec<(i64, f64)> = found.iter().map(|&(at, _, value)| (at, value)).collect();
        let spans = find(&times, rule.level, gap, minimum);
        if !spans.is_empty() {
            events.insert(
                line,
                spans
                    .into_iter()
                    .map(|span| Found {
                        start: found[span.first].0,
                        end: found[span.last].0,
                        shown_start: found[span.first].1,
                        shown_end: found[span.last].1,
                    })
                    .collect(),
            );
        }
    }

    // The statistics of the readings during each event.
    let track_median = spec
        .statistics
        .iter()
        .any(|statistic| matches!(statistic, Statistic::Median | Statistic::Q1 | Statistic::Q3));
    let track_std = spec.statistics.iter().any(|statistic| {
        matches!(
            statistic,
            Statistic::Std | Statistic::Se | Statistic::CiLow | Statistic::CiHigh
        )
    });
    let timed = spec.statistics.iter().any(|statistic| statistic.is_timed());
    let fresh = || -> Vec<Measures> {
        (0..values.len())
            .map(|_| Measures {
                extra: (track_median || track_std || timed).then(|| {
                    Box::new(ExtraMeasures {
                        samples: track_median.then(Vec::new),
                        variance: track_std.then(Variance::default),
                        timed: timed.then(|| Timed::new(spec.threshold)),
                    })
                }),
                ..Measures::default()
            })
            .collect()
    };
    let mut measures: BTreeMap<(Timeline, usize), Vec<Measures>> = events
        .iter()
        .flat_map(|(line, found)| (0..found.len()).map(move |event| (line.clone(), event)))
        .map(|key| (key, fresh()))
        .collect();
    index.for_each_batch(workspace, revision, |source, rows| {
        for row in &rows {
            let Some((at, _)) = instant(row) else {
                continue;
            };
            let line = timeline(source, row);
            let Some(found) = events.get(&line) else {
                continue;
            };
            let Some(event) = found
                .partition_point(|event| event.start <= at)
                .checked_sub(1)
            else {
                continue;
            };
            if at > found[event].end {
                continue;
            }
            if let Some(measures) = measures.get_mut(&(line, event)) {
                // Each event is one source's (or group's) readings.
                for (measure, &column) in measures.iter_mut().zip(&values) {
                    measure.add_timed(&row[column], at, 0);
                }
            }
        }
        Ok(())
    })?;

    let mut rows = Vec::with_capacity(measures.len());
    for ((line, event), mut found_measures) in measures {
        let found = &events[&line][event];
        let mut row = line.0;
        row.extend([
            Value::Timestamp(found.shown_start),
            Value::Timestamp(found.shown_end),
            Value::Duration(found.end - found.start),
        ]);
        for measure in &mut found_measures {
            for &statistic in &spec.statistics {
                row.push(measure.result_at(statistic, spec.confidence));
            }
        }
        rows.push(row);
    }
    // By group, then in time order across the group's sources.
    let groups = keys.len();
    rows.sort_by(|a, b| {
        a[..groups]
            .cmp(&b[..groups])
            .then_with(|| a[groups].cmp(&b[groups]))
    });
    Ok(rows)
}

/// The kinds of the columns an aggregation by events adds after its groups.
pub(super) fn fields() -> [(&'static str, FieldKind); 3] {
    [
        (EVENT_START, FieldKind::Timestamp),
        (EVENT_END, FieldKind::Timestamp),
        (EVENT_DURATION, FieldKind::Duration),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: i64 = 60_000;

    fn spans(values: &[f64], gap: i64, minimum: i64) -> Vec<(usize, usize)> {
        let readings: Vec<_> = values
            .iter()
            .enumerate()
            .map(|(i, &v)| (i as i64 * MIN, v))
            .collect();
        find(&readings, 10.0, gap * MIN, minimum * MIN)
            .into_iter()
            .map(|span| (span.first, span.last))
            .collect()
    }

    #[test]
    fn events_are_rises_above_the_level_after_a_quiet_spell() {
        let readings = [
            5.0, 5.0, 5.0, 20.0, 30.0, 5.0, 12.0, 5.0, 5.0, 5.0, 15.0, 5.0,
        ];
        // A 3-minute gap: the rise at 6 comes 2 minutes after the last
        // reading above, so it continues the first event; the rise at 10,
        // 4 minutes after, starts another.
        assert_eq!(spans(&readings, 3, 0), [(3, 6), (10, 10)]);
        // With no gap needed, every rise is an event of its own.
        assert_eq!(spans(&readings, 0, 0), [(3, 4), (6, 6), (10, 10)]);
        // At least 2 minutes long: the one-reading event is left out.
        assert_eq!(spans(&readings, 3, 2), [(3, 6)]);
    }

    #[test]
    fn an_event_needs_a_known_quiet_spell_before_it() {
        // Above from the start, its beginning is unknown; a rise too soon
        // after the first reading has no known quiet spell before it.
        assert_eq!(spans(&[20.0, 20.0, 5.0, 5.0, 5.0, 30.0], 2, 0), [(5, 5)]);
        assert_eq!(spans(&[5.0, 30.0, 5.0], 2, 0), Vec::<(usize, usize)>::new());
        // Missing readings are passed over, neither above nor below.
        assert_eq!(
            spans(&[5.0, 5.0, 5.0, 20.0, f64::NAN, 20.0, 5.0], 2, 0),
            [(3, 5)]
        );
    }
}
