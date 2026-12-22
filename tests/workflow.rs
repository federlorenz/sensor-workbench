use sensor_workbench::{ingest, model::*, project, records};
use std::{fs, path::Path};

#[test]
fn cancelled_scan_keeps_previous_revision_and_can_be_retried() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    let cache = temp.path().join("cache");
    fs::create_dir(&root)?;
    fs::write(root.join("a.csv"), "timestamp,pm25\n2026-01-05,1\n")?;
    let config = Config::load(Path::new("demo/schemas.toml"))?;
    let previous = ingest::scan(&root, &cache, &config)?;
    fs::write(root.join("b.csv"), "timestamp,pm25\n2026-01-06,2\n")?;
    let cancellation = ingest::ScanCancellation::default();
    let mut events = Vec::new();
    let result = ingest::scan_cancellable(&root, &cache, &config, &cancellation, |event| {
        if matches!(&event, ingest::ScanProgress::Started { path } if path == "b.csv") {
            cancellation.cancel();
        }
        events.push(event);
    });
    assert!(result.unwrap_err().is::<ingest::ScanCancelled>());
    assert!(
        matches!(events.last(), Some(ingest::ScanProgress::Started { path }) if path == "b.csv")
    );
    let revisions: usize =
        catalog(&cache)?.query_row("SELECT COUNT(*) FROM revisions", [], |row| row.get(0))?;
    assert_eq!(revisions, 1);
    let saved = load_revision(&cache, &previous.id)?;
    let doc = Document::new(cache.clone(), saved.id.clone());
    assert_eq!(
        records::TableIndex::new(&saved)?
            .read(&doc.workspace, &saved, 0..10)?
            .len(),
        1
    );
    assert_eq!(ingest::scan(&root, &cache, &config)?.sources.len(), 2);
    Ok(())
}

#[test]
fn all_variables_unions_headers_and_keeps_extra_values_as_text() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    fs::create_dir(&root)?;
    fs::write(
        root.join("a.csv"),
        "timestamp,pm25,Serial,identifier\n2026-01-05,2,0007,user-id\n",
    )?;
    fs::write(
        root.join("b.csv"),
        "timestamp,pm25,Batch\n2026-01-06,3,B-1\n",
    )?;
    let config = Config::load(Path::new("demo/schemas.toml"))?;
    let cache = temp.path().join("cache");
    let normal = ingest::scan(&root, &cache, &config)?;
    let scan = || {
        ingest::scan_with_options(
            &root,
            &cache,
            &config,
            ingest::ScanOptions {
                all_variables: true,
                ..Default::default()
            },
            &ingest::ScanCancellation::default(),
            |_| {},
        )
    };
    let expanded = scan()?;
    assert_ne!(normal.id, expanded.id);
    assert_eq!(expanded.id, scan()?.id);
    assert_eq!(
        expanded.sources[0].tags[IDENTIFIER],
        normal.sources[0].tags[IDENTIFIER]
    );
    let revision = load_revision(&cache, &expanded.id)?;
    let doc = Document::new(cache, revision.id.clone());
    let table = records::TableIndex::new(&revision)?;
    let rows = table.read(&doc.workspace, &revision, 0..200)?;
    let value = |row: usize, name: &str| {
        let column = table
            .columns()
            .iter()
            .position(|column| column == name)
            .unwrap();
        rows[row].values[column].as_str()
    };
    assert_eq!(value(0, "particle-monitor_PM2.5"), "2");
    assert_eq!(value(0, "particle-monitor_Serial"), "0007");
    assert_eq!(value(0, "particle-monitor_Batch"), "");
    assert_eq!(value(0, "particle-monitor_extra:identifier"), "user-id");
    assert_eq!(value(1, "particle-monitor_PM2.5"), "3");
    assert_eq!(value(1, "particle-monitor_Serial"), "");
    assert_eq!(value(1, "particle-monitor_Batch"), "B-1");
    assert_eq!(value(1, "particle-monitor_extra:identifier"), "");
    let csv_path = temp.path().join("expanded.csv");
    records::export_csv(&doc, &revision, &csv_path)?;
    assert!(fs::read_to_string(csv_path)?.contains("0007"));
    Ok(())
}

