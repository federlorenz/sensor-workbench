use sensor_workbench::{ingest, model::*, records};
use std::{collections::BTreeSet, path::PathBuf};

fn scan_with_epoch_data(
    root: &std::path::Path,
    cache: &std::path::Path,
    config: &Config,
) -> anyhow::Result<Revision> {
    let mut revision = ingest::scan(root, cache, config)?;
    let flagged: Vec<_> = revision
        .issues
        .iter()
        .filter(|issue| issue.clock_unset)
        .filter_map(|issue| issue.input.clone())
        .collect();
    assert_eq!(flagged.len(), 2);
    for input in flagged {
        revision = ingest::scan_with_options(
            root,
            cache,
            config,
            ingest::ScanOptions {
                repair: Some(&ImportRepair {
                    input,
                    decision: Some(ImportDecision::UseSettings {
                        schema: None,
                        utc_offset_minutes: None,
                        time_zone: None,
                        accept_unset_clock: true,
                    }),
                }),
                ..Default::default()
            },
            &ingest::ScanCancellation::default(),
            |_| {},
        )?;
    }
    Ok(revision)
}

#[test]
#[ignore = "set SENSOR_WORKBENCH_SAMPLE to the extracted example dataset directory"]
fn imports_supplied_monitor_logs_and_preserves_purpleair_provenance() -> anyhow::Result<()> {
    let root = PathBuf::from(std::env::var("SENSOR_WORKBENCH_SAMPLE")?);
    let config = Config::for_scan(None, true)?;
    let cache = tempfile::tempdir()?;
    let revision = scan_with_epoch_data(&root, cache.path(), &config)?;
    let metadata = vec![(" deployment ".into(), " Field trial ".into())];
    let expanded = ingest::scan_with_options(
        &root,
        cache.path(),
        &config,
        ingest::ScanOptions {
            all_variables: true,
            metadata: &metadata,
            ..Default::default()
        },
        &ingest::ScanCancellation::default(),
        |_| {},
    )?;
    assert!(expanded.issues.is_empty(), "{:?}", expanded.issues);
    assert_eq!(expanded.sources.len(), revision.sources.len());
    for (original, source) in revision.sources.iter().zip(&expanded.sources) {
        assert_eq!(original.path, source.path);
        assert_eq!(original.tags[IDENTIFIER], source.tags[IDENTIFIER]);
        assert_eq!(
            original
                .shards
                .iter()
                .map(|shard| shard.rows)
                .sum::<usize>(),
            source.shards.iter().map(|shard| shard.rows).sum::<usize>()
        );
        assert!(source.schema.fields.len() >= original.schema.fields.len());
    }
    let tagged = ingest::scan_with_metadata(
        &root,
        cache.path(),
        &config,
        &metadata,
        &ingest::ScanCancellation::default(),
        |_| {},
    )?;
    assert_ne!(tagged.id, revision.id);
    let reopened = load_revision(cache.path(), &tagged.id)?;
    for (original, source) in revision.sources.iter().zip(&reopened.sources) {
        assert_eq!(source.tags["deployment"], "Field trial");
        assert_eq!(source.tags[IDENTIFIER], original.tags[IDENTIFIER]);
        assert_eq!(source.key, original.key);
        assert_eq!(source.shards[0].file, original.shards[0].file);
    }
    assert_eq!(tagged.sources.len(), revision.sources.len());
    let doc = Document::new(cache.path().into(), reopened.id.clone());
    let table = records::TableIndex::new(&reopened)?;
    let rows = table.read(&doc.workspace, &reopened, 0..200)?;
    let tag = table
        .columns()
        .iter()
        .position(|name| name == "deployment")
        .unwrap();
    assert!(!rows.is_empty());
    assert!(rows.iter().all(|row| row.values[tag] == "Field trial"));
    for invalid in [
        vec![("identifier".into(), "value".into())],
        vec![("SETTING".into(), "value".into())],
        vec![
            ("deployment".into(), "one".into()),
            ("Deployment".into(), "two".into()),
        ],
        vec![("deployment".into(), " ".into())],
    ] {
        assert!(ingest::scan_with_metadata(
            &root,
            cache.path(),
            &config,
            &invalid,
            &ingest::ScanCancellation::default(),
            |_| {},
        )
        .is_err());
    }
    assert!(revision.issues.is_empty(), "{:?}", revision.issues);
    for (id, sensors, rows) in [
        ("upas", 8, 23_040),
        ("purpleair", 8, 6_119),
        ("lcm", 12, 3_689),
    ] {
        let sources: Vec<_> = revision
            .sources
            .iter()
            .filter(|source| source.schema.id == id)
            .collect();
        assert_eq!(sources.len(), sensors);
        assert_eq!(
            sources
                .iter()
                .flat_map(|source| &source.shards)
                .map(|shard| shard.rows)
                .sum::<usize>(),
            rows
        );
    }
    let purpleair = revision
        .sources
        .iter()
        .filter(|source| source.schema.id == "purpleair");
    assert!(purpleair.into_iter().any(|source| {
        source
            .shards
            .iter()
            .filter_map(|shard| shard.origin.as_ref())
            .map(|origin| &origin.path)
            .collect::<BTreeSet<_>>()
            .len()
            > 1
    }));
    Ok(())
}

