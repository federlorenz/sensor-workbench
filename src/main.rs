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
        [command, dataset, output] if command == "export-views" => {
            let (doc, _revision, _workspace) = project::open_document(Path::new(dataset))?;
            let views = sensor_workbench::view_bundle::Views::new(
                doc.saved_table_names()
                    .filter_map(|name| {
                        doc.saved_table(name)
                            .map(|history| sensor_workbench::view_bundle::View::from_history(name, history))
                    })
                    .collect::<Vec<_>>(),
            );
            std::fs::write(output, views.to_json()?)
                .with_context(|| format!("Could not write {output}"))?;
            println!("Wrote {} views to {output}", views.views.len());
            Ok(())
        }
        [command, dataset, views, output] if command == "import-views" => {
            let text = std::fs::read_to_string(views)
                .with_context(|| format!("Could not read views file {views}"))?;
            let views = sensor_workbench::view_bundle::Views::from_json(&text)?;
            let (mut doc, revision, _workspace) = project::open_document(Path::new(dataset))?;
            let applied = sensor_workbench::view_bundle::apply(&views, &revision, |name| {
                doc.table_view_named(name)
            });
            let mut made = 0;
            for view in &applied {
                eprintln!("{}", view.summary());
                if let Some(history) = view.history() {
                    let name = doc.add_new_saved_table(&view.name, history.clone())?;
                    if name != view.name {
                        eprintln!("“{}” is saved as “{name}”: the dataset has a view of that name.", view.name);
                    }
                    made += 1;
                }
            }
            project::save(Path::new(output), &doc, &revision)?;
            println!(
                "Saved {made} of {} views in {output}",
                applied.len()
            );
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
        [command, rest @ ..] if command == "models" => local_models_command(rest),
        [command, set, folder, flags @ ..] if command == "eval-run" => {
            use sensor_workbench::assistant::eval;
            let options = ModelOptions::parse(flags, "eval-run", false)?;
            let (connection, key, _server) = options.connect()?;
            let (style, again) = (options.style, options.again);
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
        [command, set, folder] if command == "eval-plan-prompts" => {
            use sensor_workbench::assistant::{eval, plan_eval};
            let set_path = Path::new(set);
            let set = plan_eval::PlanSet::load(set_path)?;
            let dataset = eval::Dataset::open_named(&set.dataset, set_path)?;
            let folder = Path::new(folder);
            std::fs::create_dir_all(folder)
                .with_context(|| format!("Could not make {}", folder.display()))?;
            let prompts = plan_eval::prompts(&set, &dataset)?;
            for (id, prompt) in &prompts {
                let path = folder.join(format!("{id}.prompt.md"));
                std::fs::write(&path, prompt)
                    .with_context(|| format!("Could not write {}", path.display()))?;
            }
            println!(
                "Wrote {} plan prompts to {}. Put each reply beside its prompt, as ID.plan.txt.",
                prompts.len(),
                folder.display()
            );
            Ok(())
        }
        [command, set, folder, flags @ ..] if command == "eval-plan-run" => {
            use sensor_workbench::assistant::{eval, plan_eval};
            let options = ModelOptions::parse(flags, "eval-plan-run", true)?;
            let (connection, key, _server) = options.connect()?;
            let set_path = Path::new(set);
            let set = plan_eval::PlanSet::load(set_path)?;
            let dataset = eval::Dataset::open_named(&set.dataset, set_path)?;
            let folder = Path::new(folder);
            plan_eval::run(
                &set,
                &dataset,
                &connection,
                key.as_deref(),
                options.style,
                folder,
                options.again,
                options.make,
                |line| println!("{line}"),
            )?;
            write_plan_report(&set, &dataset, folder, &folder.join("report.md"))
        }
        [command, set, folder, report @ ..] if command == "eval-plan-score" && report.len() <= 1 => {
            use sensor_workbench::assistant::{eval, plan_eval};
            let set_path = Path::new(set);
            let set = plan_eval::PlanSet::load(set_path)?;
            let dataset = eval::Dataset::open_named(&set.dataset, set_path)?;
            let folder = Path::new(folder);
            ensure!(folder.is_dir(), "No folder of plans at {}", folder.display());
            match report.first() {
                Some(path) => write_plan_report(&set, &dataset, folder, Path::new(path)),
                None => {
                    let outcomes = plan_outcomes(&set, &dataset, folder)?;
                    print!("{}", plan_eval::report(&outcomes));
                    Ok(())
                }
            }
        }
        [command, sample, timestamp] if command == "propose" => {
            print!("{}", ingest::propose(Path::new(sample), timestamp, Vec::new(), None, ',')?);
            Ok(())
        }
        _ => bail!("Usage: sensor-workbench [scan ROOT SCHEMA_PATH CACHE DOCUMENT [--verify-contents] | save-dataset DOCUMENT DATASET.swb | export DOCUMENT RAW_RECORDS.csv | apply-steps DATASET STEPS.json TABLE.csv|parquet | export-views DATASET.swb VIEWS.json | import-views DATASET VIEWS.json OUTPUT.swb | verify-dataset DATASET.swb | summary DATASET | render DATASET VIEW OUTPUT.png|svg [--dpi N] | render-all DATASET FOLDER [--svg] [--dpi N] | propose SAMPLE TIMESTAMP_HEADER | eval-prompts SET.toml FOLDER [--prompt full|bare|compact] | eval-score SET.toml FOLDER|--answers [REPORT.md] | models [download ID|all | remove ID | serve ID] | eval-run SET.toml FOLDER (--local ID | --model NAME (--url URL | --anthropic)) [--key-variable VAR] [--prompt STYLE] [--corrections N] [--timeout SECONDS] [--no-constrain] [--again] | eval-plan-prompts SET.toml FOLDER | eval-plan-run SET.toml FOLDER (model options as eval-run) [--make] | eval-plan-score SET.toml FOLDER [REPORT.md]]"),
    }
}