#[test]
fn schema_proposal_and_scan_report_distinguish_ambiguous_and_invalid_files() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    fs::create_dir(&root)?;
    let sample = root.join("ok.csv");
    fs::write(&sample, "stamp,reading\n2026-01-05,42\n")?;
    let proposal = ingest::propose(&sample, "stamp", vec![], None, ',')?;
    let path = temp.path().join("schemas.toml");
    fs::write(&path, proposal)?;
    let mut config = Config::load(&path)?;
    assert_eq!(config.schemas[0].fields[0].kind, Kind::Number);
    fs::write(root.join("bad.csv"), "stamp,reading\n2026-01-05,invalid\n")?;
    fs::write(root.join("unknown.csv"), "date,other\n2026-01-05,1\n")?;
    let cache = temp.path().join("cache");
    fs::write(root.join("ignore.md"), "Not a sensor file")?;
    let mut events = Vec::new();
    let original = ingest::scan_with_progress(&root, &cache, &config, |event| events.push(event))?;
    use ingest::ScanProgress;
    assert!(matches!(
        events.first(),
        Some(ScanProgress::Discovered { total: 3 })
    ));
    let started: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            ScanProgress::Started { path } => Some(path.as_str()),
            _ => None,
        })
        .collect();
    let processed: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            ScanProgress::Processed {
                path,
                sources,
                issues,
            } => Some((path.as_str(), *sources, *issues)),
            _ => None,
        })
        .collect();
    assert_eq!(started, ["bad.csv", "ok.csv", "unknown.csv"]);
    assert_eq!(
        processed,
        [("bad.csv", 0, 1), ("ok.csv", 1, 0), ("unknown.csv", 0, 1)]
    );
    assert!(events.iter().any(|event| matches!(event, ScanProgress::Issue { path, detail } if path == "bad.csv" && detail.contains("Invalid value"))));
    assert_eq!(ingest::scan(&root, &cache, &config)?.id, original.id);
    assert_eq!(original.sources.len(), 1);
    assert!(original
        .issues
        .iter()
        .any(|i| i.detail.contains("Invalid value")));
    assert!(original
        .issues
        .iter()
        .any(|i| i.detail.contains("No configured schema")));
    fs::write(&sample, "stamp,reading\n2026-01-05,43\n")?;
    let rescanned = ingest::scan(&root, &cache, &config)?;
    assert_ne!(original.id, rescanned.id);
    let old = load_revision(&cache, &original.id)?;
    let doc = Document::new(cache.clone(), old.id.clone());
    let table = records::TableIndex::new(&old)?;
    let rows = table.read(&doc.workspace, &old, 0..200)?;
    let reading = table
        .columns()
        .iter()
        .position(|name| name.ends_with("_reading"))
        .unwrap();
    assert_eq!(rows[0].values[reading], "42");
    let mut other = config.schemas[0].clone();
    other.id = "other".into();
    config.schemas.push(other);
    let revision = ingest::scan(&root, &cache, &config)?;
    assert!(revision.sources.is_empty());
    assert!(revision
        .issues
        .iter()
        .any(|i| i.detail.contains("Ambiguous header")));
    Ok(())
}

#[test]
fn import_review_previews_and_resolves_ambiguous_schema_without_rewriting_revision(
) -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    fs::create_dir(&root)?;
    fs::write(
        root.join("reading.csv"),
        "timestamp,pm25\n2026-01-05T02:00:00,9\n",
    )?;
    let mut config = Config::load(Path::new("demo/schemas.toml"))?;
    let mut alternative = config.schemas[0].clone();
    alternative.id = "alternative".into();
    config.schemas.push(alternative);
    let mut incompatible = config.schemas[0].clone();
    incompatible.id = "incompatible".into();
    incompatible.timestamp = "different_timestamp".into();
    config.schemas.push(incompatible);
    let cache = temp.path().join("cache");
    let initial = ingest::scan(&root, &cache, &config)?;
    assert!(initial.sources.is_empty());
    let issue = &initial.issues[0];
    assert!(issue.detail.contains("Ambiguous header"));
    let input = issue.input.clone().unwrap();
    let schema = (config.schemas[0].id.clone(), config.schemas[0].version);
    let preview = ingest::inspect_input(
        initial.scan_settings.as_ref().unwrap(),
        &input,
        Some(&schema),
    )?;
    assert_eq!(
        preview,
        [["timestamp", "pm25"], ["2026-01-05T02:00:00", "9"]]
    );
    let scan = |decision| {
        ingest::scan_with_options(
            &root,
            &cache,
            &config,
            ingest::ScanOptions {
                repair: Some(&ImportRepair {
                    input: input.clone(),
                    decision,
                }),
                ..Default::default()
            },
            &ingest::ScanCancellation::default(),
            |_| {},
        )
    };
    let wrong = scan(Some(ImportDecision::UseSettings {
        schema: Some(("incompatible".to_owned(), 1)),
        utc_offset_minutes: None,
        time_zone: None,
        accept_unset_clock: false,
    }))
    .unwrap_err();
    assert!(
        format!("{wrong:#}").contains("missing columns"),
        "{wrong:#}"
    );
    assert_eq!(ingest::scan(&root, &cache, &config)?.id, initial.id);
    let repaired = scan(Some(ImportDecision::UseSettings {
        schema: Some(schema),
        utc_offset_minutes: Some(120),
        time_zone: None,
        accept_unset_clock: false,
    }))?;
    assert!(repaired.issues.is_empty());
    assert_eq!(
        repaired.sources[0].shards[0].min,
        Some(parse_time("2026-01-05T00:00:00Z", None, 0)?)
    );
    assert_eq!(
        repaired.sources[0].schema.utc_offset_minutes,
        config.schemas[0].utc_offset_minutes
    );
    assert_eq!(ingest::scan(&root, &cache, &config)?.id, repaired.id);
    assert!(load_revision(&cache, &initial.id)?.sources.is_empty());
    assert_eq!(scan(None)?.id, initial.id);
    Ok(())
}

