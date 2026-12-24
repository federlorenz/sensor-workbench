//! Steps proposed for a view by an assistant, such as a language model:
//! what it is told about the view, the format its reply takes, and how the
//! steps in a reply are checked against the dataset before anything is
//! applied.
//!
//! Nothing here talks to a model. A reply can come from anywhere, including
//! a chat assistant the user copied the prompt to, and is applied only as
//! ordinary steps that the user can see, keep or undo.
use crate::{
    dataset::FieldKind,
    dataset::{Condition, Value},
    line_plot::column_unit,
    model::Revision,
    plot_view::{PlotEdit, PlotGeneral, PlotType},
    query::{table_field_kinds, view_columns},
    steps::{check_step, plot_issues},
    table_view::{
        Aggregation, OwnedFilter, Statistic, TableEdit, TableHistory, TableLayout, TableSettings,
        TimeBasis, TimeBin, TimeUnit,
    },
};
use anyhow::{bail, Context, Result};
use links::AssistantLinks;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub mod analysis;
pub mod connection;
pub mod eval;
pub mod links;
pub mod plan_eval;

/// What an assistant replies with: the steps to add to the view, in order,
/// and a short explanation for the user.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Reply {
    /// Steps to add after the view's current steps, in order. Empty when
    /// the request cannot be done with these steps, or needs a question
    /// answered first.
    pub steps: Vec<TableEdit>,
    /// One or two sentences for the user: what the steps do, or why there
    /// are none.
    #[serde(default)]
    pub explanation: String,
    /// The steps as the reply wrote them, to tell the plot settings it gave
    /// from those it left out.
    #[serde(skip)]
    #[schemars(skip)]
    pub given: Vec<serde_json::Value>,
}

/// The reply's steps, with the plot settings a step leaves out kept from
/// the view: a step that sets some of a plot section's settings changes
/// only those. The plot type and axes, and the groups, are set whole, as
/// are the settings of a step read some other way.
pub fn steps_for(history: &TableHistory, reply: &Reply) -> Vec<TableEdit> {
    let mut view = history.clone();
    let mut steps = Vec::new();
    for (index, step) in reply.steps.iter().enumerate() {
        let step = match (step, reply.given.get(index)) {
            (TableEdit::Plot { edit }, Some(given)) => {
                with_current_settings(edit, given, &view.plot_settings())
                    .unwrap_or_else(|| step.clone())
            }
            _ => step.clone(),
        };
        // Later steps build on this one; past one that does not fit, the
        // rest are as given, for the check to report.
        let _ = view.push(step.clone());
        steps.push(step);
    }
    steps
}

/// A plot step's section with the settings the reply gave laid over the
/// view's current ones.
fn with_current_settings(
    edit: &PlotEdit,
    given: &serde_json::Value,
    plot: &crate::plot_view::PlotSettings,
) -> Option<TableEdit> {
    let (key, current) = match edit {
        PlotEdit::Legend { .. } => ("settings", serde_json::to_value(&plot.legend)),
        PlotEdit::Visual { .. } => ("settings", serde_json::to_value(&plot.visual)),
        PlotEdit::Canvas { .. } => ("settings", serde_json::to_value(&plot.canvas)),
        PlotEdit::Panel { .. } => ("settings", serde_json::to_value(&plot.panel)),
        PlotEdit::Components { .. } => ("settings", serde_json::to_value(&plot.components)),
        PlotEdit::Axes { .. } => ("settings", serde_json::to_value(&plot.axes)),
        PlotEdit::References { .. } => ("settings", serde_json::to_value(&plot.references)),
        PlotEdit::Style { .. } => ("style", serde_json::to_value(&plot.style)),
        _ => return None,
    };
    let mut section = current.ok()?;
    let given_edit = given.get("edit")?;
    for (name, value) in given_edit.get(key)?.as_object()? {
        section.as_object_mut()?.insert(name.clone(), value.clone());
    }
    let mut edit = given_edit.clone();
    *edit.get_mut(key)? = section;
    let edit = serde_json::from_value(edit).ok()?;
    Some(TableEdit::Plot { edit })
}

