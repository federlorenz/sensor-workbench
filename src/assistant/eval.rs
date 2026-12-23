//! A set of requests to try an assistant on. Each comes with a reference
//! answer, and says what of the answer's result a reply's result must match:
//! the rows, a column's values, the plot's settings, and so on. Replies are
//! judged by what their steps make, not by how they are written, so two
//! different ways to the same table both count.
//!
//! Replies come from files for now, one per request, written by hand from
//! any assistant; a model the app talks to can fill them in the same way.
use super::{
    check,
    connection::{ask_for_steps, Connection},
    links, parse_reply, prompt_in_style, steps_for, PromptStyle,
};
use crate::{
    dataset::{Condition, Value},
    model::Revision,
    query::ViewIndex,
    table_view::{TableEdit, TableHistory, TableLayout},
};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt::Write as _, path::Path};

/// A set of requests, from a TOML file.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvalSet {
    /// The dataset the requests are about: "demo", or the path of a saved
    /// dataset, relative to the set's file.
    #[serde(default = "demo")]
    pub dataset: String,
    #[serde(rename = "case")]
    pub cases: Vec<Case>,
}

fn demo() -> String {
    "demo".into()
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Case {
    /// A short name, unique in the set, used for the reply's file name.
    pub id: String,
    pub category: String,
    pub request: String,
    /// The view the request is made in: "full" (the default) or
    /// "simplified".
    #[serde(default)]
    pub layout: Layout,
    /// Steps the view has before the request, as a JSON list.
    #[serde(default)]
    pub before: Option<String>,
    /// The reference answer: a JSON list of steps. An empty list means the
    /// request should get no steps, such as one about a column the data
    /// does not have.
    pub answer: String,
    /// What a reply's result must match of the reference's:
    /// - `rows`: the number of rows.
    /// - `columns`: the columns shown, in order.
    /// - `values:C`: column C's values, in any order.
    /// - `order:C`: column C's values, in order.
    /// - `same:C`: some column, named anything, with the values of the
    ///   reference's column C in order, such as a calculated column.
    /// - `plot`: the plot type, its axes and colour columns and its groups.
    /// - `plot:PATH`: a plot setting, such as `components.map_marks` or
    ///   `references.lines.0.value`.
    /// - `highlights`: the cells the highlights colour, whatever their
    ///   colours and however their rules are written.
    #[serde(default, rename = "match")]
    pub matches: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    #[default]
    Full,
    Simplified,
}

impl Layout {
    fn table(self) -> TableLayout {
        match self {
            Self::Full => TableLayout::Full,
            Self::Simplified => TableLayout::Simplified,
        }
    }
}

impl EvalSet {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("Could not read {}", path.display()))?;
        let set: Self =
            toml::from_str(&text).with_context(|| format!("Could not read {}", path.display()))?;
        let mut ids = std::collections::BTreeSet::new();
        for case in &set.cases {
            ensure!(ids.insert(&case.id), "Two requests are named {:?}", case.id);
            ensure!(
                !case.id.is_empty()
                    && case
                        .id
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
                "Request names take letters, digits, - and _: {:?}",
                case.id
            );
        }
        Ok(set)
    }
}

/// A case's view before the request.
fn starting_history(case: &Case, revision: &Revision) -> Result<TableHistory> {
    let mut history = TableHistory::new(case.layout.table());
    if let Some(before) = &case.before {
        let steps: Vec<TableEdit> = serde_json::from_str(before)
            .with_context(|| format!("{}: its steps before could not be read", case.id))?;
        let checked = check(&history, revision, &steps);
        let problems = checked.problems().unwrap_or_default();
        history = checked
            .history
            .with_context(|| format!("{}: its steps before do not fit: {problems}", case.id))?;
    }
    Ok(history)
}

/// The prompt for each request in `style`, by the request's name.
pub fn prompts(
    set: &EvalSet,
    revision: &Revision,
    style: PromptStyle,
) -> Result<Vec<(String, String)>> {
    set.cases
        .iter()
        .map(|case| {
            let history = starting_history(case, revision)?;
            Ok((
                case.id.clone(),
                prompt_in_style(revision, &history, &case.request, style)?,
            ))
        })
        .collect()
}

