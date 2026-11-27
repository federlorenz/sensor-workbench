//! Datetime metadata: read in each source's time zone, shown on the table's
//! clock, and usable in filters, sorting and calculations.
use sensor_workbench::{
    calculated,
    dataset::{edit_sources, Condition, SourceEdit, Value},
    ingest,
    model::*,
    query::{table_range_condition, ViewIndex},
    table_view::{
        ColumnCast, ColumnEdit, ColumnKind, MapRule, OwnedFilter, Sort, TableEdit, TableHistory,
        TableLayout, TimeBasis,
    },
};
use std::{fs, path::Path};

const HOUR: i64 = 3_600_000;

fn utc(text: &str) -> i64 {
    match parse_metadata_time(text).unwrap() {
        MetadataTime::Utc(time) | MetadataTime::Wall(time) => time,
    }
}

#[test]
fn datetimes_are_read_as_year_month_day_with_an_optional_time_and_offset() {
    let wall = |text: &str| parse_metadata_time(text).unwrap();
    let noon = utc("2026-05-12T12:00:12Z");
    assert_eq!(wall("2026-5-12 12:00:12"), MetadataTime::Wall(noon));
    assert_eq!(wall(" 2026-05-12T12:00:12 "), MetadataTime::Wall(noon));
    assert_eq!(wall("2026-05-12 12:00"), MetadataTime::Wall(noon - 12_000));
    assert_eq!(
        wall("2026-05-12"),
        MetadataTime::Wall(noon - 12 * HOUR - 12_000)
    );
    assert_eq!(
        wall("2026-05-12 12:00:12.5"),
        MetadataTime::Wall(noon + 500)
    );
    assert_eq!(wall("2026-05-12 12:00:12Z"), MetadataTime::Utc(noon));
    assert_eq!(wall("2026-05-12 14:00:12+02:00"), MetadataTime::Utc(noon));
    assert_eq!(wall("2026-05-12 10:00:12-0200"), MetadataTime::Utc(noon));
    for invalid in [
        "12/05/2026",
        "2026-13-01",
        "2026-02-30",
        "2026-05-12 25:00",
        "yesterday",
        "",
    ] {
        let error = parse_metadata_time(invalid).unwrap_err().to_string();
        assert!(error.contains("is not a datetime"), "{invalid}: {error}");
        assert!(error.contains("year-month-day"), "{error}");
    }
}

/// The kitchen monitor logs in UTC from 09:00; the bedroom one, on
/// Kathmandu time (UTC+05:45), from 08:00 UTC, which is 13:45 there.
fn scan(temp: &Path) -> (std::path::PathBuf, Revision) {
    let root = temp.join("logs");
    fs::create_dir_all(root.join("home/kitchen")).unwrap();
    fs::create_dir_all(root.join("home/bedroom")).unwrap();
    fs::write(
        root.join("home/kitchen/monitor.csv"),
        "timestamp,pm25\n2026-01-05T09:00:00Z,10\n2026-01-05T09:30:00Z,20\n",
    )
    .unwrap();
    fs::write(
        root.join("home/bedroom/monitor.csv"),
        "timestamp,pm25\n2026-01-06T08:00:00Z,30\n2026-01-06T09:00:00Z,40\n",
    )
    .unwrap();
    let workspace = temp.join("workspace");
    let config = Config::load(Path::new("demo/schemas.toml")).unwrap();
    let mut revision = ingest::scan(&root, &workspace, &config).unwrap();
    for source in &mut revision.sources {
        if source.tags["room"] == "bedroom" {
            source.source_time_zone = Some(chrono_tz::Asia::Kathmandu);
        }
    }
    (workspace, revision)
}

fn key(revision: &Revision, room: &str) -> String {
    revision
        .sources
        .iter()
        .find(|source| source.tags["room"] == room)
        .unwrap()
        .key
        .clone()
}

