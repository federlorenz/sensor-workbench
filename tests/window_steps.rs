//! Window steps: values worked out at each row from the rows around it in
//! time, within each source before an aggregation and within each group
//! after one, checked against working them out directly on the demo.
use sensor_workbench::{
    dataset::{Condition, Value},
    demo,
    model::IDENTIFIER,
    query::ViewIndex,
    table_view::{
        Aggregation, ColumnEdit, OwnedFilter, Sort, Statistic, TableEdit, TableHistory,
        TableLayout, TimeBin, TimeUnit, WindowOperation, WINDOW_START,
    },
};
use std::collections::BTreeMap;
use std::path::Path;

const PM: &str = "particle-monitor_PM2.5";
const MINUTE: i64 = 60_000;

fn window(target: &str, column: &str, operation: WindowOperation, span_ms: i64) -> TableEdit {
    TableEdit::ColumnValues {
        edit: ColumnEdit::Window {
            target: target.into(),
            column: column.into(),
            operation,
            time: "timestamp".into(),
            span_ms,
            centred: false,
            readings: 1,
        },
    }
}

fn show(fields: &[&str]) -> TableEdit {
    TableEdit::Columns {
        fields: Some(fields.iter().map(|field| field.to_string()).collect()),
    }
}

fn rows(
    workspace: &Path,
    revision: &sensor_workbench::model::Revision,
    history: &TableHistory,
) -> Vec<Vec<Value>> {
    let index = ViewIndex::new(workspace, revision, &history.settings().unwrap()).unwrap();
    index
        .read(workspace, revision, 0..index.row_count())
        .unwrap()
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => Some(*number),
        _ => None,
    }
}

fn time(value: &Value) -> i64 {
    match value {
        Value::Timestamp(millis) => *millis,
        other => panic!("not a datetime: {other:?}"),
    }
}

/// The trailing mean over (t − span, t] within each group of rows, by
/// columns (group, time, value), worked out directly.
fn expected_means(rows: &[Vec<Value>], span: i64) -> Vec<Option<f64>> {
    let mut groups = BTreeMap::<Value, Vec<usize>>::new();
    for (index, row) in rows.iter().enumerate() {
        groups.entry(row[0].clone()).or_default().push(index);
    }
    let mut expected = vec![None; rows.len()];
    for members in groups.values() {
        for &row in members {
            let t = time(&rows[row][1]);
            let window: Vec<f64> = members
                .iter()
                .filter(|&&other| {
                    let u = time(&rows[other][1]);
                    u > t - span && u <= t
                })
                .filter_map(|&other| number(&rows[other][2]))
                .collect();
            if !window.is_empty() {
                expected[row] = Some(window.iter().sum::<f64>() / window.len() as f64);
            }
        }
    }
    expected
}

fn close(actual: Option<f64>, expected: Option<f64>) -> bool {
    match (actual, expected) {
        (Some(a), Some(e)) => (a - e).abs() <= 1e-9 * e.abs().max(1.0),
        (None, None) => true,
        _ => false,
    }
}

