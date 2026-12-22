//! A table without a timestamp column, such as a household survey, imports
//! as sources whose rows have no time: they keep the file's order, and
//! tables, plots, saving and the Dataset methods work on them as on readings.
use sensor_workbench::{
    dataset::{Condition, Filter, Value},
    demo,
    ingest::{
        table_import::{self, ImportFile, Role},
        ScanCancellation,
    },
    model::{DatasetColumns, Document, Revision, IDENTIFIER},
    plot_view::{PlotEdit, PlotGeneral, PlotType},
    project,
    query::ViewIndex,
    records::TableIndex,
    render::{saved::render_saved_views, ExportFormat},
    summary::DatasetSummary,
    table_view::{
        Aggregation, ColumnEdit, ColumnKind, MatchMode, Statistic, TableEdit, TableHistory,
        TableLayout, TimeBasis, TimeBin, TimeUnit, WindowOperation,
    },
    Dataset,
};
use std::path::{Path, PathBuf};

/// Twelve households of a three-arm trial, in no particular order.
const SURVEY: &str = "\
household,arm,stove,members,fuel_kg,latitude,longitude,cooked_today
H07,lpg,lpg,4,0.4,-6.812,39.281,yes
H02,control,charcoal,5,2.6,-6.801,39.270,yes
H11,ics,improved,6,1.9,-6.822,39.290,no
H01,control,charcoal,3,2.1,-6.799,39.268,yes
H05,ics,improved,7,2.2,-6.808,39.276,yes
H09,lpg,lpg,5,0.6,-6.817,39.285,no
H03,control,firewood,8,3.4,-6.803,39.272,yes
H12,ics,improved,4,1.5,-6.824,39.292,yes
H04,lpg,lpg,2,0.3,-6.805,39.274,yes
H08,control,charcoal,6,2.9,-6.814,39.283,no
H06,ics,firewood,5,2.4,-6.810,39.279,yes
H10,lpg,lpg,6,0.7,-6.819,39.287,yes
";

const HOUSEHOLDS: [&str; 12] = [
    "H07", "H02", "H11", "H01", "H05", "H09", "H03", "H12", "H04", "H08", "H06", "H10",
];

fn plan(folder: &Path) -> anyhow::Result<table_import::ImportPlan> {
    let path = folder.join("survey.csv");
    std::fs::write(&path, SURVEY)?;
    let file = ImportFile { path, sheet: None };
    let (inspection, mut plan) = table_import::read(&file, None, &ScanCancellation::default())?;
    // No column reads as datetimes, so none is the timestamp.
    assert!(plan
        .columns
        .iter()
        .all(|column| column.role != Role::Timestamp));
    // The household is a measurement of the one source, not metadata.
    for column in &mut plan.columns {
        if column.role == Role::Metadata {
            column.role = Role::Measurement;
        }
    }
    plan.check()?;
    assert_eq!(
        plan.preview(&inspection),
        "Will create 1 source of 1 sensor type (survey: 1 source, 8 columns) from 12 rows, \
         without times: rows keep the file's order."
    );
    Ok(plan)
}

fn import(folder: &Path) -> anyhow::Result<(PathBuf, Revision)> {
    let plan = plan(folder)?;
    let cache = folder.join("cache");
    let revision = table_import::import(&plan, &cache, &ScanCancellation::default())?;
    Ok((cache.canonicalize()?, revision))
}

/// The dataset's name for the survey's column `name`.
fn field(revision: &Revision, name: &str) -> String {
    DatasetColumns::new(revision)
        .schema
        .fields
        .into_iter()
        .map(|field| field.name)
        .find(|field| field == name || field.ends_with(&format!("_{name}")))
        .unwrap_or_else(|| panic!("no field {name}"))
}

fn rows(cache: &Path, revision: &Revision, history: &TableHistory) -> Vec<Vec<Value>> {
    let index = ViewIndex::new(cache, revision, &history.settings().unwrap()).unwrap();
    index.read(cache, revision, 0..index.row_count()).unwrap()
}

fn texts(values: impl IntoIterator<Item = Value>) -> Vec<String> {
    values
        .into_iter()
        .map(|value| match value {
            Value::Text(text) => text,
            other => panic!("not text: {other:?}"),
        })
        .collect()
}