#[test]
fn schema_review_diagnoses_and_drafts_from_csv_with_preamble() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    fs::create_dir(&root)?;
    let path = root.join("reading.csv");
    fs::write(
        &path,
        "device description\nwhen;value\nunits;ppm\n2026-01-05T02:00:00;9\n",
    )?;
    let old = Config::load(Path::new("demo/schemas.toml"))?;
    let cache = temp.path().join("cache");
    let initial = ingest::scan(&root, &cache, &old)?;
    let input = initial.issues[0].input.as_ref().unwrap();
    let settings = initial.scan_settings.as_ref().unwrap();
    let checks = ingest::check_schemas(settings, input, None, None, None)?;
    assert_eq!(checks.len(), old.schemas.len());
    assert!(checks[0]
        .result
        .as_ref()
        .unwrap_err()
        .contains("missing columns"));
    let layout = CsvLayout {
        header_row: Some(2),
        data_row: Some(4),
        ..Default::default()
    };
    let draft = ingest::propose_for_input(settings, input, "when", ';', layout)?;
    let config_path = temp.path().join("draft.toml");
    fs::write(&config_path, draft)?;
    let config = Config::load(&config_path)?;
    let updated = ScanSettings {
        config,
        ..settings.clone()
    };
    let checks = ingest::check_schemas(&updated, input, None, None, None)?;
    assert_eq!(checks[0].result, Ok(1));
    fs::write(
        &path,
        "device description\nwhen;value\nunits;ppm\n2026-01-05T02:00:00;broken\n",
    )?;
    let checks = ingest::check_schemas(&updated, input, None, None, None)?;
    assert!(checks[0]
        .result
        .as_ref()
        .unwrap_err()
        .contains("source record 4"));
    assert_eq!(ingest::scan(&root, &cache, &old)?.sources.len(), 0);
    Ok(())
}

#[test]
fn import_time_zone_handles_daylight_saving_and_preserves_explicit_offsets() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    fs::create_dir(&root)?;
    let path = root.join("reading.csv");
    fs::write(&path, "timestamp,pm25\n2026-01-05T02:00:00,1\n2026-07-05T02:00:00,2\n2026-07-05T02:00:00+03:00,3\n")?;
    let config = Config::load(Path::new("demo/schemas.toml"))?;
    let cache = temp.path().join("cache");
    let initial = ingest::scan(&root, &cache, &config)?;
    let input = ScanInput {
        file: "reading.csv".into(),
        sheet: None,
    };
    let zone = chrono_tz::Europe::London;
    let repaired = ingest::scan_with_options(
        &root,
        &cache,
        &config,
        ingest::ScanOptions {
            repair: Some(&ImportRepair {
                input: input.clone(),
                decision: Some(ImportDecision::UseSettings {
                    schema: None,
                    utc_offset_minutes: None,
                    time_zone: Some(zone),
                    accept_unset_clock: false,
                }),
            }),
            ..Default::default()
        },
        &ingest::ScanCancellation::default(),
        |_| {},
    )?;
    let doc = Document::new(cache.clone(), repaired.id.clone());
    let table = records::TableIndex::new(&repaired)?;
    let rows = table.read(&doc.workspace, &repaired, 0..200)?;
    assert_eq!(
        rows.iter()
            .map(|row| row.time.expect("timed"))
            .collect::<Vec<_>>(),
        [
            parse_time("2026-01-05T02:00:00Z", None, 0)?,
            parse_time("2026-07-05T01:00:00Z", None, 0)?,
            parse_time("2026-07-04T23:00:00Z", None, 0)?,
        ]
    );
    assert_ne!(initial.id, repaired.id);
    assert_eq!(ingest::scan(&root, &cache, &config)?.id, repaired.id);
    // A file of only local times the clock skipped has no readings, and
    // says why.
    fs::write(&path, "timestamp,pm25\n2026-03-29T01:30:00,1\n")?;
    let detail = &ingest::scan(&root, &cache, &config)?.issues[0].detail;
    assert!(detail.contains("do not exist in Europe/London"), "{detail}");
    Ok(())
}