/// The format of a reply, as a JSON Schema: every step the view's history
/// can hold, with its fields and their descriptions.
pub fn reply_format() -> serde_json::Value {
    serde_json::to_value(schemars::schema_for!(Reply)).expect("a schema serialises")
}

/// How calculated column expressions are written, from the help.
const CALCULATIONS: &str = include_str!("../help/calculations.md");

/// Above this many columns, only those that the request or the view's steps
/// mention are described; the rest are listed by name.
const DESCRIBED_COLUMNS: usize = 60;
/// The most values listed for a metadata column.
const LISTED_VALUES: usize = 12;

/// Instructions, the reply format and the view's context, ready to give to
/// an assistant with the user's request.
pub fn prompt(revision: &Revision, history: &TableHistory, request: &str) -> Result<String> {
    prompt_in_style(revision, history, request, PromptStyle::default())
}

/// The reply format in `style`, with the step that uses the project's
/// `links` if there are any.
pub fn reply_format_with(style: PromptStyle, links: &AssistantLinks) -> serde_json::Value {
    let mut format = reply_format();
    links.add_to_format(&mut format);
    in_style(format, style)
}

/// How much of the reply format a prompt explains, to compare what helps
/// assistants.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PromptStyle {
    /// The whole format with its descriptions, and a guide to how steps
    /// work. The app copies this one.
    #[default]
    Full,
    /// The whole format, without its descriptions or the guide: what a
    /// schema alone tells an assistant.
    Bare,
    /// The format without the plot's styling sections (style, look,
    /// legend, visual and canvas), with descriptions and the guide: about a
    /// fifth shorter, for models with little room.
    Compact,
}

impl PromptStyle {
    pub const ALL: [Self; 3] = [Self::Full, Self::Bare, Self::Compact];

    pub fn name(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Bare => "bare",
            Self::Compact => "compact",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|style| style.name() == name)
    }
}

/// The plot sections a compact prompt leaves out: how the plot looks, not
/// what it shows.
const STYLING_SECTIONS: [&str; 5] = ["style", "look", "legend", "visual", "canvas"];

/// The reply format as a prompt in `style` gives it.
pub fn reply_format_in_style(style: PromptStyle) -> serde_json::Value {
    in_style(reply_format(), style)
}

fn in_style(mut format: serde_json::Value, style: PromptStyle) -> serde_json::Value {
    match style {
        PromptStyle::Full => {}
        PromptStyle::Bare => strip_descriptions(&mut format),
        PromptStyle::Compact => {
            if let Some(serde_json::Value::Array(sections)) =
                format.pointer_mut("/$defs/PlotEdit/oneOf")
            {
                sections.retain(|section| {
                    section
                        .pointer("/properties/section/const")
                        .and_then(serde_json::Value::as_str)
                        .is_none_or(|name| !STYLING_SECTIONS.contains(&name))
                });
            }
            prune_definitions(&mut format);
        }
    }
    format
}

fn strip_descriptions(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(object) => {
            object.remove("description");
            object.values_mut().for_each(strip_descriptions);
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(strip_descriptions),
        _ => {}
    }
}

