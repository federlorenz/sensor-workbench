//! Number and datetime metadata columns: one type per column across the
//! dataset, checked on entry, and values that can't be read kept as written
//! and listed.
use sensor_workbench::{
    dataset::{append_scan, edit_sources, Dataset, SourceEdit},
    ingest,
    model::*,
};
use std::{fs, path::Path};

#[test]
fn number_metadata_is_written_with_a_dot_and_nothing_else() {
    for (text, number) in [
        ("12.5", 12.5),
        (" 12 ", 12.0),
        ("-3", -3.0),
        ("1.2e3", 1200.0),
    ] {
        assert_eq!(parse_metadata_number(text).unwrap(), number, "{text}");
    }
    let comma = parse_metadata_number("12,5").unwrap_err().to_string();
    assert!(comma.contains("isn't a number"), "{comma}");
    assert!(comma.contains("Use a dot for decimals"), "{comma}");
    for invalid in ["12 kg", "abc", "NaN", "inf", "1,000"] {
        assert!(parse_metadata_number(invalid).is_err(), "{invalid}");
    }
}

const LOG: &str = "PARAMETER,VALUE\n\
Runtime,\"24,5\"\n\
Calibrated,05/01/2026\n\
Serial,00172\n\
timestamp,pm25\n\
2026-01-05T00:00:00Z,1\n\
2026-01-05T00:00:30Z,2\n";

fn header_scan(dir: &Path) -> anyhow::Result<(std::path::PathBuf, Revision)> {
    let folder = dir.join("schemas");
    fs::create_dir_all(&folder)?;
    fs::write(
        folder.join("monitor.toml"),
        "id = \"monitor\"\nversion = 1\ntimestamp = \"timestamp\"\n\
         [csv]\nheader_row = 5\ndata_row = 6\n\
         [csv.header_metadata]\nfirst_row = 2\n\
         columns = [[\"Runtime\", \"number\"], [\"Calibrated\", \"datetime\"]]\n\
         [[fields]]\nname = \"PM2.5\"\nsource = \"pm25\"\nkind = \"number\"\n",
    )?;
    let config = Config::load(&folder)?.with_folder_tag_levels("site")?;
    let root = dir.join("logs");
    fs::create_dir_all(root.join("site-a"))?;
    fs::write(root.join("site-a/log.csv"), LOG)?;
    let cache = dir.join("cache");
    let revision = ingest::scan(&root, &cache, &config)?;
    Ok((cache, revision))
}

#[test]
fn typed_header_values_that_cant_be_read_are_kept_and_listed() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (cache, revision) = header_scan(temp.path())?;
    let source = &revision.sources[0];
    // Kept as written.
    assert_eq!(source.tags["Runtime"], "24,5");
    assert_eq!(source.tags["Calibrated"], "05/01/2026");
    assert_eq!(source.tags["Serial"], "00172");
    // Listed under Needs attention, with the file and the column.
    assert_eq!(revision.issues.len(), 2, "{:?}", revision.issues);
    let runtime = &revision
        .issues
        .iter()
        .find(|i| i.detail.contains("Runtime"))
        .unwrap();
    assert!(runtime.path.ends_with("log.csv"), "{}", runtime.path);
    assert!(runtime.detail.contains("(number)"), "{}", runtime.detail);
    assert!(
        runtime.detail.contains("\"24,5\" isn't a number"),
        "{}",
        runtime.detail
    );
    assert!(
        runtime.detail.contains("kept as written"),
        "{}",
        runtime.detail
    );
    assert!(revision
        .issues
        .iter()
        .any(|issue| issue.detail.contains("Calibrated")
            && issue.detail.contains("is not a datetime")));
    let unreadable = revision.unreadable_metadata();
    assert_eq!(
        unreadable
            .iter()
            .map(|item| (item.column.as_str(), item.value.as_str()))
            .collect::<Vec<_>>(),
        [("Calibrated", "05/01/2026"), ("Runtime", "24,5")]
    );
    assert_eq!(revision.metadata_kinds()["Runtime"], Kind::Number);

    // Every way of entering values is checked: a cell, visible cells, mapping
    // and a metadata import.
    let key = source.key.clone();
    let refused =
        |edit: SourceEdit| format!("{:#}", edit_sources(&cache, &revision, edit).unwrap_err());
    let cell = refused(SourceEdit::SetTag {
        source: &key,
        name: "Runtime",
        value: "12,5",
    });
    assert!(cell.contains("Column \"Runtime\""), "{cell}");
    assert!(cell.contains("Use a dot for decimals"), "{cell}");
    let sources = [key.as_str()];
    refused(SourceEdit::SetTags {
        sources: &sources,
        name: "Runtime",
        value: "lots",
    });
    refused(SourceEdit::MapTag {
        name: "Runtime",
        assignments: &[(&key, "lots")],
    });
    refused(SourceEdit::SetMetadata {
        new_columns: &[],
        assignments: &[(&key, "Calibrated", "next week")],
    });
    // Text columns take anything; blank clears.
    edit_sources(
        &cache,
        &revision,
        SourceEdit::SetTag {
            source: &key,
            name: "Serial",
            value: "12,5",
        },
    )?;
    let revision = edit_sources(
        &cache,
        &revision,
        SourceEdit::SetTag {
            source: &key,
            name: "Runtime",
            value: "24.5",
        },
    )?;
    let revision = edit_sources(
        &cache,
        &revision,
        SourceEdit::SetTag {
            source: &key,
            name: "Calibrated",
            value: "",
        },
    )?;
    assert!(revision.unreadable_metadata().is_empty());
    Ok(())
}