#[test]
fn datetime_metadata_is_read_in_each_sources_zone_and_shown_on_the_tables_clock(
) -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (workspace, revision) = scan(temp.path());
    let revision = edit_sources(
        &workspace,
        &revision,
        SourceEdit::AddTypedTag {
            name: "installed_at",
            kind: Kind::Datetime,
        },
    )?;
    let (kitchen, bedroom) = (key(&revision, "kitchen"), key(&revision, "bedroom"));
    // Day-first dates are refused where they are entered, naming the cell.
    let refused = edit_sources(
        &workspace,
        &revision,
        SourceEdit::SetTag {
            source: &kitchen,
            name: "installed_at",
            value: "05/01/2026 09:00",
        },
    )
    .unwrap_err();
    let message = format!("{refused:#}");
    assert!(message.contains("Column \"installed_at\""), "{message}");
    assert!(message.contains("is not a datetime"), "{message}");
    // Each written on its own clock; the bedroom one in Kathmandu time.
    let revision = edit_sources(
        &workspace,
        &revision,
        SourceEdit::SetMetadata {
            new_columns: &[],
            assignments: &[
                (&kitchen, "installed_at", "2026-1-5 08:00"),
                (&bedroom, "installed_at", "2026-01-06 13:45:00"),
            ],
        },
    )?;
    // The original spelling is kept.
    let stored = |revision: &Revision, room: &str| {
        let key = key(revision, room);
        let source = revision.sources.iter().find(|s| s.key == key).unwrap();
        source.tags["installed_at"].clone()
    };
    assert_eq!(stored(&revision, "kitchen"), "2026-1-5 08:00");
    // Import into a datetime column is checked too.
    let import = edit_sources(
        &workspace,
        &revision,
        SourceEdit::SetMetadata {
            new_columns: &[],
            assignments: &[(&kitchen, "installed_at", "next week")],
        },
    );
    assert!(format!("{:#}", import.unwrap_err()).contains("is not a datetime"));

    let mut history = TableHistory::new(TableLayout::Full);
    history.push(TableEdit::Columns {
        fields: Some(vec![
            "room".into(),
            "installed_at".into(),
            "timestamp".into(),
        ]),
    })?;
    history.push(TableEdit::Sort {
        by: Some(Sort {
            field: "timestamp".into(),
            descending: false,
        }),
    })?;
    let read = |history: &TableHistory| -> anyhow::Result<Vec<Vec<Value>>> {
        let index = ViewIndex::new(&workspace, &revision, &history.settings()?)?;
        assert!(index.field_kinds()[1] == sensor_workbench::dataset::FieldKind::Timestamp);
        index.read(&workspace, &revision, 0..10)
    };
    let time = |text: &str| Value::Timestamp(utc(text));
    // Source-local tables: each on its own clock, like its readings.
    let local = read(&history)?;
    assert_eq!(local[0][1], time("2026-01-05T08:00:00Z"));
    assert_eq!(local[2][1], time("2026-01-06T13:45:00Z"));
    assert_eq!(local[2][2], time("2026-01-06T13:45:00Z"));
    // UTC tables: both as instants; 13:45 in Kathmandu is 08:00 UTC.
    let mut in_utc = history.clone();
    in_utc.push(TableEdit::TimeBasis {
        basis: TimeBasis::Utc,
    })?;
    let rows = read(&in_utc)?;
    assert_eq!(rows[2][1], time("2026-01-06T08:00:00Z"));

    // The time since installation, the same on either clock.
    let since = |history: &TableHistory| -> anyhow::Result<Vec<Value>> {
        let mut table = history.clone();
        table.push(TableEdit::ColumnValues {
            edit: ColumnEdit::Calculate {
                target: "Since installed".into(),
                expression: "timestamp - col('installed_at')".into(),
                kind: ColumnKind::Duration,
            },
        })?;
        let index = ViewIndex::new(&workspace, &revision, &table.settings()?)?;
        let fields = index.fields().to_vec();
        let column = fields.iter().position(|f| f == "Since installed").unwrap();
        Ok(index
            .read(&workspace, &revision, 0..10)?
            .into_iter()
            .map(|row| row[column].clone())
            .collect())
    };
    let spans = [HOUR, HOUR + HOUR / 2, 0, HOUR].map(Value::Duration);
    assert_eq!(since(&history)?, spans);
    assert_eq!(since(&in_utc)?, spans);

    // Filters by a range of datetimes, on the table's clock.
    let range = table_range_condition(
        &revision,
        &history.settings()?,
        "installed_at",
        "2026-01-06",
        "",
        false,
        false,
    )?;
    let mut filtered = history.clone();
    filtered.push(TableEdit::AddFilter {
        filter: OwnedFilter {
            field: "installed_at".into(),
            condition: range,
        },
    })?;
    let rows = read(&filtered)?;
    assert_eq!(rows.len(), 2);
    assert!(rows
        .iter()
        .all(|row| row[0] == Value::Text("bedroom".into())));
    // Sorted in time order, not as text.
    let mut sorted = history.clone();
    sorted.push(TableEdit::Sort {
        by: Some(Sort {
            field: "installed_at".into(),
            descending: true,
        }),
    })?;
    assert_eq!(read(&sorted)?[0][0], Value::Text("bedroom".into()));
    // A value written with an offset is that instant, whatever the zone.
    let revision = edit_sources(
        &workspace,
        &revision,
        SourceEdit::SetTag {
            source: &bedroom,
            name: "installed_at",
            value: "2026-01-06T08:00:00Z",
        },
    )?;
    let index = ViewIndex::new(&workspace, &revision, &in_utc.settings()?)?;
    assert_eq!(
        index.read(&workspace, &revision, 2..3)?[0][1],
        time("2026-01-06T08:00:00Z")
    );
    Ok(())
}