/// Remove the definitions nothing refers to any more.
fn prune_definitions(format: &mut serde_json::Value) {
    fn references(value: &serde_json::Value, found: &mut Vec<String>) {
        match value {
            serde_json::Value::Object(object) => {
                if let Some(serde_json::Value::String(target)) = object.get("$ref") {
                    if let Some(name) = target.strip_prefix("#/$defs/") {
                        found.push(name.to_owned());
                    }
                }
                object.values().for_each(|value| references(value, found));
            }
            serde_json::Value::Array(items) => {
                items.iter().for_each(|value| references(value, found))
            }
            _ => {}
        }
    }
    let Some(definitions) = format.get("$defs").cloned() else {
        return;
    };
    let mut root = format.clone();
    if let Some(object) = root.as_object_mut() {
        object.remove("$defs");
    }
    let mut reached = BTreeSet::new();
    let mut pending = Vec::new();
    references(&root, &mut pending);
    while let Some(name) = pending.pop() {
        if reached.insert(name.clone()) {
            if let Some(definition) = definitions.get(&name) {
                references(definition, &mut pending);
            }
        }
    }
    if let Some(serde_json::Value::Object(definitions)) = format.get_mut("$defs") {
        definitions.retain(|name, _| reached.contains(name));
    }
}

/// How steps work, beyond what the format's descriptions say.
const GUIDE: &str = "\
- Steps apply in order, each to the table the steps before it made. The \
view's current steps are listed under \"Steps so far\"; yours are added \
after them.
- Name columns exactly as they are listed under \"Columns\", or as your own \
steps name them. A new column's name must differ from every other column's.
- Values are written with their type: {\"Text\": \"site-a\"}, \
{\"Number\": 15.0}, {\"Bool\": true}, {\"Timestamp\": 1767657600000}, \
{\"Duration\": 3600000}, or \"Missing\" for a blank. A condition's value \
must have its column's type.
- Datetimes are milliseconds since 1970-01-01 00:00 on the table's clock: \
when the table shows each source's local time, write local dates and times \
as if they were UTC. Durations are in milliseconds.
- An aggregate step replaces the table with its summary, whose only columns \
are the group_by columns, then window_start (with time windows), \
event_start, event_end and event_duration (with events) and the calendar \
parts (such as hour_of_day), then <value column>_<statistic> for each value \
column and statistic, such as particle-monitor_PM2.5_mean. The steps after \
it, plots included, use these names. Give it the table's time basis.
- A plot step sets one section of the plot's settings and replaces that \
whole section. The plot draws the table's rows, after its filters and \
aggregation, so filter or aggregate the table to change what is drawn.
- Do only what the request asks for. Settings you leave out take their \
defaults.
";

/// Instructions, the reply format in `style`, examples and the view's
/// context, ready to give to an assistant with the user's request.
pub fn prompt_in_style(
    revision: &Revision,
    history: &TableHistory,
    request: &str,
    style: PromptStyle,
) -> Result<String> {
    prompt_with(
        revision,
        history,
        request,
        style,
        &AssistantLinks::default(),
    )
}

/// [`prompt_in_style`], with the project's `links` to use.
pub fn prompt_with(
    revision: &Revision,
    history: &TableHistory,
    request: &str,
    style: PromptStyle,
    links: &AssistantLinks,
) -> Result<String> {
    let parts = prompt_parts(revision, history, request, style, links)?;
    Ok(parts.fixed + &parts.view)
}

/// A prompt in two parts: what is the same for every request in a style,
/// which servers can keep from one request to the next, and the view's
/// context with the request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptParts {
    pub fixed: String,
    pub view: String,
}

pub fn prompt_parts(
    revision: &Revision,
    history: &TableHistory,
    request: &str,
    style: PromptStyle,
    links: &AssistantLinks,
) -> Result<PromptParts> {
    let format = serde_json::to_string(&reply_format_with(style, links))?;
    let guide = match style {
        PromptStyle::Bare => String::new(),
        _ => format!("# How steps work\n\n{GUIDE}\n"),
    };
    let fixed = format!(
        "You set up tables and plots in SWBench, an app for sensor \
         logfiles, by proposing steps for one of its views. The app checks \
         your steps against the dataset and shows them to the user, who \
         decides whether to keep them.\n\
         \n\
         Reply with one JSON object and nothing else, in this format: \
         {{\"steps\": [...], \"explanation\": \"...\"}}. Each step is added \
         after the view's current steps, in order. Use only the columns \
         listed below, and columns that your own steps add. Keep the \
         explanation to one or two plain sentences. If the request cannot be \
         done with these steps, or you need to ask the user something first, \
         reply with no steps and say why in the explanation.\n\
         \n\
         # Reply format (JSON Schema)\n\
         \n\
         {format}\n\
         \n\
         {guide}\
         # Examples\n\
         \n\
         {}\n\
         # Calculated column expressions\n\
         \n\
         {CALCULATIONS}\n",
        examples()?,
    );
    Ok(PromptParts {
        fixed,
        view: context(revision, history, request, links)?,
    })
}

