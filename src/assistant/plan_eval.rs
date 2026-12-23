//! A set of questions about a whole dataset, to try the Analysis assistant
//! on. A plan has no single right answer, so each question says what a good
//! plan must do instead: how many views, which columns, plot types and
//! statistics its views use, or that the question cannot be answered with
//! the dataset. Plans are judged on the views made from them, when they
//! were made, and otherwise on the views' requests.
use super::links::AssistantLinks;
use super::{
    analysis::{self, MadeView, Plan},
    connection::Connection,
    eval::{Dataset, RoundLog, RunLog},
    PromptStyle,
};
use crate::{model::Document, table_view::TableEdit, view_bundle};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    path::Path,
};

/// A set of questions, from a TOML file.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanSet {
    /// The dataset the questions are about: "demo", or the path of a saved
    /// dataset, relative to the set's file.
    #[serde(default = "demo")]
    pub dataset: String,
    /// The dataset's info text for every question, in place of the
    /// dataset's own.
    #[serde(default)]
    pub info: Option<String>,
    #[serde(rename = "case")]
    pub cases: Vec<PlanCase>,
}

fn demo() -> String {
    "demo".into()
}

fn one() -> usize {
    1
}

fn twelve() -> usize {
    12
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanCase {
    /// A short name, unique in the set, used for the files of its plan.
    pub id: String,
    pub category: String,
    pub request: String,
    /// The dataset's info text for this question, in place of the set's.
    #[serde(default)]
    pub info: Option<String>,
    /// The fewest and most views a good plan has.
    #[serde(default = "one")]
    pub min_views: usize,
    #[serde(default = "twelve")]
    pub max_views: usize,
    /// The question cannot be answered with the dataset: a good plan has
    /// no views, and says why.
    #[serde(default)]
    pub none: bool,
    /// Columns some view must use, by their exact names.
    #[serde(default)]
    pub uses: Vec<String>,
    /// Plot types some view must draw, such as "line" or "map".
    #[serde(default)]
    pub plots: Vec<String>,
    /// Statistics some view must work out, such as "mean" or
    /// "completeness".
    #[serde(default)]
    pub statistics: Vec<String>,
}

impl PlanSet {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("Could not read {}", path.display()))?;
        let set: Self =
            toml::from_str(&text).with_context(|| format!("Could not read {}", path.display()))?;
        let mut ids = BTreeSet::new();
        for case in &set.cases {
            ensure!(
                ids.insert(&case.id),
                "Two questions are named {:?}",
                case.id
            );
            ensure!(
                !case.id.is_empty()
                    && case
                        .id
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
                "Question names take letters, digits, - and _: {:?}",
                case.id
            );
            ensure!(
                case.min_views <= case.max_views,
                "{}: min_views is above max_views",
                case.id
            );
        }
        Ok(set)
    }

    /// The dataset's document as a question sees it, with its info text.
    fn document(&self, case: &PlanCase, dataset: &Dataset) -> Document {
        let mut document = dataset.document.clone();
        if let Some(info) = case.info.as_ref().or(self.info.as_ref()) {
            document.set_info(info);
        }
        document
    }
}

/// The plan prompt for each question, by its name.
pub fn prompts(set: &PlanSet, dataset: &Dataset) -> Result<Vec<(String, String)>> {
    set.cases
        .iter()
        .map(|case| {
            let document = set.document(case, dataset);
            Ok((
                case.id.clone(),
                analysis::prompt(
                    &document,
                    &dataset.revision,
                    &case.request,
                    &AssistantLinks::default(),
                )?,
            ))
        })
        .collect()
}

/// A view as made in a run, kept in `ID.views.log.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MadeLog {
    pub name: String,
    pub summary: String,
    pub made: bool,
    pub complete: bool,
    pub seconds: f64,
}

/// The file holding the plan for question `id` in `folder`, if there is
/// one: `ID.plan.txt`, `ID.plan.json` or `ID.plan.md`.
pub fn plan_file(folder: &Path, id: &str) -> Option<std::path::PathBuf> {
    ["txt", "json", "md"]
        .iter()
        .map(|extension| folder.join(format!("{id}.plan.{extension}")))
        .find(|path| path.is_file())
}