/// How a reply to one request did.
#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub id: String,
    pub category: String,
    pub verdict: Verdict,
    /// What went wrong, or the assistant's explanation.
    pub note: String,
    /// How asking the model went, when the app asked it.
    pub log: Option<RunLog>,
}

/// How the app asked a model for one request: each round, the first with
/// the request and the rest with corrections. Kept as `ID.rounds.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RunLog {
    pub model: String,
    pub prompt: String,
    pub rounds: Vec<RoundLog>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RoundLog {
    pub seconds: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    /// Why the reply could not be used, as sent back to the model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problems: Option<String>,
    pub reply: String,
}

impl RunLog {
    pub fn seconds(&self) -> f64 {
        self.rounds.iter().map(|round| round.seconds).sum()
    }

    pub fn tokens(&self) -> (u64, u64) {
        self.rounds.iter().fold((0, 0), |(input, output), round| {
            (
                input + round.input_tokens.unwrap_or(0),
                output + round.output_tokens.unwrap_or(0),
            )
        })
    }
}

/// The run log of request `id` in `folder`, if the app asked a model.
pub fn run_log(folder: &Path, id: &str) -> Option<RunLog> {
    let text = std::fs::read_to_string(folder.join(format!("{id}.rounds.json"))).ok()?;
    serde_json::from_str(&text).ok()
}

