use sensor_workbench::{
    dataset::{edit_sources, SourceEdit},
    ingest, metadata,
    model::*,
};
use std::{fs, path::Path};

fn config(dir: &Path, metadata_columns: &str) -> anyhow::Result<Config> {
    let folder = dir.join("schemas");
    fs::create_dir_all(&folder)?;
    fs::write(
        folder.join("monitor.toml"),
        format!(
            "id = \"monitor\"\nversion = 1\ntimestamp = \"timestamp\"\n{metadata_columns}\n\
             [[fields]]\nname = \"PM2.5\"\nsource = \"pm25\"\nkind = \"number\"\n"
        ),
    )?;
    Config::load(&folder)
}

fn scan(dir: &Path) -> anyhow::Result<(Revision, std::path::PathBuf)> {
    let root = dir.join("logs");
    for site in ["site-a", "site-b"] {
        fs::create_dir_all(root.join(site))?;
        fs::write(
            root.join(site).join("log.csv"),
            "timestamp,pm25\n2026-01-05T00:00:00Z,1\n2026-01-05T00:10:00Z,2\n",
        )?;
    }
    let config = config(dir, "metadata_columns = [\"operator\", \"notes\"]\n")?
        .with_folder_tag_levels("site")?;
    let cache = dir.join("cache");
    Ok((ingest::scan(&root, &cache, &config)?, cache))
}

fn read(path: &Path) -> anyhow::Result<Vec<Vec<String>>> {
    csv::ReaderBuilder::new()
        .has_headers(false)
        .from_path(path)?
        .records()
        .map(|row| Ok(row?.iter().map(str::to_owned).collect()))
        .collect()
}

#[test]
fn schema_metadata_columns_start_empty_and_round_trip_through_csv() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (revision, cache) = scan(temp.path())?;
    assert_eq!(revision.sources.len(), 2);
    for source in &revision.sources {
        assert_eq!(source.tags["operator"], "");
        assert_eq!(source.tags["notes"], "");
    }

    let exported = temp.path().join("metadata.csv");
    assert_eq!(metadata::export(&revision, &exported)?, 2);
    let rows = read(&exported)?;
    assert_eq!(
        rows[0],
        ["identifier", "start", "end", "site", "operator", "notes"]
    );
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[1][0], revision.sources[0].tags[IDENTIFIER]);
    assert_eq!(rows[1][1], "2026-01-05 00:00:00.000");
    assert_eq!(rows[1][2], "2026-01-05 00:10:00.000");
    assert_eq!(rows[1][3..], ["site-a", "", ""]);

    // Nothing differs yet.
    let plan = metadata::plan_import(&revision, &exported)?;
    assert!(plan.assignments.is_empty() && plan.sources == 0);

    // Edit the CSV: fill values, change a folder tag, add an unknown row and column,
    // and alter the read-only start column.
    let first = &revision.sources[0].tags[IDENTIFIER];
    let second = &revision.sources[1].tags[IDENTIFIER];
    let edited = temp.path().join("edited.csv");
    fs::write(
        &edited,
        format!(
            "\u{feff}identifier,start,end,operator,notes,site,bogus\n\
             {first},1999-01-01,,Ann,\"first, \"\"checked\"\"\",site-a,x\n\
             {second},,,,,site-z,x\n\
             00000000-0000-0000-0000-000000000000,,,Bob,,site-a,x\n"
        ),
    )?;
    let plan = metadata::plan_import(&revision, &edited)?;
    assert_eq!(plan.sources, 2);
    assert_eq!(plan.unmatched_rows, 1);
    assert_eq!(plan.new_columns, ["bogus"]);
    assert!(plan.ignored_columns.is_empty());
    // Source 1: operator, notes, bogus. Source 2: site and bogus (blank values match the
    // empty ones). The unmatched row contributes nothing.
    assert_eq!(plan.assignments.len(), 5);

    let assignments: Vec<_> = plan
        .assignments
        .iter()
        .map(|(key, name, value)| (key.as_str(), name.as_str(), value.as_str()))
        .collect();
    let new_columns: Vec<_> = plan.new_columns.iter().map(String::as_str).collect();
    let updated = edit_sources(
        &cache,
        &revision,
        SourceEdit::SetMetadata {
            new_columns: &new_columns,
            assignments: &assignments,
        },
    )?;
    assert_eq!(updated.sources[0].tags["bogus"], "x");
    assert_eq!(updated.sources[1].tags["bogus"], "x");
    assert!(sensor_workbench::metadata::column_names(&updated).contains(&"bogus".to_owned()));
    assert_eq!(updated.sources[0].tags["operator"], "Ann");
    assert_eq!(updated.sources[0].tags["notes"], "first, \"checked\"");
    assert_eq!(updated.sources[0].tags["site"], "site-a");
    assert_eq!(updated.sources[1].tags["site"], "site-z");
    assert_eq!(updated.sources[1].tags["operator"], "");
    assert_eq!(updated.sources[0].tags[IDENTIFIER], *first);
    assert_ne!(updated.id, revision.id);

    // Exporting the result and importing it back changes nothing.
    metadata::export(&updated, &exported)?;
    assert!(metadata::plan_import(&updated, &exported)?
        .assignments
        .is_empty());
    Ok(())
}