/// `models`: list, download, remove or serve the local models.
fn local_models_command(arguments: &[String]) -> Result<()> {
    use sensor_workbench::local_models::{
        self, ModelState, Progress, Server, Sources, Store, MODELS,
    };
    use std::{io::Write, sync::atomic::AtomicBool};
    let store = Store::default_store().context("There is no folder for the app's data")?;
    let pick = |id: &str| {
        local_models::model(id)
            .with_context(|| format!("No local model {id}; `sensor-workbench models` lists them"))
    };
    let cancel = AtomicBool::new(false);
    let mut show = |progress: Progress| {
        let gb = |bytes: u64| bytes as f64 / 1e9;
        match progress.total {
            Some(total) if total > 0 => eprint!(
                "\r{}: {:.2} of {:.2} GB ({:.0}%)   ",
                progress.stage,
                gb(progress.done),
                gb(total),
                100.0 * progress.done as f64 / total as f64
            ),
            _ => eprint!("\r{} …   ", progress.stage),
        }
        let _ = std::io::stderr().flush();
    };
    match arguments {
        [] => {
            println!("Local models, kept in {}:", store.folder.display());
            for model in &MODELS {
                let state = match store.state(model) {
                    ModelState::Missing => "not downloaded".to_owned(),
                    ModelState::Partial(bytes) => {
                        format!("{:.1} GB downloaded so far", bytes as f64 / 1e9)
                    }
                    ModelState::Ready(_, bytes) => {
                        format!("downloaded, {:.1} GB", bytes as f64 / 1e9)
                    }
                };
                println!(
                    "  {:<16} {} (about {} GB): {state}",
                    model.id, model.name, model.size_gb
                );
                println!("  {:<16} {}", "", model.about);
            }
            match store.runtime() {
                Some((_, release)) => println!("llama.cpp's server: {release}"),
                None => println!("llama.cpp's server: downloaded with the first model"),
            }
            Ok(())
        }
        [command, id] if command == "download" => {
            let models: Vec<_> = if id == "all" {
                MODELS.iter().collect()
            } else {
                vec![pick(id)?]
            };
            let sources = Sources::default();
            // The progress line ends before anything else is said.
            let result = store.install_runtime(&sources, &mut show, &cancel);
            eprintln!();
            result?;
            for model in models {
                let result = store.download_model(model, &sources, &mut show, &cancel);
                eprintln!();
                result?;
                println!("{} is downloaded.", model.name);
            }
            Ok(())
        }
        [command, id] if command == "remove" => {
            let model = pick(id)?;
            store.remove(model)?;
            println!("Deleted {}.", model.name);
            Ok(())
        }
        [command, id] if command == "serve" => {
            let model = pick(id)?;
            eprintln!("Starting {} …", model.name);
            let mut server = Server::start(&store, model, &cancel).with_context(|| {
                format!(
                    "Download it first: sensor-workbench models download {}",
                    model.id
                )
            })?;
            println!(
                "Serving {} at http://127.0.0.1:{}/v1 as model {}. Press Ctrl+C to stop.",
                model.name, server.port, model.id
            );
            while server.is_running() {
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
            bail!("The server stopped:\n{}", server.log_tail())
        }
        _ => bail!("Use: sensor-workbench models [download ID|all | remove ID | serve ID]"),
    }
}

/// The options eval-run and eval-plan-run take to reach a model.
struct ModelOptions {
    connection: sensor_workbench::assistant::connection::Connection,
    style: sensor_workbench::assistant::PromptStyle,
    again: bool,
    /// eval-plan-run's --make: make the plans' views too.
    make: bool,
    local: Option<&'static sensor_workbench::local_models::LocalModel>,
}

impl ModelOptions {
    fn parse(flags: &[String], command: &str, takes_make: bool) -> Result<Self> {
        use sensor_workbench::assistant::{
            connection::{Connection, Provider},
            PromptStyle,
        };
        let mut options = Self {
            connection: Connection::default(),
            style: PromptStyle::default(),
            again: false,
            make: false,
            local: None,
        };
        let connection = &mut options.connection;
        let mut flags = flags.iter();
        while let Some(flag) = flags.next() {
            let mut value = || {
                flags
                    .next()
                    .with_context(|| format!("{flag} needs a value"))
            };
            match flag.as_str() {
                "--model" => connection.model = value()?.clone(),
                "--url" => connection.url = value()?.clone(),
                "--key-variable" => connection.key_variable = value()?.clone(),
                "--anthropic" => connection.provider = Provider::Anthropic,
                "--local" => {
                    let id = value()?;
                    options.local =
                        Some(sensor_workbench::local_models::model(id).with_context(|| {
                            format!("No local model {id}; `sensor-workbench models` lists them")
                        })?);
                }
                "--no-constrain" => connection.constrain = false,
                "--again" => options.again = true,
                "--make" if takes_make => options.make = true,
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
                    options.style = PromptStyle::from_name(name).with_context(|| {
                        format!("--prompt takes full, compact or bare, not {name}")
                    })?;
                }
                _ => bail!("Unknown option {flag} for {command}"),
            }
        }
        Ok(options)
    }

    /// The connection to ask, its key, and a local model's server, which
    /// is served for as long as it is kept.
    fn connect(
        &self,
    ) -> Result<(
        sensor_workbench::assistant::connection::Connection,
        Option<String>,
        Option<sensor_workbench::local_models::Server>,
    )> {
        use sensor_workbench::assistant::connection::Provider;
        let mut connection = self.connection.clone();
        let server = match self.local {
            Some(model) => {
                let store = sensor_workbench::local_models::Store::default_store()
                    .context("There is no folder for the app's data")?;
                eprintln!("Starting {} …", model.name);
                let server = sensor_workbench::local_models::Server::start(
                    &store,
                    model,
                    &std::sync::atomic::AtomicBool::new(false),
                )
                .with_context(|| {
                    format!(
                        "Download it first: sensor-workbench models download {}",
                        model.id
                    )
                })?;
                connection = server.connection(&connection);
                Some(server)
            }
            None => None,
        };
        ensure!(
            connection.is_set(),
            "Name the model with --model, or use --local ID"
        );
        if connection.provider == Provider::OpenAiCompatible {
            ensure!(
                !connection.url.is_empty(),
                "Give the server's address with --url, such as http://localhost:8080/v1"
            );
        } else if connection.key_variable.is_empty() {
            connection.key_variable = "ANTHROPIC_API_KEY".into();
        }
        let key = connection.key_from_environment();
        ensure!(
            connection.provider == Provider::OpenAiCompatible || key.is_some(),
            "Set {} to an Anthropic API key",
            connection.key_variable
        );
        Ok((connection, key, server))
    }
}