#[test]
fn a_survey_without_times_imports_in_file_order() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (cache, revision) = import(temp.path())?;
    assert!(revision.issues.is_empty(), "{:?}", revision.issues);
    let [source] = revision.sources.as_slice() else {
        panic!("one source")
    };
    assert_eq!(source.tags[IDENTIFIER], "survey");
    assert!(source.schema.timestamp.is_empty());
    assert!(source
        .shards
        .iter()
        .all(|shard| shard.min.is_none() && shard.max.is_none()));
    assert_eq!(source.bounds(), None);
    assert_eq!(source.length(), None);
    assert_eq!(source.median_gap_ms, None);

    // Rows keep the file's order, without times.
    let records = TableIndex::new(&revision)?.read(&cache, &revision, 0..12)?;
    assert!(records.iter().all(|row| row.time.is_none()));
    assert_eq!(
        records.iter().map(|row| row.record).collect::<Vec<_>>(),
        (2..=13).collect::<Vec<i64>>()
    );

    let household = field(&revision, "household");
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(TableEdit::Columns {
        fields: Some(vec!["timestamp".into(), household.clone()]),
    })?;
    let shown = rows(&cache, &revision, &history);
    assert!(shown.iter().all(|row| row[0] == Value::Missing));
    assert_eq!(
        texts(shown.into_iter().map(|mut row| row.remove(1))),
        HOUSEHOLDS
    );
    Ok(())
}

fn general(plot_type: PlotType, x: &[&str], y: &[&str], rows: &[&str]) -> TableEdit {
    let owned = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
    TableEdit::Plot {
        edit: PlotEdit::General {
            settings: PlotGeneral {
                plot_type,
                x: owned(x),
                y: owned(y),
                rows: owned(rows),
                ..PlotGeneral::default()
            },
        },
    }
}

fn view(edits: Vec<TableEdit>) -> anyhow::Result<TableHistory> {
    let mut history = TableHistory::new(TableLayout::Full);
    for edit in edits {
        history.push(edit)?;
    }
    Ok(history)
}

fn aggregation(group_by: &str, value: &str, time: Option<TimeBin>) -> TableEdit {
    TableEdit::Aggregate {
        specification: Aggregation {
            group_by: vec![group_by.into()],
            values: vec![value.into()],
            statistics: vec![Statistic::Mean, Statistic::Count],
            time,
            calendar: None,
            completeness: None,
            events: None,
            threshold: None,
            time_basis: TimeBasis::SourceLocal,
            confidence: Aggregation::DEFAULT_CONFIDENCE,
            empty_windows: false,
        },
    }
}

#[test]
fn views_and_plots_of_a_survey_draw_without_times() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (cache, revision) = import(temp.path())?;
    let [arm, stove, members, fuel, latitude, longitude, household] = [
        "arm",
        "stove",
        "members",
        "fuel_kg",
        "latitude",
        "longitude",
        "household",
    ]
    .map(|name| field(&revision, name));

    // Mean fuel by arm, from a filtered table with a calculated column.
    let history = view(vec![
        TableEdit::ColumnValues {
            edit: ColumnEdit::Calculate {
                target: "fuel_per_person".into(),
                expression: format!("col('{fuel}') / col('{members}')"),
                kind: ColumnKind::Number,
            },
        },
        aggregation(&arm, "fuel_per_person", None),
    ])?;
    let means = rows(&cache, &revision, &history);
    assert_eq!(means.len(), 3);
    // Four households in each arm; control uses the most fuel per person.
    assert_eq!(
        means
            .iter()
            .map(|row| (row[0].clone(), row[2].clone()))
            .collect::<Vec<_>>(),
        ["control", "ics", "lpg"].map(|arm| (Value::Text(arm.into()), Value::Record(4)))
    );
    let Value::Number(control) = means[0][1] else {
        panic!("a mean")
    };
    assert!((control - 0.532_083).abs() < 1e-6, "{control}");

    let mut document = Document::new(cache.clone(), revision.id.clone());
    let plots = [
        ("box", general(PlotType::Box, &[&arm], &[&fuel], &[])),
        ("bar", general(PlotType::Bar, &[&arm], &[&fuel], &[])),
        (
            "scatter",
            general(PlotType::Scatter, &[&members], &[&fuel], &[]),
        ),
        (
            "histogram",
            general(PlotType::Histogram, &[], &[&fuel], &[]),
        ),
        (
            "heatmap",
            general(PlotType::Heatmap, &[&arm], &[&fuel], &[&stove]),
        ),
        (
            "map",
            general(PlotType::Map, &[&longitude], &[&latitude], &[]),
        ),
        ("line", general(PlotType::Line, &[&members], &[&fuel], &[])),
        (
            "paired",
            general(PlotType::Paired, &[&arm], &[&fuel], &[&household]),
        ),
    ];
    for (name, plot) in plots {
        document.add_saved_table(name, view(vec![plot])?)?;
    }
    let folder = temp.path().join("figures");
    let rendered = render_saved_views(&document, &revision, &folder, ExportFormat::Png, None)?;
    assert!(rendered.failed.is_empty(), "{:?}", rendered.failed);
    assert!(rendered.skipped.is_empty(), "{:?}", rendered.skipped);
    assert_eq!(rendered.written.len(), 8);
    Ok(())
}

