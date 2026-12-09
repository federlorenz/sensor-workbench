use sensor_workbench::{
    dataset::{append_scan, Condition, Filter, Value},
    ingest,
    model::{parse_time, Config, Document, IDENTIFIER},
    project, Dataset,
};
use std::{collections::BTreeSet, fs, path::Path};

#[test]
fn subsequent_scans_preserve_metadata_and_views_in_portable_datasets() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let body = "timestamp,pm25\n2026-01-05T07:00:00Z,10\n";
    let (mut document, first, _) = import(temp.path(), "first", body)?.into_parts();
    let view = document.add_view(sensor_workbench::model::ViewPane::Table)?;
    document.save_table(view, "Measurements", false)?;
    let initial_path = temp.path().join("initial.swb");
    project::save(&initial_path, &document, &first)?;
    let (mut document, first, workspace) = project::open(&initial_path)?;
    let original_identifier = &first.sources[0].tags[IDENTIFIER];

    let root = temp.path().join("second");
    fs::create_dir_all(root.join("site-a/room-1"))?;
    fs::write(root.join("site-a/room-1/particles.csv"), body)?;
    let cache = temp.path().join("second-cache");
    let config =
        Config::load(Path::new("demo/schemas.toml"))?.with_folder_tag_levels("building, floor")?;
    let cancellation = ingest::ScanCancellation::default();
    let second = ingest::scan_with_metadata(
        &root,
        &cache,
        &config,
        &[("season".into(), "dry".into())],
        &cancellation,
        |_| {},
    )?;
    assert_eq!(&second.sources[0].tags[IDENTIFIER], original_identifier);
    let cache = cache.canonicalize()?;
    let appended = append_scan(
        &document.workspace,
        &first,
        &cache,
        &second,
        true,
        &cancellation,
    )?;
    document.revision.clone_from(&appended.id);
    assert_eq!(appended.sources.len(), 2);
    assert_eq!(&appended.sources[0].tags[IDENTIFIER], original_identifier);
    assert_ne!(&appended.sources[1].tags[IDENTIFIER], original_identifier);
    assert_eq!(appended.sources[0].tags["site"], "site-a");
    assert_eq!(appended.sources[0].tags["campaign"], "first");
    assert!(!appended.sources[0].tags.contains_key("building"));
    assert_eq!(appended.sources[1].tags["building"], "site-a");
    assert_eq!(appended.sources[1].tags["floor"], "room-1");
    assert_eq!(appended.sources[1].tags["season"], "dry");
    assert!(!appended.sources[1].tags.contains_key("site"));
    fs::remove_dir_all(&cache)?;
    let result_path = temp.path().join("appended.swb");
    project::save(&result_path, &document, &appended)?;
    assert_eq!(Dataset::open(&initial_path)?.revision().sources.len(), 1);
    project::save(&initial_path, &document, &appended)?;
    assert_eq!(Dataset::open(&initial_path)?.revision().sources.len(), 2);
    project::verify(&initial_path)?;
    drop(workspace);
    let (mut reopened, revision, _workspace) = project::open(&result_path)?;
    assert_eq!(reopened.views().len(), 1);
    assert_eq!(
        reopened.saved_table_names().collect::<Vec<_>>(),
        ["Measurements"]
    );
    let loaded = reopened.load_table("Measurements")?;
    assert_eq!(reopened.active_view(), loaded);
    assert_eq!(revision.sources.len(), 2);
    let table = sensor_workbench::records::TableIndex::new(&revision)?;
    assert_eq!(table.row_count(), 2);
    let rows = table.read(&reopened.workspace, &revision, 0..2)?;
    let column = |name| {
        table
            .columns()
            .iter()
            .position(|column| column == name)
            .unwrap()
    };
    let site = column("site");
    let building = column("building");
    assert_eq!(rows[0].values[site], "site-a");
    assert!(rows[0].values[building].is_empty());
    assert!(rows[1].values[site].is_empty());
    assert_eq!(rows[1].values[building], "site-a");
    Ok(())
}

fn import(parent: &Path, campaign: &str, body: &str) -> anyhow::Result<Dataset> {
    let root = parent.join(campaign);
    fs::create_dir_all(root.join("site-a/room-1"))?;
    fs::write(root.join("site-a/room-1/particles.csv"), body)?;
    let cache = parent.join(format!("{campaign}-cache"));
    let config = Config::load(Path::new("demo/schemas.toml"))?;
    let revision = ingest::scan_with_metadata(
        &root,
        &cache,
        &config,
        &[("campaign".into(), campaign.into())],
        &ingest::ScanCancellation::default(),
        |_| {},
    )?;
    let view = parent.join(format!("{campaign}.json"));
    Document::new(cache.canonicalize()?, revision.id).save(&view)?;
    Dataset::open(&view)
}