/// Example replies, made from real steps so that they always match the
/// format. The column names are made up.
fn examples() -> Result<String> {
    let aggregation = Aggregation {
        group_by: vec!["site".into()],
        values: vec!["monitor_PM2.5".into()],
        statistics: vec![Statistic::Mean],
        time: Some(TimeBin {
            field: "timestamp".into(),
            amount: 1,
            unit: TimeUnit::Hour,
        }),
        calendar: None,
        completeness: None,
        events: None,
        threshold: None,
        time_basis: TimeBasis::default(),
        confidence: Aggregation::DEFAULT_CONFIDENCE,
        empty_windows: false,
    };
    // An aggregation's table has only its output columns.
    let outputs: Vec<String> = aggregation.output_names().collect();
    let (start, mean) = (outputs[1].clone(), outputs[2].clone());
    let examples = [
        (
            "Only site-a",
            Reply {
                steps: vec![TableEdit::AddFilter {
                    filter: OwnedFilter {
                        field: "site".into(),
                        condition: Condition::Eq(Value::Text("site-a".into())),
                    },
                }],
                explanation: "Keeps the readings from site-a.".into(),
                ..Reply::default()
            },
        ),
        (
            "Hourly mean PM2.5 for each site, as a line plot",
            Reply {
                steps: vec![
                    TableEdit::Aggregate {
                        specification: aggregation,
                    },
                    TableEdit::Plot {
                        edit: PlotEdit::General {
                            settings: PlotGeneral {
                                plot_type: PlotType::Line,
                                x: vec![start],
                                y: vec![mean],
                                ..PlotGeneral::default()
                            },
                        },
                    },
                    TableEdit::Plot {
                        edit: PlotEdit::Grouping {
                            columns: ["site".to_owned()].into(),
                        },
                    },
                ],
                explanation: format!(
                    "Averages PM2.5 for each site in hourly windows, then plots the \
                     means over time with a line for each site. The aggregated \
                     table's columns are {}.",
                    outputs.join(", ")
                ),
                ..Reply::default()
            },
        ),
        (
            "Plot the wind speed",
            Reply {
                steps: Vec::new(),
                explanation: "This view has no wind speed column.".into(),
                ..Reply::default()
            },
        ),
    ];
    let mut text = String::new();
    for (request, reply) in examples {
        text.push_str(&format!(
            "Request: {request}\nReply: {}\n\n",
            serde_json::to_string(&reply)?
        ));
    }
    Ok(text)
}

/// What the view holds, for an assistant: the dataset's sources and
/// metadata, the table's columns with their types and units, the steps so
/// far and the request.
pub fn context(
    revision: &Revision,
    history: &TableHistory,
    request: &str,
    links: &AssistantLinks,
) -> Result<String> {
    let settings = history.settings()?;
    let mut text = String::new();
    dataset_section(&mut text, revision);
    table_section(&mut text, revision, history, &settings, request)?;
    text.push_str(&links.section(|names| mentioned_columns(names, history, request)));
    text.push_str("\n# Request\n\n");
    text.push_str(request.trim());
    text.push('\n');
    Ok(text)
}