#[test]
fn schemas_declare_datetime_metadata_for_calculations() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let schemas = "tag_levels = [\"site\", \"room\"]\n\
        [[schemas]]\nid = \"particle-monitor\"\nversion = 1\ntimestamp = \"timestamp\"\n\
        metadata_columns = [[\"installed_at\", \"datetime\"], [\"removed_at\", \"datetime\"]]\n\
        [[schemas.calculated_columns]]\nname = \"deployed_hours\"\n\
        expression = \"(col('removed_at') - col('installed_at')) / hours(1)\"\nunit = \"h\"\n\
        [[schemas.fields]]\nname = \"PM2.5\"\nsource = \"pm25\"\nkind = \"number\"\n";
    let path = temp.path().join("schemas.toml");
    fs::write(&path, schemas)?;
    let config = Config::load(&path)?;
    let root = temp.path().join("logs");
    fs::create_dir_all(root.join("home/kitchen"))?;
    fs::write(
        root.join("home/kitchen/monitor.csv"),
        "timestamp,pm25\n2026-01-05T09:00:00Z,10\n",
    )?;
    let cache = temp.path().join("cache");
    let revision = ingest::scan(&root, &cache, &config)?;
    let source = &revision.sources[0];
    assert_eq!(source.tag_types["installed_at"].kind, Kind::Datetime);
    let key = source.key.clone();
    // As by a metadata import: two and a half days and half an hour apart.
    let revision = edit_sources(
        &cache,
        &revision,
        SourceEdit::SetMetadata {
            new_columns: &[],
            assignments: &[
                (&key, "installed_at", "2026-01-05 08:00"),
                (&key, "removed_at", "2026-01-07 20:30"),
            ],
        },
    )?;
    let evaluation = calculated::plan(&cache, &revision, None)?;
    assert_eq!(
        evaluation.assignments,
        [(key.clone(), "deployed_hours".to_owned(), "60.5".to_owned())]
    );

    // Text cast to datetimes in a table, on its clock.
    let revision = edit_sources(&cache, &revision, SourceEdit::AddTag { name: "visited" })?;
    let revision = edit_sources(
        &cache,
        &revision,
        SourceEdit::SetTag {
            source: &key,
            name: "visited",
            value: "2026-2-1 10:00",
        },
    )?;
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(TableEdit::ColumnValues {
        edit: ColumnEdit::Cast {
            target: "visited".into(),
            to: ColumnCast::Datetime,
        },
    })?;
    history.push(TableEdit::Columns {
        fields: Some(vec!["visited".into()]),
    })?;
    history.push(TableEdit::AddFilter {
        filter: OwnedFilter {
            field: "visited".into(),
            condition: Condition::IsPresent,
        },
    })?;
    let index = ViewIndex::new(&cache, &revision, &history.settings()?)?;
    assert_eq!(
        index.read(&cache, &revision, 0..1)?[0][0],
        Value::Timestamp(utc("2026-02-01T10:00:00Z"))
    );

    // Readings have the schema's timestamp; a datetime field is refused.
    let bad = fs::read_to_string(&path)?.replacen("kind = \"number\"", "kind = \"datetime\"", 1);
    fs::write(&path, bad)?;
    let error = format!("{:#}", Config::load(&path).unwrap_err());
    assert!(error.contains("datetime is a metadata type"), "{error}");
    Ok(())
}