#[test]
fn metadata_import_rejects_unusable_csv_files() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (revision, _) = scan(temp.path())?;
    let id = &revision.sources[0].tags[IDENTIFIER];
    let path = temp.path().join("bad.csv");
    let error = |body: String| -> anyhow::Result<String> {
        fs::write(&path, body)?;
        Ok(format!(
            "{:#}",
            metadata::plan_import(&revision, &path).unwrap_err()
        ))
    };
    assert!(error("operator\nAnn\n".into())?.contains("identifier"));
    assert!(error(format!("identifier,operator\n{id},A\n{id},B\n"))?.contains("more than once"));
    assert!(error("identifier,operator\n,A\n".into())?.contains("no identifier"));
    assert!(error(format!("identifier,operator,operator\n{id},A,B\n"))?.contains("repeats"));
    assert!(metadata::plan_import(&revision, &temp.path().join("missing.csv")).is_err());
    // A value for a source never listed in the schema's columns is still a plain tag edit.
    let assignments = [(revision.sources[0].key.as_str(), "identifier", "x")];
    assert!(edit_sources(
        &temp.path().join("cache"),
        &revision,
        SourceEdit::SetMetadata {
            new_columns: &[],
            assignments: &assignments
        }
    )
    .is_err());
    Ok(())
}

#[test]
fn metadata_import_creates_new_columns_atomically() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (revision, cache) = scan(temp.path())?;
    let id = &revision.sources[0].tags[IDENTIFIER];
    let path = temp.path().join("new.csv");

    // A new column with only blank values is still created; reserved names are ignored.
    fs::write(&path, format!("identifier,batch,length\n{id},,5\n"))?;
    let plan = metadata::plan_import(&revision, &path)?;
    assert_eq!(plan.new_columns, ["batch"]);
    assert_eq!(plan.ignored_columns, ["length"]);
    assert!(plan.assignments.is_empty());
    let updated = edit_sources(
        &cache,
        &revision,
        SourceEdit::SetMetadata {
            new_columns: &["batch"],
            assignments: &[],
        },
    )?;
    assert!(updated
        .sources
        .iter()
        .all(|source| source.tags["batch"].is_empty()));
    let exported = temp.path().join("out.csv");
    metadata::export(&updated, &exported)?;
    assert!(read(&exported)?[0].contains(&"batch".to_owned()));

    // A name that clashes case-insensitively with an existing column fails the whole edit.
    let error = edit_sources(
        &cache,
        &revision,
        SourceEdit::SetMetadata {
            new_columns: &["Operator"],
            assignments: &[],
        },
    )
    .unwrap_err();
    assert!(format!("{error:#}").contains("already exists"));
    assert!(!revision.sources[0].tags.contains_key("Operator"));
    Ok(())
}

#[test]
fn schema_metadata_columns_are_validated() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let fails = |columns: &str| config(temp.path(), columns).is_err();
    assert!(!fails("metadata_columns = [\"operator\"]\n"));
    assert!(!fails("metadata_columns = []\n"));
    assert!(fails("metadata_columns = [\"start\"]\n"));
    assert!(fails("metadata_columns = [\"Identifier\"]\n"));
    assert!(fails("metadata_columns = [\"a\", \"A\"]\n"));
    assert!(fails("metadata_columns = [\" padded\"]\n"));
    assert!(fails("metadata_columns = [\"\"]\n"));
    // A folder tag level cannot share a name with a schema metadata column.
    let config = config(temp.path(), "metadata_columns = [\"site\"]\n")?;
    assert!(config.with_folder_tag_levels("Site").is_err());
    // Nor can a scan-wide tag.
    let dir = tempfile::tempdir()?;
    fs::create_dir_all(dir.path().join("logs"))?;
    fs::write(
        dir.path().join("logs/a.csv"),
        "timestamp,pm25\n2026-01-05,1\n",
    )?;
    let config = self::config(dir.path(), "metadata_columns = [\"operator\"]\n")?;
    let metadata = [("Operator".to_owned(), "x".to_owned())];
    let result = ingest::scan_with_metadata(
        &dir.path().join("logs"),
        &dir.path().join("cache"),
        &config,
        &metadata,
        &ingest::ScanCancellation::default(),
        |_| {},
    );
    assert!(format!("{:#}", result.unwrap_err()).contains("metadata column"));
    Ok(())
}

