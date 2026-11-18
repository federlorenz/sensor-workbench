use sensor_workbench::{
    dataset::{edit_sources, SourceEdit},
    ingest,
    model::*,
};
use std::{fs, path::Path};

const LOG: &str = "PARAMETER,VALUE,UNITS/NOTES\n\
\n\
Serial,00172,(serial id)\n\
Notes,\"a, b\",(has comma)\n\
\n\
SECTION HEADING\n\
Runtime, 24.00 ,(Hr)\n\
Empty,NA,(not set)\n\
Flag,1,(0=no 1=yes) (see manual)\n\
timestamp,pm25\n\
2026-01-05T00:00:00Z,1\n\
2026-01-05T00:00:30Z,2\n";

fn config(dir: &Path, csv_options: &str, header: &str) -> anyhow::Result<Config> {
    let folder = dir.join("schemas");
    fs::create_dir_all(&folder)?;
    fs::write(
        folder.join("monitor.toml"),
        format!(
            "id = \"monitor\"\nversion = 1\ntimestamp = \"timestamp\"\nmissing = [\"NA\"]\n\
             [csv]\nheader_row = 10\ndata_row = 11\n{csv_options}\n{header}\n\
             [[fields]]\nname = \"PM2.5\"\nsource = \"pm25\"\nkind = \"number\"\n"
        ),
    )?;
    Config::load(&folder)
}

fn logs(dir: &Path) -> anyhow::Result<std::path::PathBuf> {
    let root = dir.join("logs");
    fs::create_dir_all(root.join("site-a"))?;
    fs::write(root.join("site-a/log.csv"), LOG)?;
    Ok(root)
}

#[test]
fn header_rows_become_tags_with_unit_info() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = logs(temp.path())?;
    let config = config(temp.path(), "", "[csv.header_metadata]\nfirst_row = 2\n")?
        .with_folder_tag_levels("site")?;
    let cache = temp.path().join("cache");
    let revision = ingest::scan(&root, &cache, &config)?;
    assert!(revision.issues.is_empty(), "{:?}", revision.issues);
    let source = &revision.sources[0];
    assert_eq!(source.tags["site"], "site-a");
    assert_eq!(source.tags["Serial"], "00172");
    assert_eq!(source.tags["Notes"], "a, b");
    assert_eq!(source.tags["Runtime"], "24.00");
    assert_eq!(source.tags["Empty"], "");
    assert_eq!(source.tags["Flag"], "1");
    assert!(!source.tags.contains_key("PARAMETER"));
    assert!(!source.tags.contains_key("SECTION HEADING"));
    assert_eq!(
        source.header_tags,
        ["Serial", "Notes", "Runtime", "Empty", "Flag"]
    );
    assert_eq!(source.tag_info["Serial"], "serial id");
    assert_eq!(source.tag_info["Runtime"], "Hr");
    assert_eq!(source.tag_info["Flag"], "(0=no 1=yes) (see manual)");
    // The measurements still import from below the header.
    assert_eq!(
        source.shards.iter().map(|shard| shard.rows).sum::<usize>(),
        2
    );

    // The info becomes the dataset column's unit text.
    let columns = DatasetColumns::new(&revision);
    let unit = |name: &str| {
        columns
            .schema
            .fields
            .iter()
            .find(|field| field.name == name)
            .map(|field| field.unit.clone())
    };
    assert_eq!(unit("Serial").as_deref(), Some("serial id"));
    assert_eq!(unit("site").as_deref(), Some(""));

    // Rescanning with the same cache is stable.
    assert_eq!(ingest::scan(&root, &cache, &config)?.id, revision.id);
    Ok(())
}

#[test]
fn prefix_include_and_exclude_choose_the_captured_rows() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = logs(temp.path())?;
    let cache = temp.path().join("cache");
    let tags = |header: &str| -> anyhow::Result<Vec<String>> {
        let config = config(temp.path(), "", header)?;
        let revision = ingest::scan(&root, &cache, &config)?;
        assert!(revision.issues.is_empty(), "{:?}", revision.issues);
        Ok(revision.sources[0]
            .tags
            .keys()
            .filter(|name| !matches!(name.as_str(), IDENTIFIER | SENSOR))
            .cloned()
            .collect())
    };
    assert_eq!(
        tags("[csv.header_metadata]\ninclude = [\"Serial\", \"Flag\", \"Missing\"]\nprefix = \"hdr_\"\n")?,
        ["hdr_Flag", "hdr_Serial"]
    );
    // Without first_row, row 1 ("PARAMETER,VALUE") is captured too.
    assert!(
        tags("[csv.header_metadata]\nexclude = [\"Notes\", \"Runtime\", \"Empty\"]\n")?
            .contains(&"PARAMETER".to_owned())
    );
    assert_eq!(
        tags(
            "[csv.header_metadata]\nfirst_row = 3\nexclude = [\"Notes\", \"Runtime\", \"Empty\"]\n"
        )?,
        ["Flag", "Serial"]
    );
    // A schema without header_metadata captures nothing.
    assert!(tags("")?.is_empty());
    Ok(())
}