/// Ask a model each question of the set for a plan, and save the prompt,
/// the last reply and the rounds' log in `folder`; with `make`, make the
/// plan's views too, and save them as a views file with a log of each.
/// Questions that already have a plan (and views, with `make`) are skipped
/// unless `again`. `progress` hears about each question as it is done.
#[allow(clippy::too_many_arguments)]
pub fn run(
    set: &PlanSet,
    dataset: &Dataset,
    connection: &Connection,
    key: Option<&str>,
    style: PromptStyle,
    folder: &Path,
    again: bool,
    make: bool,
    mut progress: impl FnMut(&str),
) -> Result<()> {
    std::fs::create_dir_all(folder)
        .with_context(|| format!("Could not make {}", folder.display()))?;
    for case in &set.cases {
        let document = set.document(case, dataset);
        let names: Vec<String> = analysis::dataset_views(&document)
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        let has_plan = plan_file(folder, &case.id).is_some();
        if again || !has_plan {
            let parts = analysis::prompt_parts(
                &document,
                &dataset.revision,
                &case.request,
                &AssistantLinks::default(),
            )?;
            let prompt = format!("{}{}", parts.fixed, parts.view);
            std::fs::write(folder.join(format!("{}.prompt.md", case.id)), &prompt)?;
            let attempt = analysis::ask_for_plan(connection, key, parts, &names, &|| false)
                .with_context(|| format!("{}: could not ask the model", case.id))?;
            let log = RunLog {
                model: connection.model.clone(),
                prompt: "plan".into(),
                rounds: attempt
                    .rounds
                    .iter()
                    .map(|round| RoundLog {
                        seconds: round.answer.seconds,
                        input_tokens: round.answer.input_tokens,
                        output_tokens: round.answer.output_tokens,
                        problems: round.problems.clone(),
                        reply: round.answer.text.clone(),
                    })
                    .collect(),
            };
            std::fs::write(
                folder.join(format!("{}.plan.rounds.json", case.id)),
                serde_json::to_string_pretty(&log)? + "\n",
            )?;
            std::fs::write(folder.join(format!("{}.plan.txt", case.id)), attempt.text())?;
            let mut note = format!(
                "{}: a plan in {} round{}, {:.1} s",
                case.id,
                log.rounds.len(),
                if log.rounds.len() == 1 { "" } else { "s" },
                log.seconds()
            );
            if let Some(warning) = attempt.cut_prompt(prompt.len()) {
                note.push_str(". ");
                note.push_str(&warning);
            }
            progress(&note);
        } else {
            progress(&format!("{}: already has a plan", case.id));
        }
        let views_file = folder.join(format!("{}.views.json", case.id));
        if !make || (!again && views_file.is_file()) {
            continue;
        }
        let Some(plan) = plan_file(folder, &case.id)
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| analysis::parse_plan(&text).ok())
        else {
            progress(&format!("{}: no plan to make views from", case.id));
            continue;
        };
        let mut made: Vec<MadeView> = Vec::new();
        analysis::make_views(
            connection,
            key,
            &dataset.revision,
            &plan,
            |name| document.table_view_named(name),
            style,
            &AssistantLinks::default(),
            &|| false,
            |view| {
                progress(&format!("  {}", view.summary));
                made.push(view);
            },
        )?;
        let views = view_bundle::Views::new(
            made.iter()
                .filter(|view| view.made)
                .map(|view| view_bundle::View::from_history(&view.name, &view.history))
                .collect::<Vec<_>>(),
        );
        std::fs::write(&views_file, views.to_json()?)?;
        let logs: Vec<MadeLog> = made
            .iter()
            .map(|view| MadeLog {
                name: view.name.clone(),
                summary: view.summary.clone(),
                made: view.made,
                complete: view.complete,
                seconds: view.seconds,
            })
            .collect();
        std::fs::write(
            folder.join(format!("{}.views.log.json", case.id)),
            serde_json::to_string_pretty(&logs)? + "\n",
        )?;
    }
    Ok(())
}

