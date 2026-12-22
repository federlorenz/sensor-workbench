//! Join steps: columns brought into a view from a table, matched on a key
//! column, before and after an aggregation.
use sensor_workbench::{
    dataset::{Condition, Value},
    demo,
    lookup::LookupFile,
    model::{parse_metadata_time, MetadataTime, Revision},
    query::{join_matches, JoinMatches, ViewIndex},
    table_view::{
        Aggregation, ColumnEdit, ColumnKind, JoinTable, OwnedFilter, Statistic, TableEdit,
        TableHistory, TableLayout,
    },
};
use std::path::Path;

const PM: &str = "particle-monitor_PM2.5";

/// Sites with a region, an elevation and when they were set up; site-b is
/// missing and site-c is not in the demo.
fn sites(dir: &Path) -> JoinTable {
    let path = dir.join("sites.csv");
    std::fs::write(
        &path,
        "site,region,elevation,installed\n\
         site-a, North ,120,2026-01-04 09:00\n\
         site-c,East,80,\n",
    )
    .unwrap();
    LookupFile::read(&path)
        .unwrap()
        .table(
            "site",
            &["region".into(), "elevation".into(), "installed".into()],
        )
        .unwrap()
}

fn join(key: &str, table: &JoinTable) -> TableEdit {
    TableEdit::ColumnValues {
        edit: ColumnEdit::Join {
            key: key.into(),
            table: Box::new(table.clone()),
        },
    }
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

/// A datetime written without an offset, as a clock time.
fn clock_time(written: &str) -> i64 {
    match parse_metadata_time(written).unwrap() {
        MetadataTime::Wall(time) => time,
        MetadataTime::Utc(_) => panic!("{written} has an offset"),
    }
}

fn text(value: &str) -> Value {
    Value::Text(value.into())
}

#[test]
fn joined_columns_follow_each_rows_key() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (document, revision) = demo::open(temp.path())?;
    let workspace = &document.workspace;
    let table = sites(temp.path());
    assert_eq!(
        table.columns.iter().map(|c| c.kind).collect::<Vec<_>>(),
        [ColumnKind::Text, ColumnKind::Number, ColumnKind::Datetime]
    );
    let mut history = TableHistory::new(TableLayout::Full);
    let settings = history.settings()?;
    assert_eq!(
        join_matches(workspace, &revision, &settings, "site", &table)?,
        JoinMatches {
            matched: 1,
            rows: 2,
            unmatched_values: 1,
            values: 2,
            table_examples: vec!["site-c".into()],
            view_examples: vec!["site-b".into()],
        }
    );
    history.push(join("site", &table))?;
    // Joined columns can be calculated with and filtered like any other.
    history.push(TableEdit::ColumnValues {
        edit: ColumnEdit::Calculate {
            target: "height".into(),
            expression: "elevation * 2".into(),
            kind: ColumnKind::Number,
        },
    })?;
    history.push(show(&[
        "site",
        "region",
        "elevation",
        "installed",
        "height",
    ]))?;
    let all = rows(workspace, &revision, &history);
    assert_eq!(all.len(), 1155);
    let installed = Value::Timestamp(clock_time("2026-01-04 09:00"));
    let (mut a, mut b) = (0, 0);
    for row in &all {
        if row[0] == text("site-a") {
            a += 1;
            // Values are read as written, trimmed.
            assert_eq!(row[1], text("North"));
            assert_eq!(row[2], Value::Number(120.0));
            assert_eq!(row[3], installed);
            assert_eq!(row[4], Value::Number(240.0));
        } else {
            b += 1;
            assert_eq!(row[0], text("site-b"));
            assert!(row[1..].iter().all(|value| matches!(value, Value::Missing)));
        }
    }
    assert_eq!((a, b), (715, 440));

    let mut north = history.clone();
    north.push(TableEdit::AddFilter {
        filter: OwnedFilter {
            field: "region".into(),
            condition: Condition::Eq(text("North")),
        },
    })?;
    assert_eq!(rows(workspace, &revision, &north).len(), 715);
    Ok(())
}