/// Ask a model each request of the set, and save its prompt, its last
/// reply and the rounds' log in `folder`. Requests that already have a
/// reply there are skipped, so a run that stopped carries on, unless
/// `again`. `progress` hears about each request as it is done.
#[allow(clippy::too_many_arguments)]
pub fn run(
    set: &EvalSet,
    revision: &Revision,
    connection: &Connection,
    key: Option<&str>,
    style: PromptStyle,
    folder: &Path,
    again: bool,
    mut progress: impl FnMut(&str),
) -> Result<()> {
    std::fs::create_dir_all(folder)
        .with_context(|| format!("Could not make {}", folder.display()))?;
    for case in &set.cases {
        if !again && reply_file(folder, &case.id).is_some() {
            progress(&format!("{}: already has a reply", case.id));
            continue;
        }
        let history = starting_history(case, revision)?;
        let prompt = prompt_in_style(revision, &history, &case.request, style)?;
        std::fs::write(folder.join(format!("{}.prompt.md", case.id)), &prompt)?;
        let attempt = ask_for_steps(
            connection,
            key,
            revision,
            &history,
            &case.request,
            style,
            &links::AssistantLinks::default(),
            &|| false,
        )
        .with_context(|| format!("{}: could not ask the model", case.id))?;
        let log = RunLog {
            model: connection.model.clone(),
            prompt: style.name().to_owned(),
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
            folder.join(format!("{}.rounds.json", case.id)),
            serde_json::to_string_pretty(&log)? + "\n",
        )?;
        std::fs::write(
            folder.join(format!("{}.reply.txt", case.id)),
            attempt.text(),
        )?;
        let mut note = format!(
            "{}: {} round{}, {:.1} s",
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
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    /// No reply was given.
    Missing,
    /// The reply's steps could not be read.
    Unreadable,
    /// A step does not fit the view.
    DoesNotFit,
    /// The steps fit, but their result differs from the reference's.
    Wrong,
    Correct,
}

impl Verdict {
    pub fn label(self) -> &'static str {
        match self {
            Self::Missing => "no reply",
            Self::Unreadable => "unreadable",
            Self::DoesNotFit => "does not fit",
            Self::Wrong => "wrong",
            Self::Correct => "correct",
        }
    }
}

/// Judge each request's reply, given by `reply` (None when there is none).
pub fn score(
    set: &EvalSet,
    workspace: &Path,
    revision: &Revision,
    mut reply: impl FnMut(&Case) -> Option<String>,
) -> Result<Vec<Outcome>> {
    let mut outcomes = Vec::new();
    for case in &set.cases {
        let history = starting_history(case, revision)?;
        let answer: Vec<TableEdit> = serde_json::from_str(&case.answer)
            .with_context(|| format!("{}: its answer could not be read", case.id))?;
        let checked = check(&history, revision, &answer);
        let problems = checked.problems().unwrap_or_default();
        let reference = checked
            .history
            .with_context(|| format!("{}: its answer does not fit: {problems}", case.id))?;
        let (verdict, note) = match reply(case) {
            None => (Verdict::Missing, String::new()),
            Some(text) => judge(
                case, &answer, &reference, &history, &text, workspace, revision,
            )
            .with_context(|| format!("{}: could not be judged", case.id))?,
        };
        outcomes.push(Outcome {
            id: case.id.clone(),
            category: case.category.clone(),
            verdict,
            note,
            log: None,
        });
    }
    Ok(outcomes)
}

fn judge(
    case: &Case,
    answer: &[TableEdit],
    reference: &TableHistory,
    history: &TableHistory,
    text: &str,
    workspace: &Path,
    revision: &Revision,
) -> Result<(Verdict, String)> {
    let reply = match parse_reply(text) {
        Ok(reply) => reply,
        Err(error) => return Ok((Verdict::Unreadable, one_line(&format!("{error:#}")))),
    };
    let explanation = one_line(&reply.explanation);
    if answer.is_empty() || reply.steps.is_empty() {
        return Ok(if answer.is_empty() == reply.steps.is_empty() {
            (Verdict::Correct, explanation)
        } else if answer.is_empty() {
            (Verdict::Wrong, "Expected no steps".into())
        } else {
            (Verdict::Wrong, format!("No steps: {explanation}"))
        });
    }
    let checked = check(history, revision, &steps_for(history, &reply));
    let Some(candidate) = checked.history else {
        return Ok((
            Verdict::DoesNotFit,
            one_line(&checked.problems().unwrap_or_default()),
        ));
    };
    let expected = Made::new(reference, workspace, revision);
    let actual = Made::new(&candidate, workspace, revision);
    let mut differences = Vec::new();
    for rule in &case.matches {
        if let Some(difference) = compare(rule, &expected, &actual)? {
            differences.push(difference);
        }
    }
    Ok(if differences.is_empty() {
        (Verdict::Correct, explanation)
    } else {
        (Verdict::Wrong, one_line(&differences.join(" ")))
    })
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What a view's steps make: its table, read lazily, its plot settings
/// and its highlights.
struct Made<'a> {
    history: &'a TableHistory,
    workspace: &'a Path,
    revision: &'a Revision,
    table: std::cell::OnceCell<(Vec<String>, Vec<Vec<Value>>)>,
}

impl<'a> Made<'a> {
    fn new(history: &'a TableHistory, workspace: &'a Path, revision: &'a Revision) -> Self {
        Self {
            history,
            workspace,
            revision,
            table: std::cell::OnceCell::new(),
        }
    }

    fn table(&self) -> Result<&(Vec<String>, Vec<Vec<Value>>)> {
        if let Some(table) = self.table.get() {
            return Ok(table);
        }
        let index = ViewIndex::new(self.workspace, self.revision, &self.history.settings()?)?;
        let rows = index.read(self.workspace, self.revision, 0..index.row_count())?;
        Ok(self.table.get_or_init(|| (index.fields().to_vec(), rows)))
    }

    fn column(&self, name: &str) -> Result<Option<Vec<&Value>>> {
        let (fields, rows) = self.table()?;
        Ok(fields
            .iter()
            .position(|field| field == name)
            .map(|index| rows.iter().map(|row| &row[index]).collect()))
    }

    fn plot(&self) -> Result<serde_json::Value> {
        let plot = self.history.plot_settings();
        Ok(serde_json::json!({
            "general": serde_json::to_value(&plot.general)?,
            "groups": plot.groups,
            "legend": serde_json::to_value(&plot.legend)?,
            "visual": serde_json::to_value(&plot.visual)?,
            "canvas": serde_json::to_value(&plot.canvas)?,
            "panel": serde_json::to_value(&plot.panel)?,
            "components": serde_json::to_value(&plot.components)?,
            "axes": serde_json::to_value(&plot.axes)?,
            "references": serde_json::to_value(&plot.references)?,
            "style": serde_json::to_value(&plot.style)?,
        }))
    }
}

impl Made<'_> {
    /// Which cells of each column the highlights colour, whatever their
    /// colours and however their rules are written.
    fn highlighted(&self) -> Result<BTreeMap<String, Vec<bool>>> {
        let (fields, rows) = self.table()?;
        let mut cells = BTreeMap::<String, Vec<bool>>::new();
        for highlight in self.history.highlights() {
            let Some(index) = fields.iter().position(|field| *field == highlight.field) else {
                continue;
            };
            let regex = match &highlight.condition {
                Some(Condition::Regex(pattern)) => Some(regex::Regex::new(pattern)?),
                _ => None,
            };
            let column = cells
                .entry(highlight.field.clone())
                .or_insert_with(|| vec![false; rows.len()]);
            for (cell, row) in column.iter_mut().zip(rows) {
                *cell |= highlight.colors(&row[index], regex.as_ref());
            }
        }
        cells.retain(|_, column| column.iter().any(|cell| *cell));
        Ok(cells)
    }
}