/// How a plan did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PlanVerdict {
    /// No plan was given.
    Missing,
    /// The reply has no plan in the format.
    Unreadable,
    /// The plan has problems the app would send back, such as a view with
    /// no request.
    Problems,
    /// The plan has too few or too many views, or views for a question it
    /// should have declined, or none for one it should not.
    WrongSize,
    /// The plan's views miss a column, plot type or statistic expected.
    Misses,
    Good,
}

impl PlanVerdict {
    pub fn label(self) -> &'static str {
        match self {
            Self::Missing => "no plan",
            Self::Unreadable => "unreadable",
            Self::Problems => "problems",
            Self::WrongSize => "wrong size",
            Self::Misses => "misses",
            Self::Good => "good",
        }
    }
}

/// How the plan for one question did.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanOutcome {
    pub id: String,
    pub category: String,
    pub verdict: PlanVerdict,
    pub note: String,
    /// The plan's views.
    pub views: usize,
    /// Whether the expected columns, plots and statistics were judged on
    /// views made from the plan (true) or on their requests (false); None
    /// when the plan was not judged on them.
    pub judged_on_made: Option<bool>,
    /// How asking for the plan went, when the app asked a model.
    pub log: Option<RunLog>,
    /// Each view as made, when they were made.
    pub made: Option<Vec<MadeLog>>,
}

/// What a set of views uses: every string in their steps, their plot types
/// and the statistics their aggregations work out.
#[derive(Default)]
struct Used {
    strings: BTreeSet<String>,
    plots: BTreeSet<String>,
    statistics: BTreeSet<String>,
}