/// Score the plans in `folder`, on the views made from them where there
/// are some, with the run's logs.
fn plan_outcomes(
    set: &sensor_workbench::assistant::plan_eval::PlanSet,
    dataset: &sensor_workbench::assistant::eval::Dataset,
    folder: &Path,
) -> Result<Vec<sensor_workbench::assistant::plan_eval::PlanOutcome>> {
    use sensor_workbench::assistant::plan_eval;
    let mut outcomes = plan_eval::score(
        set,
        dataset,
        |case| {
            plan_eval::plan_file(folder, &case.id)
                .and_then(|path| std::fs::read_to_string(path).ok())
        },
        |case| plan_eval::made_views(folder, &case.id),
    )?;
    plan_eval::attach_logs(&mut outcomes, folder);
    Ok(outcomes)
}

fn write_plan_report(
    set: &sensor_workbench::assistant::plan_eval::PlanSet,
    dataset: &sensor_workbench::assistant::eval::Dataset,
    folder: &Path,
    path: &Path,
) -> Result<()> {
    use sensor_workbench::assistant::plan_eval;
    let outcomes = plan_outcomes(set, dataset, folder)?;
    std::fs::write(path, plan_eval::report(&outcomes))
        .with_context(|| format!("Could not write {}", path.display()))?;
    let good = outcomes
        .iter()
        .filter(|outcome| outcome.verdict == plan_eval::PlanVerdict::Good)
        .count();
    println!(
        "{good} of {} plans good. Wrote the report to {}",
        outcomes.len(),
        path.display()
    );
    Ok(())
}
