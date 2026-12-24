//! Analysis plans: the views an assistant proposes for a request about the
//! whole dataset, such as "give me an overview" or "which rooms were
//! warmest at night". A plan names each view, says what it shows in its info
//! text, and says what to make in a request that an assistant can turn into
//! the view's steps.
//!
//! As with steps, nothing here needs a model: the prompt can be copied to a
//! chat assistant and its reply pasted back, and a plan is only opened as
//! views when the user asks.
use super::{
    columns_section, connection::Attempt, dataset_section, links::AssistantLinks,
    mentioned_columns, reply_format, PromptParts,
};
use crate::{
    model::{Document, Revision},
    query::{table_field_kinds, view_columns},
    table_view::{TableEdit, TableHistory, TableLayout},
    view_bundle::{View, Views},
};
use anyhow::{bail, Context, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Which columns a planned view starts with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PlanLayout {
    /// The Full View: one column for each schema's field, beside the
    /// source and metadata columns, so each schema's readings stay apart.
    Full,
    /// The Simplified View: one column for each measurement, whichever
    /// schema read it, so like measurements can be compared and combined.
    Simplified,
}

impl From<PlanLayout> for TableLayout {
    fn from(layout: PlanLayout) -> Self {
        match layout {
            PlanLayout::Full => Self::Full,
            PlanLayout::Simplified => Self::Simplified,
        }
    }
}

/// What an assistant proposes for a request about the dataset: the views
/// to make, in order, and what the views cannot show.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Plan {
    /// One or two sentences for the user: the approach the views take, or
    /// why there are none.
    #[serde(default)]
    pub explanation: String,
    /// What the request needs that these views cannot give, such as
    /// statistical tests or models to run in other software, and limits of
    /// the data that bear on the answer. Empty when there are none.
    #[serde(default)]
    pub notes: String,
    /// The views, in the order to make and read them.
    #[serde(default)]
    pub views: Vec<PlannedView>,
}

/// One view of a plan.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PlannedView {
    /// A short name, unlike those of the plan's other views and the
    /// dataset's views.
    pub name: String,
    /// Which columns the view starts with. Leave it out with `start_from`,
    /// whose columns the view takes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<PlanLayout>,
    /// A view to build on, whose steps come first: one of the dataset's
    /// views, listed under "Views of the dataset", or an earlier view of the
    /// plan. Leave it out to start from the dataset's readings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_from: Option<String>,
    /// The view's info text, shown above its table and plot, for the person
    /// reading it: what it shows, how it is worked out, how to read it, and
    /// what to watch out for. Two to four sentences.
    pub info: String,
    /// What to make, for an assistant that will write the view's steps and
    /// sees its columns but not this plan: the exact columns, filters, new
    /// columns, grouping, time windows and statistics, and the plot type
    /// with what goes on each axis and what colours or panels separate.
    pub request: String,
}

impl Plan {
    /// The plan's views as a views file, each with only its info text as a
    /// step, ready for their own steps to be added.
    pub fn to_views(&self) -> Views {
        Views::new(self.views.iter().map(|view| {
            View {
                name: view.name.trim().to_owned(),
                layout: view.layout.map(Into::into),
                start_from: view
                    .start_from
                    .as_deref()
                    .map(str::trim)
                    .filter(|base| !base.is_empty())
                    .map(str::to_owned),
                steps: vec![TableEdit::Info {
                    text: view.info.trim().to_owned(),
                }],
                contexts: Vec::new(),
            }
        }))
    }
}

/// The format of a plan, as a JSON Schema.
pub fn plan_format() -> serde_json::Value {
    serde_json::to_value(schemars::schema_for!(Plan)).expect("a schema serialises")
}

/// The dataset's table views, by name, with their steps: open views, then
/// saved views that are not open under the same name.
pub fn dataset_views(doc: &Document) -> Vec<(String, TableHistory)> {
    let mut views: Vec<(String, TableHistory)> = doc
        .views()
        .into_iter()
        .filter_map(|(id, name, _)| Some((name, doc.table_history(id)?.clone())))
        .collect();
    let saved: Vec<_> = doc
        .saved_table_names()
        .filter(|name| !views.iter().any(|(open, _)| open == name))
        .filter_map(|name| Some((name.to_owned(), doc.saved_table(name)?.clone())))
        .collect();
    views.extend(saved);
    views
}