/// Local times around the clock changes: a time the clock passed twice is
/// placed by the order the readings were logged, a time it skipped is left
/// out and reported, and a NaN reading is missing; none rejects the file.
#[test]
fn local_clock_changes_and_nan_readings_do_not_reject_a_file() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    fs::create_dir(&root)?;
    let config = temp.path().join("schemas.toml");
    fs::write(
        &config,
        r#"
tag_levels = []

[[schemas]]
id = "logger"
version = 1
timestamp = "timestamp"
time_zone = "Europe/London"

[[schemas.fields]]
name = "PM2.5"
source = "pm25"
kind = "number"
"#,
    )?;
    let config = Config::load(&config)?;
    fs::write(
        root.join("autumn.csv"),
        "timestamp,pm25\n\
         2026-10-25 00:50:00,1\n\
         2026-10-25 01:20:00,2\n\
         2026-10-25 01:50:00,NaN\n\
         2026-10-25 01:20:00,4\n\
         2026-10-25 01:50:00,nan\n\
         2026-10-25 02:10:00,6\n",
    )?;
    fs::write(
        root.join("spring.csv"),
        "timestamp,pm25\n\
         2026-03-29 00:30:00,1\n\
         2026-03-29 01:30:00,2\n\
         2026-03-29 01:45:00,3\n\
         2026-03-29 02:30:00,4\n",
    )?;
    let cache = temp.path().join("cache");
    let revision = ingest::scan(&root, &cache, &config)?;
    assert_eq!(revision.sources.len(), 2);
    let doc = Document::new(cache.clone(), revision.id.clone());
    let table = records::TableIndex::new(&revision)?;
    let rows = table.read(&doc.workspace, &revision, 0..200)?;
    let utc = |value: &str| parse_time(value, None, 0);
    let autumn: Vec<_> = rows
        .iter()
        .filter(|row| row.source.contains("autumn"))
        .map(|row| {
            (
                row.time.expect("timed"),
                row.values.last().cloned().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(
        autumn,
        [
            (utc("2026-10-24T23:50:00Z")?, "1".to_owned()),
            (utc("2026-10-25T00:20:00Z")?, "2".to_owned()),
            (utc("2026-10-25T00:50:00Z")?, String::new()),
            (utc("2026-10-25T01:20:00Z")?, "4".to_owned()),
            (utc("2026-10-25T01:50:00Z")?, String::new()),
            (utc("2026-10-25T02:10:00Z")?, "6".to_owned()),
        ]
    );
    let spring: Vec<_> = rows
        .iter()
        .filter(|row| row.source.contains("spring"))
        .map(|row| row.time.expect("timed"))
        .collect();
    assert_eq!(
        spring,
        [utc("2026-03-29T00:30:00Z")?, utc("2026-03-29T01:30:00Z")?]
    );
    assert_eq!(revision.issues.len(), 1, "{:?}", revision.issues);
    let issue = &revision.issues[0];
    assert_eq!(issue.path, "spring.csv");
    assert!(
        issue.detail.starts_with("2 readings were left out")
            && issue
                .detail
                .contains("\"2026-03-29 01:30:00\" at source record 3"),
        "{}",
        issue.detail
    );
    // Rescanning reports it again, from the kept import.
    let again = ingest::scan(&root, &cache, &config)?;
    assert_eq!(again.issues.len(), 1);
    assert_eq!(again.issues[0].detail, issue.detail);
    Ok(())
}

#[test]
fn old_views_open_without_replaying_edits_and_round_trip_with_imports() -> anyhow::Result<()> {
    use serde_json::json;

    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    fs::create_dir_all(root.join("site-a/room-1"))?;
    fs::write(
        root.join("site-a/room-1/readings.csv"),
        "timestamp,pm25\n2026-01-05T07:00:00Z,10\n2026-01-05T07:01:00Z,14\n",
    )?;
    let cache = temp.path().join("cache");
    let revision = ingest::scan(
        &root,
        &cache,
        &Config::load(Path::new("demo/schemas.toml"))?,
    )?;
    let legacy = json!({
        "version": 1, "workspace": cache, "revision": revision.id, "active_view": 4,
        "initial": {"aggregation": {"frequency":"day"}, "value_filters": [{"value":"exclude"}]},
        "history": [
            {"command":"correct","payload":{"column":"PM2.5","value":42}},
            {"command":"add_named_view","payload":{"id":4,"name":"My figure","pane":"figure","settings":{"plot_kind":"histogram"}}},
            {"command":"rename_view","payload":{"id":4,"name":"Old figure"}},
            {"command":"remove_view","payload":{"id":4}}
        ],
        "cursor": 3
    });
    let json_path = temp.path().join("legacy.json");
    fs::write(&json_path, serde_json::to_vec(&legacy)?)?;
    let (doc, _, _) = project::open_document(&json_path)?;
    assert_eq!(doc.active_view(), 4);
    assert_eq!(doc.views()[1], (4, "Old figure".into(), ViewPane::Figure));

    let path = temp.path().join("portable.swb");
    project::save(&path, &doc, &revision)?;
    fs::remove_dir_all(root)?;
    fs::remove_dir_all(&cache)?;
    assert!(project::save(&path, &doc, &revision).is_err());
    let (mut restored, imported, workspace) = project::open(&path)?;
    assert_ne!(restored.workspace, cache);
    assert_eq!(fs::read_dir(workspace.path().join("parquet"))?.count(), 0);
    assert_eq!(restored.views(), doc.views());
    assert_eq!(imported.sources[0].tags, revision.sources[0].tags);
    let table = records::TableIndex::new(&imported)?;
    let rows = table.read(&restored.workspace, &imported, 0..200)?;
    assert_eq!(rows.len(), 2);
    let field = |name| {
        table
            .columns()
            .iter()
            .position(|column| column == name)
            .unwrap()
    };
    assert_eq!(rows[0].values[field("particle-monitor_PM2.5")], "10");
    assert_eq!(rows[1].values[field("site")], "site-a");
    assert_eq!(rows[1].values[field("room")], "room-1");
    assert_eq!(rows[1].values[field("sensor")], "particle-monitor");
    assert_eq!(rows[1].identifier, revision.sources[0].tags[IDENTIFIER]);
    assert_eq!(fs::read_dir(workspace.path().join("parquet"))?.count(), 0);

    let restored_json = temp.path().join("restored.json");
    restored.save(&restored_json)?;
    let content: serde_json::Value = serde_json::from_slice(&fs::read(restored_json)?)?;
    assert_eq!(content["history"], legacy["history"]);
    assert_eq!(content["initial"], legacy["initial"]);
    assert_eq!(content["cursor"], legacy["cursor"]);

    let (mut second_editor, _, _second_workspace) = project::open(&path)?;
    let table = restored.add_table(sensor_workbench::table_view::TableLayout::Full)?;
    restored.save_view(table, "Saved after open", false)?;
    #[cfg(unix)]
    let inode = {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(&path)?.ino()
    };
    project::save(&path, &restored, &imported)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(fs::metadata(&path)?.ino(), inode);
    }
    let stale = second_editor.add_table(sensor_workbench::table_view::TableLayout::Full)?;
    second_editor.save_view(stale, "Concurrent edit", false)?;
    assert!(project::save(&path, &second_editor, &imported)
        .unwrap_err()
        .to_string()
        .contains("changed since it was opened"));
    restored.save_view(table, "Repeated save", false)?;
    project::save(&path, &restored, &imported)?;
    project::verify(&path)?;
    let (reopened, _, _reopened_workspace) = project::open(&path)?;
    assert_eq!(
        reopened.saved_table_names().collect::<Vec<_>>(),
        ["Repeated save", "Saved after open"]
    );

    drop(workspace);
    assert!(!restored.workspace.exists());
    let db = rusqlite::Connection::open(&path)?;
    db.execute("UPDATE chunks SET data = zeroblob(length(data))", [])?;
    let (damaged, imported, _damaged_workspace) = project::open(&path)?;
    assert!(records::TableIndex::new(&imported)?
        .read(&damaged.workspace, &imported, 0..1)
        .err()
        .expect("Reading a damaged shard should fail")
        .to_string()
        .contains("incomplete or damaged"));
    assert!(project::verify(&path)
        .unwrap_err()
        .to_string()
        .contains("incomplete or damaged"));
    Ok(())
}

#[test]
fn raw_table_ranges_cross_sources_and_reach_the_last_record() -> anyhow::Result<()> {
    let cache = tempfile::tempdir()?;
    let config = Config::load(Path::new("demo/schemas.toml"))?;
    let revision = ingest::scan(Path::new("demo/logs"), cache.path(), &config)?;
    assert!(revision.issues.is_empty());
    assert!(revision.sources.iter().any(|source| source.sheet.is_some()));
    let doc = Document::new(cache.path().into(), revision.id.clone());
    let expected: usize = revision
        .sources
        .iter()
        .flat_map(|s| &s.shards)
        .map(|s| s.rows)
        .sum();
    let table = records::TableIndex::new(&revision)?;
    assert_eq!(table.row_count(), expected);
    let mut seen = Vec::new();
    // Uneven spans read across source boundaries and past the old page size.
    for offset in (0..expected).step_by(227) {
        let rows = table.read(&doc.workspace, &revision, offset..offset + 227)?;
        assert_eq!(rows.len(), (expected - offset).min(227));
        seen.extend(
            rows.into_iter()
                .map(|row| (row.source, row.record, row.time)),
        );
    }
    assert!(table
        .read(&doc.workspace, &revision, expected..expected + 1)?
        .is_empty());
    let last = table.read(&doc.workspace, &revision, expected - 1..expected)?;
    assert_eq!(last[0].record, seen.last().unwrap().1);
    assert_eq!(last[0].time, seen.last().unwrap().2);
    let projected = table.read_columns(&doc.workspace, &revision, expected - 1..expected, 1..3)?;
    assert_eq!(projected[0].time, last[0].time);
    assert_eq!(projected[0].values, last[0].values[1..3]);
    let csv = cache.path().join("records.csv");
    records::export_csv(&doc, &revision, &csv)?;
    let mut reader = csv::Reader::from_path(&csv)?;
    assert!(reader
        .headers()?
        .iter()
        .any(|field| field == "climate-monitor_Temperature"));
    assert!(reader
        .headers()?
        .iter()
        .any(|field| field == "particle-monitor_Temperature"));
    let rows = reader.records().collect::<Result<Vec<_>, _>>()?;
    assert_eq!(rows.len(), expected);
    for (row, (label, record, time)) in rows.iter().zip(seen) {
        assert_eq!(&row[0], time_label(time.expect("timed")));
        assert_eq!(&row[1], label);
        assert_eq!(&row[2], record.to_string());
    }
    Ok(())
}

#[test]
fn view_tabs_persist_creation_order_closure_and_active_neighbor() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let revision = ingest::scan(
        Path::new("demo/logs"),
        temp.path(),
        &Config::load(Path::new("demo/schemas.toml"))?,
    )?;
    let mut doc = Document::new(temp.path().to_owned(), revision.id);
    let plot = doc.add_view(ViewPane::Figure)?;
    let table = doc.add_view(ViewPane::Table)?;
    let coverage = doc.add_view(ViewPane::Coverage)?;
    assert_eq!(doc.active_view(), coverage);
    doc.close_view(plot)?;
    assert_eq!(doc.active_view(), coverage);
    doc.close_view(coverage)?;
    assert_eq!(doc.active_view(), table);
    doc.close_view(0)?;
    assert_eq!(
        doc.views(),
        vec![(table, "Table 1".into(), ViewPane::Table)]
    );
    doc.close_view(table)?;
    assert!(doc.views().is_empty());
    let next = doc.add_view(ViewPane::Figure)?;
    assert!(next > coverage);
    let path = temp.path().join("view-tabs.json");
    doc.save(&path)?;
    let reopened = Document::open(&path)?;
    assert_eq!(reopened.active_view(), next);
    assert_eq!(
        reopened.views(),
        vec![(next, "Plot 1".into(), ViewPane::Figure)]
    );
    Ok(())
}