/// A London monitor with readings on both clock changes of 2026: 00:30 and
/// 01:30 UTC on 29 March (00:30 GMT, then 02:30 BST), and on 25 October
/// (01:30 BST, then 01:30 GMT: the same clock time twice).
fn london(temp: &Path) -> (std::path::PathBuf, Revision, String) {
    let root = temp.join("logs");
    fs::create_dir_all(root.join("home/kitchen")).unwrap();
    fs::write(
        root.join("home/kitchen/monitor.csv"),
        "timestamp,pm25\n2026-03-29T00:30:00Z,1\n2026-03-29T01:30:00Z,2\n\
         2026-10-25T00:30:00Z,3\n2026-10-25T01:30:00Z,4\n",
    )
    .unwrap();
    let workspace = temp.join("workspace");
    let config = Config::load(Path::new("demo/schemas.toml")).unwrap();
    let mut revision = ingest::scan(&root, &workspace, &config).unwrap();
    revision.sources[0].source_time_zone = Some(chrono_tz::Europe::London);
    let key = revision.sources[0].key.clone();
    let revision = edit_sources(
        &workspace,
        &revision,
        SourceEdit::AddTypedTag {
            name: "installed_at",
            kind: Kind::Datetime,
        },
    )
    .unwrap();
    (workspace, revision, key)
}

fn set(workspace: &Path, revision: &Revision, key: &str, value: &str) -> anyhow::Result<Revision> {
    edit_sources(
        workspace,
        revision,
        SourceEdit::SetTag {
            source: key,
            name: "installed_at",
            value,
        },
    )
}

#[test]
fn local_times_the_clock_skipped_or_repeated_need_an_offset() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (workspace, revision, key) = london(temp.path());
    let refused =
        |value: &str| format!("{:#}", set(&workspace, &revision, &key, value).unwrap_err());
    let skipped = refused("2026-03-29 01:30");
    assert!(
        skipped
            .contains("2026-03-29 01:30 didn't happen in Europe/London (the clocks went forward)")
            && skipped.contains("add an offset such as +00:00"),
        "{skipped}"
    );
    let twice = refused("2026-10-25 01:30");
    assert!(
        twice.contains("2026-10-25 01:30 happens twice in Europe/London")
            && twice.contains("+01:00 for the first, +00:00 for the second"),
        "{twice}"
    );
    // An offset says which is meant; other times need none.
    for value in [
        "2026-10-25 01:30+00:00",
        "2026-10-25 01:30+01:00",
        "2026-03-29 02:30",
    ] {
        set(&workspace, &revision, &key, value)?;
    }
    // Offsets have hours and minutes each in range.
    let offset = refused("2026-05-12 12:00:00+02:75");
    assert!(offset.contains("invalid offset \"+02:75\""), "{offset}");
    assert!(parse_metadata_time("2026-05-12 12:00:00+24:00").is_err());
    assert!(parse_metadata_time("2026-05-12 12:00:00+23:59").is_ok());
    Ok(())
}

#[test]
fn durations_between_datetimes_are_real_time_on_any_clock() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (workspace, revision, key) = london(temp.path());
    // Midnight GMT on the day the clocks go forward.
    let revision = set(&workspace, &revision, &key, "2026-03-29 00:00")?;
    let calculate = |basis: TimeBasis, expression: &str, kind| -> anyhow::Result<Vec<Value>> {
        let mut history = TableHistory::new(TableLayout::Full);
        history.push(TableEdit::TimeBasis { basis })?;
        history.push(TableEdit::ColumnValues {
            edit: ColumnEdit::Calculate {
                target: "Result".into(),
                expression: expression.into(),
                kind,
            },
        })?;
        history.push(TableEdit::Columns {
            fields: Some(vec!["Result".into()]),
        })?;
        history.push(TableEdit::Sort {
            by: Some(Sort {
                field: "timestamp".into(),
                descending: false,
            }),
        })?;
        let index = ViewIndex::new(&workspace, &revision, &history.settings()?)?;
        Ok(index
            .read(&workspace, &revision, 0..10)?
            .into_iter()
            .map(|row| row[0].clone())
            .collect())
    };
    const M: i64 = 60_000;
    let autumn = utc("2026-10-25T00:30:00Z") - utc("2026-03-29T00:00:00Z");
    let since = [30 * M, 90 * M, autumn, autumn + 60 * M].map(Value::Duration);
    for basis in [TimeBasis::SourceLocal, TimeBasis::Utc] {
        // 02:30 BST is an hour and a half after midnight GMT, not two and a
        // half; the two readings at 01:30 on 25 October are an hour apart.
        assert_eq!(
            calculate(
                basis,
                "timestamp - col('installed_at')",
                ColumnKind::Duration
            )?,
            since,
            "{basis:?}"
        );
        assert_eq!(
            calculate(
                basis,
                "(timestamp - col('installed_at')) / hours(1)",
                ColumnKind::Number
            )?[1],
            Value::Number(1.5)
        );
    }
    // Adding real time, shown on the clock: 00:30 GMT plus an hour is 02:30 BST.
    let later = calculate(
        TimeBasis::SourceLocal,
        "timestamp + hours(1)",
        ColumnKind::Datetime,
    )?;
    assert_eq!(later[0], Value::Timestamp(utc("2026-03-29T02:30:00Z")));
    // And the first 01:30 on 25 October plus an hour is the second 01:30.
    assert_eq!(later[2], Value::Timestamp(utc("2026-10-25T01:30:00Z")));
    let in_utc = calculate(TimeBasis::Utc, "timestamp + hours(1)", ColumnKind::Datetime)?;
    assert_eq!(in_utc[0], Value::Timestamp(utc("2026-03-29T01:30:00Z")));
    Ok(())
}