#[test]
fn time_steps_and_plots_on_a_survey_say_it_has_no_times() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (cache, revision) = import(temp.path())?;
    let [arm, fuel] = ["arm", "fuel_kg"].map(|name| field(&revision, name));
    let hourly = TimeBin {
        field: "timestamp".into(),
        amount: 1,
        unit: TimeUnit::Hour,
    };
    let steps = [
        (
            "running mean",
            TableEdit::ColumnValues {
                edit: ColumnEdit::Window {
                    target: "running".into(),
                    column: fuel.clone(),
                    operation: WindowOperation::Mean,
                    time: "timestamp".into(),
                    span_ms: 3_600_000,
                    centred: false,
                    readings: 1,
                },
            },
        ),
        (
            "match",
            TableEdit::ColumnValues {
                edit: ColumnEdit::Match {
                    target: "matched".into(),
                    column: fuel.clone(),
                    mode: MatchMode::Nearest,
                    tolerance_ms: 60_000,
                    time: "timestamp".into(),
                    same: None,
                    from: None,
                },
            },
        ),
        ("hourly", aggregation(&arm, &fuel, Some(hourly))),
    ];
    // Steps along time leave their column blank, and time windows have no
    // rows to take.
    for (name, step) in steps {
        let shown = rows(&cache, &revision, &view(vec![step])?);
        if name == "hourly" {
            assert!(shown.is_empty(), "{shown:?}");
        } else {
            assert_eq!(shown.len(), 12, "{name}");
            assert!(
                shown.iter().all(|row| row.last() == Some(&Value::Missing)),
                "{name}"
            );
        }
    }
    let mut document = Document::new(cache.clone(), revision.id.clone());
    document.add_saved_table(
        "over time",
        view(vec![general(PlotType::Line, &["timestamp"], &[&fuel], &[])])?,
    )?;
    document.add_saved_table(
        "events",
        view(vec![general(
            PlotType::Events,
            &["timestamp"],
            &[&fuel],
            &[],
        )])?,
    )?;
    let rendered = render_saved_views(
        &document,
        &revision,
        &temp.path().join("figures"),
        ExportFormat::Png,
        None,
    )?;
    assert!(rendered.written.is_empty());
    assert_eq!(rendered.failed.len(), 2);
    for (_, error) in &rendered.failed {
        assert_eq!(
            error,
            "The view's plot has nothing to draw: its axes use reading times, and the dataset's \
             rows have none (they were imported without a timestamp column)"
        );
    }
    Ok(())
}

/// The dataset file's format version.
fn format_version(path: &Path) -> anyhow::Result<u32> {
    let db = rusqlite::Connection::open(path)?;
    Ok(db.pragma_query_value(None, "user_version", |row| row.get(0))?)
}

