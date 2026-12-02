// No console window beside the app on Windows. The command line attaches to
// the console it was started from instead.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod desktop;

use anyhow::{bail, ensure, Context, Result};
use sensor_workbench::{ingest, model::*, project, records};
use std::path::Path;

/// Show the command line's output in the console it was started from: a
/// Windows app without a console window has none of its own.
#[cfg(windows)]
fn attach_console() {
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    #[link(name = "kernel32")]
    extern "system" {
        fn AttachConsole(process: u32) -> i32;
    }
    // SAFETY: AttachConsole takes a process id and has no other effect than
    // attaching this process to that process's console, if it has one.
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

#[cfg(not(windows))]
fn attach_console() {}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        attach_console();
    }
    match args.as_slice() {
        [] => desktop::launch().map_err(|error| anyhow::anyhow!("{error}")),
        [command, root, config, cache, document, flags @ ..]
            if command == "scan" && (flags.is_empty() || flags == ["--verify-contents"]) =>
        {
            let config = Config::load(Path::new(config))?;
            let revision = ingest::scan_with_options(
                Path::new(root),
                Path::new(cache),
                &config,
                ingest::ScanOptions { verify_contents: !flags.is_empty(), ..Default::default() },
                &ingest::ScanCancellation::default(),
                |_| {},
            )?;
            for issue in &revision.issues {
                eprintln!("{}: {}", issue.path, issue.detail);
            }
            ensure!(!revision.sources.is_empty(), "No compatible sources were imported");
            let doc = Document::new(Path::new(cache).canonicalize()?, revision.id.clone());
            let output = Path::new(document);
            if project::is_project_path(output) {
                project::save(output, &doc, &revision)?;
            } else {
                doc.save(output)?;
            }
            println!("Imported {} source(s) with {} issue(s)", revision.sources.len(), revision.issues.len());
            Ok(())
        }
        [command, document, output] if command == "export" => {
            let output = Path::new(output);
            ensure!(output.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("csv")),
                "Choose a .csv filename to export the imported records");
            let (doc, revision, _workspace) = project::open_document(Path::new(document))?;
            records::export_csv(&doc, &revision, output)
        }
        [command, document, output] if command == "save-dataset" => {
            let (doc, revision, _workspace) = project::open_document(Path::new(document))?;
            project::save(Path::new(output), &doc, &revision)
        }
        [command, dataset, steps, output] if command == "apply-steps" => {
            let output = Path::new(output);
            ensure!(output.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("csv")),
                "Choose a .csv filename for the resulting table");
            let text = std::fs::read_to_string(steps)
                .with_context(|| format!("Could not read steps file {steps}"))?;
            let steps = sensor_workbench::steps::Steps::from_json(&text)?;
            let (doc, revision, _workspace) = project::open_document(Path::new(dataset))?;
            let applied = sensor_workbench::steps::apply(&steps, &revision);
            ensure!(applied.is_complete(), "{}", applied.summary());
            let index = sensor_workbench::query::ViewIndex::new(
                &doc.workspace,
                &revision,
                &applied.history.settings()?,
            )?;
            index.export_csv(&doc.workspace, &revision, output)?;
            eprintln!("{}", applied.summary());
            println!("Wrote {} rows to {}", index.row_count(), output.display());
            Ok(())
        }
        [command, path] if command == "verify-dataset" => {
            project::verify(Path::new(path))?;
            println!("Dataset integrity verified");
            Ok(())
        }
        [command, sample, timestamp] if command == "propose" => {
            print!("{}", ingest::propose(Path::new(sample), timestamp, Vec::new(), None, ',')?);
            Ok(())
        }
        _ => bail!("Usage: sensor-workbench [scan ROOT SCHEMA_PATH CACHE DOCUMENT [--verify-contents] | save-dataset DOCUMENT DATASET.swb | export DOCUMENT RAW_RECORDS.csv | apply-steps DATASET STEPS.json TABLE.csv | verify-dataset DATASET.swb | propose SAMPLE TIMESTAMP_HEADER]"),
    }
}
