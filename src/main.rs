// No console window beside the app on Windows. The command line attaches to
// the console it was started from instead.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod desktop;

use anyhow::{bail, ensure, Context, Result};
use sensor_workbench::{ingest, model::*, project, records, render};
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

/// The options `render` and `render-all` take after their arguments.
struct RenderOptions {
    /// Replaces each view's own PNG resolution.
    dpi: Option<u32>,
    /// `render-all`'s format: PNG unless `--svg`.
    format: render::ExportFormat,
}

impl RenderOptions {
    fn parse(flags: &[String], several: bool) -> Result<Self> {
        let mut options = Self {
            dpi: None,
            format: render::ExportFormat::Png,
        };
        let mut flags = flags.iter();
        while let Some(flag) = flags.next() {
            match flag.as_str() {
                "--dpi" => {
                    let value = flags
                        .next()
                        .context("Give --dpi a number, such as --dpi 300")?;
                    let range = sensor_workbench::plot_view::PlotVisual::DPI;
                    let dpi = value
                        .parse()
                        .ok()
                        .filter(|dpi| range.contains(dpi))
                        .with_context(|| {
                            format!(
                                "--dpi takes a whole number from {} to {}, not {value}",
                                range.start(),
                                range.end()
                            )
                        })?;
                    options.dpi = Some(dpi);
                }
                "--svg" if several => options.format = render::ExportFormat::Svg,
                "--png" if several => options.format = render::ExportFormat::Png,
                other => bail!("Unknown option {other}"),
            }
        }
        Ok(options)
    }
}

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
            let parquet = output
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("parquet"));
            ensure!(parquet || output.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("csv")),
                "Choose a .csv or .parquet filename for the resulting table");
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
            if parquet {
                index.export_parquet(&doc.workspace, &revision, output)?;
            } else {
                index.export_csv(&doc.workspace, &revision, output)?;
            }
            eprintln!("{}", applied.summary());
            println!("Wrote {} rows to {}", index.row_count(), output.display());
            Ok(())
        }
        [command, dataset, view, output, flags @ ..] if command == "render" => {
            let options = RenderOptions::parse(flags, false)?;
            let (doc, revision, _workspace) = project::open_document(Path::new(dataset))?;
            let output = Path::new(output);
            render::saved::render_saved_view(&doc, &revision, view, output, options.dpi)?;
            println!("Drew “{view}” to {}", output.display());
            Ok(())
        }
        [command, dataset, folder, flags @ ..] if command == "render-all" => {
            let options = RenderOptions::parse(flags, true)?;
            let (doc, revision, _workspace) = project::open_document(Path::new(dataset))?;
            let rendered = render::saved::render_saved_views(
                &doc,
                &revision,
                Path::new(folder),
                options.format,
                options.dpi,
            )?;
            for path in &rendered.written {
                println!("Wrote {}", path.display());
            }
            for (name, reason) in &rendered.skipped {
                eprintln!("Skipped “{name}”: {reason}");
            }
            for (name, error) in &rendered.failed {
                eprintln!("Could not draw “{name}”: {error}");
            }
            ensure!(
                rendered.failed.is_empty(),
                "{} of {} views could not be drawn",
                rendered.failed.len(),
                rendered.failed.len() + rendered.written.len()
            );
            println!("Drew {} views to {folder}", rendered.written.len());
            Ok(())
        }
        [command, dataset] if command == "summary" => {
            let (doc, revision, _workspace) = project::open_document(Path::new(dataset))?;
            let disk = sensor_workbench::summary::DiskUsage::of(&doc.workspace, &revision)?;
            print!("{}", sensor_workbench::summary::DatasetSummary::new(&revision).text(Some(disk)));
            Ok(())
        }
        [command, path] if command == "verify-dataset" => {
            project::verify(Path::new(path))?;
            println!("Dataset integrity verified");
            Ok(())
        }
        [command, set, folder, flags @ ..]
            if command == "eval-prompts" && (flags.is_empty() || flags.len() == 2 && flags[0] == "--prompt") =>
        {
            use sensor_workbench::assistant::{eval, PromptStyle};
            let style = match flags.get(1) {
                None => PromptStyle::default(),
                Some(name) => PromptStyle::from_name(name).with_context(|| {
                    let names: Vec<_> = PromptStyle::ALL.iter().map(|style| style.name()).collect();
                    format!("--prompt takes {}, not {name}", names.join(", "))
                })?,
            };
            let set_path = Path::new(set);
            let set = eval::EvalSet::load(set_path)?;
            let dataset = eval::Dataset::open(&set, set_path)?;
            let folder = Path::new(folder);
            std::fs::create_dir_all(folder)
                .with_context(|| format!("Could not make {}", folder.display()))?;
            let prompts = eval::prompts(&set, &dataset.revision, style)?;
            for (id, prompt) in &prompts {
                let path = folder.join(format!("{id}.prompt.md"));
                std::fs::write(&path, prompt)
                    .with_context(|| format!("Could not write {}", path.display()))?;
            }
            println!(
                "Wrote {} {} prompts to {}. Put each reply beside its prompt, as ID.reply.txt.",
                prompts.len(),
                style.name(),
                folder.display()
            );
            Ok(())
        }
        [command, set, folder, flags @ ..] if command == "eval-run" => {
            use sensor_workbench::assistant::{
                connection::{Connection, Provider},
                eval, PromptStyle,
            };
            let mut connection = Connection::default();
            let mut style = PromptStyle::default();
            let mut again = false;
            let mut flags = flags.iter();
            while let Some(flag) = flags.next() {
                let mut value = || flags.next().with_context(|| format!("{flag} needs a value"));
                match flag.as_str() {
                    "--model" => connection.model = value()?.clone(),
                    "--url" => connection.url = value()?.clone(),
                    "--key-variable" => connection.key_variable = value()?.clone(),
                    "--anthropic" => connection.provider = Provider::Anthropic,
                    "--no-constrain" => connection.constrain = false,
                    "--again" => again = true,
                    "--corrections" => {
                        connection.corrections = value()?
                            .parse()
                            .context("--corrections takes a whole number")?;
                    }
                    "--timeout" => {
                        connection.timeout_seconds = value()?
                            .parse()
                            .context("--timeout takes a number of seconds")?;
                    }
                    "--prompt" => {
                        let name = value()?;
                        style = PromptStyle::from_name(name)
                            .with_context(|| format!("--prompt takes full, compact or bare, not {name}"))?;
                    }
                    _ => bail!("Unknown option {flag} for eval-run"),
                }
            }
            ensure!(connection.is_set(), "Name the model with --model");
            if connection.provider == Provider::OpenAiCompatible {
                ensure!(!connection.url.is_empty(), "Give the server's address with --url, such as http://localhost:8080/v1");
            } else if connection.key_variable.is_empty() {
                connection.key_variable = "ANTHROPIC_API_KEY".into();
            }
            let key = connection.key_from_environment();
            ensure!(
                connection.provider == Provider::OpenAiCompatible || key.is_some(),
                "Set {} to an Anthropic API key",
                connection.key_variable
            );
            let set_path = Path::new(set);
            let set = eval::EvalSet::load(set_path)?;
            let dataset = eval::Dataset::open(&set, set_path)?;
            let folder = Path::new(folder);
            eval::run(&set, &dataset.revision, &connection, key.as_deref(), style, folder, again, |line| {
                println!("{line}");
            })?;
            let mut outcomes = eval::score(&set, dataset.workspace(), &dataset.revision, |case| {
                eval::reply_file(folder, &case.id).and_then(|path| std::fs::read_to_string(path).ok())
            })?;
            for outcome in &mut outcomes {
                outcome.log = eval::run_log(folder, &outcome.id);
            }
            let path = folder.join("report.md");
            std::fs::write(&path, eval::report(&outcomes))
                .with_context(|| format!("Could not write {}", path.display()))?;
            let correct = outcomes
                .iter()
                .filter(|outcome| outcome.verdict == eval::Verdict::Correct)
                .count();
            println!("{correct} of {} correct. Wrote the report to {}", outcomes.len(), path.display());
            Ok(())
        }
        [command, set, replies, report @ ..] if command == "eval-score" && report.len() <= 1 => {
            use sensor_workbench::assistant::eval;
            let set_path = Path::new(set);
            let set = eval::EvalSet::load(set_path)?;
            let dataset = eval::Dataset::open(&set, set_path)?;
            // --answers scores the set's own answers, to check the set.
            let answers = replies == "--answers";
            let folder = Path::new(replies);
            ensure!(answers || folder.is_dir(), "No folder of replies at {}", folder.display());
            let mut outcomes = eval::score(&set, dataset.workspace(), &dataset.revision, |case| {
                if answers {
                    return Some(case.answer.clone());
                }
                eval::reply_file(folder, &case.id).and_then(|path| std::fs::read_to_string(path).ok())
            })?;
            if !answers {
                for outcome in &mut outcomes {
                    outcome.log = eval::run_log(folder, &outcome.id);
                }
            }
            let text = eval::report(&outcomes);
            match report.first() {
                Some(path) => {
                    std::fs::write(path, &text).with_context(|| format!("Could not write {path}"))?;
                    let correct = outcomes
                        .iter()
                        .filter(|outcome| outcome.verdict == eval::Verdict::Correct)
                        .count();
                    println!("{correct} of {} correct. Wrote the report to {path}", outcomes.len());
                }
                None => print!("{text}"),
            }
            Ok(())
        }
        [command, sample, timestamp] if command == "propose" => {
            print!("{}", ingest::propose(Path::new(sample), timestamp, Vec::new(), None, ',')?);
            Ok(())
        }
        _ => bail!("Usage: sensor-workbench [scan ROOT SCHEMA_PATH CACHE DOCUMENT [--verify-contents] | save-dataset DOCUMENT DATASET.swb | export DOCUMENT RAW_RECORDS.csv | apply-steps DATASET STEPS.json TABLE.csv|parquet | verify-dataset DATASET.swb | summary DATASET | render DATASET VIEW OUTPUT.png|svg [--dpi N] | render-all DATASET FOLDER [--svg] [--dpi N] | propose SAMPLE TIMESTAMP_HEADER | eval-prompts SET.toml FOLDER [--prompt full|bare|compact] | eval-score SET.toml FOLDER|--answers [REPORT.md] | eval-run SET.toml FOLDER --model NAME (--url URL | --anthropic) [--key-variable VAR] [--prompt STYLE] [--corrections N] [--timeout SECONDS] [--no-constrain] [--again]]"),
    }
}
