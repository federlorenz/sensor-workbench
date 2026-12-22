//! Match steps: readings from other sources at about the same time as each
//! row, checked against working them out directly on the demo.
use sensor_workbench::{
    dataset::{Condition, Value},
    demo,
    model::{Revision, IDENTIFIER},
    query::ViewIndex,
    table_view::{
        Aggregation, ColumnEdit, MatchMode, OwnedFilter, SourceValue, Statistic, TableEdit,
        TableHistory, TableLayout,
    },
};
use std::path::Path;

const PM: &str = "particle-monitor_PM2.5";
const TEMPERATURE: &str = "climate-monitor_Temperature";
const MINUTE: i64 = 60_000;

fn matched(column: &str, mode: MatchMode, minutes: i64) -> ColumnEdit {
    ColumnEdit::Match {
        target: "matched".into(),
        column: column.into(),
        mode,
        tolerance_ms: minutes * MINUTE,
        time: "timestamp".into(),
        same: None,
        from: None,
    }
}

fn step(edit: ColumnEdit) -> TableEdit {
    TableEdit::ColumnValues { edit }
}

fn show(fields: &[&str]) -> TableEdit {
    TableEdit::Columns {
        fields: Some(fields.iter().map(|field| field.to_string()).collect()),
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

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => Some(*number),
        _ => None,
    }
}

/// A reading of the demo: identifier, UTC time, site, PM2.5, temperature.
type Reading = (Value, i64, Value, Option<f64>, Option<f64>);

/// Every reading of the demo.
fn readings(workspace: &Path, revision: &Revision) -> Vec<Reading> {
    let mut history = TableHistory::new(TableLayout::Full);
    history
        .push(show(&[
            IDENTIFIER,
            "timestamp_utc",
            "site",
            PM,
            TEMPERATURE,
        ]))
        .unwrap();
    rows(workspace, revision, &history)
        .into_iter()
        .map(|row| {
            (
                row[0].clone(),
                time(&row[1]),
                row[2].clone(),
                number(&row[3]),
                number(&row[4]),
            )
        })
        .collect()
}

/// The nearest other source's value within `tolerance`, the earlier of two
/// equally near; or the mean of those within it.
fn expected(
    all: &[Reading],
    row: &Reading,
    value: impl Fn(&Reading) -> Option<f64>,
    mode: MatchMode,
    tolerance: i64,
    same_site: bool,
) -> Option<f64> {
    let candidates: Vec<(i64, f64)> = all
        .iter()
        .filter(|other| other.0 != row.0 && (!same_site || other.2 == row.2))
        .filter(|other| (other.1 - row.1).abs() <= tolerance)
        .filter_map(|other| value(other).map(|v| (other.1, v)))
        .collect();
    if candidates.is_empty() {
        return None;
    }
    Some(match mode {
        MatchMode::Mean => candidates.iter().map(|(_, v)| v).sum::<f64>() / candidates.len() as f64,
        MatchMode::Nearest => {
            let distance = |t: i64| ((t - row.1).abs(), t > row.1);
            let best = candidates.iter().map(|&(t, _)| distance(t)).min().unwrap();
            // Among equally near readings at one time, any is the same here:
            // the demo's monitors at one time differ, so compare the set.
            let at: Vec<f64> = candidates
                .iter()
                .filter(|&&(t, _)| distance(t) == best)
                .map(|&(_, v)| v)
                .collect();
            at[0]
        }
    })
}

#[test]
fn readings_come_from_other_sources_at_about_the_same_time() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (document, revision) = demo::open(temp.path())?;
    let workspace = &document.workspace;
    let all = readings(workspace, &revision);
    for (column, mode, minutes, same_site) in [
        (TEMPERATURE, MatchMode::Nearest, 10, false),
        (TEMPERATURE, MatchMode::Mean, 20, false),
        (PM, MatchMode::Mean, 4, false),
        (PM, MatchMode::Mean, 4, true),
        (PM, MatchMode::Nearest, 1, true),
    ] {
        let mut edit = matched(column, mode, minutes);
        if same_site {
            if let ColumnEdit::Match { same, .. } = &mut edit {
                *same = Some("site".into());
            }
        }
        let mut history = TableHistory::new(TableLayout::Full);
        history.push(step(edit))?;
        history.push(show(&[IDENTIFIER, "timestamp_utc", "site", "matched"]))?;
        let shown = rows(workspace, &revision, &history);
        assert_eq!(shown.len(), all.len());
        let value = |reading: &Reading| {
            if column == PM {
                reading.3
            } else {
                reading.4
            }
        };
        let mut found = 0;
        for (row, reading) in shown.iter().zip(&all) {
            assert_eq!((&row[0], time(&row[1])), (&reading.0, reading.1));
            let want = expected(&all, reading, value, mode, minutes * MINUTE, same_site);
            let got = number(&row[3]);
            found += usize::from(got.is_some());
            match (got, want) {
                (Some(g), Some(w)) => assert!((g - w).abs() < 1e-9, "{row:?}: want {w}"),
                (None, None) => {}
                _ => panic!("{column} {mode:?} {minutes} {same_site}: {row:?}, want {want:?}"),
            }
        }
        assert!(found > 0, "{column} {mode:?} {minutes} matched nothing");
    }
    Ok(())
}