/// How plans are made, beyond what the format's descriptions say.
const GUIDE: &str = "\
- Base the plan on the dataset's description, its columns and the request. \
Use only columns, groups and values the dataset has, as listed below. If the \
description and the columns disagree, trust the columns and say so in the \
notes.
- Make each view answer one question. Put views that check the data, such \
as how complete each source is, before views that compare or summarise. \
Propose as many views as the request needs: usually 3 to 10, and one when it \
asks for one thing.
- Each view is one table with at most one plot. To show the same thing two \
ways, such as a table of means and a plot of them, propose two views, the \
second starting from the first.
- Write each request so it can be done without this plan: name columns \
exactly as listed, and say which filters, new columns, groups, time windows \
and statistics to use, and which plot, with what on each axis and what \
colours or panels separate. Ask only for what the steps below can do.
- A view starts from the dataset's readings, in the layout it gives, or \
from another view with `start_from`, taking that view's steps and columns: \
use it to build on a view of the dataset, such as one whose columns were \
joined from a file, or on an earlier view of the plan.
- If the request cannot be answered with this dataset, reply with no views \
and say why in the explanation.
";

/// What a view's steps can do, from the steps' own format, so that plans
/// ask only for what can be made.
fn capabilities() -> String {
    let format = reply_format();
    let definitions = &format["$defs"];
    let line = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut text = String::from("Steps a view can have:\n");
    for variant in definitions["TableEdit"]["oneOf"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let operation = variant
            .pointer("/properties/operation/const")
            .and_then(serde_json::Value::as_str);
        let description = variant["description"].as_str();
        if let (Some(operation), Some(description)) = (operation, description) {
            if !matches!(
                operation,
                "remove_filter" | "remove_highlight" | "clear_filters" | "clear_highlights"
            ) {
                text.push_str(&format!("- {operation}: {}\n", line(description)));
            }
        }
    }
    text.push_str("\nNew columns (column_values) can be:\n");
    for variant in definitions["ColumnEdit"]["oneOf"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let name = variant["required"][0].as_str();
        if let (Some(name), Some(description)) = (name, variant["description"].as_str()) {
            text.push_str(&format!("- {name}: {}\n", line(description)));
        }
    }
    let names = |definition: &serde_json::Value| -> Vec<(String, Option<String>)> {
        let mut names = Vec::new();
        for variant in definition["oneOf"].as_array().into_iter().flatten() {
            if let Some(values) = variant["enum"].as_array() {
                names.extend(
                    values
                        .iter()
                        .filter_map(|value| Some((value.as_str()?.to_owned(), None))),
                );
            } else if let Some(value) = variant["const"].as_str() {
                names.push((value.to_owned(), variant["description"].as_str().map(line)));
            }
        }
        names
    };
    let statistics: Vec<String> = names(&definitions["Statistic"])
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    text.push_str(&format!(
        "\nStatistics an aggregation can work out: {}.\n",
        statistics.join(", ")
    ));
    text.push_str("\nPlot types:\n");
    for (name, description) in names(&definitions["PlotType"]) {
        match description {
            Some(description) => text.push_str(&format!("- {name}: {description}\n")),
            None => text.push_str(&format!("- {name}\n")),
        }
    }
    text.push_str(
        "\nA plot can colour or split its series by a column (grouping), draw \
         panels by a column's values, add reference lines, error bars or bands \
         from columns, and fit lines to a scatter plot. There are no steps for \
         statistical tests or models.\n",
    );
    text
}