#[test]
fn an_untimed_dataset_saves_as_format_2_and_reopens() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (cache, revision) = import(temp.path())?;
    let document = Document::new(cache, revision.id.clone());
    let path = temp.path().join("survey.swb");
    project::save(&path, &document, &revision)?;
    assert_eq!(format_version(&path)?, project::UNTIMED_FORMAT_VERSION);

    let dataset = Dataset::open(&path)?;
    let arm = field(dataset.revision(), "arm");
    let lpg = dataset.subset(&[Filter {
        field: &arm,
        condition: Condition::Eq(Value::Text("lpg".into())),
    }])?;
    assert_eq!(
        lpg.revision().sources[0]
            .shards
            .iter()
            .map(|shard| shard.rows)
            .sum::<usize>(),
        4
    );
    assert!(lpg.revision().sources[0]
        .shards
        .iter()
        .all(|shard| shard.min.is_none()));
    assert_eq!(dataset.set_variable(&arm)?.len(), 3);
    let csv = temp.path().join("survey-export.csv");
    dataset.export_csv(&csv)?;
    let exported = std::fs::read_to_string(&csv)?;
    let mut lines = exported.lines();
    assert!(lines
        .next()
        .unwrap()
        .starts_with("timestamp_utc,source,source_record,"));
    // No time, then the source and the file's row number.
    assert!(lines.next().unwrap().starts_with(",survey.csv,2,"));
    let subset = temp.path().join("lpg.swb");
    lpg.save(&subset)?;
    assert_eq!(format_version(&subset)?, project::UNTIMED_FORMAT_VERSION);

    // A dataset whose readings all have times stays readable by older versions.
    let (demo, demo_revision) = demo::open(&temp.path().join("demo"))?;
    let timed = temp.path().join("demo.swb");
    project::save(&timed, &demo, &demo_revision)?;
    assert_eq!(format_version(&timed)?, 1);
    Ok(())
}

#[test]
fn untimed_rows_sit_beside_timed_readings_in_one_dataset() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (cache, survey) = import(temp.path())?;
    let survey_path = temp.path().join("survey.swb");
    project::save(
        &survey_path,
        &Document::new(cache, survey.id.clone()),
        &survey,
    )?;
    let (demo, demo_revision) = demo::open(&temp.path().join("demo"))?;
    let demo_path = temp.path().join("demo.swb");
    project::save(&demo_path, &demo, &demo_revision)?;

    let both = Dataset::open(&demo_path)?.append(&Dataset::open(&survey_path)?)?;
    let revision = both.revision();
    let timed = demo_revision
        .sources
        .iter()
        .filter_map(|source| source.bounds())
        .fold(None, |span: Option<(i64, i64)>, (start, end)| {
            Some(span.map_or((start, end), |(first, last)| {
                (first.min(start), last.max(end))
            }))
        });
    let summary = DatasetSummary::new(revision);
    assert_eq!(summary.span, timed);
    assert_eq!(
        summary.readings,
        DatasetSummary::new(&demo_revision).readings + 12
    );
    assert_eq!(summary.untimed, 12);
    assert!(summary.text(None).contains("\nWithout times: 12 rows\n"));
    let alone = DatasetSummary::new(&survey).text(None);
    assert!(alone.contains("Without times: 12 rows (all)"), "{alone}");
    assert!(!alone.contains("Logged:") && !alone.contains("Time span:"));
    let mixed = temp.path().join("mixed.swb");
    both.save(&mixed)?;
    assert_eq!(format_version(&mixed)?, project::UNTIMED_FORMAT_VERSION);

    // Time plots draw the readings with times; the survey's rows sit out.
    let (document, reopened, _workspace) = project::open(&mixed)?;
    let mut document = document;
    let pm = field(&reopened, "PM2.5");
    document.add_saved_table(
        "over time",
        view(vec![general(PlotType::Line, &["timestamp"], &[&pm], &[])])?,
    )?;
    let rendered = render_saved_views(
        &document,
        &reopened,
        &temp.path().join("figures"),
        ExportFormat::Png,
        None,
    )?;
    assert!(rendered.failed.is_empty(), "{:?}", rendered.failed);
    assert_eq!(rendered.written.len(), 1);
    Ok(())
}