pub(crate) fn dataset_section(text: &mut String, revision: &Revision) {
    let mut schemas = BTreeMap::<String, usize>::new();
    for source in &revision.sources {
        *schemas
            .entry(format!("{} v{}", source.schema.id, source.schema.version))
            .or_default() += 1;
    }
    let schemas = schemas
        .iter()
        .map(|(schema, count)| format!("{schema} ({count})"))
        .collect::<Vec<_>>()
        .join(", ");
    text.push_str("# Dataset\n\n");
    text.push_str(&format!(
        "{} sources, by schema: {schemas}.\n",
        revision.sources.len()
    ));
    let shards = revision.sources.iter().flat_map(|source| &source.shards);
    let rows: usize = shards.clone().map(|shard| shard.rows).sum();
    let start = shards.clone().filter_map(|shard| shard.min).min();
    let end = shards.filter_map(|shard| shard.max).max();
    if let (Some(start), Some(end)) = (start.and_then(utc), end.and_then(utc)) {
        text.push_str(&format!("{rows} readings, from {start} to {end} UTC.\n"));
    } else if start.is_none() && rows > 0 {
        text.push_str(&format!("{rows} rows, without times.\n"));
    }
}

fn utc(ms: i64) -> Option<String> {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|time| time.format("%Y-%m-%d %H:%M").to_string())
}

fn table_section(
    text: &mut String,
    revision: &Revision,
    history: &TableHistory,
    settings: &TableSettings,
    request: &str,
) -> Result<()> {
    let fields = view_columns(revision, settings).selected;
    let kinds = table_field_kinds(revision, settings, &fields)?;
    text.push_str("\n# Table\n\n");
    text.push_str(&format!(
        "The view starts from the {}, and shows time in {}.\n",
        match settings.layout {
            TableLayout::Simplified => "Simplified View (one column for each measurement)",
            _ => "Full View (one column for each schema's field)",
        },
        match settings.time_basis {
            TimeBasis::Utc => "UTC (time basis \"utc\")",
            _ => "each source's local time (time basis \"source_local\")",
        }
    ));
    let mentioned = mentioned_columns(&fields, history, request);
    columns_section(text, revision, settings, &fields, &kinds, &mentioned);
    let applied = &history.edits()[..history.cursor()];
    text.push_str("\n# Steps so far\n\n");
    if applied.is_empty() {
        text.push_str("None.\n");
    }
    for (index, step) in applied.iter().enumerate() {
        let written = match step.link() {
            // Its file is of no use to an assistant, which asks for links
            // in another way.
            Some(link) => {
                let names: Vec<_> = link.columns.iter().map(|column| &column.name).collect();
                format!("adds {}", serde_json::to_string(&names)?)
            }
            None => serde_json::to_string(step)?,
        };
        text.push_str(&format!("{}. {}: {written}\n", index + 1, step.label()));
    }
    Ok(())
}

/// The table's columns, with their types, units and metadata values. Above
/// [`DESCRIBED_COLUMNS`] columns, only those in `mentioned` are described,
/// and the rest are listed by name.
pub(crate) fn columns_section(
    text: &mut String,
    revision: &Revision,
    settings: &TableSettings,
    fields: &[String],
    kinds: &[FieldKind],
    mentioned: &BTreeSet<String>,
) {
    // Metadata values, from the sources, for the columns that hold them.
    let mut values = BTreeMap::<&str, BTreeSet<&str>>::new();
    for source in &revision.sources {
        for (tag, value) in &source.tags {
            values.entry(tag).or_default().insert(value);
        }
    }
    let described = |field: &String| fields.len() <= DESCRIBED_COLUMNS || mentioned.contains(field);
    text.push_str(&format!("\nColumns ({}):\n", fields.len()));
    for (field, kind) in fields.iter().zip(kinds) {
        if !described(field) {
            continue;
        }
        let mut line = format!("- `{field}`: {}", kind_name(*kind));
        if let Some(unit) = column_unit(revision, settings, field).filter(|unit| !unit.is_empty()) {
            line.push_str(&format!(", in {unit}"));
        }
        if let Some(values) = values.get(field.as_str()) {
            let shown: Vec<_> = values.iter().take(LISTED_VALUES).copied().collect();
            line.push_str(&format!("; values: {}", shown.join(", ")));
            if values.len() > shown.len() {
                line.push_str(&format!(" and {} more", values.len() - shown.len()));
            }
        }
        text.push_str(&line);
        text.push('\n');
    }
    let others: Vec<_> = fields
        .iter()
        .filter(|field| !described(field))
        .map(|field| format!("`{field}`"))
        .collect();
    if !others.is_empty() {
        text.push_str(&format!(
            "Other columns, by name only: {}\n",
            others.join(", ")
        ));
    }
}