#[test]
fn text_cast_to_datetimes_is_the_same_instant_with_or_without_an_offset() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (workspace, mut revision, key) = london(temp.path());
    revision.sources[0].source_time_zone = Some(chrono_tz::Africa::Dar_es_Salaam);
    let revision = edit_sources(
        &workspace,
        &revision,
        SourceEdit::AddTag { name: "visited" },
    )?;
    let cast = |value: &str, basis: TimeBasis| -> anyhow::Result<Value> {
        let revision = edit_sources(
            &workspace,
            &revision,
            SourceEdit::SetTag {
                source: &key,
                name: "visited",
                value,
            },
        )?;
        let mut history = TableHistory::new(TableLayout::Full);
        history.push(TableEdit::TimeBasis { basis })?;
        history.push(TableEdit::ColumnValues {
            edit: ColumnEdit::Cast {
                target: "visited".into(),
                to: ColumnCast::Datetime,
            },
        })?;
        history.push(TableEdit::Columns {
            fields: Some(vec!["visited".into()]),
        })?;
        let index = ViewIndex::new(&workspace, &revision, &history.settings()?)?;
        Ok(index.read(&workspace, &revision, 0..1)?[0][0].clone())
    };
    // 09:00 UTC is noon in Dar es Salaam (UTC+03:00).
    let noon = Value::Timestamp(utc("2026-05-12T12:00:00Z"));
    assert_eq!(cast("2026-05-12 12:00", TimeBasis::SourceLocal)?, noon);
    assert_eq!(cast("2026-05-12T09:00:00Z", TimeBasis::SourceLocal)?, noon);
    // On a UTC table's clock, text without an offset is UTC.
    let nine = Value::Timestamp(utc("2026-05-12T09:00:00Z"));
    assert_eq!(cast("2026-05-12T09:00:00Z", TimeBasis::Utc)?, nine);
    assert_eq!(cast("2026-05-12 09:00", TimeBasis::Utc)?, nine);
    Ok(())
}

/// The values of `field`, in time order, after `edits` on a table in `basis`.
fn edited(
    workspace: &Path,
    revision: &Revision,
    basis: TimeBasis,
    edits: Vec<ColumnEdit>,
    field: &str,
) -> anyhow::Result<Vec<Value>> {
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(TableEdit::TimeBasis { basis })?;
    for edit in edits {
        history.push(TableEdit::ColumnValues { edit })?;
    }
    history.push(TableEdit::Columns {
        fields: Some(vec![field.into()]),
    })?;
    history.push(TableEdit::Sort {
        by: Some(Sort {
            field: "timestamp".into(),
            descending: false,
        }),
    })?;
    let index = ViewIndex::new(workspace, revision, &history.settings()?)?;
    Ok(index
        .read(workspace, revision, 0..10)?
        .into_iter()
        .map(|row| row[0].clone())
        .collect())
}

fn calculate(target: &str, expression: &str, kind: ColumnKind) -> ColumnEdit {
    ColumnEdit::Calculate {
        target: target.into(),
        expression: expression.into(),
        kind,
    }
}