impl Used {
    fn of_steps<'a>(steps: impl IntoIterator<Item = &'a TableEdit>) -> Self {
        fn strings(value: &serde_json::Value, found: &mut BTreeSet<String>) {
            match value {
                serde_json::Value::String(text) => {
                    found.insert(text.clone());
                }
                serde_json::Value::Array(items) => {
                    items.iter().for_each(|item| strings(item, found));
                }
                serde_json::Value::Object(object) => {
                    object.values().for_each(|item| strings(item, found));
                }
                _ => {}
            }
        }
        let mut used = Self::default();
        for step in steps {
            let value = serde_json::to_value(step).unwrap_or_default();
            strings(&value, &mut used.strings);
            if let Some(plot) = value
                .pointer("/edit/settings/plot_type")
                .and_then(serde_json::Value::as_str)
            {
                used.plots.insert(plot.to_owned());
            }
            if let Some(statistics) = value
                .pointer("/specification/statistics")
                .and_then(serde_json::Value::as_array)
            {
                used.statistics.extend(
                    statistics
                        .iter()
                        .filter_map(serde_json::Value::as_str)
                        .map(str::to_owned),
                );
            }
        }
        used
    }

    /// What the requests of a plan name, word for word.
    fn of_requests(plan: &Plan) -> Self {
        let strings: BTreeSet<String> =
            plan.views.iter().map(|view| view.request.clone()).collect();
        let words: BTreeSet<String> = strings
            .iter()
            .flat_map(|request| {
                request
                    .to_lowercase()
                    .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .collect();
        Self {
            strings,
            plots: words.clone(),
            statistics: words,
        }
    }

    fn uses_column(&self, column: &str, on_made: bool) -> bool {
        if on_made {
            self.strings.contains(column)
        } else {
            self.strings.iter().any(|request| request.contains(column))
        }
    }
}

/// Judge each question's plan, given by `plan` (None when there is none),
/// on the views made from it, given by `made`, when there are some.
pub fn score(
    set: &PlanSet,
    dataset: &Dataset,
    mut plan: impl FnMut(&PlanCase) -> Option<String>,
    mut made: impl FnMut(&PlanCase) -> Option<view_bundle::Views>,
) -> Result<Vec<PlanOutcome>> {
    let mut outcomes = Vec::new();
    for case in &set.cases {
        let document = set.document(case, dataset);
        let names: Vec<String> = analysis::dataset_views(&document)
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        let mut outcome = PlanOutcome {
            id: case.id.clone(),
            category: case.category.clone(),
            verdict: PlanVerdict::Missing,
            note: String::new(),
            views: 0,
            judged_on_made: None,
            log: None,
            made: None,
        };
        let Some(text) = plan(case) else {
            outcomes.push(outcome);
            continue;
        };
        let read = match analysis::parse_plan(&text) {
            Ok(read) => read,
            Err(error) => {
                outcome.verdict = PlanVerdict::Unreadable;
                outcome.note = one_line(&format!("{error:#}"));
                outcomes.push(outcome);
                continue;
            }
        };
        outcome.views = read.views.len();
        if let Some(problems) = analysis::check_plan(&read, &names) {
            outcome.verdict = PlanVerdict::Problems;
            outcome.note = one_line(&problems);
            outcomes.push(outcome);
            continue;
        }
        let count = read.views.len();
        if case.none {
            (outcome.verdict, outcome.note) = if count == 0 {
                (PlanVerdict::Good, one_line(&read.explanation))
            } else {
                (
                    PlanVerdict::WrongSize,
                    format!("{count} views for a question the dataset cannot answer"),
                )
            };
            outcomes.push(outcome);
            continue;
        }
        if !(case.min_views..=case.max_views).contains(&count) {
            outcome.verdict = PlanVerdict::WrongSize;
            outcome.note = format!(
                "{count} views, not {} to {}",
                case.min_views, case.max_views
            );
            outcomes.push(outcome);
            continue;
        }
        let views = made(case);
        let expects =
            !(case.uses.is_empty() && case.plots.is_empty() && case.statistics.is_empty());
        outcome.judged_on_made = expects.then_some(views.is_some());
        let used = match &views {
            Some(views) => Used::of_steps(views.views.iter().flat_map(|view| &view.steps)),
            None => Used::of_requests(&read),
        };
        let on_made = views.is_some();
        let mut missed = Vec::new();
        for column in &case.uses {
            if !used.uses_column(column, on_made) {
                missed.push(format!("column {column}"));
            }
        }
        for plot in &case.plots {
            if !used.plots.contains(plot) {
                missed.push(format!("{plot} plot"));
            }
        }
        for statistic in &case.statistics {
            if !used.statistics.contains(statistic) {
                missed.push(format!("statistic {statistic}"));
            }
        }
        (outcome.verdict, outcome.note) = if missed.is_empty() {
            (PlanVerdict::Good, String::new())
        } else {
            (
                PlanVerdict::Misses,
                format!(
                    "No view {} {}",
                    if on_made { "makes" } else { "asks for" },
                    missed.join(", ")
                ),
            )
        };
        outcomes.push(outcome);
    }
    Ok(outcomes)
}

/// The logs of a run in `folder`, for each outcome: how the plan was
/// asked for and how its views were made.
pub fn attach_logs(outcomes: &mut [PlanOutcome], folder: &Path) {
    for outcome in outcomes {
        outcome.log =
            std::fs::read_to_string(folder.join(format!("{}.plan.rounds.json", outcome.id)))
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok());
        outcome.made =
            std::fs::read_to_string(folder.join(format!("{}.views.log.json", outcome.id)))
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok());
    }
}

/// The views made from question `id`'s plan in `folder`, if any were.
pub fn made_views(folder: &Path, id: &str) -> Option<view_bundle::Views> {
    let text = std::fs::read_to_string(folder.join(format!("{id}.views.json"))).ok()?;
    view_bundle::Views::from_json(&text).ok()
}

fn one_line(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = line.chars();
    let short: String = chars.by_ref().take(200).collect();
    if chars.next().is_some() {
        format!("{short}…")
    } else {
        short
    }
}