/// An example plan, with made-up columns, to show the form a reply takes.
fn example() -> Result<String> {
    let plan = Plan {
        explanation: "Checks how complete the loggers' records are, then compares \
                      temperature across rooms and through the day."
            .into(),
        notes: "Whether rooms differ significantly needs a statistical test, which \
                these views do not do."
            .into(),
        views: vec![
            PlannedView {
                name: "Completeness by logger".into(),
                layout: Some(PlanLayout::Simplified),
                start_from: None,
                info: "The share of expected readings each logger recorded, day by day. \
                       Days well below 100% have gaps, and the views after this one \
                       count them less."
                    .into(),
                request: "Aggregate `logger_Temperature` by `logger` in 1-day windows with \
                          the completeness statistic, and plot it as a heatmap with \
                          window_start on X and logger on Y."
                    .into(),
            },
            PlannedView {
                name: "Temperature by hour of day".into(),
                layout: Some(PlanLayout::Simplified),
                start_from: None,
                info: "Mean temperature in each room for each hour of the day, across \
                       all days, with 95% confidence intervals."
                    .into(),
                request: "Aggregate `logger_Temperature` by `room` and the hour of day \
                          with mean, ci_low and ci_high, and plot the mean as lines over \
                          hour_of_day, one line per room, with the confidence interval \
                          as a band."
                    .into(),
            },
        ],
    };
    Ok(format!(
        "Request: Compare the rooms' temperatures\nReply: {}\n",
        serde_json::to_string(&plan)?
    ))
}

/// Instructions, the plan's format and what views can do, ready to give
/// to an assistant with the dataset's context and the user's request.
pub fn prompt_parts(
    doc: &Document,
    revision: &Revision,
    request: &str,
    links: &AssistantLinks,
) -> Result<PromptParts> {
    let format = serde_json::to_string(&plan_format())?;
    let fixed = format!(
        "You plan analyses in SWBench, an app for sensor logfiles \
         and other time-stamped records. The user asks about their whole \
         dataset, and you propose the views that answer it. A view is one \
         table, made from the dataset's readings by steps such as filters, \
         new columns, aggregation and sorting, with at most one plot of that \
         table. You do not write the steps: each view's request is given \
         later to an assistant that writes them. The app shows your plan to \
         the user, who chooses which views to make.\n\
         \n\
         Reply with one JSON object and nothing else, in this format: \
         {{\"explanation\": \"...\", \"notes\": \"...\", \"views\": [...]}}.\n\
         \n\
         # Plan format (JSON Schema)\n\
         \n\
         {format}\n\
         \n\
         # How to plan\n\
         \n\
         {GUIDE}\n\
         # What views can do\n\
         \n\
         {}\n\
         # Example\n\
         \n\
         {}\n",
        capabilities(),
        example()?,
    );
    Ok(PromptParts {
        fixed,
        view: context(doc, revision, request, links)?,
    })
}

/// The whole prompt, as copied for a chat assistant.
pub fn prompt(
    doc: &Document,
    revision: &Revision,
    request: &str,
    links: &AssistantLinks,
) -> Result<String> {
    let parts = prompt_parts(doc, revision, request, links)?;
    Ok(parts.fixed + &parts.view)
}