#[test]
fn running_means_follow_each_source_and_the_filters_above_them() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (document, revision) = demo::open(temp.path())?;
    let workspace = &document.workspace;
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(window("pm_15min", PM, WindowOperation::Mean, 15 * MINUTE))?;
    // A calculation reading it, which takes the column-at-a-time path.
    history.push(TableEdit::ColumnValues {
        edit: ColumnEdit::Calculate {
            target: "twice".into(),
            expression: "col('pm_15min') * 2".into(),
            kind: sensor_workbench::table_view::ColumnKind::Number,
        },
    })?;
    history.push(show(&[IDENTIFIER, "timestamp", PM, "pm_15min", "twice"]))?;
    let all = rows(workspace, &revision, &history);
    assert_eq!(all.len(), 1155);
    let expected = expected_means(&all, 15 * MINUTE);
    let mut without_pm = 0;
    for (row, expected) in all.iter().zip(&expected) {
        let actual = number(&row[3]);
        assert!(close(actual, *expected), "{row:?}: expected {expected:?}");
        // The climate and GPS loggers have no particle monitor PM2.5, so no
        // mean either.
        if expected.is_none() {
            without_pm += 1;
            assert_eq!(row[3], Value::Missing);
        }
        assert!(close(number(&row[4]), expected.map(|mean| mean * 2.0)));
    }
    assert_eq!(without_pm, 80 + 195);
    // A 15-minute window holds five 3-minute readings once it is full.
    let distinct: std::collections::BTreeSet<_> = all
        .iter()
        .map(|row| (row[0].clone(), time(&row[1])))
        .collect();
    assert_eq!(distinct.len(), 1155);

    // Sorted by the running mean, the rows come largest first.
    let mut sorted = history.clone();
    sorted.push(TableEdit::Sort {
        by: Some(Sort {
            field: "pm_15min".into(),
            descending: true,
        }),
    })?;
    let means: Vec<f64> = rows(workspace, &revision, &sorted)
        .iter()
        .filter_map(|row| number(&row[3]))
        .collect();
    assert_eq!(means.len(), 880);
    assert!(means.windows(2).all(|pair| pair[0] >= pair[1]));

    // A filter after the step keeps the values it worked out; a filter
    // before it leaves fewer readings in each window.
    let high = OwnedFilter {
        field: PM.into(),
        condition: Condition::Ge(Value::Number(20.0)),
    };
    let mut after = history.clone();
    after.push(TableEdit::AddFilter {
        filter: high.clone(),
    })?;
    let filtered_after = rows(workspace, &revision, &after);
    assert!(!filtered_after.is_empty() && filtered_after.len() < 880);
    for row in &filtered_after {
        let original = all
            .iter()
            .find(|other| other[0] == row[0] && other[1] == row[1])
            .unwrap();
        assert_eq!(row[3], original[3]);
    }
    let mut before = TableHistory::new(TableLayout::Full);
    before.push(TableEdit::AddFilter { filter: high })?;
    before.push(window("pm_15min", PM, WindowOperation::Mean, 15 * MINUTE))?;
    before.push(show(&[IDENTIFIER, "timestamp", PM, "pm_15min"]))?;
    let filtered_before = rows(workspace, &revision, &before);
    assert_eq!(filtered_before.len(), filtered_after.len());
    let expected = expected_means(&filtered_before, 15 * MINUTE);
    let mut differ = 0;
    for ((row, expected), other) in filtered_before.iter().zip(&expected).zip(&filtered_after) {
        assert!(
            close(number(&row[3]), *expected),
            "{row:?}: expected {expected:?}"
        );
        differ += usize::from(row[3] != other[3]);
    }
    assert!(differ > 0, "the filter should change some windows");
    Ok(())
}

#[test]
fn time_between_readings_and_other_steps_along_the_timeline() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (document, revision) = demo::open(temp.path())?;
    let workspace = &document.workspace;
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(window("gap", "timestamp", WindowOperation::Difference, 0))?;
    history.push(window("total", PM, WindowOperation::CumulativeSum, 0))?;
    history.push(window("before", PM, WindowOperation::Previous, 0))?;
    history.push(show(&[
        IDENTIFIER,
        "timestamp",
        PM,
        "gap",
        "total",
        "before",
    ]))?;
    let all = rows(workspace, &revision, &history);
    let mut by_source = BTreeMap::<Value, Vec<&Vec<Value>>>::new();
    for row in &all {
        by_source.entry(row[0].clone()).or_default().push(row);
    }
    assert_eq!(by_source.len(), 4);
    for readings in by_source.values_mut() {
        readings.sort_by_key(|row| time(&row[1]));
        // Each source's first reading has nothing before it.
        assert_eq!(readings[0][3], Value::Missing);
        let mut total = 0.0;
        for (index, row) in readings.iter().enumerate() {
            if index > 0 {
                let gap = time(&row[1]) - time(&readings[index - 1][1]);
                assert_eq!(row[3], Value::Duration(gap));
                assert_eq!(row[5], readings[index - 1][2]);
            }
            if let Some(pm) = number(&row[2]) {
                total += pm;
                assert!(close(number(&row[4]), Some(total)));
            }
        }
    }
    // The particle monitors read every 3 minutes, the climate monitor 15.
    let gaps: std::collections::BTreeSet<_> = all
        .iter()
        .filter_map(|row| match row[3] {
            Value::Duration(gap) => Some(gap / MINUTE),
            _ => None,
        })
        .collect();
    assert!(gaps.contains(&3) && gaps.contains(&15), "{gaps:?}");
    Ok(())
}

