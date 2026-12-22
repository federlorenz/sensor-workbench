//! Time-weighted statistics: each reading counts for the time until its
//! monitor's next one, at most twice the monitor's usual interval.
use sensor_workbench::{
    dataset::{Condition, Value},
    demo,
    model::{Revision, IDENTIFIER},
    query::ViewIndex,
    table_view::{Aggregation, OwnedFilter, Statistic, TableEdit, TableHistory, TableLayout},
};
use std::{collections::BTreeMap, path::Path};

const PM: &str = "particle-monitor_PM2.5";

fn aggregate(threshold: f64) -> TableEdit {
    TableEdit::Aggregate {
        specification: Aggregation {
            confidence: 95,
            time_basis: Default::default(),
            group_by: vec![IDENTIFIER.into()],
            values: vec![PM.into()],
            statistics: vec![
                Statistic::Mean,
                Statistic::TwMean,
                Statistic::TimeAbove,
                Statistic::PctAbove,
            ],
            time: None,
            calendar: None,
            completeness: None,
            events: None,
            threshold: Some(threshold),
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

fn number(value: &Value) -> f64 {
    match value {
        Value::Number(number) => *number,
        other => panic!("not a number: {other:?}"),
    }
}

/// (twmean, time above in ms, percent above) of one monitor's readings,
/// (time, value) in time order, worked out directly.
fn expected(readings: &[(i64, f64)], threshold: f64) -> (f64, f64, f64) {
    let mut intervals: Vec<i64> = readings
        .windows(2)
        .map(|p| p[1].0 - p[0].0)
        .filter(|&i| i > 0)
        .collect();
    intervals.sort_unstable();
    let usual = intervals[intervals.len() / 2];
    let weights: Vec<f64> = (0..readings.len())
        .map(|i| {
            let next = readings.get(i + 1).map(|next| next.0 - readings[i].0);
            match next {
                Some(interval) if interval <= 2 * usual => interval as f64,
                _ => usual as f64,
            }
        })
        .collect();
    let total: f64 = weights.iter().sum();
    let twmean = readings
        .iter()
        .zip(&weights)
        .map(|(r, w)| r.1 * w)
        .sum::<f64>()
        / total;
    let above: f64 = readings
        .iter()
        .zip(&weights)
        .filter(|(r, _)| r.1 > threshold)
        .map(|(_, w)| w)
        .sum();
    (twmean, above, above * 100.0 / total)
}

#[test]
fn time_weighted_statistics_of_regular_and_irregular_readings() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (document, revision) = demo::open(temp.path())?;
    let workspace = &document.workspace;
    for filter in [None, Some(9.0)] {
        let mut readings_view = TableHistory::new(TableLayout::Full);
        let mut history = TableHistory::new(TableLayout::Full);
        if let Some(minimum) = filter {
            // Leaving out low readings makes the rest irregular.
            for view in [&mut readings_view, &mut history] {
                view.push(TableEdit::AddFilter {
                    filter: OwnedFilter {
                        field: PM.into(),
                        condition: Condition::Ge(Value::Number(minimum)),
                    },
                })?;
            }
        }
        readings_view.push(TableEdit::Columns {
            fields: Some(vec![IDENTIFIER.into(), "timestamp".into(), PM.into()]),
        })?;
        let mut by_monitor = BTreeMap::<Value, Vec<(i64, f64)>>::new();
        for row in rows(workspace, &revision, &readings_view) {
            if let (Value::Timestamp(time), Value::Number(pm)) = (&row[1], &row[2]) {
                by_monitor
                    .entry(row[0].clone())
                    .or_default()
                    .push((*time, *pm));
            }
        }
        history.push(aggregate(15.0))?;
        let shown = rows(workspace, &revision, &history);
        let mut checked = 0;
        for row in &shown {
            let Some(readings) = by_monitor.get_mut(&row[0]) else {
                // The climate monitor has no PM2.5.
                assert!(matches!(row[2], Value::Missing), "{row:?}");
                continue;
            };
            readings.sort_by_key(|r| r.0);
            let (twmean, above, share) = expected(readings, 15.0);
            let mean = readings.iter().map(|r| r.1).sum::<f64>() / readings.len() as f64;
            assert!((number(&row[1]) - mean).abs() < 1e-9);
            assert!((number(&row[2]) - twmean).abs() < 1e-9, "{row:?}: {twmean}");
            assert_eq!(row[3], Value::Duration(above as i64));
            assert!((number(&row[4]) - share).abs() < 1e-9);
            if filter.is_none() {
                // Every reading 3 minutes apart: weighting changes nothing.
                assert!((twmean - mean).abs() < 1e-9);
            } else {
                assert!((twmean - mean).abs() > 1e-6, "the gaps should weigh");
            }
            checked += 1;
        }
        assert_eq!(checked, 2);
    }
    Ok(())
}

#[test]
fn time_weighted_statistics_need_readings_and_a_threshold() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (document, revision) = demo::open(temp.path())?;
    let TableEdit::Aggregate { mut specification } = aggregate(15.0) else {
        unreachable!()
    };
    specification.threshold = None;
    let mut history = TableHistory::new(TableLayout::Full);
    let error = history
        .push(TableEdit::Aggregate {
            specification: specification.clone(),
        })
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("Enter the level"),
        "{error:#}"
    );
    // Of an aggregated table, readings no longer have their times.
    let mut nested = TableHistory::new(TableLayout::Full);
    nested.push(aggregate(15.0))?;
    let mut again = specification;
    again.values = vec![format!("{PM}_mean")];
    again.statistics = vec![Statistic::TwMean];
    nested.push(TableEdit::Aggregate {
        specification: again,
    })?;
    let error = ViewIndex::new(&document.workspace, &revision, &nested.settings()?)
        .err()
        .expect("should not apply");
    assert!(
        format!("{error:#}").contains("not of an aggregated table"),
        "{error:#}"
    );
    Ok(())
}
