//! The command line, run as a program.
use sensor_workbench::{ingest, model::*, project};
use std::{fs, path::Path};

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
        Path::new("../demo/logs"),
        &workspace,
        &Config::load(Path::new("../demo/schemas.toml"))?,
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
        std::process::Command::new(env!("CARGO_BIN_EXE_swbench"))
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