#[test]
fn readings_are_taken_whatever_the_filters_and_only_from_chosen_sources() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (document, revision) = demo::open(temp.path())?;
    let workspace = &document.workspace;
    // Only site-b's rows are shown, but site-a's monitors still supply
    // readings: the climate monitor is at site-a.
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(TableEdit::AddFilter {
        filter: OwnedFilter {
            field: "site".into(),
            condition: Condition::Eq(Value::Text("site-b".into())),
        },
    })?;
    history.push(step(matched(TEMPERATURE, MatchMode::Nearest, 10)))?;
    history.push(show(&[IDENTIFIER, "timestamp_utc", "matched"]))?;
    let filtered = rows(workspace, &revision, &history);
    assert_eq!(filtered.len(), 440);
    assert!(filtered.iter().any(|row| number(&row[2]).is_some()));
    let mut unfiltered = TableHistory::new(TableLayout::Full);
    unfiltered.push(step(matched(TEMPERATURE, MatchMode::Nearest, 10)))?;
    unfiltered.push(show(&[IDENTIFIER, "timestamp_utc", "matched"]))?;
    let all = rows(workspace, &revision, &unfiltered);
    for row in &filtered {
        assert!(all.contains(row), "{row:?} differs without the filter");
    }

    // From the particle monitors only, the climate monitor's rows get the
    // other particle readings, and particle rows the other particle monitor's.
    // The GPS logger reads every 15 seconds, so many of its rows are more
    // than a minute from a particle reading.
    let mut from = TableHistory::new(TableLayout::Full);
    let sensors = rows(workspace, &revision, &{
        let mut h = TableHistory::new(TableLayout::Full);
        h.push(show(&["sensor", PM]))?;
        h
    });
    let particle = sensors
        .iter()
        .find(|row| number(&row[1]).is_some())
        .map(|row| row[0].clone())
        .unwrap();
    let Value::Text(particle) = particle else {
        panic!("sensor is text");
    };
    let mut edit = matched(PM, MatchMode::Nearest, 1);
    if let ColumnEdit::Match { from: f, .. } = &mut edit {
        *f = Some(SourceValue {
            column: "sensor".into(),
            value: format!(" {particle} "),
        });
    }
    from.push(step(edit))?;
    from.push(show(&["sensor", PM, "matched"]))?;
    let shown = rows(workspace, &revision, &from);
    assert!(
        shown
            .iter()
            .filter(|row| row[0] != Value::Text("gps-logger".into()))
            .all(|row| number(&row[2]).is_some()),
        "every row has a particle reading within a minute"
    );
    Ok(())
}

/// Tolerances are real time: a source shown three hours ahead still
/// matches the readings taken at the same instant.
#[test]
fn readings_match_by_instant_in_local_tables() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (document, mut revision) = demo::open(temp.path())?;
    let workspace = &document.workspace;
    let before = {
        let mut history = TableHistory::new(TableLayout::Full);
        history.push(step(matched(PM, MatchMode::Nearest, 1)))?;
        history.push(show(&[IDENTIFIER, "timestamp_utc", "matched"]))?;
        rows(workspace, &revision, &history)
    };
    for source in revision.sources.iter_mut().take(1) {
        source.source_time_zone = Some(chrono_tz::Africa::Dar_es_Salaam);
    }
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(step(matched(PM, MatchMode::Nearest, 1)))?;
    history.push(show(&[IDENTIFIER, "timestamp_utc", "matched"]))?;
    assert_eq!(rows(workspace, &revision, &history), before);
    Ok(())
}

#[test]
fn matches_that_cannot_apply_say_why() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (document, revision) = demo::open(temp.path())?;
    let check = |history: TableHistory| -> String {
        let outcome = history
            .settings()
            .and_then(|settings| ViewIndex::new(&document.workspace, &revision, &settings));
        format!("{:#}", outcome.err().expect("the step should not apply"))
    };
    let attempt = |edit: ColumnEdit| {
        let mut history = TableHistory::new(TableLayout::Full);
        match history.push(step(edit)) {
            Ok(()) => check(history),
            Err(error) => format!("{error:#}"),
        }
    };
    let error = attempt(matched("particle-monitor_Status", MatchMode::Mean, 5));
    assert!(error.contains("numbers or durations"), "{error}");
    let error = attempt(matched(PM, MatchMode::Nearest, 0));
    assert!(error.contains("how far"), "{error}");
    let mut aggregated = TableHistory::new(TableLayout::Full);
    aggregated.push(TableEdit::Aggregate {
        specification: Aggregation {
            confidence: 95,
            time_basis: Default::default(),
            group_by: vec!["site".into()],
            values: vec![PM.into()],
            statistics: vec![Statistic::Mean],
            time: None,
            calendar: None,
            completeness: None,
            events: None,
            threshold: None,
            empty_windows: false,
        },
    })?;
    let mean = format!("{PM}_mean");
    let pushed = aggregated.push(step(matched(&mean, MatchMode::Nearest, 5)));
    let error = match pushed {
        Ok(()) => check(aggregated),
        Err(error) => format!("{error:#}"),
    };
    assert!(error.contains("before an aggregation"), "{error}");

    let edit = step(matched(PM, MatchMode::Mean, 5));
    let text = serde_json::to_string(&edit)?;
    assert_eq!(serde_json::from_str::<TableEdit>(&text)?, edit);
    Ok(())
}
