//! Import CSV or Excel: the demo's household readings split into sources by
//! their identifier and sensor columns, read back in a view with casts, and
//! added to a dataset as a scan's sources are; and a worksheet imported.
use sensor_workbench::{
    dataset::{append_scan, Value},
    demo,
    ingest::{
        table_import::{self, ColumnType, ImportFile, Role},
        ScanCancellation,
    },
    model::{DatasetColumns, Kind, IDENTIFIER, SENSOR},
    query::ViewIndex,
    table_view::{ColumnCast, ColumnEdit, TableEdit, TableHistory, TableLayout},
};

fn households(folder: &std::path::Path) -> anyhow::Result<table_import::ImportPlan> {
    let path = demo::import_file(folder, "households.csv")?;
    let file = ImportFile { path, sheet: None };
    let (inspection, mut plan) = table_import::read(&file, None, &ScanCancellation::default())?;
    let choices: Vec<_> = plan
        .columns
        .iter()
        .map(|column| {
            (
                column.name.as_str(),
                column.kind,
                column.role,
                column.unit.as_str(),
            )
        })
        .collect();
    assert_eq!(
        choices,
        [
            ("identifier", ColumnType::Text, Role::Identifier, ""),
            ("sensor", ColumnType::Text, Role::Sensor, ""),
            ("timestamp", ColumnType::Datetime, Role::Timestamp, ""),
            ("village", ColumnType::Text, Role::Metadata, ""),
            ("PM2.5", ColumnType::Number, Role::Measurement, "µg/m³"),
            ("CO", ColumnType::Number, Role::Measurement, "ppm"),
            ("temperature", ColumnType::Number, Role::Measurement, "°C"),
            ("humidity", ColumnType::Number, Role::Measurement, "%"),
            ("cooking", ColumnType::Boolean, Role::Measurement, ""),
        ]
    );
    assert_eq!(plan.columns[2].format.as_deref(), Some("%d/%m/%Y %H:%M"));
    // The help page quotes this line.
    assert_eq!(
        plan.preview(&inspection),
        "Will create 8 sources of 2 sensor types (climate: 4 sources, 2 columns; particle: 4 \
         sources, 3 columns) from 1,536 rows."
    );
    assert_eq!(
        plan.problem(&inspection, 4).map(|problem| problem.message),
        Some("2 of 768 values aren't numbers; they will be left blank".into())
    );
    plan.time_zone = Some(chrono_tz::Africa::Dar_es_Salaam);
    Ok(plan)
}

#[test]
fn the_demo_households_import_as_a_source_per_household_and_sensor() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let plan = households(temp.path())?;
    let cache = temp.path().join("cache");
    let revision = table_import::import(&plan, &cache, &ScanCancellation::default())?;
    let cache = cache.canonicalize()?;
    let sources: Vec<_> = revision
        .sources
        .iter()
        .map(|source| {
            (
                source.tags[IDENTIFIER].as_str(),
                source.tags[SENSOR].as_str(),
                source.tags["village"].as_str(),
            )
        })
        .collect();
    assert_eq!(
        sources,
        [
            ("H01 · particle", "particle", "Mkuranga"),
            ("H01 · climate", "climate", "Mkuranga"),
            ("H02 · particle", "particle", "Mkuranga"),
            ("H02 · climate", "climate", "Mkuranga"),
            ("H03 · particle", "particle", "Kisarawe"),
            ("H03 · climate", "climate", "Kisarawe"),
            ("H04 · particle", "particle", "Kisarawe"),
            ("H04 · climate", "climate", "Kisarawe"),
        ]
    );
    let first = &revision.sources[0];
    assert_eq!(first.time_zone_label(), "Africa/Dar_es_Salaam");
    // 2 November 2026 at midnight in Dar es Salaam (UTC+3).
    assert_eq!(first.shards[0].min, Some(1_793_566_800_000));
    assert_eq!(first.length_ms, Some(191 * 15 * 60_000));
    let details: Vec<_> = revision
        .issues
        .iter()
        .map(|issue| issue.detail.as_str())
        .collect();
    assert_eq!(
        details,
        [
            "2 values of PM2.5 aren't numbers and were left blank (the first: row 26: \"n.d.\", \
          row 612: \"n.d.\")."
        ]
    );
    let columns: Vec<_> = DatasetColumns::new(&revision)
        .schema
        .fields
        .into_iter()
        .map(|field| (field.name, field.kind, field.unit))
        .filter(|(name, ..)| name.contains('_'))
        .collect();
    assert_eq!(
        columns,
        [
            (
                "climate_temperature".to_owned(),
                Kind::Number,
                "°C".to_owned()
            ),
            ("climate_humidity".to_owned(), Kind::Number, "%".to_owned()),
            (
                "particle_PM2.5".to_owned(),
                Kind::Number,
                "µg/m³".to_owned()
            ),
            ("particle_CO".to_owned(), Kind::Number, "ppm".to_owned()),
            ("particle_cooking".to_owned(), Kind::Text, String::new()),
        ]
    );

    // True/false is stored as text, and a view casts it.
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(TableEdit::ColumnValues {
        edit: ColumnEdit::Cast {
            target: "particle_cooking".into(),
            to: ColumnCast::Boolean,
        },
    })?;
    history.push(TableEdit::Columns {
        fields: Some(vec!["timestamp".into(), "particle_cooking".into()]),
    })?;
    let index = ViewIndex::new(&cache, &revision, &history.settings()?)?;
    let cooking: Vec<_> = index
        .read(&cache, &revision, 0..index.row_count())?
        .into_iter()
        .map(|row| row[1].clone())
        .filter(|value| *value != Value::Missing)
        .collect();
    assert_eq!(cooking.len(), 768);
    assert!(cooking.contains(&Value::Bool(true)) && cooking.contains(&Value::Bool(false)));
    Ok(())
}

