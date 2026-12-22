//! Aggregation by events: one row per event, checked against finding the
//! events directly in the demo's readings.
use sensor_workbench::{
    dataset::Value,
    demo,
    model::{Revision, IDENTIFIER},
    query::ViewIndex,
    table_view::{
        Aggregation, EventRule, Statistic, TableEdit, TableHistory, TableLayout, EVENT_DURATION,
        EVENT_END, EVENT_START,
    },
};
use std::{collections::BTreeMap, path::Path};

const PM: &str = "particle-monitor_PM2.5";
const MINUTE: i64 = 60_000;

fn by_events(level: f64, gap_minutes: u32, minimum_minutes: u32) -> TableEdit {
    TableEdit::Aggregate {
        specification: Aggregation {
            confidence: 95,
            time_basis: Default::default(),
            group_by: vec![IDENTIFIER.into()],
            values: vec![PM.into()],
            statistics: vec![Statistic::Mean, Statistic::Max, Statistic::Count],
            time: None,
            calendar: None,
            completeness: None,
            events: Some(Box::new(EventRule {
                column: PM.into(),
                level,
                gap_minutes,
                minimum_minutes,
                time: "timestamp".into(),
            })),
            threshold: None,
            empty_windows: false,
        },
    }
}

fn rows(workspace: &Path, revision: &Revision, history: &TableHistory) -> Vec<Vec<Value>> {
    let index = ViewIndex::new(workspace, revision, &history.settings().unwrap()).unwrap();
    index
        .read(workspace, revision, 0..index.row_count())
        .unwrap()
}

fn time(value: &Value) -> i64 {
    match value {
        Value::Timestamp(millis) => *millis,
        other => panic!("not a datetime: {other:?}"),
    }
}

/// The events of one monitor's readings, (time, PM2.5) in time order, by
/// the rule the Events plot uses, as (first, last) reading indices.
fn expected_events(
    readings: &[(i64, Option<f64>)],
    level: f64,
    gap: i64,
    minimum: i64,
) -> Vec<(usize, usize)> {
    let set: Vec<(usize, i64, f64)> = readings
        .iter()
        .enumerate()
        .filter_map(|(i, &(t, v))| v.map(|v| (i, t, v)))
        .collect();
    let Some(&(_, first, _)) = set.first() else {
        return Vec::new();
    };
    let mut events: Vec<(usize, usize)> = Vec::new();
    let mut open = false;
    for (n, &(i, t, v)) in set.iter().enumerate() {
        if v <= level {
            continue;
        }
        let previous_below = n > 0 && set[n - 1].2 <= level;
        let last_above = set[..n].iter().rev().find(|r| r.2 > level).map(|r| r.1);
        let quiet = t - last_above.unwrap_or(first) >= gap;
        if previous_below && quiet {
            events.push((i, i));
            open = true;
        } else if open {
            events.last_mut().unwrap().1 = i;
        }
    }
    events.retain(|&(a, b)| readings[b].0 - readings[a].0 >= minimum);
    events
}

#[test]
fn each_event_is_a_row_with_the_statistics_of_its_readings() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (document, revision) = demo::open(temp.path())?;
    let workspace = &document.workspace;
    let mut readings_view = TableHistory::new(TableLayout::Full);
    readings_view.push(TableEdit::Columns {
        fields: Some(vec![IDENTIFIER.into(), "timestamp".into(), PM.into()]),
    })?;
    let mut by_monitor = BTreeMap::<Value, Vec<(i64, Option<f64>)>>::new();
    for row in rows(workspace, &revision, &readings_view) {
        let pm = match row[2] {
            Value::Number(pm) => Some(pm),
            _ => None,
        };
        by_monitor
            .entry(row[0].clone())
            .or_default()
            .push((time(&row[1]), pm));
    }
    for readings in by_monitor.values_mut() {
        readings.sort_by_key(|&(t, _)| t);
    }
    let mut total = 0;
    for (level, gap, minimum) in [(20.0, 30, 0), (15.0, 30, 0), (15.0, 0, 0), (15.0, 30, 9)] {
        let mut history = TableHistory::new(TableLayout::Full);
        history.push(by_events(level, gap, minimum))?;
        let settings = history.settings()?;
        let index = ViewIndex::new(workspace, &revision, &settings)?;
        assert_eq!(
            &index.fields()[..4],
            [IDENTIFIER, EVENT_START, EVENT_END, EVENT_DURATION]
        );
        let shown = index.read(workspace, &revision, 0..index.row_count())?;
        let mut expected = Vec::new();
        for (monitor, readings) in &by_monitor {
            for (a, b) in expected_events(
                readings,
                level,
                i64::from(gap) * MINUTE,
                i64::from(minimum) * MINUTE,
            ) {
                let during: Vec<f64> = readings[a..=b].iter().filter_map(|r| r.1).collect();
                let mean = during.iter().sum::<f64>() / during.len() as f64;
                let max = during.iter().copied().fold(f64::MIN, f64::max);
                expected.push(vec![
                    monitor.clone(),
                    Value::Timestamp(readings[a].0),
                    Value::Timestamp(readings[b].0),
                    Value::Duration(readings[b].0 - readings[a].0),
                    Value::Number(mean),
                    Value::Number(max),
                    Value::Record(during.len() as i64),
                ]);
            }
        }
        assert_eq!(
            shown.len(),
            expected.len(),
            "level {level}, gap {gap}, minimum {minimum}"
        );
        for (row, want) in shown.iter().zip(&expected) {
            assert_eq!(row[..4], want[..4], "level {level}, gap {gap}");
            let (Value::Number(mean), Value::Number(want_mean)) = (&row[4], &want[4]) else {
                panic!("{row:?}");
            };
            assert!((mean - want_mean).abs() < 1e-9);
            assert_eq!(row[5..], want[5..]);
        }
        total += shown.len();
    }
    assert!(total >= 4, "the demo should have events: {total}");
    Ok(())
}