fn cast_visited() -> ColumnEdit {
    ColumnEdit::Cast {
        target: "visited".into(),
        to: ColumnCast::Datetime,
    }
}

fn with_visited(
    workspace: &Path,
    revision: &Revision,
    key: &str,
    value: &str,
) -> anyhow::Result<Revision> {
    let revision = edit_sources(workspace, revision, SourceEdit::AddTag { name: "visited" })?;
    edit_sources(
        workspace,
        &revision,
        SourceEdit::SetTag {
            source: key,
            name: "visited",
            value,
        },
    )
}

/// A calculated datetime is an instant too: a column calculated from it
/// is real time, even in the hour the clocks repeat.
#[test]
fn calculations_on_calculated_datetimes_keep_the_instant() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (workspace, revision, key) = london(temp.path());
    for basis in [TimeBasis::SourceLocal, TimeBasis::Utc] {
        let difference = edited(
            &workspace,
            &revision,
            basis,
            vec![
                calculate("Later", "timestamp + hours(1)", ColumnKind::Datetime),
                calculate(
                    "Difference",
                    "col('Later') - timestamp",
                    ColumnKind::Duration,
                ),
            ],
            "Difference",
        )?;
        assert_eq!(difference, vec![Value::Duration(HOUR); 4], "{basis:?}");
        let largest = edited(
            &workspace,
            &revision,
            basis,
            vec![
                calculate("Later", "timestamp + hours(1)", ColumnKind::Datetime),
                calculate("Gap", "max(col('Later') - timestamp)", ColumnKind::Duration),
            ],
            "Gap",
        )?;
        assert_eq!(largest, vec![Value::Duration(HOUR); 4], "{basis:?}");
        // Whole-column statistics see instants as well: the shortest time
        // since installation is that of the first reading.
        let revision = set(&workspace, &revision, &key, "2026-03-29 00:00")?;
        let elapsed = edited(
            &workspace,
            &revision,
            basis,
            vec![calculate(
                "Since first",
                "(timestamp - col('installed_at')) - min(timestamp - col('installed_at'))",
                ColumnKind::Duration,
            )],
            "Since first",
        )?;
        let autumn = utc("2026-10-25T00:30:00Z") - utc("2026-03-29T00:30:00Z");
        assert_eq!(
            elapsed,
            [0, HOUR, autumn, autumn + HOUR].map(Value::Duration),
            "{basis:?}"
        );
    }
    Ok(())
}

/// Text cast to datetimes can be calculated with, on any clock.
#[test]
fn datetimes_cast_from_text_can_be_calculated_with() -> anyhow::Result<()> {
    for zone in [chrono_tz::Africa::Dar_es_Salaam, chrono_tz::Europe::London] {
        let temp = tempfile::tempdir()?;
        let (workspace, mut revision, key) = london(temp.path());
        revision.sources[0].source_time_zone = Some(zone);
        for visited in ["2026-03-29T00:30:00Z", "2026-03-29 00:30+00:00"] {
            let revision = with_visited(&workspace, &revision, &key, visited)?;
            for basis in [TimeBasis::SourceLocal, TimeBasis::Utc] {
                let since = edited(
                    &workspace,
                    &revision,
                    basis,
                    vec![
                        cast_visited(),
                        calculate("Since", "timestamp - col('visited')", ColumnKind::Duration),
                    ],
                    "Since",
                )?;
                assert_eq!(
                    since[..2],
                    [Value::Duration(0), Value::Duration(HOUR)],
                    "{zone} {basis:?}"
                );
            }
        }
    }
    Ok(())
}

/// Casting text to a datetime follows the rules metadata entry does: a clock
/// time that was skipped or repeated names no single instant, so it is
/// missing; an offset says which is meant.
#[test]
fn casts_to_local_times_that_were_skipped_or_repeated_are_missing() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (workspace, revision, key) = london(temp.path());
    for (visited, local, in_utc) in [
        (
            "2026-03-29 01:30",
            Value::Missing,
            utc("2026-03-29T01:30:00Z"),
        ),
        (
            "2026-10-25 01:30",
            Value::Missing,
            utc("2026-10-25T01:30:00Z"),
        ),
        (
            "2026-10-25 01:30+01:00",
            Value::Timestamp(utc("2026-10-25T01:30:00Z")),
            utc("2026-10-25T00:30:00Z"),
        ),
        (
            "2026-10-25 01:30+00:00",
            Value::Timestamp(utc("2026-10-25T01:30:00Z")),
            utc("2026-10-25T01:30:00Z"),
        ),
        (
            "2026-03-29 02:30",
            Value::Timestamp(utc("2026-03-29T02:30:00Z")),
            utc("2026-03-29T02:30:00Z"),
        ),
    ] {
        let revision = with_visited(&workspace, &revision, &key, visited)?;
        let cast = |basis| {
            edited(
                &workspace,
                &revision,
                basis,
                vec![cast_visited()],
                "visited",
            )
        };
        assert_eq!(cast(TimeBasis::SourceLocal)?[0], local, "{visited}");
        // A UTC table reads text without an offset as UTC, which has no gaps.
        assert_eq!(
            cast(TimeBasis::Utc)?[0],
            Value::Timestamp(in_utc),
            "{visited}"
        );
    }
    Ok(())
}