/// A Markdown report: a summary by verdict and category, then each
/// question.
pub fn report(outcomes: &[PlanOutcome]) -> String {
    let mut text = String::from("# Analysis assistant evaluation\n\n");
    let logs: Vec<&RunLog> = outcomes.iter().filter_map(|o| o.log.as_ref()).collect();
    if !logs.is_empty() {
        let mut models: Vec<&str> = logs.iter().map(|log| log.model.as_str()).collect();
        models.sort();
        models.dedup();
        let (input, output) = logs.iter().fold((0, 0), |(input, output), log| {
            let (more_in, more_out) = log.tokens();
            (input + more_in, output + more_out)
        });
        let _ = writeln!(
            text,
            "Asked {} for {} plans: {:.0} s in all, {input} tokens in and {output} out.",
            models.join(", "),
            logs.len(),
            logs.iter().map(|log| log.seconds()).sum::<f64>(),
        );
    }
    let made: Vec<&MadeLog> = outcomes
        .iter()
        .filter_map(|o| o.made.as_ref())
        .flatten()
        .collect();
    if !made.is_empty() {
        let full = made.iter().filter(|view| view.complete).count();
        let _ = writeln!(
            text,
            "Made {} views from the plans in {:.0} s: {full} ({}) in full, with every step \
             asked for.",
            made.iter().filter(|view| view.made).count(),
            made.iter().map(|view| view.seconds).sum::<f64>(),
            percent(full, made.len()),
        );
    }
    text.push('\n');
    let mut by_category = BTreeMap::<&str, Vec<&PlanOutcome>>::new();
    for outcome in outcomes {
        by_category
            .entry(&outcome.category)
            .or_default()
            .push(outcome);
    }
    text.push_str(
        "| Category | Questions | Plans | Readable | Good |\n|---|---:|---:|---:|---:|\n",
    );
    let row = |name: &str, outcomes: &[&PlanOutcome]| {
        let count =
            |test: fn(PlanVerdict) -> bool| outcomes.iter().filter(|o| test(o.verdict)).count();
        let answered = count(|verdict| verdict != PlanVerdict::Missing);
        format!(
            "| {name} | {} | {answered} | {} | {} |\n",
            outcomes.len(),
            percent(count(|verdict| verdict > PlanVerdict::Unreadable), answered),
            percent(count(|verdict| verdict == PlanVerdict::Good), answered),
        )
    };
    for (category, outcomes) in &by_category {
        text.push_str(&row(category, outcomes));
    }
    let all: Vec<&PlanOutcome> = outcomes.iter().collect();
    text.push_str(&row("**All**", &all));
    text.push_str(
        "\n| Question | Category | Verdict | Views | Made in full | Plan s | Views s | Note |\n\
         |---|---|---|---:|---:|---:|---:|---|\n",
    );
    for outcome in outcomes {
        let made = outcome.made.as_ref();
        let _ = writeln!(
            text,
            "| {} | {} | {} | {} | {} | {} | {} | {}{} |",
            outcome.id,
            outcome.category,
            outcome.verdict.label(),
            outcome.views,
            made.map_or("–".to_owned(), |made| format!(
                "{} of {}",
                made.iter().filter(|view| view.complete).count(),
                made.len()
            )),
            outcome
                .log
                .as_ref()
                .map_or("–".to_owned(), |log| format!("{:.1}", log.seconds())),
            made.map_or("–".to_owned(), |made| format!(
                "{:.1}",
                made.iter().map(|view| view.seconds).sum::<f64>()
            )),
            outcome.note.replace('|', "\\|"),
            if outcome.judged_on_made == Some(false) {
                " (judged on the requests)"
            } else {
                ""
            },
        );
    }
    let failed: Vec<(&str, &MadeLog)> = outcomes
        .iter()
        .flat_map(|outcome| {
            outcome
                .made
                .iter()
                .flatten()
                .filter(|view| !view.complete)
                .map(|view| (outcome.id.as_str(), view))
        })
        .collect();
    if !failed.is_empty() {
        text.push_str("\n## Views not made in full\n\n");
        for (id, view) in failed {
            let _ = writeln!(text, "- {id}: {}", view.summary.replace('\n', " "));
        }
    }
    text
}