#[test]
fn an_import_adds_to_a_dataset_like_a_scan_and_skips_a_file_already_in_it() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let plan = households(temp.path())?;
    let dataset = temp.path().join("dataset");
    let current = table_import::import(&plan, &dataset, &ScanCancellation::default())?;
    let again_cache = temp.path().join("again");
    let again = table_import::import(&plan, &again_cache, &ScanCancellation::default())?;
    let dataset = dataset.canonicalize()?;
    let again_cache = again_cache.canonicalize()?;
    let cancellation = ScanCancellation::default();
    let skipped = append_scan(
        &dataset,
        &current,
        &again_cache,
        &again,
        false,
        &cancellation,
    )?;
    assert_eq!(skipped.sources.len(), 8);
    let attention = skipped
        .issues
        .iter()
        .filter(|issue| issue.detail.starts_with("Already in the dataset"))
        .count();
    assert_eq!(attention, 8);
    let imported = append_scan(
        &dataset,
        &current,
        &again_cache,
        &again,
        true,
        &cancellation,
    )?;
    assert_eq!(imported.sources.len(), 16);
    // Identifiers stay unique.
    let identifiers: std::collections::BTreeSet<_> = imported
        .sources
        .iter()
        .map(|source| source.tags[IDENTIFIER].clone())
        .collect();
    assert_eq!(identifiers.len(), 16);
    Ok(())
}

#[test]
fn a_worksheet_imports_with_its_first_datetime_column_as_the_timestamp() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (_, revision) = demo::open(temp.path())?;
    assert!(!revision.sources.is_empty());
    let path = temp.path().join("logs/site-a/room-1/weather.xlsx");
    assert_eq!(table_import::worksheets(&path)?, ["Log"]);
    let file = ImportFile {
        path,
        sheet: Some("Log".into()),
    };
    let (inspection, mut plan) = table_import::read(&file, None, &ScanCancellation::default())?;
    assert_eq!(inspection.layout.header_row, 1);
    let choices: Vec<_> = plan
        .columns
        .iter()
        .map(|column| {
            (
                column.name.as_str(),
                column.kind,
                column.role,
                column.unit.as_str(),
            )
        })
        .collect();
    assert_eq!(
        choices,
        [
            ("Recorded at", ColumnType::Datetime, Role::Timestamp, ""),
            ("Temperature C", ColumnType::Number, Role::Measurement, ""),
            ("RH", ColumnType::Number, Role::Measurement, ""),
        ]
    );
    plan.sensor_type = "climate".into();
    let cache = temp.path().join("import-cache");
    let imported = table_import::import(&plan, &cache, &ScanCancellation::default())?;
    let [source] = imported.sources.as_slice() else {
        panic!("one source")
    };
    assert_eq!(source.tags[IDENTIFIER], "weather Log");
    assert_eq!(source.tags[SENSOR], "climate");
    assert_eq!(source.sheet.as_deref(), Some("Log"));
    assert_eq!(
        source.shards.iter().map(|shard| shard.rows).sum::<usize>(),
        80
    );
    assert!(imported.issues.is_empty());
    Ok(())
}