/// Map conditions on datetimes are written on the table's clock, and a
/// datetime it writes is read on that clock.
#[test]
fn mapping_datetimes_uses_the_tables_clock() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (workspace, revision, _) = london(temp.path());
    let edits = |at: &str| {
        vec![
            ColumnEdit::Add {
                name: "Phase".into(),
                kind: ColumnKind::Datetime,
            },
            ColumnEdit::Map {
                target: "Phase".into(),
                rules: vec![MapRule {
                    field: "timestamp".into(),
                    condition: Condition::Ge(Value::Timestamp(utc(at))),
                    or: false,
                }],
                when_true: Value::Timestamp(utc("2026-10-25T02:00:00Z")),
                otherwise: None,
            },
            calculate("Until", "col('Phase') - timestamp", ColumnKind::Duration),
        ]
    };
    // The condition is on the clock shown: 02:30 BST on 29 March is the
    // second reading (01:30 UTC).
    let local = edited(
        &workspace,
        &revision,
        TimeBasis::SourceLocal,
        edits("2026-03-29T02:30:00Z"),
        "Phase",
    )?;
    let two = Value::Timestamp(utc("2026-10-25T02:00:00Z"));
    assert_eq!(
        local,
        [Value::Missing, two.clone(), two.clone(), two.clone()]
    );
    // 02:00 GMT on 25 October is half an hour after the last reading
    // (01:30 GMT) and an hour and a half after the one before (01:30 BST).
    let until = edited(
        &workspace,
        &revision,
        TimeBasis::SourceLocal,
        edits("2026-03-29T02:30:00Z"),
        "Until",
    )?;
    assert_eq!(
        until[2..],
        [Value::Duration(90 * 60_000), Value::Duration(30 * 60_000)]
    );
    Ok(())
}

/// Malformed datetimes and durations are refused, never a crash, including
/// digits of other scripts.
#[test]
fn malformed_datetimes_and_durations_are_refused() {
    for text in [
        "2026-05-12 12:00:00+\u{660}\u{662}:\u{660}\u{660}",
        "\u{662}\u{660}\u{662}\u{666}-05-12 12:00",
        "2026-05-12 12:00:00+2",
        "2026-05-12 12:00:00+",
        "2026-05-12 12:00:00+0230x",
        "2026-05-12 \u{967}\u{968}:00",
    ] {
        assert!(parse_metadata_time(text).is_err(), "{text}");
    }
    for text in ["\u{662}:30:00", "\u{663}h", "1d \u{662}:00:00"] {
        assert!(sensor_workbench::duration::parse(text).is_err(), "{text}");
    }
    assert!(parse_metadata_time("2026-05-12 12:00:00+0230").is_ok());
}

/// Rows of `fields`, in time order, after `edits` on a table in `basis`.
fn table(
    workspace: &Path,
    revision: &Revision,
    basis: TimeBasis,
    edits: Vec<TableEdit>,
    fields: &[&str],
) -> anyhow::Result<Vec<Vec<Value>>> {
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(TableEdit::TimeBasis { basis })?;
    for edit in edits {
        history.push(edit)?;
    }
    history.push(TableEdit::Columns {
        fields: Some(fields.iter().map(|field| (*field).into()).collect()),
    })?;
    history.push(TableEdit::Sort {
        by: Some(Sort {
            field: "timestamp_utc".into(),
            descending: false,
        }),
    })?;
    let index = ViewIndex::new(workspace, revision, &history.settings()?)?;
    index.read(workspace, revision, 0..10)
}