fn percent(part: usize, whole: usize) -> String {
    if whole == 0 {
        "–".into()
    } else {
        format!("{:.0}%", 100.0 * part as f64 / whole as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assistant::analysis::{PlanLayout, PlannedView};

    fn set() -> PlanSet {
        toml::from_str(
            r#"
            info = "Two sites with particle monitors."
            [[case]]
            id = "sites"
            category = "compare"
            request = "Compare the sites."
            min_views = 1
            max_views = 3
            uses = ["site", "particle-monitor_PM2.5"]
            plots = ["line"]
            statistics = ["mean"]
            [[case]]
            id = "wind"
            category = "impossible"
            request = "How did the wind affect PM2.5?"
            none = true
            [[case]]
            id = "missing"
            category = "compare"
            request = "Anything."
            "#,
        )
        .unwrap()
    }

    fn plan(views: Vec<PlannedView>) -> String {
        serde_json::to_string(&Plan {
            explanation: "Why.".into(),
            notes: String::new(),
            views,
        })
        .unwrap()
    }

    fn planned(name: &str, request: &str) -> PlannedView {
        PlannedView {
            name: name.into(),
            layout: Some(PlanLayout::Full),
            start_from: None,
            info: "i".into(),
            request: request.into(),
        }
    }

    #[test]
    fn plans_are_judged_on_their_views_or_requests() -> Result<()> {
        let set = set();
        let folder = tempfile::tempdir()?;
        let dataset = Dataset::open_named("demo", folder.path())?;
        // Each question sees the set's info text.
        let prompts = prompts(&set, &dataset)?;
        assert!(prompts[0].1.contains("Two sites with particle monitors."));

        let good_requests = plan(vec![planned(
            "Hourly",
            "Aggregate `particle-monitor_PM2.5` by site with the mean, as a line plot.",
        )]);
        let short_requests = plan(vec![planned("Hourly", "Aggregate PM2.5 by site.")]);
        let score_with = |sites: &str, wind: &str, views: Option<view_bundle::Views>| {
            let (sites, wind) = (sites.to_owned(), wind.to_owned());
            score(
                &set,
                &dataset,
                |case| match case.id.as_str() {
                    "sites" => Some(sites.clone()),
                    "wind" => Some(wind.clone()),
                    _ => None,
                },
                |case| views.clone().filter(|_| case.id == "sites"),
            )
        };
        let outcomes = score_with(&good_requests, &plan(Vec::new()), None)?;
        let verdicts: Vec<_> = outcomes.iter().map(|o| o.verdict).collect();
        assert_eq!(
            verdicts,
            [PlanVerdict::Good, PlanVerdict::Good, PlanVerdict::Missing]
        );
        assert_eq!(outcomes[0].judged_on_made, Some(false));
        assert_eq!(outcomes[1].judged_on_made, None);

        let outcomes = score_with(&short_requests, &good_requests, None)?;
        assert_eq!(outcomes[0].verdict, PlanVerdict::Misses);
        assert_eq!(
            outcomes[0].note,
            "No view asks for column particle-monitor_PM2.5, line plot, statistic mean"
        );
        assert_eq!(outcomes[1].verdict, PlanVerdict::WrongSize);

        // Made views are judged on their steps, whatever their requests say.
        let views: view_bundle::Views = serde_json::from_value(serde_json::json!({
            "format": "sensor-workbench-views", "version": 1,
            "views": [{"name": "Hourly", "layout": "full", "steps": [
                {"operation": "aggregate", "specification": {"group_by": ["site"],
                 "values": ["particle-monitor_PM2.5"], "statistics": ["mean"],
                 "time": null, "confidence": 95, "time_basis": "source_local"}},
                {"operation": "plot", "edit": {"section": "general", "settings":
                 {"plot_type": "bar", "x": ["site"], "y": ["particle-monitor_PM2.5_mean"]}}}
            ]}]
        }))?;
        let outcomes = score_with(&short_requests, &plan(Vec::new()), Some(views))?;
        assert_eq!(outcomes[0].judged_on_made, Some(true));
        assert_eq!(outcomes[0].note, "No view makes line plot");

        let too_many = plan((1..=4).map(|n| planned(&format!("V{n}"), "r")).collect());
        let outcomes = score_with(&too_many, "no plan", None)?;
        assert_eq!(outcomes[0].verdict, PlanVerdict::WrongSize);
        assert_eq!(outcomes[0].note, "4 views, not 1 to 3");
        assert_eq!(outcomes[1].verdict, PlanVerdict::Unreadable);
        let problems = plan(vec![planned("Hourly", " ")]);
        let outcomes = score_with(&problems, &plan(Vec::new()), None)?;
        assert_eq!(outcomes[0].verdict, PlanVerdict::Problems);

        let report = report(&outcomes);
        assert!(
            report.contains("| compare | 2 | 1 | 100% | 0% |"),
            "{report}"
        );
        assert!(
            report.contains("| wind | impossible | good | 0 | – | – | – | Why. |"),
            "{report}"
        );
        Ok(())
    }
}