#[test]
#[ignore = "set SENSOR_WORKBENCH_SAMPLE to the extracted example dataset directory"]
fn combined_scan_imports_bundled_and_custom_signatures_in_one_pass() -> anyhow::Result<()> {
    use std::fs;
    let sample = PathBuf::from(std::env::var("SENSOR_WORKBENCH_SAMPLE")?);
    let bundled = sample.join("AMBIENT LIGHTLY POLLUTED/Stand 1/PA/20261012.csv");
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    let site = root.join("east");
    fs::create_dir_all(&site)?;
    fs::copy(bundled, site.join("purpleair.csv"))?;
    fs::write(site.join("custom.csv"), "timestamp,pm25\n2026-10-12,42\n")?;
    let custom = std::path::Path::new("demo/schemas.toml");
    let config = Config::for_scan(Some(custom), true)?;
    assert_eq!(config.tag_levels, ["site", "room"]);
    let cache = temp.path().join("cache");
    let revision = ingest::scan(&root, &cache, &config)?;
    assert!(revision.issues.is_empty(), "{:?}", revision.issues);
    assert_eq!(revision.sources.len(), 2);
    assert!(revision
        .sources
        .iter()
        .any(|source| source.schema.id == "purpleair"));
    assert!(revision
        .sources
        .iter()
        .any(|source| source.schema.id == "particle-monitor"));
    assert!(revision
        .sources
        .iter()
        .all(|source| source.tags["site"] == "east"));
    assert_eq!(Config::for_scan(Some(custom), false)?.schemas.len(), 2);
    assert!(Config::for_scan(None, false).is_err());
    let duplicate = Config::for_scan(Some("schemas/sensor-logs.toml".as_ref()), true).unwrap_err();
    assert!(duplicate
        .to_string()
        .contains("duplicates a bundled schema"));

    let overlapping = temp.path().join("overlap.toml");
    let mut custom = config.clone();
    let mut overlap = config
        .schemas
        .iter()
        .find(|schema| schema.id == "purpleair")
        .unwrap()
        .clone();
    overlap.id = "custom-purpleair".into();
    custom.schemas = vec![overlap];
    fs::write(&overlapping, toml::to_string(&custom)?)?;
    let merged = Config::for_scan(Some(&overlapping), true)?;
    let revision = ingest::scan(&root, &cache, &merged)?;
    assert!(revision
        .issues
        .iter()
        .any(|issue| issue.detail.contains("Ambiguous header")
            && issue.detail.contains("purpleair v1")
            && issue.detail.contains("custom-purpleair v1")));
    Ok(())
}