#[test]
fn tables_join_after_an_aggregation_and_by_number() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (document, revision) = demo::open(temp.path())?;
    let workspace = &document.workspace;
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(TableEdit::Aggregate {
        specification: Aggregation {
            confidence: 95,
            time_basis: Default::default(),
            group_by: vec!["site".into()],
            values: vec![PM.into()],
            statistics: vec![Statistic::Mean, Statistic::Count],
            time: None,
            calendar: None,
            completeness: None,
            events: None,
            threshold: None,
            empty_windows: false,
        },
    })?;
    history.push(join("site", &sites(temp.path())))?;
    // A numeric key: each site's count of readings, written as 440.0.
    let path = temp.path().join("counts.csv");
    std::fs::write(&path, "readings,size\n440.0,small\n520,large\n")?;
    let by_count = LookupFile::read(&path)?.table("readings", &["size".into()])?;
    let count = format!("{PM}_count");
    history.push(join(&count, &by_count))?;
    history.push(show(&["site", "region", &count, "size"]))?;
    let all = rows(workspace, &revision, &history);
    assert_eq!(
        all,
        [
            vec![
                text("site-a"),
                text("North"),
                Value::Record(440),
                text("small")
            ],
            vec![
                text("site-b"),
                Value::Missing,
                Value::Record(440),
                text("small")
            ],
        ]
    );
    Ok(())
}

#[test]
fn joins_that_cannot_apply_say_why() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (document, revision) = demo::open(temp.path())?;
    let check = |edit: TableEdit| -> String {
        let mut history = TableHistory::new(TableLayout::Full);
        let outcome = history
            .push(edit)
            .and_then(|_| ViewIndex::new(&document.workspace, &revision, &history.settings()?));
        format!("{:#}", outcome.err().expect("the join should not apply"))
    };
    let path = temp.path().join("clash.csv");
    std::fs::write(&path, "site,room\nsite-a,kitchen\n")?;
    let clash = LookupFile::read(&path)?.table("site", &["room".into()])?;
    let error = check(join("site", &clash));
    assert!(error.contains("already in the view"), "{error}");
    // Text keys cannot match a numeric column.
    let error = check(join(PM, &sites(temp.path())));
    assert!(error.contains("not a number"), "{error}");
    let error = check(join("nowhere", &sites(temp.path())));
    assert!(error.contains("nowhere"), "{error}");

    // Saved and read back, the step keeps its whole table.
    let step = join("site", &sites(temp.path()));
    let text = serde_json::to_string(&step)?;
    assert_eq!(serde_json::from_str::<TableEdit>(&text)?, step);
    Ok(())
}

/// In source-local time, datetimes brought in are clock times on each
/// source's clock, as typed metadata is.
#[test]
fn joined_datetimes_are_clock_times_in_local_tables() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (document, mut revision) = demo::open(temp.path())?;
    for source in &mut revision.sources {
        source.source_time_zone = Some(chrono_tz::Africa::Dar_es_Salaam);
    }
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(join("site", &sites(temp.path())))?;
    history.push(TableEdit::ColumnValues {
        edit: ColumnEdit::Calculate {
            target: "since".into(),
            expression: "timestamp - installed".into(),
            kind: ColumnKind::Duration,
        },
    })?;
    history.push(show(&["site", "installed", "timestamp", "since"]))?;
    let all = rows(&document.workspace, &revision, &history);
    let installed = clock_time("2026-01-04 09:00");
    let first = all.iter().find(|row| row[0] == text("site-a")).unwrap();
    assert_eq!(first[1], Value::Timestamp(installed));
    // Both are on the same clock, so the difference is as shown.
    let Value::Timestamp(shown) = first[2] else {
        panic!("{first:?}");
    };
    assert_eq!(first[3], Value::Duration(shown - installed));
    Ok(())
}