fn kind_name(kind: FieldKind) -> &'static str {
    match kind {
        FieldKind::Text => "text",
        FieldKind::Boolean => "true/false",
        FieldKind::Number => "number",
        FieldKind::Timestamp => "date and time",
        FieldKind::Record => "whole number",
        FieldKind::Duration => "duration",
    }
}

/// Columns whose names share a word with the request or appear in the
/// view's steps, such as `pm` in "hourly PM2.5" for `particle-monitor_PM2.5`.
pub(crate) fn mentioned_columns(
    fields: &[String],
    history: &TableHistory,
    request: &str,
) -> BTreeSet<String> {
    let words = |text: &str| -> BTreeSet<String> {
        text.split(|c: char| !c.is_alphanumeric())
            .filter(|word| word.len() >= 2)
            .map(str::to_lowercase)
            .collect()
    };
    let asked = words(request);
    let steps = serde_json::to_string(&history.edits()[..history.cursor()]).unwrap_or_default();
    fields
        .iter()
        .filter(|field| {
            steps.contains(&format!("\"{field}\""))
                || !words(field).is_disjoint(&asked)
                || field.contains("time")
        })
        .cloned()
        .collect()
}

/// Read the steps from a reply: a JSON object with `steps`, a list of steps
/// or a single step, alone or with text and code fences around it, as chat
/// assistants often add. Every step that cannot be read is reported, with
/// its position, so that a model can correct them.
pub fn parse_reply(text: &str) -> Result<Reply> {
    parse_reply_with(text, &AssistantLinks::default())
}

/// [`parse_reply`], for a view that could use `links`: a step that uses one
/// becomes an ordinary link step.
pub fn parse_reply_with(text: &str, links: &AssistantLinks) -> Result<Reply> {
    let start = text
        .find(['{', '['])
        .context("The reply has no JSON: expected {\"steps\": [...]}")?;
    let value = serde_json::Deserializer::from_str(&text[start..])
        .into_iter::<serde_json::Value>()
        .next()
        .context("The reply has no JSON")?
        .context("The reply's JSON could not be read")?;
    let (steps, explanation) = match value {
        serde_json::Value::Array(steps) => (steps, String::new()),
        serde_json::Value::Object(object) if object.contains_key("operation") => {
            (vec![serde_json::Value::Object(object)], String::new())
        }
        serde_json::Value::Object(mut object) => {
            let explanation = match object.remove("explanation") {
                Some(serde_json::Value::String(text)) => text,
                _ => String::new(),
            };
            match object.remove("steps") {
                Some(serde_json::Value::Array(steps)) => (steps, explanation),
                None if !explanation.is_empty() => (Vec::new(), explanation),
                _ => bail!("The reply's JSON has no \"steps\" list"),
            }
        }
        _ => bail!("The reply's JSON is not an object with \"steps\""),
    };
    let mut parsed = Vec::new();
    let mut problems = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        let read = links.step(step).unwrap_or_else(|| {
            let step = serde_json::from_value::<TableEdit>(step.clone())?;
            // A reply does not name a file of the user's to read.
            if step.link().is_some() {
                bail!("other datasets are linked with a use_link step");
            }
            Ok(step)
        });
        match read {
            Ok(step) => parsed.push(step),
            Err(error) => problems.push(format!("Step {}: {error:#}", index + 1)),
        }
    }
    if !problems.is_empty() {
        bail!(
            "{} of the reply's steps could not be read.\n{}",
            problems.len(),
            problems.join("\n")
        );
    }
    Ok(Reply {
        steps: parsed,
        explanation,
        given: steps,
    })
}