#[test]
#[ignore = "set SENSOR_WORKBENCH_SAMPLE to the extracted example dataset directory"]
fn upas_filter_summary_round_trips_using_stable_source_identifiers() -> anyhow::Result<()> {
    use sensor_workbench::upas;
    let root = PathBuf::from(std::env::var("SENSOR_WORKBENCH_SAMPLE")?);
    let config = Config::for_scan(None, true)?;
    let cache = tempfile::tempdir()?;
    let revision = ingest::scan(&root, cache.path(), &config)?;
    let upas_schema = revision
        .sources
        .iter()
        .find(|source| source.schema.id == "upas")
        .unwrap();
    assert!(upas_schema
        .upas_volume_m3
        .is_some_and(|volume| volume > 0.0));
    let mut doc = Document::new(cache.path().into(), revision.id.clone());
    let path = cache.path().join("filter_summary.csv");
    let count = upas::export(&doc, &revision, &path)?;
    let mut loaded = upas::load(&revision, &path)?;
    assert_eq!(loaded.len(), count);
    let id = loaded.keys().next().unwrap().clone();
    let row = loaded.get_mut(&id).unwrap();
    assert!(row.measurements[5].is_some_and(|volume| volume > 0.0));
    row.filter_id = "0012".into();
    row.measurements[0] = Some(5.25);
    let updated = row.clone();
    doc.set_upas_filters(loaded)?;
    let document = cache.path().join("document.json");
    doc.save(&document)?;
    let reopened = Document::open(&document)?;
    upas::export(&reopened, &revision, &path)?;
    assert_eq!(upas::load(&revision, &path)?[&id], updated);
    let text = std::fs::read_to_string(&path)?.replacen(&id, "unknown-id", 1);
    std::fs::write(&path, text)?;
    assert!(upas::load(&revision, &path).is_err());
    Ok(())
}