#[test]
fn append_preserves_both_campaigns_and_subset_uses_tags_and_measurements() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let left = import(
        temp.path(),
        "left",
        "timestamp,pm25\n2026-01-05T07:00:00Z,10\n2026-01-05T07:01:00Z,NA\n",
    )?;
    let right = import(
        temp.path(),
        "right",
        "timestamp,pm25\n2026-01-05T07:00:00Z,18\n2026-01-05T07:01:00Z,21\n",
    )?;
    let original = &left.revision().sources[0].tags[IDENTIFIER];
    assert_eq!(original, &right.revision().sources[0].tags[IDENTIFIER]);

    let joined = left.append(&right)?;
    assert_eq!(joined.set_variable("identifier")?.len(), 2);
    assert!(joined
        .revision()
        .sources
        .iter()
        .all(|s| s.original_identifier.as_ref() == Some(original)));
    assert_eq!(
        joined.set_variable("campaign")?,
        BTreeSet::from([Value::Text("left".into()), Value::Text("right".into()),])
    );
    let field = "particle-monitor_PM2.5";
    assert_eq!(
        joined.set_variable(field)?,
        BTreeSet::from([
            Value::Missing,
            Value::Number(10.0),
            Value::Number(18.0),
            Value::Number(21.0),
        ])
    );
    let selected = joined.subset(&[
        Filter {
            field: "campaign",
            condition: Condition::Eq(Value::Text("right".into())),
        },
        Filter {
            field,
            condition: Condition::Gt(Value::Number(18.0)),
        },
        Filter {
            field: "timestamp_utc",
            condition: Condition::Ge(Value::Timestamp(parse_time(
                "2026-01-05T07:01:00Z",
                None,
                0,
            )?)),
        },
    ])?;
    assert_eq!(
        selected.set_variable(field)?,
        BTreeSet::from([Value::Number(21.0)])
    );
    let retained_start = selected.set_variable("start")?;
    assert_eq!(retained_start, joined.set_variable("start")?);
    assert_eq!(left.set_variable(field)?.len(), 2);
    let path = temp.path().join("selected.swb");
    selected.save(&path)?;
    drop((left, right, joined, selected));
    fs::remove_dir_all(temp.path().join("left-cache"))?;
    fs::remove_dir_all(temp.path().join("right-cache"))?;
    let reopened = Dataset::open(&path)?;
    assert_eq!(
        reopened.set_variable(field)?,
        BTreeSet::from([Value::Number(21.0)])
    );
    let csv = temp.path().join("export.csv");
    reopened.export_csv(&csv)?;
    assert_eq!(csv::Reader::from_path(csv)?.records().count(), 1);
    Ok(())
}

#[test]
fn empty_subsets_keep_their_schema_and_remain_portable() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let data = import(
        temp.path(),
        "one",
        "timestamp,pm25\n2026-01-05T07:00:00Z,10\n",
    )?;
    let field = "particle-monitor_PM2.5";
    assert!(data
        .subset(&[Filter {
            field,
            condition: Condition::Eq(Value::Text("10".into()))
        }])
        .is_err());
    assert!(data.set_variable("unknown").is_err());
    let empty = data.subset(&[Filter {
        field,
        condition: Condition::IsMissing,
    }])?;
    let path = temp.path().join("empty.swb");
    empty.save(&path)?;
    let empty = Dataset::open(&path)?;
    assert!(empty.set_variable(field)?.is_empty());
    let (_, revision, _workspace) = project::open(&path)?;
    assert_eq!(
        sensor_workbench::records::TableIndex::new(&revision)?.row_count(),
        0
    );
    assert_eq!(
        empty.append(&data)?.set_variable(field)?,
        BTreeSet::from([Value::Number(10.0)])
    );
    Ok(())
}