#[test]
fn saved_table_and_coverage_views_load_from_the_same_dataset() -> anyhow::Result<()> {
    use sensor_workbench::table_view::TableLayout;

    let temp = tempfile::tempdir()?;
    let cache = temp.path().join("cache");
    let revision = ingest::scan(
        Path::new("demo/logs"),
        &cache,
        &Config::load(Path::new("demo/schemas.toml"))?,
    )?;
    let mut doc = Document::new(cache, revision.id.clone());
    let full = doc.add_table(TableLayout::Full)?;
    let simplified = doc.add_table(TableLayout::Simplified)?;
    let coverage = doc.add_view(ViewPane::Coverage)?;
    doc.save_view(full, "Detailed", false)?;
    doc.save_view(simplified, "Quick", false)?;
    doc.save_view(coverage, "Coverage by site", false)?;
    assert!(doc.save_view(coverage, "Quick", false).is_err());
    doc.close_view(coverage)?;
    let path = temp.path().join("views.swb");
    project::save(&path, &doc, &revision)?;
    let (mut reopened, _, _workspace) = project::open(&path)?;
    assert_eq!(
        reopened.saved_table_layout("Detailed"),
        Some(TableLayout::Full)
    );
    assert_eq!(
        reopened.saved_table_layout("Quick"),
        Some(TableLayout::Simplified)
    );
    assert_eq!(reopened.saved_view_names().count(), 3);

    let loaded_table = reopened.load_view("Quick")?;
    let settings = reopened.table_history(loaded_table).unwrap().settings()?;
    assert_eq!(settings.layout, TableLayout::Simplified);
    let loaded_coverage = reopened.load_view("Coverage by site")?;
    assert_eq!(reopened.active_view(), loaded_coverage);
    assert!(reopened.views().contains(&(
        loaded_coverage,
        "Coverage by site".into(),
        ViewPane::Coverage
    )));
    reopened.save_view(loaded_coverage, "Quick", true)?;
    assert_eq!(reopened.saved_view_names().count(), 3);
    assert!(reopened.saved_table_layout("Quick").is_none());
    reopened.delete_saved_view("Quick")?;
    assert!(reopened.load_view("Quick").is_err());
    Ok(())
}