#[test]
#[ignore = "set SENSOR_WORKBENCH_SAMPLE to the extracted example dataset directory"]
fn setting_aside_one_purpleair_file_preserves_its_series_and_previous_revision(
) -> anyhow::Result<()> {
    let root = PathBuf::from(std::env::var("SENSOR_WORKBENCH_SAMPLE")?);
    let config = Config::for_scan(None, true)?;
    let cache = tempfile::tempdir()?;
    let initial = ingest::scan(&root, cache.path(), &config)?;
    let source = initial
        .sources
        .iter()
        .find(|source| {
            source.schema.id == "purpleair"
                && source
                    .shards
                    .iter()
                    .filter_map(|shard| shard.origin.as_ref())
                    .map(|origin| &origin.path)
                    .collect::<BTreeSet<_>>()
                    .len()
                    > 1
        })
        .unwrap();
    let path = &source.shards[0].origin.as_ref().unwrap().path;
    let input = ScanInput {
        file: PathBuf::from(path),
        sheet: None,
    };
    let scan = |decision| {
        ingest::scan_with_options(
            &root,
            cache.path(),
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
    let next = scan(Some(ImportDecision::SetAside))?;
    assert_ne!(initial.id, next.id);
    let issue = next
        .issues
        .iter()
        .find(|issue| issue.input.as_ref() == Some(&input))
        .unwrap();
    assert_eq!(issue.detail, "Set aside by you");
    let still_present = next
        .sources
        .iter()
        .find(|candidate| candidate.key == source.key)
        .unwrap();
    assert_eq!(still_present.tags[IDENTIFIER], source.tags[IDENTIFIER]);
    assert!(still_present
        .shards
        .iter()
        .all(|shard| shard.origin.as_ref().unwrap().path != *path));
    assert_eq!(ingest::scan(&root, cache.path(), &config)?.id, next.id);
    assert_eq!(
        load_revision(cache.path(), &initial.id)?.sources.len(),
        initial.sources.len()
    );
    assert_eq!(scan(None)?.id, initial.id);
    Ok(())
}

#[test]
#[ignore = "set SENSOR_WORKBENCH_SAMPLE to the extracted example dataset directory"]
fn purpleair_epoch_files_need_attention_until_included_explicitly() -> anyhow::Result<()> {
    let root = PathBuf::from(std::env::var("SENSOR_WORKBENCH_SAMPLE")?);
    let config = Config::for_scan(None, true)?;
    let cache = tempfile::tempdir()?;
    let initial = ingest::scan(&root, cache.path(), &config)?;
    let flagged: Vec<_> = initial
        .issues
        .iter()
        .filter(|issue| issue.clock_unset)
        .collect();
    assert_eq!(initial.issues.len(), 2);
    assert_eq!(
        flagged
            .iter()
            .map(|issue| issue.path.rsplit('/').next().unwrap())
            .collect::<Vec<_>>(),
        ["19700320.csv", "19700321.csv"]
    );
    assert!(!initial
        .sources
        .iter()
        .any(|source| source.path == "LIGHTLY POLLUTED/Stand 1/PA"));
    let input = flagged[1].input.clone().unwrap();
    assert!(
        !ingest::inspect_input(initial.scan_settings.as_ref().unwrap(), &input, None)?.is_empty()
    );
    let scan = |decision| {
        ingest::scan_with_options(
            &root,
            cache.path(),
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
    let accepted = scan(Some(ImportDecision::UseSettings {
        schema: None,
        utc_offset_minutes: None,
        time_zone: None,
        accept_unset_clock: true,
    }))?;
    assert_eq!(accepted.issues.len(), 1);
    let source = accepted
        .sources
        .iter()
        .find(|source| source.path == "LIGHTLY POLLUTED/Stand 1/PA")
        .unwrap();
    assert!(source
        .shards
        .iter()
        .all(|shard| shard.origin.as_ref().unwrap().path == flagged[1].path));
    assert_eq!(ingest::scan(&root, cache.path(), &config)?.id, accepted.id);
    assert_eq!(load_revision(cache.path(), &initial.id)?.issues.len(), 2);
    assert_eq!(scan(None)?.id, initial.id);
    Ok(())
}

#[test]
#[ignore = "set SENSOR_WORKBENCH_SAMPLE to the extracted example dataset directory"]
fn upas_header_rows_are_captured_as_metadata() -> anyhow::Result<()> {
    let root = PathBuf::from(std::env::var("SENSOR_WORKBENCH_SAMPLE")?);
    let config = Config::for_scan(None, true)?;
    let cache = tempfile::tempdir()?;
    let revision = ingest::scan(&root, cache.path(), &config)?;
    let upas: Vec<_> = revision
        .sources
        .iter()
        .filter(|source| source.schema.id == "upas")
        .collect();
    assert_eq!(upas.len(), 8);
    for source in &upas {
        assert_eq!(source.tags["UPASserial"].len(), 5, "{:?}", source.tags);
        assert!(!source.tags["SampleName"].is_empty());
        assert!(!source.tags["CartridgeID"].is_empty());
        assert_eq!(source.tags["LogInterval"], "30");
        assert_eq!(source.tag_info["LogInterval"], "s");
        assert!(!source.tags.contains_key("LogFilename"));
        assert!(!source.tags.contains_key("PARAMETER"));
    }
    let vp4 = upas
        .iter()
        .find(|source| source.tags["UPASserial"] == "00172")
        .expect("serial 00172");
    assert_eq!(vp4.tags["SampleName"], "VP4____________");
    assert_eq!(vp4.tags["CartridgeID"], "CCV_______");
    assert_eq!(vp4.tags["FlowRateSetpoint"], "1.000");
    assert_eq!(vp4.tags["ShutdownMode"], "03");
    // Other monitors have no header metadata.
    assert!(revision
        .sources
        .iter()
        .filter(|source| source.schema.id != "upas")
        .all(|source| !source.tags.contains_key("UPASserial")));
    Ok(())
}