#[test]
fn typed_schema_and_header_metadata_feed_tables_and_survive_saved_edits() -> anyhow::Result<()> {
    use sensor_workbench::{
        dataset::{Condition, FieldKind, Value},
        project,
        query::ViewIndex,
        records::TableIndex,
        table_view::{OwnedFilter, TableEdit, TableHistory, TableLayout},
    };

    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    let cache = temp.path().join("cache");
    fs::create_dir(&root)?;
    fs::write(
        root.join("a.csv"),
        "Flow,1.25,(mL/min)\nBatch,0012\nLegacy,003\ntimestamp,pm25\n2026-01-05T00:00:00Z,10\n",
    )?;
    fs::write(
        root.join("b.csv"),
        "Flow,invalid\nBatch,0013\nLegacy,004\ntimestamp,pm25\n2026-01-05T00:00:00Z,20\n",
    )?;
    let cfg = config(
        temp.path(),
        r#"
metadata_columns = ["operator", ["mass", "number", "g"], ["age", "number"]]
csv = { header_row = 4, header_metadata = { prefix = "hdr_", columns = [["Flow", "number", "L/min"], ["Batch", "text"], ["Absent", "number", "kPa"]] } }
"#,
    )?;
    let revision = ingest::scan(&root, &cache, &cfg)?;
    assert_eq!(revision.sources.len(), 2);
    let catalog = DatasetColumns::new(&revision);
    let field = |name| {
        catalog
            .schema
            .fields
            .iter()
            .find(|field| field.name == name)
            .unwrap()
    };
    assert_eq!(field("mass").kind, Kind::Number);
    assert_eq!(field("mass").unit, "g");
    assert_eq!(field("age").kind, Kind::Number);
    assert_eq!(field("operator").kind, Kind::Text);
    assert_eq!(field("hdr_Flow").kind, Kind::Number);
    assert_eq!(field("hdr_Flow").unit, "L/min");
    assert_eq!(field("hdr_Absent").unit, "kPa");
    assert_eq!(field("hdr_Legacy").kind, Kind::Text);
    assert_eq!(revision.sources[0].tags["mass"], "");
    assert_eq!(revision.sources[0].tags["hdr_Absent"], "");

    let csv = temp.path().join("metadata.csv");
    let identifier = &revision.sources[0].tags[IDENTIFIER];
    fs::write(
        &csv,
        format!("identifier,mass,operator\n{identifier},2.5,001\n"),
    )?;
    let plan = metadata::plan_import(&revision, &csv)?;
    let assignments: Vec<_> = plan
        .assignments
        .iter()
        .map(|(key, name, value)| (key.as_str(), name.as_str(), value.as_str()))
        .collect();
    let edited = edit_sources(
        &cache,
        &revision,
        SourceEdit::SetMetadata {
            new_columns: &[],
            assignments: &assignments,
        },
    )?;
    let renamed = edit_sources(
        &cache,
        &edited,
        SourceEdit::RenameTag {
            name: "hdr_Flow",
            replacement: "airflow",
        },
    )?;
    let doc = Document::new(cache.canonicalize()?, renamed.id.clone());
    let saved = temp.path().join("metadata.swb");
    project::save(&saved, &doc, &renamed)?;
    let (doc, revision, _workspace) = project::open(&saved)?;

    let raw = TableIndex::new(&revision)?;
    let position = raw
        .columns()
        .iter()
        .position(|name| name == "airflow")
        .unwrap();
    assert!(raw.column_kinds()[position] == FieldKind::Number);
    let rows = raw.read_columns(&doc.workspace, &revision, 0..2, position..position + 1)?;
    assert_eq!(rows[0].values, ["1.25"]);
    assert_eq!(rows[1].values, [""]);
    assert_eq!(revision.sources[0].tag_info["airflow"], "L/min");
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(TableEdit::Columns {
        fields: Some(
            ["airflow", "mass", "hdr_Batch", "hdr_Legacy", "operator"]
                .map(str::to_owned)
                .to_vec(),
        ),
    })?;
    history.push(TableEdit::AddFilter {
        filter: OwnedFilter {
            field: "airflow".into(),
            condition: Condition::Gt(Value::Number(1.0)),
        },
    })?;
    let table = ViewIndex::new(&doc.workspace, &revision, &history.settings()?)?;
    assert_eq!(table.row_count(), 1);
    assert_eq!(
        table.read(&doc.workspace, &revision, 0..2)?,
        vec![vec![
            Value::Number(1.25),
            Value::Number(2.5),
            Value::Text("0012".into()),
            Value::Text("003".into()),
            Value::Text("001".into())
        ]]
    );
    Ok(())
}