#[test]
fn schema_folder_matches_single_file_import_and_keeps_folder_tags() -> anyhow::Result<()> {
    let cache = tempfile::tempdir()?;
    let config = Config::load(Path::new("demo/schemas"))?;
    let legacy = Config::load(Path::new("demo/schemas.toml"))?;
    assert_eq!(config.tag_levels, legacy.tag_levels);
    assert_eq!(config.schemas.len(), 4);
    let schemas = |config: &Config| {
        let mut schemas = config.schemas.clone();
        schemas.sort_by(|a, b| a.id.cmp(&b.id));
        serde_json::to_value(&schemas).unwrap()
    };
    assert_eq!(schemas(&config), schemas(&legacy));
    let revision = ingest::scan(Path::new("demo/logs"), cache.path(), &config)?;
    assert_eq!(revision.sources.len(), 4);
    assert!(revision.issues.is_empty());
    assert!(revision
        .sources
        .iter()
        .all(|source| source.tags.contains_key("site")));
    // The demo SUMs schema is the bundled one, so it is used once.
    let combined = Config::for_scan(Some(Path::new("demo/schemas")), true)?;
    assert_eq!(combined.schemas.len(), 3 + 7);
    Ok(())
}

#[test]
fn schema_folder_reports_duplicate_ids_and_conflicting_tags() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fs::copy(
        "demo/schemas/particle-monitor.toml",
        root.join("first.toml"),
    )?;
    fs::copy(
        "demo/schemas/particle-monitor.toml",
        root.join("second.TOML"),
    )?;
    let duplicate = Config::load(root).unwrap_err().to_string();
    assert!(duplicate.contains("Duplicate schema particle-monitor v1"));
    assert!(duplicate.contains("first.toml") && duplicate.contains("second.TOML"));
    fs::remove_file(root.join("second.TOML"))?;
    fs::write(root.join("notes.txt"), "ignored")?;
    assert!(Config::load(root)?.tag_levels.is_empty());
    fs::write(root.join("scan-tags.toml"), "tag_levels = [\"site\"]")?;
    fs::write(root.join("other-tags.toml"), "tag_levels = [\"room\"]")?;
    assert!(Config::load(root)
        .unwrap_err()
        .to_string()
        .contains("Conflicting tag_levels"));
    Ok(())
}

fn length_config(dir: &Path, sampling: Option<u32>) -> anyhow::Result<Config> {
    let sampling = sampling.map_or_else(String::new, |s| format!("sampling_seconds = {s}\n"));
    let folder = dir.join("length-schemas");
    fs::create_dir_all(&folder)?;
    fs::write(
        folder.join("length.toml"),
        format!(
            "id = \"length-monitor\"\nversion = 1\ntimestamp = \"timestamp\"\n{sampling}\n\
             [[fields]]\nname = \"PM2.5\"\nsource = \"pm25\"\nkind = \"number\"\n"
        ),
    )?;
    Config::load(&folder)
}

fn scan_length(
    root: &Path,
    cache: &Path,
    config: &Config,
    median_gap_length: bool,
) -> anyhow::Result<Revision> {
    ingest::scan_with_options(
        root,
        cache,
        config,
        ingest::ScanOptions {
            median_gap_length,
            ..Default::default()
        },
        &ingest::ScanCancellation::default(),
        |_| {},
    )
}

