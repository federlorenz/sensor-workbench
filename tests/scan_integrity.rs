//! Appending a scan to a dataset: files already in it are skipped wherever
//! they are, changed files are imported and flagged.
use sensor_workbench::{dataset::append_scan, ingest, model::*};
use std::{fs, path::Path};

const KITCHEN: &str = "timestamp,pm25\n2026-01-05T09:00:00Z,10\n";
const BEDROOM: &str = "timestamp,pm25\n2026-01-06T08:00:00Z,30\n";

fn scan(root: &Path, cache: &Path) -> anyhow::Result<Revision> {
    let config = Config::load(Path::new("demo/schemas.toml"))?;
    ingest::scan(root, cache, &config)
}

fn write(root: &Path, path: &str, body: &str) -> anyhow::Result<()> {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(path, body)?;
    Ok(())
}

fn append(
    workspace: &Path,
    current: &Revision,
    cache: &Path,
    scan: &Revision,
    import_again: bool,
) -> anyhow::Result<Revision> {
    append_scan(
        workspace,
        current,
        &cache.canonicalize()?,
        scan,
        import_again,
        &ingest::ScanCancellation::default(),
    )
}

#[test]
fn files_already_in_the_dataset_are_skipped_wherever_they_are() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let first_root = temp.path().join("first");
    write(&first_root, "home/kitchen/monitor.csv", KITCHEN)?;
    write(&first_root, "home/bedroom/monitor.csv", BEDROOM)?;
    let workspace = temp.path().join("workspace");
    let first = scan(&first_root, &workspace)?;
    assert!(first
        .sources
        .iter()
        .all(|source| source.content_hash.is_some()));

    // The kitchen file again, renamed and moved, and a new file.
    let second_root = temp.path().join("second");
    write(&second_root, "flat/hall/copy.csv", KITCHEN)?;
    write(
        &second_root,
        "flat/hall/new.csv",
        "timestamp,pm25\n2026-01-07T08:00:00Z,5\n",
    )?;
    let cache = temp.path().join("second-cache");
    let second = scan(&second_root, &cache)?;
    assert_eq!(second.sources.len(), 2);
    let appended = append(&workspace, &first, &cache, &second, false)?;
    let paths: Vec<_> = appended.sources.iter().map(|s| s.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "home/bedroom/monitor.csv",
            "home/kitchen/monitor.csv",
            "flat/hall/new.csv"
        ]
    );
    let skipped = appended
        .issues
        .iter()
        .find(|issue| issue.path == "flat/hall/copy.csv")
        .expect("the skipped copy is listed");
    assert!(
        skipped
            .detail
            .contains("Already in the dataset as home/kitchen/monitor.csv, so it was skipped"),
        "{}",
        skipped.detail
    );
    assert!(skipped
        .detail
        .contains("Import files already in the dataset again"));

    // Asked to, it imports them again.
    let again = append(&workspace, &first, &cache, &second, true)?;
    assert_eq!(again.sources.len(), 4);
    assert!(again
        .issues
        .iter()
        .all(|issue| !issue.detail.contains("skipped")));
    Ok(())
}

#[test]
fn a_file_that_changed_since_it_was_imported_is_imported_and_flagged() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    write(&root, "home/kitchen/monitor.csv", KITCHEN)?;
    write(&root, "home/bedroom/monitor.csv", BEDROOM)?;
    let workspace = temp.path().join("workspace");
    let first = scan(&root, &workspace)?;
    write(
        &root,
        "home/kitchen/monitor.csv",
        &format!("{KITCHEN}2026-01-05T09:30:00Z,20\n"),
    )?;
    let cache = temp.path().join("later");
    let later = scan(&root, &cache)?;
    let appended = append(&workspace, &first, &cache, &later, false)?;
    // The bedroom file is unchanged and skipped; the kitchen one is added.
    assert_eq!(appended.sources.len(), 3);
    let changed: Vec<_> = appended
        .issues
        .iter()
        .filter(|issue| issue.detail.contains("changed since it was imported"))
        .collect();
    assert_eq!(changed.len(), 1, "{:?}", appended.issues);
    assert_eq!(changed[0].path, "home/kitchen/monitor.csv");
    assert!(changed[0]
        .detail
        .contains("the earlier version is still in the dataset"));
    assert!(appended
        .issues
        .iter()
        .any(|issue| issue.path == "home/bedroom/monitor.csv"
            && issue.detail.contains("Already in the dataset")));
    Ok(())
}

#[test]
fn datasets_from_before_content_hashes_fall_back_to_the_source_key() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    write(&root, "home/kitchen/monitor.csv", KITCHEN)?;
    let workspace = temp.path().join("workspace");
    let mut first = scan(&root, &workspace)?;
    for source in &mut first.sources {
        source.content_hash = None;
        source.imported_from = None;
    }
    let cache = temp.path().join("again");
    let again = scan(&root, &cache)?;
    let appended = append(&workspace, &first, &cache, &again, false)?;
    assert_eq!(appended.sources.len(), 1);
    assert!(appended.issues[0].detail.contains("Already in the dataset"));
    Ok(())
}

/// A folder of concatenated files is one source; the same files elsewhere
/// are the same source, and the readings the clock skipped in each file add up.
#[test]
fn concatenated_folders_are_recognised_by_their_files_contents() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let schemas = temp.path().join("schemas.toml");
    fs::write(
        &schemas,
        "tag_levels = [\"site\"]\n\
         [[schemas]]\nid = \"logger\"\nversion = 1\ntimestamp = \"timestamp\"\n\
         time_zone = \"Europe/London\"\n[schemas.csv]\nconcatenate_by_folder = true\n\
         [[schemas.fields]]\nname = \"PM2.5\"\nsource = \"pm25\"\nkind = \"number\"\n",
    )?;
    let config = Config::load(&schemas)?;
    let day1 = "timestamp,pm25\n2026-03-29T00:30:00,1\n2026-03-29T01:15:00,2\n";
    let day2 =
        "timestamp,pm25\n2026-03-29T01:30:00,3\n2026-03-29T01:45:00,4\n2026-03-29T02:30:00,5\n";
    let first_root = temp.path().join("first");
    write(&first_root, "site-a/day1.csv", day1)?;
    write(&first_root, "site-a/day2.csv", day2)?;
    let workspace = temp.path().join("workspace");
    let first = ingest::scan(&first_root, &workspace, &config)?;
    assert_eq!(first.sources.len(), 1);
    let skipped = first.sources[0].skipped_times.as_ref().unwrap();
    assert_eq!(skipped.rows, 3);

    let second_root = temp.path().join("second");
    write(&second_root, "site-b/monday.csv", day1)?;
    write(&second_root, "site-b/tuesday.csv", day2)?;
    let cache = temp.path().join("cache");
    let second = ingest::scan(&second_root, &cache, &config)?;
    let appended = append(&workspace, &first, &cache, &second, false)?;
    assert_eq!(appended.sources.len(), 1);
    assert!(appended
        .issues
        .iter()
        .any(|issue| issue.path == "site-b" && issue.detail.contains("Already in the dataset")));
    Ok(())
}