/// `timestamp_utc` is UTC on every table: shown, filtered and mapped in UTC,
/// whatever other columns are calculated, while `timestamp` is on the
/// source's clock.
#[test]
fn the_utc_timestamp_stays_utc_beside_column_edits() -> anyhow::Result<()> {
    for (zone, offset) in [
        (chrono_tz::Africa::Dar_es_Salaam, [3 * HOUR; 4]),
        (chrono_tz::Europe::London, [0, HOUR, HOUR, 0]),
    ] {
        let temp = tempfile::tempdir()?;
        let (workspace, mut revision, _) = london(temp.path());
        revision.sources[0].source_time_zone = Some(zone);
        let readings = [
            "2026-03-29T00:30:00Z",
            "2026-03-29T01:30:00Z",
            "2026-10-25T00:30:00Z",
            "2026-10-25T01:30:00Z",
        ]
        .map(utc);
        let three = || TableEdit::ColumnValues {
            edit: calculate("Three", "1 + 2", ColumnKind::Number),
        };
        let expected: Vec<_> = readings
            .iter()
            .zip(offset)
            .map(|(&time, offset)| vec![Value::Timestamp(time + offset), Value::Timestamp(time)])
            .collect();
        for edits in [vec![], vec![three()]] {
            let shown = table(
                &workspace,
                &revision,
                TimeBasis::SourceLocal,
                edits,
                &["timestamp", "timestamp_utc"],
            )?;
            assert_eq!(shown, expected, "{zone}");
        }
        // Filtering on it after an edit uses UTC bounds.
        let filtered = table(
            &workspace,
            &revision,
            TimeBasis::SourceLocal,
            vec![
                three(),
                TableEdit::AddFilter {
                    filter: OwnedFilter {
                        field: "timestamp_utc".into(),
                        condition: Condition::Ge(Value::Timestamp(readings[1])),
                    },
                },
            ],
            &["timestamp_utc"],
        )?;
        assert_eq!(filtered.len(), 3, "{zone}");
        assert_eq!(filtered[0], [Value::Timestamp(readings[1])], "{zone}");
        // A mapping condition on it is in UTC.
        let mapped = table(
            &workspace,
            &revision,
            TimeBasis::SourceLocal,
            vec![
                TableEdit::ColumnValues {
                    edit: ColumnEdit::Add {
                        name: "Late".into(),
                        kind: ColumnKind::Boolean,
                    },
                },
                TableEdit::ColumnValues {
                    edit: ColumnEdit::Map {
                        target: "Late".into(),
                        rules: vec![MapRule {
                            field: "timestamp_utc".into(),
                            condition: Condition::Ge(Value::Timestamp(readings[1])),
                            or: false,
                        }],
                        when_true: Value::Bool(true),
                        otherwise: Some(Value::Bool(false)),
                    },
                },
            ],
            &["Late", "timestamp_utc"],
        )?;
        let late: Vec<_> = mapped.iter().map(|row| row[0].clone()).collect();
        assert_eq!(late, [false, true, true, true].map(Value::Bool), "{zone}");
    }
    Ok(())
}

/// A datetime mapped into a column follows the rules metadata entry and
/// casts do: a clock time the source skipped or repeated is blank.
#[test]
fn mapped_local_times_that_were_skipped_or_repeated_are_missing() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (workspace, revision, _) = london(temp.path());
    for (at, expected) in [
        ("2026-03-29T01:30:00Z", Value::Missing),
        ("2026-10-25T01:30:00Z", Value::Missing),
        (
            "2026-10-25T02:30:00Z",
            Value::Timestamp(utc("2026-10-25T02:30:00Z")),
        ),
    ] {
        let rows = table(
            &workspace,
            &revision,
            TimeBasis::SourceLocal,
            vec![
                TableEdit::ColumnValues {
                    edit: ColumnEdit::Add {
                        name: "Visit".into(),
                        kind: ColumnKind::Datetime,
                    },
                },
                TableEdit::ColumnValues {
                    edit: ColumnEdit::Map {
                        target: "Visit".into(),
                        rules: vec![MapRule {
                            field: "timestamp".into(),
                            condition: Condition::IsPresent,
                            or: false,
                        }],
                        when_true: Value::Timestamp(utc(at)),
                        otherwise: None,
                    },
                },
            ],
            &["Visit"],
        )?;
        assert_eq!(rows[0], [expected], "{at}");
    }
    Ok(())
}
