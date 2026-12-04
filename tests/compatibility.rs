//! Datasets saved by earlier releases still open, with their saved views
//! and combined figures, so a change to the file format or to the settings
//! a view keeps cannot leave people's files behind unnoticed.
//!
//! Each fixture is the built-in demo dataset, with its saved table, plot and
//! figure views, as one release saved it. When a release changes the
//! format, keep the old fixtures and add one for the new release with
//! `cargo test --test compatibility -- --ignored`.
use anyhow::Result;
use sensor_workbench::{demo, line_plot::prepare_plot, project, query::ViewIndex};
use std::path::{Path, PathBuf};

/// The release whose dataset `write_fixture` writes.
const CURRENT: &str = "0.1.4";

fn fixture(release: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(format!("demo-{release}.swb"))
}

#[test]
#[ignore = "writes the fixture for the current release"]
fn write_fixture() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (document, revision) = demo::open(temp.path())?;
    let path = fixture(CURRENT);
    std::fs::create_dir_all(path.parent().unwrap())?;
    project::save(&path, &document, &revision)?;
    Ok(())
}

#[test]
fn datasets_from_earlier_releases_open_with_their_views() -> Result<()> {
    let mut checked = 0;
    for entry in std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures"))? {
        let path = entry?.path();
        if path.extension().is_none_or(|extension| extension != "swb") {
            continue;
        }
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        // A copy, as opening may keep working files beside the dataset.
        let temp = tempfile::tempdir()?;
        let copy = temp.path().join(&name);
        std::fs::copy(&path, &copy)?;
        project::verify(&copy).map_err(|error| error.context(name.clone()))?;
        let (mut document, revision, _workspace) = project::open(&copy)?;
        let sites: Vec<_> = revision
            .sources
            .iter()
            .map(|source| (source.schema.id.as_str(), source.tags["site"].as_str()))
            .collect();
        assert_eq!(
            sites,
            [
                ("particle-monitor", "site-a"),
                ("climate-monitor", "site-a"),
                ("particle-monitor", "site-b"),
            ],
            "{name}"
        );
        // Its summary on Sources reads it as the current demo's.
        let summary = sensor_workbench::summary::DatasetSummary::new(&revision);
        assert_eq!(
            (summary.readings, summary.measurements.len()),
            (960, 5),
            "{name}"
        );
        let disk = sensor_workbench::summary::DiskUsage::of(&document.workspace, &revision)?;
        assert_eq!(disk.files, 3, "{name}");
        let views: Vec<String> = document.saved_view_names().map(String::from).collect();
        assert!(views.len() >= 8, "{name}: {views:?}");
        let (mut tables, mut plots, mut figures) = (0, 0, 0);
        for view in &views {
            let id = document.load_view(view)?;
            if let Some(figure) = document.figure_history(id) {
                assert!(figure.settings().parts.part_count() >= 2, "{name}: {view}");
                figures += 1;
                continue;
            }
            let history = document.table_history(id).expect("a table view");
            let settings = history.settings()?;
            let index = ViewIndex::new(&document.workspace, &revision, &settings)?;
            assert!(index.row_count() > 0, "{name}: {view}");
            index.read(&document.workspace, &revision, 0..5)?;
            tables += 1;
            let plot = history.plot_settings();
            if !plot.general.y.is_empty() {
                let series = prepare_plot(&document.workspace, &revision, &settings, &plot)?;
                assert!(!series.is_empty(), "{name}: {view} draws nothing");
                plots += 1;
            }
        }
        assert!(tables > 0 && plots > 0 && figures > 0, "{name}");
        checked += 1;
    }
    assert!(checked > 0, "no fixtures found");
    Ok(())
}