/// What the dataset holds, for an assistant: its sources, the user's
/// description of it, the columns of each layout, its views and the
/// request.
pub fn context(
    doc: &Document,
    revision: &Revision,
    request: &str,
    links: &AssistantLinks,
) -> Result<String> {
    let mut text = String::new();
    dataset_section(&mut text, revision);
    if revision.has_local_time() {
        text.push_str(
            "Sources have local time zones: views can show each source's local \
             time (time basis \"source_local\") or UTC.\n",
        );
    }
    text.push_str("\n# About the dataset\n\n");
    match doc.info().trim() {
        "" => text.push_str("The user has not described the dataset.\n"),
        info => {
            text.push_str(info);
            text.push('\n');
        }
    }
    let asked = format!("{request} {}", doc.info());
    for (layout, title, about) in [
        (
            TableLayout::Full,
            "Full View",
            "one column for each schema's field, beside the source and metadata columns",
        ),
        (
            TableLayout::Simplified,
            "Simplified View",
            "one column for each measurement, whichever schema read it",
        ),
    ] {
        let settings = TableHistory::new(layout).settings()?;
        let fields = view_columns(revision, &settings).selected;
        let kinds = table_field_kinds(revision, &settings, &fields)?;
        text.push_str(&format!(
            "\n# Columns of the {title}\n\nThe {title} (layout \"{}\") has {about}.\n",
            match layout {
                TableLayout::Simplified => "simplified",
                _ => "full",
            }
        ));
        let mentioned = mentioned_columns(&fields, &TableHistory::default(), &asked);
        columns_section(&mut text, revision, &settings, &fields, &kinds, &mentioned);
    }
    if !links.is_empty() {
        text.push_str(
            &links.section(|names| mentioned_columns(names, &TableHistory::default(), &asked)),
        );
        text.push_str(
            "\nTo use one, a view's request names the link and the columns to bring in, before \
             what to do with them.\n",
        );
    }
    text.push_str("\n# Views of the dataset\n\n");
    let views = dataset_views(doc);
    if views.is_empty() {
        text.push_str("None yet.\n");
    }
    for (name, history) in &views {
        let applied = &history.edits()[..history.cursor()];
        let steps: Vec<String> = applied
            .iter()
            .filter(|step| !matches!(step, TableEdit::Info { .. }))
            .map(TableEdit::label)
            .collect();
        text.push_str(&format!(
            "- \"{name}\" ({} layout{}){}\n",
            match history.layout() {
                TableLayout::Simplified => "simplified",
                _ => "full",
            },
            if steps.is_empty() {
                String::new()
            } else {
                format!("; steps: {}", steps.join("; "))
            },
            match history.info() {
                "" => String::new(),
                info => format!(
                    ": {}",
                    info.split_whitespace().collect::<Vec<_>>().join(" ")
                ),
            }
        ));
        // The columns, when its steps change them from its layout's.
        let columns = |history: &TableHistory| {
            history
                .settings()
                .ok()
                .map(|settings| view_columns(revision, &settings).selected)
        };
        let start = columns(&TableHistory::new(history.layout()));
        if let Some(fields) = columns(history).filter(|fields| Some(fields) != start.as_ref()) {
            text.push_str(&format!(
                "  Columns: {}\n",
                fields
                    .iter()
                    .map(|field| format!("`{field}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    text.push_str("\n# Request\n\n");
    text.push_str(request.trim());
    text.push('\n');
    Ok(text)
}

/// Read a plan from a reply: a JSON object, alone or with text and code
/// fences around it, as chat assistants often add.
pub fn parse_plan(text: &str) -> Result<Plan> {
    let start = text
        .find('{')
        .context("The reply has no JSON: expected {\"explanation\": ..., \"views\": [...]}")?;
    let value = serde_json::Deserializer::from_str(&text[start..])
        .into_iter::<serde_json::Value>()
        .next()
        .context("The reply has no JSON")?
        .context("The reply's JSON could not be read")?;
    if !value.is_object() {
        bail!("The reply's JSON is not an object with \"views\"");
    }
    let views = value.get("views");
    if views.is_some_and(|views| !views.is_array()) {
        bail!("The reply's \"views\" is not a list");
    }
    let mut problems = Vec::new();
    for (index, view) in views
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        if let Err(error) = serde_json::from_value::<PlannedView>(view.clone()) {
            problems.push(format!("View {}: {error}", index + 1));
        }
    }
    if !problems.is_empty() {
        bail!(
            "{} of the plan's views could not be read.\n{}",
            problems.len(),
            problems.join("\n")
        );
    }
    serde_json::from_value(value).context("The plan could not be read")
}

/// What is wrong with a plan, if anything: views without a name, info or
/// request, names used twice or by the dataset's views, and starts from
/// views that are neither the dataset's nor earlier in the plan.
/// `dataset_views` are the names of the dataset's views.
pub fn check_plan(plan: &Plan, dataset_views: &[String]) -> Option<String> {
    let mut problems = Vec::new();
    let mut names = BTreeSet::new();
    for (index, view) in plan.views.iter().enumerate() {
        let number = index + 1;
        let name = view.name.trim();
        if name.is_empty() {
            problems.push(format!("View {number} has no name."));
        } else if dataset_views.iter().any(|existing| existing == name) {
            problems.push(format!(
                "View {number} is named \"{name}\", as a view of the dataset is; give it \
                 another name."
            ));
        } else if !names.insert(name) {
            problems.push(format!(
                "Two views are named \"{name}\"; give each its own name."
            ));
        }
        if view.info.trim().is_empty() {
            problems.push(format!("View {number} (\"{name}\") has no info."));
        }
        if view.request.trim().is_empty() {
            problems.push(format!("View {number} (\"{name}\") has no request."));
        }
        if let Some(base) = view.start_from.as_deref().map(str::trim) {
            let earlier = plan.views[..index]
                .iter()
                .any(|earlier| earlier.name.trim() == base);
            if !base.is_empty() && !earlier && !dataset_views.iter().any(|name| name == base) {
                problems.push(format!(
                    "View {number} (\"{name}\") starts from \"{base}\", which is neither a \
                     view of the dataset nor an earlier view of the plan."
                ));
            }
        }
    }
    if plan.views.is_empty() && plan.explanation.trim().is_empty() {
        problems.push("The plan has no views and no explanation of why.".into());
    }
    (!problems.is_empty()).then(|| problems.join("\n"))
}

/// The message asking an assistant to correct its plan.
pub fn correction(problems: &str) -> String {
    format!(
        "SWBench could not use your plan:\n{problems}\n\
         Reply again with the corrected JSON object, and nothing else."
    )
}

/// Ask the model for a plan, sending back plans that cannot be read or
/// have problems, up to the connection's number of corrections.
/// `dataset_views` are the names of the dataset's views.
pub fn ask_for_plan(
    connection: &super::connection::Connection,
    key: Option<&str>,
    parts: PromptParts,
    dataset_views: &[String],
    cancelled: &dyn Fn() -> bool,
) -> Result<Attempt<Plan>> {
    use super::connection::{converse, Message, Role};
    let messages = vec![
        Message {
            role: Role::System,
            text: parts.fixed,
        },
        Message {
            role: Role::User,
            text: parts.view,
        },
    ];
    converse(
        connection,
        key,
        messages,
        &plan_format(),
        |text| match parse_plan(text) {
            Err(error) => (Some(format!("{error:#}")), None),
            Ok(plan) => (check_plan(&plan, dataset_views), Some(plan)),
        },
        correction,
        cancelled,
    )
}

/// A planned view as made: its steps, and what became of asking for them.
#[derive(Clone, Debug)]
pub struct MadeView {
    pub name: String,
    /// The view it started from, its info text and the steps that fit.
    pub history: TableHistory,
    /// One line on the view, such as "Daily: Applied all 3 steps (12.0 s)."
    pub summary: String,
    /// Whether the view could be made at all: false when the view it
    /// starts from is missing.
    pub made: bool,
    /// Whether every step asked for was made, and the plot has no issues.
    pub complete: bool,
    /// The view's request, to ask again by hand when it was not complete.
    pub request: String,
    /// How long asking for its steps took, in seconds.
    pub seconds: f64,
}

/// Make each view of the plan, in order: start it from the dataset's view
/// `dataset_view` finds, or from an earlier view of the plan as made, or
/// from its layout; add its info text; then ask the model for steps for its
/// request, and keep those that fit. `made` is told of each view as it is
/// made. Stops with an error when `cancelled`; a view whose asking fails is
/// made without steps, and the rest go on.
#[allow(clippy::too_many_arguments)]
pub fn make_views(
    connection: &super::connection::Connection,
    key: Option<&str>,
    revision: &Revision,
    plan: &Plan,
    dataset_view: impl Fn(&str) -> Option<TableHistory>,
    style: super::PromptStyle,
    links: &AssistantLinks,
    cancelled: &dyn Fn() -> bool,
    mut made: impl FnMut(MadeView),
) -> Result<()> {
    let mut views: Vec<MadeView> = Vec::new();
    for view in &plan.views {
        anyhow::ensure!(!cancelled(), "Making the views was cancelled");
        let name = view.name.trim().to_owned();
        let base = view
            .start_from
            .as_deref()
            .map(str::trim)
            .filter(|base| !base.is_empty());
        let start = match base {
            None => Some(TableHistory::new(
                view.layout.map_or(TableLayout::Full, Into::into),
            )),
            Some(base) => views
                .iter()
                .find(|made| made.name == base)
                .map(|made| made.history.clone())
                .or_else(|| dataset_view(base)),
        };
        let Some(mut history) = start else {
            let base = base.unwrap_or_default();
            made(MadeView {
                name: name.clone(),
                history: TableHistory::new(TableLayout::Full),
                summary: format!(
                    "{name}: not made. It starts from view “{base}”, which is not a view \
                     of the dataset or an earlier view of the plan."
                ),
                made: false,
                complete: false,
                request: view.request.trim().to_owned(),
                seconds: 0.0,
            });
            continue;
        };
        history.break_history();
        let info = view.info.trim();
        if !info.is_empty() {
            history.push(TableEdit::Info { text: info.into() })?;
        }
        let request = view.request.trim();
        let asked = super::connection::ask_for_steps(
            connection, key, revision, &history, request, style, links, cancelled,
        );
        let seconds = asked.as_ref().map_or(0.0, |attempt| attempt.seconds());
        let (history, summary, complete) = match asked {
            Err(_) if cancelled() => anyhow::bail!("Making the views was cancelled"),
            Err(error) => (
                history,
                format!("{name}: made without steps. Asking failed: {error:#}"),
                false,
            ),
            Ok(attempt) => {
                let seconds = attempt.seconds();
                match attempt.reply {
                    None => (
                        history,
                        format!(
                            "{name}: made without steps. The reply could not be read: {}",
                            attempt
                                .rounds
                                .last()
                                .and_then(|round| round.problems.clone())
                                .unwrap_or_default()
                        ),
                        false,
                    ),
                    Some((reply, _)) if reply.steps.is_empty() => (
                        history,
                        format!(
                            "{name}: made without steps. {}",
                            match reply.explanation.trim() {
                                "" => "The model proposed none.",
                                explanation => explanation,
                            }
                        ),
                        false,
                    ),
                    Some((reply, _)) => {
                        let steps = super::steps_for(&history, &reply);
                        let applied = crate::steps::apply_after(history, &steps, &[], revision);
                        let complete = applied.is_complete() && applied.plot_issues.is_empty();
                        let summary = applied.summary();
                        let stop = if summary.ends_with('.') { "" } else { "." };
                        (
                            applied.history.clone(),
                            format!("{name}: {summary}{stop} Asked in {seconds:.1} s."),
                            complete,
                        )
                    }
                }
            }
        };
        let view = MadeView {
            name,
            history,
            summary,
            made: true,
            complete,
            request: request.to_owned(),
            seconds,
        };
        made(view.clone());
        views.push(view);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn planned(name: &str, start_from: Option<&str>) -> PlannedView {
        PlannedView {
            name: name.into(),
            layout: Some(PlanLayout::Simplified),
            start_from: start_from.map(Into::into),
            info: format!("What {name} shows."),
            request: format!("Make {name}."),
        }
    }

    #[test]
    fn plans_are_read_from_replies_and_checked() {
        let plan = Plan {
            explanation: "Two views.".into(),
            notes: String::new(),
            views: vec![planned("Daily", None), planned("Daily plot", Some("Daily"))],
        };
        let reply = format!(
            "Here is the plan:\n```json\n{}\n```",
            serde_json::to_string_pretty(&plan).unwrap()
        );
        assert_eq!(parse_plan(&reply).unwrap(), plan);
        assert_eq!(check_plan(&plan, &["Joined".into()]), None);

        // A view that cannot be read is reported with its number.
        let error = parse_plan(
            r#"{"views": [{"name": "A", "info": "i", "request": "r"},
            {"name": "B", "layout": "wide", "info": "i", "request": "r"}]}"#,
        )
        .unwrap_err();
        let error = format!("{error:#}");
        assert!(
            error.starts_with("1 of the plan's views could not be read."),
            "{error}"
        );
        assert!(error.contains("View 2: unknown variant `wide`"), "{error}");
        assert!(parse_plan("No plan.").is_err());
        assert!(parse_plan(r#"{"views": "none"}"#).is_err());

        let mut wrong = plan.clone();
        wrong.views.push(planned("Daily", Some("Hourly")));
        wrong.views.push(planned("Joined", None));
        wrong.views.push(PlannedView {
            info: " ".into(),
            request: String::new(),
            ..planned(" ", Some("Joined"))
        });
        let problems = check_plan(&wrong, &["Joined".into()]).unwrap();
        assert_eq!(
            problems,
            "Two views are named \"Daily\"; give each its own name.\n\
             View 3 (\"Daily\") starts from \"Hourly\", which is neither a view of the \
             dataset nor an earlier view of the plan.\n\
             View 4 is named \"Joined\", as a view of the dataset is; give it another name.\n\
             View 5 has no name.\n\
             View 5 (\"\") has no info.\n\
             View 5 (\"\") has no request."
        );
        // A later view of the plan cannot be started from.
        let backwards = Plan {
            views: vec![planned("A", Some("B")), planned("B", None)],
            ..plan.clone()
        };
        assert!(check_plan(&backwards, &[])
            .unwrap()
            .contains("starts from \"B\""));
        let empty = Plan::default();
        assert_eq!(
            check_plan(&empty, &[]).as_deref(),
            Some("The plan has no views and no explanation of why.")
        );
        let explained = Plan {
            explanation: "The dataset has no wind readings.".into(),
            ..Plan::default()
        };
        assert_eq!(check_plan(&explained, &[]), None);
    }

    #[test]
    fn a_plan_becomes_views_with_their_info() {
        let plan = Plan {
            views: vec![
                PlannedView {
                    name: " Daily ".into(),
                    layout: Some(PlanLayout::Full),
                    start_from: Some(" ".into()),
                    info: " Daily means. ".into(),
                    request: "r".into(),
                },
                planned("Plot", Some("Daily")),
            ],
            ..Plan::default()
        };
        let views = plan.to_views();
        assert_eq!(views.views[0].name, "Daily");
        assert_eq!(views.views[0].layout, Some(TableLayout::Full));
        assert_eq!(views.views[0].start_from, None);
        assert_eq!(
            views.views[0].steps,
            [TableEdit::Info {
                text: "Daily means.".into()
            }]
        );
        assert_eq!(views.views[1].start_from.as_deref(), Some("Daily"));
    }

    #[test]
    fn the_context_describes_the_dataset_its_columns_and_views() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (mut doc, revision) = crate::demo::open(temp.path())?;
        let text = context(
            &doc,
            &revision,
            "Give me an overview",
            &AssistantLinks::default(),
        )?;
        assert!(text.contains("The user has not described the dataset."));
        doc.set_info("Loggers in two sites.\nOne room was empty in March.");
        let text = context(
            &doc,
            &revision,
            "Give me an overview",
            &AssistantLinks::default(),
        )?;
        for expected in [
            "# Dataset\n",
            "# About the dataset\n\nLoggers in two sites.\nOne room was empty in March.\n",
            "# Columns of the Full View\n",
            "# Columns of the Simplified View\n",
            "(layout \"simplified\")",
            "- `site`: text; values: site-a, site-b",
            "# Views of the dataset\n",
            &format!(
                "- \"{}\" (full layout; steps: Aggregate",
                crate::demo::HOURLY_VIEW
            ),
            "  Columns: `site`, `window_start`, `particle-monitor_PM2.5_mean`,",
            "# Request\n\nGive me an overview\n",
        ] {
            assert!(text.contains(expected), "{expected} missing from:\n{text}");
        }
        // A view whose columns are its layout's does not list them.
        assert!(!text.contains(&format!(
            "\"{}\" (full layout; steps: Set plot type and axes; Set plot components)\n  Columns",
            crate::demo::BAR_VIEW
        )));
        let views = dataset_views(&doc);
        assert_eq!(views.len(), crate::demo::views()?.len());
        let parts = prompt_parts(
            &doc,
            &revision,
            "Give me an overview",
            &AssistantLinks::default(),
        )?;
        assert!(parts.fixed.contains("# Plan format (JSON Schema)"));
        assert!(!parts.fixed.contains("Loggers in two sites"));
        assert_eq!(parts.view, text);
        // The example plan is a plan that checks.
        let example = example()?;
        let plan = parse_plan(example.split("Reply: ").nth(1).unwrap())?;
        assert_eq!(check_plan(&plan, &[]), None);
        Ok(())
    }

    #[test]
    fn the_capabilities_come_from_the_steps_format() {
        let text = capabilities();
        for expected in [
            "- aggregate: Summarise the table by group",
            "- add_filter: Keep only the rows",
            "- Calculate:",
            "ci_low",
            "completeness",
            "- paired: One line for each pair",
            "- histogram\n",
        ] {
            assert!(text.contains(expected), "{expected} missing from:\n{text}");
        }
        assert!(!text.contains("- clear_filters"));
        // The format describes every field.
        let format = plan_format();
        for field in ["name", "layout", "start_from", "info", "request"] {
            assert!(
                format
                    .pointer(&format!(
                        "/$defs/PlannedView/properties/{field}/description"
                    ))
                    .is_some(),
                "{field}"
            );
        }
    }
}