#[test]
fn after_an_aggregation_each_group_is_a_timeline() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (document, revision) = demo::open(temp.path())?;
    let workspace = &document.workspace;
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(TableEdit::Aggregate {
        specification: Aggregation {
            confidence: 95,
            time_basis: Default::default(),
            group_by: vec![IDENTIFIER.into()],
            values: vec![PM.into()],
            statistics: vec![Statistic::Mean],
            time: Some(TimeBin {
                field: "timestamp".into(),
                amount: 1,
                unit: TimeUnit::Hour,
            }),
            calendar: None,
            completeness: None,
            events: None,
            threshold: None,
            empty_windows: false,
        },
    })?;
    let mean = format!("{PM}_mean");
    history.push(TableEdit::ColumnValues {
        edit: ColumnEdit::Window {
            target: "three_hours".into(),
            column: mean.clone(),
            operation: WindowOperation::Mean,
            time: WINDOW_START.into(),
            span_ms: 180 * MINUTE,
            centred: false,
            readings: 1,
        },
    })?;
    history.push(show(&[IDENTIFIER, WINDOW_START, &mean, "three_hours"]))?;
    let all = rows(workspace, &revision, &history);
    assert!(all.len() > 40, "{}", all.len());
    let expected = expected_means(&all, 180 * MINUTE);
    for (row, expected) in all.iter().zip(&expected) {
        assert!(
            close(number(&row[3]), *expected),
            "{row:?}: expected {expected:?}"
        );
    }
    Ok(())
}

#[test]
fn window_steps_that_cannot_apply_say_why() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (document, revision) = demo::open(temp.path())?;
    let check = |edit: TableEdit| -> String {
        let mut history = TableHistory::new(TableLayout::Full);
        let outcome = history
            .push(edit)
            .and_then(|_| ViewIndex::new(&document.workspace, &revision, &history.settings()?));
        format!("{:#}", outcome.err().expect("the step should not apply"))
    };
    let error = check(window(
        "x",
        "particle-monitor_Status",
        WindowOperation::Mean,
        MINUTE,
    ));
    assert!(error.contains("needs a column of numbers"), "{error}");
    let error = check(window("x", PM, WindowOperation::Mean, 0));
    assert!(error.contains("how long the window is"), "{error}");
    let error = check(window(PM, PM, WindowOperation::Max, MINUTE));
    assert!(error.contains("already exists"), "{error}");
    let error = check(TableEdit::ColumnValues {
        edit: ColumnEdit::Window {
            target: "x".into(),
            column: PM.into(),
            operation: WindowOperation::Mean,
            time: PM.into(),
            span_ms: MINUTE,
            centred: false,
            readings: 1,
        },
    });
    assert!(error.contains("datetime column"), "{error}");

    // Saved and read back, a step is the same.
    let step = window("x", PM, WindowOperation::Integral, 30 * MINUTE);
    let text = serde_json::to_string(&step)?;
    assert_eq!(serde_json::from_str::<TableEdit>(&text)?, step);
    Ok(())
}

/// In source-local time, windows are measured in real time (instants), and
/// datetimes they give are shown on each source's clock like the others.
#[test]
fn datetimes_from_windows_are_shown_on_each_sources_clock() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (document, mut revision) = demo::open(temp.path())?;
    revision.sources[0].source_time_zone = Some(chrono_tz::Africa::Dar_es_Salaam);
    let workspace = &document.workspace;
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(window(
        "latest",
        "timestamp",
        WindowOperation::Max,
        60 * MINUTE,
    ))?;
    history.push(window("gap", "timestamp", WindowOperation::Difference, 0))?;
    history.push(show(&["timestamp_utc", "timestamp", "latest", "gap"]))?;
    let mut calculated = history.clone();
    // Read alongside a calculation, column at a time, as well as by row.
    calculated.push(TableEdit::ColumnValues {
        edit: ColumnEdit::Calculate {
            target: "later".into(),
            expression: "col('latest') + hours(1)".into(),
            kind: sensor_workbench::table_view::ColumnKind::Datetime,
        },
    })?;
    calculated.push(show(&[
        "timestamp_utc",
        "timestamp",
        "latest",
        "gap",
        "later",
    ]))?;
    for history in [&history, &calculated] {
        let all = rows(workspace, &revision, history);
        let mut local_rows = 0;
        for row in &all {
            // The latest reading in a trailing window is the row's own.
            assert_eq!(row[2], row[1], "{row:?}");
            // The +03:00 source's rows are shown three hours ahead of UTC.
            match time(&row[1]) - time(&row[0]) {
                0 => {}
                offset => {
                    assert_eq!(offset, 180 * MINUTE);
                    local_rows += 1;
                }
            }
            if let Value::Duration(gap) = row[3] {
                // Particle monitors, climate monitor and GPS logger.
                assert!(
                    [3 * MINUTE, 15 * MINUTE, MINUTE / 4].contains(&gap),
                    "{row:?}"
                );
            }
            if let Some(later) = row.get(4) {
                assert_eq!(time(later), time(&row[1]) + 60 * MINUTE);
            }
        }
        assert_eq!(local_rows, 440);
    }
    Ok(())
}