#[test]
fn table_plot_and_saved_subset_agree_with_projection_and_missing_values() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let a = import(
        temp.path(), "a",
        "timestamp,pm25\n2026-01-05T00:00:00Z,10\n2026-01-05T00:01:00Z,NA\n2026-01-05T00:02:00Z,12\n",
    )?;
    let b = import(
        temp.path(),
        "b",
        "timestamp,pm25\n2026-01-05T00:00:00Z,13\n2026-01-05T00:01:00Z,8\n",
    )?;
    let combined = a.append(&b)?;
    let field = "particle-monitor_PM2.5";
    let filters = [Filter {
        field,
        condition: Condition::Gt(Value::Number(9.0)),
    }];
    let fields = ["campaign", "timestamp_utc"];
    let query = combined.query(&filters)?;
    let table = query.table(&fields)?;
    assert_eq!(table.fields(), fields);
    assert_eq!(table.row_count(), 3);
    let rows = table.read(0..100)?;
    assert_eq!(table.read(1..3)?, rows[1..]);
    assert!(table.read(3..8)?.is_empty());
    let mut plotted = Vec::new();
    query.plot(&fields)?.for_each_batch(|batch| {
        plotted.extend(batch);
        Ok(())
    })?;
    assert_eq!(rows, plotted);

    let saved = combined.subset(&filters)?;
    assert_eq!(table.set_variable(field)?, saved.set_variable(field)?);
    assert_eq!(
        query.plot(&fields)?.set_variable(field)?,
        saved.set_variable(field)?
    );
    assert_eq!(saved.query(&[])?.table(&fields)?.read(0..3)?, rows);
    let only_b = [Filter {
        field: "campaign",
        condition: Condition::Eq(Value::Text("b".into())),
    }];
    assert_eq!(table.subset(&only_b)?.read(0..2)?, rows[2..]);
    assert_eq!(
        query.plot(&fields)?.subset(&only_b)?.set_variable(field)?,
        BTreeSet::from([Value::Number(13.0)])
    );
    let missing = combined.query(&[Filter {
        field,
        condition: Condition::IsMissing,
    }])?;
    assert_eq!(
        missing.table(&["campaign"])?.read(0..1)?,
        vec![vec![Value::Text("a".into())]]
    );
    assert!(query.table(&["bad column"]).is_err());
    assert!(query.plot(&[]).is_err());
    Ok(())
}

#[test]
fn merging_three_portable_datasets_keeps_input_order_and_workspace() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let paths = ["third", "first", "second"].map(|name| temp.path().join(format!("{name}.swb")));
    for (index, path) in paths.iter().enumerate() {
        let name = path.file_stem().and_then(|s| s.to_str()).unwrap();
        let csv = format!("timestamp,pm25\n2026-01-05T07:00:00Z,{}\n", index + 1);
        import(temp.path(), name, &csv)?.save(path)?;
    }

    assert!(Dataset::append_files(&paths[..1]).is_err());
    let dataset = Dataset::append_files(&paths)?;
    let (document, revision, workspace) = dataset.into_parts();
    let summaries: Vec<_> = revision
        .sources
        .iter()
        .map(|source| source.tags["campaign"].as_str())
        .collect();
    assert_eq!(summaries, ["third", "first", "second"]);
    let table = sensor_workbench::records::TableIndex::new(&revision)?;
    assert_eq!(table.row_count(), 3);
    assert_eq!(table.read(&document.workspace, &revision, 0..3)?.len(), 3);
    let result = temp.path().join("merged.swb");
    project::save(&result, &document, &revision)?;
    drop(workspace);
    assert_eq!(Dataset::open(&result)?.revision().sources.len(), 3);
    for path in &paths {
        assert_eq!(Dataset::open(path)?.revision().sources.len(), 1);
    }
    Ok(())
}

#[test]
fn source_edits_change_the_saved_catalog_and_record_table() -> anyhow::Result<()> {
    use sensor_workbench::dataset::{edit_sources, SourceEdit};

    let temp = tempfile::tempdir()?;
    let left = import(
        temp.path(),
        "left",
        "timestamp,pm25\n2026-01-05T07:00:00Z,10\n",
    )?;
    let right = import(
        temp.path(),
        "right",
        "timestamp,pm25\n2026-01-05T07:00:00Z,21\n",
    )?;
    let (mut doc, original, _working_copy) = left.append(&right)?.into_parts();
    let first = &original.sources[0].key;
    let second = &original.sources[1].key;
    assert!(edit_sources(
        &doc.workspace,
        &original,
        SourceEdit::RemoveTag { name: "identifier" }
    )
    .is_err());
    assert!(edit_sources(
        &doc.workspace,
        &original,
        SourceEdit::RenameTag {
            name: "campaign",
            replacement: "ROOM",
        }
    )
    .is_err());

    let renamed = edit_sources(
        &doc.workspace,
        &original,
        SourceEdit::RenameTag {
            name: "campaign",
            replacement: "deployment",
        },
    )?;
    let edited = edit_sources(
        &doc.workspace,
        &renamed,
        SourceEdit::SetTag {
            source: first,
            name: "deployment",
            value: "001",
        },
    )?;
    assert_eq!(edited.sources[1].tags["deployment"], "right");
    let removed = edit_sources(
        &doc.workspace,
        &edited,
        SourceEdit::RemoveTag { name: "site" },
    )?;
    assert!(removed
        .sources
        .iter()
        .all(|source| !source.tags.contains_key("site")));
    let remaining = edit_sources(
        &doc.workspace,
        &removed,
        SourceEdit::DeleteSource { source: second },
    )?;
    doc.revision.clone_from(&remaining.id);
    let path = temp.path().join("edited.swb");
    project::save(&path, &doc, &remaining)?;
    let (saved, loaded, _saved_workspace) = project::open(&path)?;
    let index = sensor_workbench::records::TableIndex::new(&loaded)?;
    assert_eq!(index.row_count(), 1);
    assert_eq!(loaded.sources[0].key, *first);
    assert!(!index
        .columns()
        .iter()
        .any(|name| name == "site" || name == "campaign"));
    let deployment = index
        .columns()
        .iter()
        .position(|name| name == "deployment")
        .unwrap();
    assert_eq!(
        index.read(&saved.workspace, &loaded, 0..1)?[0].values[deployment],
        "001"
    );

    let empty = edit_sources(
        &doc.workspace,
        &remaining,
        SourceEdit::DeleteSource { source: first },
    )?;
    doc.revision.clone_from(&empty.id);
    project::save(&path, &doc, &empty)?;
    assert_eq!(
        sensor_workbench::records::TableIndex::new(&project::open(&path)?.1)?.row_count(),
        0
    );
    Ok(())
}