#[test]
fn clashing_header_names_fail_the_file_and_are_reported() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = logs(temp.path())?;
    let config = config(temp.path(), "", "[csv.header_metadata]\nfirst_row = 2\n")?;
    // A folder tag named like a header row.
    let clashing = config.clone().with_folder_tag_levels("serial")?;
    let revision = ingest::scan(&root, &temp.path().join("c1"), &clashing)?;
    assert!(revision.sources.is_empty());
    assert!(revision.issues[0]
        .detail
        .contains("duplicates a folder tag"));
    // A scan-wide tag named like a header row.
    let error = ingest::scan_with_metadata(
        &root,
        &temp.path().join("c2"),
        &config,
        &[("Serial".into(), "x".into())],
        &ingest::ScanCancellation::default(),
        |_| {},
    )
    .unwrap_err();
    assert!(format!("{error:#}").contains("duplicates header metadata"));
    // A reserved name and a repeated name.
    fs::write(root.join("site-a/log.csv"), LOG.replace("Serial,", "end,"))?;
    let revision = ingest::scan(&root, &temp.path().join("c3"), &config)?;
    assert!(revision.issues[0].detail.contains("reserved name"));
    fs::write(root.join("site-a/log.csv"), LOG.replace("Flag,", "Serial,"))?;
    let revision = ingest::scan(&root, &temp.path().join("c4"), &config)?;
    assert!(revision.issues[0].detail.contains("more than once"));
    Ok(())
}

#[test]
fn header_metadata_settings_are_validated() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let fails = |csv: &str, header: &str| config(temp.path(), csv, header).is_err();
    assert!(!fails(
        "",
        "[csv.header_metadata]\nfirst_row = 2\nlast_row = 9\n"
    ));
    assert!(fails("", "[csv.header_metadata]\nfirst_row = 0\n"));
    assert!(fails("", "[csv.header_metadata]\nfirst_row = 10\n"));
    assert!(fails("", "[csv.header_metadata]\nlast_row = 10\n"));
    assert!(fails(
        "",
        "[csv.header_metadata]\nfirst_row = 5\nlast_row = 4\n"
    ));
    assert!(fails(
        "",
        "[csv.header_metadata]\ninclude = [\" Serial\"]\n"
    ));
    assert!(fails("", "[csv.header_metadata]\nexclude = [\"\"]\n"));
    assert!(fails("", "[csv.header_metadata]\nunknown = 1\n"));
    assert!(fails(
        "concatenate_by_folder = true\n",
        "[csv.header_metadata]\nfirst_row = 2\n"
    ));
    Ok(())
}

#[test]
fn tags_are_ordered_scan_then_header_then_schema_then_other() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = logs(temp.path())?;
    let folder = temp.path().join("schemas");
    fs::create_dir_all(&folder)?;
    fs::write(
        folder.join("monitor.toml"),
        "id = \"monitor\"\nversion = 1\ntimestamp = \"timestamp\"\n\
         metadata_columns = [\"operator\", \"notes\"]\n\
         [csv]\nheader_row = 10\ndata_row = 11\n\
         [csv.header_metadata]\nfirst_row = 3\nexclude = [\"Notes\"]\n\
         [[fields]]\nname = \"PM2.5\"\nsource = \"pm25\"\nkind = \"number\"\n",
    )?;
    let config = Config::load(&folder)?.with_folder_tag_levels("site")?;
    let cache = temp.path().join("cache");
    let revision = ingest::scan_with_metadata(
        &root,
        &cache,
        &config,
        &[
            ("batch".into(), "b1".into()),
            ("campaign".into(), "c1".into()),
        ],
        &ingest::ScanCancellation::default(),
        |_| {},
    )?;
    let expected = [
        "site", "batch", "campaign", "Serial", "Runtime", "Empty", "Flag", "operator", "notes",
    ];
    assert_eq!(revision.ordered_tags(), expected);
    let source = &revision.sources[0];
    assert_eq!(source.scan_tags, ["site", "batch", "campaign"]);
    assert_eq!(source.header_tags, ["Serial", "Runtime", "Empty", "Flag"]);

    // Columns added later come last; renaming keeps a column in its group.
    let added = edit_sources(&cache, &revision, SourceEdit::AddTag { name: "extra" })?;
    let renamed = edit_sources(
        &cache,
        &added,
        SourceEdit::RenameTag {
            name: "Serial",
            replacement: "Unit serial",
        },
    )?;
    assert_eq!(
        renamed.ordered_tags(),
        [
            "site",
            "batch",
            "campaign",
            "Unit serial",
            "Runtime",
            "Empty",
            "Flag",
            "operator",
            "notes",
            "extra"
        ]
    );
    let removed = edit_sources(&cache, &renamed, SourceEdit::RemoveTag { name: "batch" })?;
    assert_eq!(removed.sources[0].scan_tags, ["site", "campaign"]);
    Ok(())
}