#[test]
fn source_length_ignores_gaps_and_the_median_option_is_saved_with_each_source() -> anyhow::Result<()>
{
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    fs::create_dir(&root)?;
    // 30 s samples, a one-hour gap, then more 30 s samples, plus a duplicate row.
    fs::write(
        root.join("gappy.csv"),
        "timestamp,pm25\n\
         2026-01-05T00:00:00Z,1\n2026-01-05T00:00:30Z,1\n2026-01-05T00:01:00Z,1\n\
         2026-01-05T00:01:00Z,1\n2026-01-05T01:01:00Z,1\n2026-01-05T01:01:30Z,1\n",
    )?;
    fs::write(
        root.join("single.csv"),
        "timestamp,pm25\n2026-01-05T00:00:00Z,1\n",
    )?;
    let sampled = length_config(temp.path(), Some(30))?;
    let by_path = |revision: &Revision, name: &str| -> Source {
        revision
            .sources
            .iter()
            .find(|source| source.path == name)
            .unwrap()
            .clone()
    };

    let default = scan_length(&root, &temp.path().join("c1"), &sampled, false)?;
    // Non-gap intervals: 30 + 30 + 30; the 3600 s gap is excluded. Span would be 3690 s.
    assert_eq!(by_path(&default, "gappy.csv").length_ms, Some(90_000));
    assert_eq!(by_path(&default, "single.csv").length_ms, Some(0));
    assert_eq!(by_path(&default, "gappy.csv").median_gap_ms, Some(30_000));
    assert_eq!(by_path(&default, "single.csv").median_gap_ms, None);

    let median = scan_length(&root, &temp.path().join("c2"), &sampled, true)?;
    // Five distinct timestamps, median positive interval 30 s.
    assert_eq!(by_path(&median, "gappy.csv").length_ms, Some(150_000));
    // One distinct timestamp counts one schema sampling interval.
    assert_eq!(by_path(&median, "single.csv").length_ms, Some(30_000));
    assert_eq!(by_path(&median, "single.csv").median_gap_ms, None);
    assert_eq!(by_path(&median, "gappy.csv").median_gap_ms, Some(30_000));
    assert!(median.scan_settings.as_ref().unwrap().median_gap_length);
    assert_ne!(default.id, median.id);

    // Without a schema interval the median positive interval is the reference.
    let unsampled = length_config(temp.path(), None)?;
    let fallback = scan_length(&root, &temp.path().join("c3"), &unsampled, false)?;
    assert_eq!(by_path(&fallback, "gappy.csv").length_ms, Some(90_000));
    let single = scan_length(&root, &temp.path().join("c4"), &unsampled, true)?;
    assert_eq!(by_path(&single, "single.csv").length_ms, Some(0));

    // Both scan modes persist the measured cadence and their own length.
    for (revision, cache, expected_length) in [(&default, "c1", 90_000), (&median, "c2", 150_000)] {
        let cache = temp.path().join(cache).canonicalize()?;
        let document = Document::new(cache, revision.id.clone());
        let path = temp.path().join("length.swb");
        project::save(&path, &document, revision)?;
        let (_, reopened, _workspace) = project::open(&path)?;
        let source = by_path(&reopened, "gappy.csv");
        assert_eq!(source.median_gap_ms, Some(30_000));
        assert_eq!(source.length(), Some(expected_length));
    }
    Ok(())
}

#[test]
fn source_length_concatenates_purpleair_style_folders_before_measuring() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs/sensor-1");
    fs::create_dir_all(&root)?;
    fs::write(
        root.join("day1.csv"),
        "timestamp,pm25\n2026-01-05T23:59:00Z,1\n2026-01-05T23:59:30Z,1\n",
    )?;
    fs::write(
        root.join("day2.csv"),
        "timestamp,pm25\n2026-01-06T00:00:00Z,1\n2026-01-06T00:00:30Z,1\n",
    )?;
    let mut config = length_config(temp.path(), Some(30))?;
    config.schemas[0].csv.concatenate_by_folder = true;
    let revision = scan_length(
        &temp.path().join("logs"),
        &temp.path().join("c"),
        &config,
        false,
    )?;
    assert_eq!(revision.sources.len(), 1);
    // Four rows across two files form one continuous 30 s series: three intervals.
    assert_eq!(revision.sources[0].length_ms, Some(90_000));
    assert_eq!(revision.sources[0].median_gap_ms, Some(30_000));
    Ok(())
}

#[test]
fn scan_source_time_zone_is_saved_and_localizes_dst_without_changing_utc() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    let cache = temp.path().join("cache");
    fs::create_dir(&root)?;
    fs::write(
        root.join("monitor.csv"),
        "timestamp,pm25\n2026-10-25T00:30:00Z,1\n2026-10-25T01:30:00Z,2\n",
    )?;
    let config = Config::load(Path::new("demo/schemas.toml"))?;
    let utc = ingest::scan(&root, &cache, &config)?;
    let london = chrono_tz::Europe::London;
    let localized = ingest::scan_with_options(
        &root,
        &cache,
        &config,
        ingest::ScanOptions {
            source_time_zone: Some(london),
            ..Default::default()
        },
        &ingest::ScanCancellation::default(),
        |_| {},
    )?;
    let source = &localized.sources[0];
    assert_eq!(source.key, utc.sources[0].key);
    assert_eq!(source.shards[0].file, utc.sources[0].shards[0].file);
    assert_eq!(source.bounds(), utc.sources[0].bounds());
    assert_ne!(localized.id, utc.id);
    assert_eq!(
        localized.scan_settings.as_ref().unwrap().source_time_zone,
        Some(london)
    );
    let (start, end) = source.bounds().unwrap();
    assert_eq!(time_label(start), "2026-10-25 00:30:00.000");
    assert_eq!(time_label(end), "2026-10-25 01:30:00.000");
    assert_eq!(source.time_zone_label(), "Europe/London");
    assert_eq!(
        source.local_time_label(start),
        "2026-10-25 01:30:00.000 +01:00"
    );
    assert_eq!(
        source.local_time_label(end),
        "2026-10-25 01:30:00.000 +00:00"
    );

    let doc = Document::new(cache.canonicalize()?, localized.id.clone());
    let path = temp.path().join("local.swb");
    project::save(&path, &doc, &localized)?;
    let (doc, reopened, _workspace) = project::open(&path)?;
    assert_eq!(reopened.sources[0].source_time_zone, Some(london));
    assert_eq!(
        reopened.sources[0].local_time_label(start),
        source.local_time_label(start)
    );
    let rows = records::TableIndex::new(&reopened)?.read(&doc.workspace, &reopened, 0..2)?;
    assert_eq!([rows[0].time, rows[1].time], [Some(start), Some(end)]);

    let blank = ingest::scan(&root, &cache, &config)?;
    assert_eq!(blank.id, utc.id);
    let mut legacy = blank.sources[0].clone();
    assert_eq!(legacy.source_time_zone, None);
    assert_eq!(legacy.time_zone_label(), "UTC");
    legacy.schema.utc_offset_minutes = 330;
    assert_eq!(legacy.time_zone_label(), "UTC+05:30");
    assert_eq!(
        legacy.local_time_label(start),
        "2026-10-25 06:00:00.000 +05:30"
    );
    Ok(())
}