/// Values compared as text, with numbers to nine significant digits so
/// that the same sum worked out in another order still matches.
fn key(value: &Value) -> String {
    match value {
        Value::Number(number) if number.is_finite() && *number != 0.0 => {
            let digits = 8 - number.abs().log10().floor() as i32;
            let scale = 10f64.powi(digits);
            format!("n{}", (number * scale).round() / scale)
        }
        Value::Number(number) => format!("n{number}"),
        other => format!("{other:?}"),
    }
}

fn keys(values: &[&Value]) -> Vec<String> {
    values.iter().map(|value| key(value)).collect()
}

fn compare(rule: &str, expected: &Made, actual: &Made) -> Result<Option<String>> {
    let (kind, argument) = rule.split_once(':').unwrap_or((rule, ""));
    Ok(match (kind, argument) {
        ("rows", "") => {
            let (expected, actual) = (expected.table()?.1.len(), actual.table()?.1.len());
            (expected != actual).then(|| format!("{actual} rows, expected {expected}."))
        }
        ("columns", "") => {
            let (expected, actual) = (&expected.table()?.0, &actual.table()?.0);
            (expected != actual).then(|| format!("Columns {actual:?}, expected {expected:?}."))
        }
        ("values" | "order", column) if !column.is_empty() => {
            let wanted = expected
                .column(column)?
                .with_context(|| format!("The answer has no column {column:?}"))?;
            match actual.column(column)? {
                None => Some(format!("No column {column:?}.")),
                Some(got) => {
                    let (mut wanted, mut got) = (keys(&wanted), keys(&got));
                    if kind == "values" {
                        wanted.sort();
                        got.sort();
                    }
                    (wanted != got).then(|| {
                        format!(
                            "Column {column:?} has other values{}.",
                            if kind == "order" { " or order" } else { "" }
                        )
                    })
                }
            }
        }
        ("same", column) if !column.is_empty() => {
            let wanted = keys(
                &expected
                    .column(column)?
                    .with_context(|| format!("The answer has no column {column:?}"))?,
            );
            let (fields, rows) = actual.table()?;
            let found = (0..fields.len()).any(|index| {
                rows.len() == wanted.len()
                    && rows
                        .iter()
                        .zip(&wanted)
                        .all(|(row, want)| key(&row[index]) == *want)
            });
            (!found).then(|| format!("No column has the values of {column:?}."))
        }
        ("plot", "") => {
            let (expected, actual) = (expected.plot()?, actual.plot()?);
            let mut differences = Vec::new();
            for path in [
                "general.plot_type",
                "general.x",
                "general.y",
                "general.color",
                "general.rows",
                "groups",
            ] {
                let (want, got) = (
                    as_set(lookup(&expected, path)),
                    as_set(lookup(&actual, path)),
                );
                if want != got {
                    differences.push(format!("Plot {path} is {got}, expected {want}."));
                }
            }
            (!differences.is_empty()).then(|| differences.join(" "))
        }
        ("plot", path) => {
            let (expected, actual) = (expected.plot()?, actual.plot()?);
            let want = lookup(&expected, path)
                .with_context(|| format!("The plot has no setting {path:?}"))?;
            let got = lookup(&actual, path);
            (got != Some(want)).then(|| {
                format!(
                    "Plot {path} is {}, expected {want}.",
                    got.map_or("missing".into(), ToString::to_string)
                )
            })
        }
        ("highlights", "") => {
            let (want, got) = (expected.highlighted()?, actual.highlighted()?);
            (want != got).then(|| {
                let columns = |cells: &BTreeMap<String, Vec<bool>>| {
                    cells
                        .iter()
                        .map(|(column, rows)| {
                            format!("{column} ({})", rows.iter().filter(|cell| **cell).count())
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                format!(
                    "Highlighted cells by column: {}, expected {}.",
                    columns(&got),
                    columns(&want)
                )
            })
        }
        _ => bail!("Unknown match rule {rule:?}"),
    })
}

fn lookup<'v>(value: &'v serde_json::Value, path: &str) -> Option<&'v serde_json::Value> {
    path.split('.')
        .try_fold(value, |value, key| match key.parse::<usize>() {
            Ok(index) => value.get(index),
            Err(_) => value.get(key),
        })
}

/// A list as a sorted set, so that axis columns given in another order
/// match; other values as they are.
fn as_set(value: Option<&serde_json::Value>) -> String {
    match value {
        None => "[]".into(),
        Some(serde_json::Value::Array(items)) => {
            let mut items: Vec<String> = items.iter().map(ToString::to_string).collect();
            items.sort();
            format!("[{}]", items.join(","))
        }
        Some(other) => other.to_string(),
    }
}

/// A Markdown report: a summary by category, then each request.
pub fn report(outcomes: &[Outcome]) -> String {
    let mut by_category = BTreeMap::<&str, Vec<&Outcome>>::new();
    for outcome in outcomes {
        by_category
            .entry(&outcome.category)
            .or_default()
            .push(outcome);
    }
    let logs: Vec<&RunLog> = outcomes
        .iter()
        .filter_map(|outcome| outcome.log.as_ref())
        .collect();
    let asked = !logs.is_empty();
    let mut text = String::from("# Assistant evaluation\n\n");
    if asked {
        let mut models: Vec<String> = logs
            .iter()
            .map(|log| format!("{} ({} prompt)", log.model, log.prompt))
            .collect();
        models.sort();
        models.dedup();
        let (input, output) = logs.iter().fold((0, 0), |(input, output), log| {
            let (more_in, more_out) = log.tokens();
            (input + more_in, output + more_out)
        });
        let _ = writeln!(
            text,
            "Asked {}. {} requests took {:.0} s in all, {} tokens in and {} out.\n",
            models.join(", "),
            logs.len(),
            logs.iter().map(|log| log.seconds()).sum::<f64>(),
            input,
            output
        );
    }
    let row = |name: &str, outcomes: &[&Outcome]| {
        let count = |test: fn(Verdict) -> bool| {
            outcomes
                .iter()
                .filter(|outcome| test(outcome.verdict))
                .count()
        };
        let answered = count(|verdict| verdict != Verdict::Missing);
        let mut row = format!(
            "| {name} | {} | {answered} | {} | {} | {} |",
            outcomes.len(),
            percent(count(|verdict| verdict >= Verdict::Wrong), answered),
            percent(count(|verdict| verdict == Verdict::Correct), answered),
            percent(count(|verdict| verdict == Verdict::Correct), outcomes.len()),
        );
        if asked {
            let logs: Vec<&RunLog> = outcomes
                .iter()
                .filter_map(|outcome| outcome.log.as_ref())
                .collect();
            let mut seconds: Vec<f64> = logs.iter().map(|log| log.seconds()).collect();
            seconds.sort_by(f64::total_cmp);
            let rounds: usize = logs.iter().map(|log| log.rounds.len()).sum();
            let _ = write!(
                row,
                " {} | {} |",
                if logs.is_empty() {
                    "–".to_owned()
                } else {
                    format!("{:.1}", rounds as f64 / logs.len() as f64)
                },
                seconds
                    .get(seconds.len() / 2)
                    .map_or("–".to_owned(), |median| format!("{median:.1}"))
            );
        }
        row + "\n"
    };
    text.push_str("| Category | Requests | Replies | Steps fit | Correct | Correct of all |");
    text.push_str(if asked { " Rounds | Seconds |\n" } else { "\n" });
    text.push_str("|---|---:|---:|---:|---:|---:|");
    text.push_str(if asked { "---:|---:|\n" } else { "\n" });
    for (category, outcomes) in &by_category {
        text.push_str(&row(category, outcomes));
    }
    let all: Vec<&Outcome> = outcomes.iter().collect();
    text.push_str(&row("**All**", &all));
    if asked {
        text.push_str(
            "\nRounds is the mean number of times the model was asked, counting \
             corrections; Seconds the median time for a request.\n",
        );
    }
    text.push_str("\n| Request | Category | Verdict |");
    text.push_str(if asked { " Rounds | Seconds |" } else { "" });
    text.push_str(" Note |\n|---|---|---|");
    text.push_str(if asked { "---:|---:|" } else { "" });
    text.push_str("---|\n");
    for outcome in outcomes {
        let _ = write!(
            text,
            "| {} | {} | {} |",
            outcome.id,
            outcome.category,
            outcome.verdict.label()
        );
        if asked {
            let _ = match &outcome.log {
                Some(log) => write!(text, " {} | {:.1} |", log.rounds.len(), log.seconds()),
                None => write!(text, " – | – |"),
            };
        }
        let _ = writeln!(text, " {} |", outcome.note.replace('|', "\\|"));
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

/// The dataset a set's requests are about, open for as long as it is kept.
pub struct Dataset {
    pub document: crate::model::Document,
    pub revision: Revision,
    _demo: Option<tempfile::TempDir>,
    _workspace: Option<crate::project::ProjectWorkspace>,
}

impl Dataset {
    /// Open the demo, or the dataset at the path the set gives, relative to
    /// the set's file.
    pub fn open(set: &EvalSet, set_path: &Path) -> Result<Self> {
        Self::open_named(&set.dataset, set_path)
    }

    /// Open the demo, or the dataset at path `dataset`, relative to the
    /// set's file at `set_path`.
    pub fn open_named(dataset: &str, set_path: &Path) -> Result<Self> {
        if dataset == "demo" {
            let folder = tempfile::tempdir()?;
            let (document, revision) = crate::demo::open(folder.path())?;
            return Ok(Self {
                document,
                revision,
                _demo: Some(folder),
                _workspace: None,
            });
        }
        let path = set_path.parent().unwrap_or(Path::new("")).join(dataset);
        let (document, revision, workspace) = crate::project::open_document(&path)
            .with_context(|| format!("Could not open the set's dataset {}", path.display()))?;
        Ok(Self {
            document,
            revision,
            _demo: None,
            _workspace: workspace,
        })
    }

    pub fn workspace(&self) -> &Path {
        &self.document.workspace
    }
}

/// The file holding the reply to request `id` in `folder`, if there is
/// one: `ID.reply.txt`, `ID.reply.json` or `ID.reply.md`.
pub fn reply_file(folder: &Path, id: &str) -> Option<std::path::PathBuf> {
    ["txt", "json", "md"]
        .iter()
        .map(|extension| folder.join(format!("{id}.reply.{extension}")))
        .find(|path| path.is_file())
}