#[test]
fn events_can_be_filtered_and_aggregated_again() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (document, revision) = demo::open(temp.path())?;
    let workspace = &document.workspace;
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(by_events(15.0, 0, 0))?;
    let all = rows(workspace, &revision, &history).len();
    // A second aggregation counts each monitor's events.
    history.push(TableEdit::Aggregate {
        specification: Aggregation {
            confidence: 95,
            time_basis: Default::default(),
            group_by: vec![IDENTIFIER.into()],
            values: vec![EVENT_DURATION.into()],
            statistics: vec![Statistic::Count, Statistic::Max],
            time: None,
            calendar: None,
            completeness: None,
            events: None,
            threshold: None,
            empty_windows: false,
        },
    })?;
    let counts = rows(workspace, &revision, &history);
    let counted: i64 = counts
        .iter()
        .map(|row| match row[1] {
            Value::Record(count) => count,
            _ => panic!("{row:?}"),
        })
        .sum();
    assert_eq!(counted as usize, all);
    assert!(
        matches!(counts[0][2], Value::Duration(_)),
        "{:?}",
        counts[0]
    );
    Ok(())
}

/// In source-local tables, an event's length is real time and its start
/// and end are shown on the source's clock.
#[test]
fn events_in_local_tables_last_real_time() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (document, mut revision) = demo::open(temp.path())?;
    let workspace = &document.workspace;
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(by_events(20.0, 30, 0))?;
    let in_utc = rows(workspace, &revision, &history);
    for source in &mut revision.sources {
        source.source_time_zone = Some(chrono_tz::Africa::Dar_es_Salaam);
    }
    // Changed in place, the revision keeps its id: forget the aggregation
    // worked out for it, as a real edit would make a new revision.
    sensor_workbench::query::forget_cached_aggregations();
    let local = rows(workspace, &revision, &history);
    assert_eq!(local.len(), in_utc.len());
    for (local, utc) in local.iter().zip(&in_utc) {
        assert_eq!(time(&local[1]) - time(&utc[1]), 180 * MINUTE);
        assert_eq!(local[3], utc[3]);
    }
    Ok(())
}

#[test]
fn events_that_cannot_be_found_say_why() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (document, revision) = demo::open(temp.path())?;
    let check = |edit: TableEdit| -> String {
        let mut history = TableHistory::new(TableLayout::Full);
        let outcome = history
            .push(edit)
            .and_then(|_| ViewIndex::new(&document.workspace, &revision, &history.settings()?));
        format!("{:#}", outcome.err().expect("should not apply"))
    };
    let TableEdit::Aggregate { specification } = by_events(20.0, 30, 0) else {
        unreachable!()
    };
    let mut status = specification.clone();
    status.events.as_mut().unwrap().column = "particle-monitor_Status".into();
    let error = check(TableEdit::Aggregate {
        specification: status,
    });
    assert!(error.contains("column of numbers"), "{error}");
    let mut both = specification.clone();
    both.time = Some(sensor_workbench::table_view::TimeBin {
        field: "timestamp".into(),
        amount: 1,
        unit: sensor_workbench::table_view::TimeUnit::Hour,
    });
    let error = check(TableEdit::Aggregate {
        specification: both,
    });
    assert!(error.contains("not both"), "{error}");

    let step = by_events(20.0, 30, 5);
    let text = serde_json::to_string(&step)?;
    assert_eq!(serde_json::from_str::<TableEdit>(&text)?, step);
    Ok(())
}