#[test]
fn apply_steps_command_writes_the_resulting_table() -> anyhow::Result<()> {
    use sensor_workbench::{
        query::ViewIndex,
        steps::{self, Steps},
        table_view::{Aggregation, Statistic, TableEdit, TableHistory, TableLayout},
    };
    let temp = tempfile::tempdir()?;
    let workspace = temp.path().join("cache");
    let revision = ingest::scan(
        Path::new("demo/logs"),
        &workspace,
        &Config::load(Path::new("demo/schemas.toml"))?,
    )?;
    let doc = Document::new(workspace.canonicalize()?, revision.id.clone());
    let dataset = temp.path().join("demo.swb");
    project::save(&dataset, &doc, &revision)?;

    let mut history = TableHistory::new(TableLayout::Full);
    history.push(TableEdit::Aggregate {
        specification: Aggregation {
            confidence: 95,
            time_basis: Default::default(),
            group_by: vec!["room".into()],
            values: vec!["particle-monitor_PM2.5".into()],
            statistics: vec![Statistic::Mean, Statistic::Count],
            time: None,
            calendar: None,
            completeness: None,
            events: None,
            threshold: None,
            empty_windows: false,
        },
    })?;
    let steps_path = temp.path().join("steps.json");
    fs::write(&steps_path, Steps::from_history(&history).to_json()?)?;
    let output = temp.path().join("table.csv");
    let run = |steps: &Path| {
        std::process::Command::new(env!("CARGO_BIN_EXE_sensor-workbench"))
            .arg("apply-steps")
            .args([&dataset, &steps.to_path_buf(), &output])
            .output()
    };
    let result = run(&steps_path)?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let expected = ViewIndex::new(&workspace, &revision, &history.settings()?)?;
    let csv = fs::read_to_string(&output)?;
    let mut lines = csv.lines();
    assert_eq!(
        lines.next(),
        Some("room,particle-monitor_PM2.5_mean,particle-monitor_PM2.5_count")
    );
    assert_eq!(lines.count(), expected.row_count());

    // Steps that do not fit the dataset fail with the step and the reason.
    let mut steps = Steps::from_history(&history);
    if let TableEdit::Aggregate { specification } = &mut steps.steps[0] {
        specification.group_by = vec!["household".into()];
    }
    fs::write(&steps_path, steps.to_json()?)?;
    let result = run(&steps_path)?;
    assert!(!result.status.success());
    let message = String::from_utf8_lossy(&result.stderr);
    assert!(
        message.contains("Step 1 (Aggregate 1 value columns)"),
        "{message}"
    );
    assert!(message.contains("household"), "{message}");
    assert!(!steps::apply(&steps, &revision).is_complete());
    Ok(())
}

/// What tells the app a dataset has unsaved changes: the form a save keeps,
/// the same when reopened, changed by an edit a save would keep, and not by
/// the selected tab or an open table.
#[test]
fn saved_form_follows_what_a_save_keeps() -> anyhow::Result<()> {
    use sensor_workbench::table_view::TableLayout;
    let temp = tempfile::tempdir()?;
    let cache = temp.path().join("cache");
    let revision = ingest::scan(
        Path::new("demo/logs"),
        &cache,
        &Config::load(Path::new("demo/schemas.toml"))?,
    )?;
    let mut doc = Document::new(cache.clone(), revision.id.clone());
    let table = doc.add_table(TableLayout::Full)?;
    doc.save_table(table, "Kept", false)?;
    let path = temp.path().join("dataset.swb");
    project::save(&path, &doc, &revision)?;
    let saved = project::saved_form(&doc, &revision)?;
    let (mut opened, reopened, _workspace) = project::open(&path)?;
    assert_eq!(project::saved_form(&opened, &reopened)?, saved);
    // An open table and the selected tab are not kept by a save.
    let other = opened.add_table(TableLayout::Simplified)?;
    opened.select_view(other);
    assert_eq!(project::saved_form(&opened, &reopened)?, saved);
    // A saved table is.
    opened.save_table(other, "Also kept", false)?;
    assert_ne!(project::saved_form(&opened, &reopened)?, saved);
    Ok(())
}