#[test]
fn columns_can_go_without_the_sensor_type_and_built_ins_can_be_hidden() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut plan = households(temp.path())?;
    plan.unprefixed = true;
    let cache = temp.path().join("cache");
    let revision = table_import::import(&plan, &cache, &ScanCancellation::default())?;
    let names: Vec<String> = DatasetColumns::new(&revision)
        .schema
        .fields
        .into_iter()
        .map(|field| field.name)
        .collect();
    for name in ["temperature", "humidity", "CO", "cooking"] {
        assert!(
            names.iter().any(|column| column == name),
            "{name} in {names:?}"
        );
    }
    assert!(
        !names
            .iter()
            .any(|name| name.starts_with("climate_") || name.starts_with("particle_")),
        "{names:?}"
    );

    let full = TableHistory::new(TableLayout::Full).settings()?;
    let before = sensor_workbench::query::view_columns(&revision, &full);
    assert!(before.defaults.iter().any(|name| name == "length"));
    let hidden: Vec<String> = ["elapsed", "start", "end", "length", SENSOR]
        .map(str::to_owned)
        .into();
    let revision = sensor_workbench::dataset::hide_columns(&cache, &revision, &hidden)?;
    let after = sensor_workbench::query::view_columns(&revision, &full);
    for name in &hidden {
        assert!(
            !after.defaults.contains(name),
            "{name} in {:?}",
            after.defaults
        );
        assert!(after.available.contains(name), "{name} not available");
    }
    assert_eq!(&after.defaults[..2], [IDENTIFIER, "timestamp"]);
    // A view that names a hidden column still shows it.
    let mut chosen = TableHistory::new(TableLayout::Full);
    chosen.push(TableEdit::Columns {
        fields: Some(vec![IDENTIFIER.into(), "start".into(), "CO".into()]),
    })?;
    let shown = sensor_workbench::query::view_columns(&revision, &chosen.settings()?);
    assert_eq!(shown.selected, [IDENTIFIER, "start", "CO"]);
    Ok(())
}

#[test]
fn aggregations_can_show_their_empty_windows() -> anyhow::Result<()> {
    use sensor_workbench::table_view::{Aggregation, Statistic, TimeBasis, TimeBin, TimeUnit};
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("counts.csv");
    std::fs::write(
        &path,
        "identifier,timestamp,value\n\
         a,2026-01-01T08:00:00Z,1\n\
         a,2026-01-02T09:00:00Z,2\n\
         a,2026-01-05T10:00:00Z,3\n\
         b,2026-01-03T10:00:00Z,4\n\
         b,2026-01-04T11:00:00Z,5\n",
    )?;
    let file = ImportFile { path, sheet: None };
    let (_, plan) = table_import::read(&file, None, &ScanCancellation::default())?;
    let cache = temp.path().join("cache");
    let revision = table_import::import(&plan, &cache, &ScanCancellation::default())?;
    let value = DatasetColumns::new(&revision)
        .schema
        .fields
        .into_iter()
        .map(|field| field.name)
        .find(|name| name.ends_with("value"))
        .expect("a value column");
    let daily = |empty_windows: bool| -> anyhow::Result<Vec<Vec<Value>>> {
        let mut view = TableHistory::new(TableLayout::Full);
        view.push(TableEdit::Aggregate {
            specification: Aggregation {
                group_by: vec![IDENTIFIER.into()],
                values: vec![value.clone()],
                statistics: vec![Statistic::Count, Statistic::Sum, Statistic::Mean],
                time: Some(TimeBin {
                    field: "timestamp".into(),
                    amount: 1,
                    unit: TimeUnit::Day,
                }),
                calendar: None,
                completeness: None,
                events: None,
                threshold: None,
                time_basis: TimeBasis::Utc,
                confidence: Aggregation::DEFAULT_CONFIDENCE,
                empty_windows,
            },
        })?;
        let settings = view.settings()?;
        let index = ViewIndex::new(&cache, &revision, &settings)?;
        index.read(&cache, &revision, 0..index.row_count())
    };
    assert_eq!(daily(false)?.len(), 5);
    let rows = daily(true)?;
    let day = |day: u32| {
        Value::Timestamp(
            chrono::NaiveDate::from_ymd_opt(2026, 1, day)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap()
                .and_utc()
                .timestamp_millis(),
        )
    };
    let text = |text: &str| Value::Text(text.into());
    // Each monitor's empty days between its first and last count zero; none
    // are added before or after them.
    assert_eq!(
        rows,
        [
            vec![
                text("a"),
                day(1),
                Value::Record(1),
                Value::Number(1.0),
                Value::Number(1.0)
            ],
            vec![
                text("a"),
                day(2),
                Value::Record(1),
                Value::Number(2.0),
                Value::Number(2.0)
            ],
            vec![
                text("a"),
                day(3),
                Value::Record(0),
                Value::Number(0.0),
                Value::Missing
            ],
            vec![
                text("a"),
                day(4),
                Value::Record(0),
                Value::Number(0.0),
                Value::Missing
            ],
            vec![
                text("a"),
                day(5),
                Value::Record(1),
                Value::Number(3.0),
                Value::Number(3.0)
            ],
            vec![
                text("b"),
                day(3),
                Value::Record(1),
                Value::Number(4.0),
                Value::Number(4.0)
            ],
            vec![
                text("b"),
                day(4),
                Value::Record(1),
                Value::Number(5.0),
                Value::Number(5.0)
            ],
        ]
    );
    Ok(())
}