#[test]
fn underscore_folder_tags_and_bulk_edits_round_trip() -> anyhow::Result<()> {
    use sensor_workbench::dataset::{edit_sources, SourceEdit};
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    let cache = temp.path().join("cache");
    for relative in ["_/first", "_/second", "site-a/third"] {
        let folder = root.join(relative);
        fs::create_dir_all(&folder)?;
        fs::write(
            folder.join("particles.csv"),
            "timestamp,pm25\n2026-01-05T07:00:00Z,10\n",
        )?;
    }
    let config = Config::load(Path::new("demo/schemas.toml"))?;
    let revision = ingest::scan(&root, &cache, &config)?;
    let mut doc = Document::new(cache, revision.id.clone());
    let targets: Vec<_> = revision
        .sources
        .iter()
        .filter(|source| source.tags["site"].is_empty())
        .map(|source| source.key.as_str())
        .collect();
    assert_eq!(targets.len(), 2);
    assert!(revision
        .sources
        .iter()
        .any(|source| source.tags["site"].is_empty() && source.tags["room"] == "first"));
    let path = temp.path().join("edited.swb");
    project::save(&path, &doc, &revision)?;
    assert_eq!(
        Dataset::open(&path)?.set_variable("site")?,
        BTreeSet::from([Value::Missing, Value::Text("site-a".into())])
    );

    let edited = edit_sources(
        &doc.workspace,
        &revision,
        SourceEdit::SetTags {
            sources: &targets,
            name: "site",
            value: "reassigned",
        },
    )?;
    doc.revision.clone_from(&edited.id);
    project::save(&path, &doc, &edited)?;
    let saved = Dataset::open(&path)?;
    for source in &saved.revision().sources {
        let expected = if targets.contains(&source.key.as_str()) {
            "reassigned"
        } else {
            "site-a"
        };
        assert_eq!(source.tags["site"], expected);
    }
    Ok(())
}

#[test]
fn adding_metadata_and_deleting_selected_sources_round_trip() -> anyhow::Result<()> {
    use sensor_workbench::dataset::{edit_sources, SourceEdit};

    let temp = tempfile::tempdir()?;
    let workspace = temp.path().join("cache");
    let config = Config::load(Path::new("demo/schemas.toml"))?;
    let revision = ingest::scan(Path::new("demo/logs"), &workspace, &config)?;
    assert_eq!(revision.sources.len(), 4);
    assert!(edit_sources(&workspace, &revision, SourceEdit::AddTag { name: "SITE" }).is_err());
    assert!(edit_sources(&workspace, &revision, SourceEdit::AddTag { name: "Rows" }).is_err());

    let added = edit_sources(
        &workspace,
        &revision,
        SourceEdit::AddTag {
            name: "campaign code",
        },
    )?;
    assert!(added
        .sources
        .iter()
        .all(|source| source.tags["campaign code"].is_empty()));
    let keys = [&added.sources[0].key[..], &added.sources[2].key[..]];
    assert!(edit_sources(
        &workspace,
        &added,
        SourceEdit::DeleteSources {
            sources: &[keys[0], "stale source key"],
        }
    )
    .is_err());
    let remaining = edit_sources(
        &workspace,
        &added,
        SourceEdit::DeleteSources { sources: &keys },
    )?;
    let path = temp.path().join("edited.swb");
    let doc = Document::new(workspace, remaining.id.clone());
    project::save(&path, &doc, &remaining)?;
    let saved = Dataset::open(&path)?;
    let kept: Vec<_> = saved
        .revision()
        .sources
        .iter()
        .map(|source| &source.key)
        .collect();
    assert_eq!(kept, [&added.sources[1].key, &added.sources[3].key]);
    assert!(saved
        .field_names()
        .iter()
        .any(|field| field == "campaign code"));
    assert_eq!(
        saved.set_variable("campaign code")?,
        BTreeSet::from([Value::Missing])
    );
    Ok(())
}