fn scan(
    dir: &Path,
    name: &str,
    metadata: &[(String, String)],
) -> anyhow::Result<(std::path::PathBuf, Revision)> {
    let root = dir.join(name);
    fs::create_dir_all(root.join("home/kitchen"))?;
    fs::write(
        root.join("home/kitchen/monitor.csv"),
        format!("timestamp,pm25\n2026-01-05T09:00:00Z,{}\n", name.len()),
    )?;
    let cache = dir.join(format!("{name}-cache"));
    let config = Config::load(Path::new("demo/schemas.toml"))?;
    let revision = ingest::scan_with_metadata(
        &root,
        &cache,
        &config,
        metadata,
        &ingest::ScanCancellation::default(),
        |_| {},
    )?;
    Ok((cache, revision))
}

#[test]
fn appended_sources_take_the_datasets_column_types() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (workspace, first) = scan(temp.path(), "first", &[])?;
    let first = edit_sources(
        &workspace,
        &first,
        SourceEdit::AddTypedTag {
            name: "weight",
            kind: Kind::Number,
        },
    )?;
    let key = first.sources[0].key.clone();
    let first = edit_sources(
        &workspace,
        &first,
        SourceEdit::SetTag {
            source: &key,
            name: "weight",
            value: "12.5",
        },
    )?;
    // The second batch has weight as plain scan metadata.
    let (cache, second) = scan(
        temp.path(),
        "second",
        &[
            ("weight".into(), "heavy".into()),
            ("note".into(), "ok".into()),
        ],
    )?;
    assert!(second.sources[0].tag_types.is_empty());
    let cancellation = ingest::ScanCancellation::default();
    let appended = append_scan(&workspace, &first, &cache, &second, false, &cancellation)?;
    let added = &appended.sources[1];
    assert_eq!(added.tags["weight"], "heavy");
    assert_eq!(added.tag_types["weight"].kind, Kind::Number);
    assert!(!added.tag_types.contains_key("note"));
    let issues: Vec<_> = appended
        .issues
        .iter()
        .filter(|issue| issue.detail.contains("weight"))
        .collect();
    assert_eq!(issues.len(), 1, "{:?}", appended.issues);
    assert!(issues[0].detail.contains("\"heavy\" isn't a number"));
    assert_eq!(appended.unreadable_metadata().len(), 1);
    // Its cells are checked like the rest of the column.
    let added_key = added.key.clone();
    let error = edit_sources(
        &workspace,
        &appended,
        SourceEdit::SetTag {
            source: &added_key,
            name: "weight",
            value: "12,5",
        },
    )
    .unwrap_err();
    assert!(format!("{error:#}").contains("isn't a number"));
    Ok(())
}

/// Merging datasets treats column types as appending a scan does.
#[test]
fn merged_datasets_share_column_types() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let open =
        |name: &str, metadata: &[(String, String)], typed: bool| -> anyhow::Result<Dataset> {
            let (cache, mut revision) = scan(temp.path(), name, metadata)?;
            if typed {
                revision = edit_sources(
                    &cache,
                    &revision,
                    SourceEdit::AddTypedTag {
                        name: "weight",
                        kind: Kind::Number,
                    },
                )?;
                let key = revision.sources[0].key.clone();
                revision = edit_sources(
                    &cache,
                    &revision,
                    SourceEdit::SetTag {
                        source: &key,
                        name: "weight",
                        value: "12",
                    },
                )?;
            }
            let path = temp.path().join(format!("{name}.swb"));
            sensor_workbench::project::save(
                &path,
                &Document::new(cache.canonicalize()?, revision.id.clone()),
                &revision,
            )?;
            Dataset::open(&path)
        };
    let typed = open("typed", &[], true)?;
    let plain = open("plain", &[("weight".into(), "heavy".into())], false)?;
    for merged in [typed.append(&plain)?, plain.append(&typed)?] {
        let revision = merged.revision();
        assert!(revision
            .sources
            .iter()
            .all(|source| source.tag_types["weight"].kind == Kind::Number));
        assert_eq!(revision.issues.len(), 1, "{:?}", revision.issues);
        assert!(revision.issues[0]
            .detail
            .contains("\"heavy\" isn't a number"));
        assert_eq!(revision.unreadable_metadata().len(), 1);
    }
    Ok(())
}
