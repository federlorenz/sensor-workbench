//! The demo dataset built into the app opens from its embedded files, each
//! of its saved views prepares, and its combined figures open.
use sensor_workbench::{demo, query::ViewIndex};

#[test]
fn the_built_in_demo_opens_with_views_that_prepare() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut document, revision) = demo::open(temp.path())?;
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
            ("gps-logger", "site-a"),
            ("particle-monitor", "site-b"),
        ]
    );
    for (name, _) in demo::views()? {
        let id = document.load_view(name)?;
        let settings = document.table_history(id).unwrap().settings()?;
        let index = ViewIndex::new(&document.workspace, &revision, &settings)?;
        assert!(index.row_count() > 0, "{name}");
        index.read(&document.workspace, &revision, 0..5)?;
    }
    for (name, _) in demo::figures()? {
        let id = document.load_view(name)?;
        let figure = document.figure_history(id).expect("a combined figure");
        assert!(figure.settings().parts.part_count() >= 2, "{name}");
    }
    // Opening it again reuses what is there.
    let (_, again) = demo::open(temp.path())?;
    assert_eq!(again.id, revision.id);
    Ok(())
}