/// A proposed step after checking.
#[derive(Clone, Debug, PartialEq)]
pub struct CheckedStep {
    pub label: String,
    pub status: StepStatus,
}

#[derive(Clone, Debug, PartialEq)]
pub enum StepStatus {
    Fits,
    /// Why the step does not fit after the steps before it.
    Fails(String),
    /// Not checked, because a step before it does not fit.
    NotChecked,
}

/// Proposed steps checked against the dataset and the view's steps.
#[derive(Clone, Debug)]
pub struct Checked {
    pub steps: Vec<CheckedStep>,
    /// The view's history with every proposed step added after its current
    /// step, when they all fit.
    pub history: Option<TableHistory>,
    /// Plot settings that refer to columns the table does not have.
    pub plot_issues: Vec<String>,
}

impl Checked {
    pub fn fits(&self) -> bool {
        self.history.is_some()
    }

    /// Why the steps cannot be applied, for the user or for a model to
    /// correct them: the step that does not fit, and the plot's issues.
    pub fn problems(&self) -> Option<String> {
        let mut problems: Vec<String> = self
            .steps
            .iter()
            .enumerate()
            .filter_map(|(index, step)| match &step.status {
                StepStatus::Fails(error) => Some(format!(
                    "Step {} ({}) does not fit: {error}",
                    index + 1,
                    step.label
                )),
                _ => None,
            })
            .collect();
        if !self.plot_issues.is_empty() {
            problems.push(format!("Plot: {}", self.plot_issues.join(" ")));
        }
        (!problems.is_empty()).then(|| problems.join("\n"))
    }
}

/// Check each proposed step, in order, as it would be added after the
/// view's current step. Nothing is read from the data, so this is quick.
pub fn check(history: &TableHistory, revision: &Revision, steps: &[TableEdit]) -> Checked {
    let mut next = history.clone();
    let mut checked = Vec::new();
    let mut failed = false;
    for step in steps {
        let status = if failed {
            StepStatus::NotChecked
        } else {
            match check_step(&next, step, revision) {
                Ok(step) => {
                    next.push(step).expect("a checked step applies");
                    StepStatus::Fits
                }
                Err(error) => {
                    failed = true;
                    StepStatus::Fails(format!("{error:#}"))
                }
            }
        };
        checked.push(CheckedStep {
            label: step.label(),
            status,
        });
    }
    let plot_issues = if failed {
        Vec::new()
    } else {
        plot_issues(&next, revision)
    };
    Checked {
        steps: checked,
        history: (!failed).then_some(next),
        plot_issues,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table_view::Sort;

    #[test]
    fn columns_named_in_the_request_or_the_steps_are_described() -> Result<()> {
        let fields: Vec<String> = [
            "timestamp",
            "site",
            "upas_PM2.5",
            "upas_Flow",
            "purpleair_pm2.5_atm",
            "lcm_CO",
            "local_time_offset",
        ]
        .map(str::to_owned)
        .into();
        let mut history = TableHistory::new(TableLayout::Full);
        history.push(TableEdit::Sort {
            by: Some(Sort {
                field: "lcm_CO".into(),
                descending: false,
            }),
        })?;
        let mentioned = mentioned_columns(&fields, &history, "Daily mean PM2.5 by site");
        assert_eq!(
            mentioned.into_iter().collect::<Vec<_>>(),
            [
                "lcm_CO",
                "local_time_offset",
                "purpleair_pm2.5_atm",
                "site",
                "timestamp",
                "upas_PM2.5"
            ]
        );
        Ok(())
    }
}
