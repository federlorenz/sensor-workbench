//! A project's links, as an assistant can use them: it is told which other
//! datasets a view's rows match and what columns they have, and asks for
//! some of the columns by the link's name. The rule for matching stays the
//! project's; an assistant neither makes one nor names a file.
use super::kind_name;
use crate::{
    dataset::FieldKind,
    linked::{
        self, brought_kind, linkable, DatasetLink, LinkColumn, LinkRule, LinkSummary, Several,
    },
    projects::ProjectLink,
    table_view::{ColumnEdit, TableEdit},
};
use anyhow::{bail, ensure, Context, Result};
use schemars::JsonSchema;
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

/// The operation of the step that uses a link, in a reply. The app makes an
/// ordinary link step of it.
const OPERATION: &str = "use_link";

/// The links of a project that a view can use, for an assistant.
#[derive(Clone, Debug, Default)]
pub struct AssistantLinks {
    links: Vec<AssistantLink>,
    /// Whether an assistant may propose what to do with a row that matches
    /// several where the link leaves it open. Only where the user sees its
    /// steps before they are applied, as the choice is theirs.
    proposes_several: bool,
}

#[derive(Clone, Debug)]
struct AssistantLink {
    /// What to call it, and the other dataset.
    name: String,
    dataset: String,
    rule: ProjectLink,
    columns: Vec<(String, FieldKind)>,
}

/// Bring columns into the table from another dataset of the project, by one
/// of the links under "Linked datasets", which says which of its rows
/// matches each of the table's. Rows without a match get blanks. The steps
/// after it can use the new columns.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct UseLink {
    /// The link's name, exactly as listed.
    link: String,
    /// The columns to bring in, at least one.
    columns: Vec<UseColumn>,
    /// What to do with a row that matches several of the other dataset's.
    /// Only for a link that leaves it open; leave it out for the others.
    #[serde(default)]
    several: Option<Several>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct UseColumn {
    /// The column's name in the other dataset, exactly as listed.
    column: String,
    /// Its name in this table, unlike any other column's; the same name if
    /// left out.
    #[serde(default)]
    name: Option<String>,
    /// How several matches make one value: only where matches are
    /// summarised.
    #[serde(default)]
    summary: Option<LinkSummary>,
}

impl AssistantLinks {
    /// The links in `offers`, each with what to call it, the other dataset's
    /// file and the rule from the side of the dataset of `workspace`. One
    /// whose dataset cannot be read is left out.
    pub fn read(
        workspace: &Path,
        offers: &[(String, PathBuf, ProjectLink)],
        proposes_several: bool,
    ) -> Self {
        let links = offers
            .iter()
            .filter_map(|(name, path, rule)| {
                Some(AssistantLink {
                    name: name.clone(),
                    dataset: linked::reference(workspace, path).ok()?,
                    rule: rule.clone(),
                    columns: linkable(path, rule.view.as_deref()).ok()?.columns,
                })
            })
            .collect();
        Self {
            links,
            proposes_several,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.links.is_empty()
    }

    /// Add the step that uses a link to a reply's format, if there are any.
    pub(super) fn add_to_format(&self, format: &mut serde_json::Value) {
        if self.is_empty() {
            return;
        }
        let mut step =
            serde_json::to_value(schemars::schema_for!(UseLink)).expect("a schema serialises");
        let Some(object) = step.as_object_mut() else {
            return;
        };
        object.remove("$schema");
        object.remove("title");
        if let Some(serde_json::Value::Object(own)) = object.remove("$defs") {
            if let Some(definitions) = format["$defs"].as_object_mut() {
                definitions.extend(own);
            }
        }
        step["properties"]["operation"] = serde_json::json!({"type": "string", "const": OPERATION});
        if let Some(required) = step["required"].as_array_mut() {
            required.insert(0, "operation".into());
        }
        if let Some(steps) = format
            .pointer_mut("/$defs/TableEdit/oneOf")
            .and_then(serde_json::Value::as_array_mut)
        {
            steps.push(step);
        }
    }

    /// The other datasets and their columns, for the prompt. Those with many
    /// columns have only the ones that `mentions` picks described.
    pub(super) fn section(&self, mentions: impl Fn(&[String]) -> BTreeSet<String>) -> String {
        let mut text = String::new();
        if self.is_empty() {
            return text;
        }
        text.push_str(
            "\n# Linked datasets\n\n\
             The project has other datasets whose columns can be brought into the table by \
             these links, with a use_link step.\n",
        );
        for link in &self.links {
            let pairs: Vec<_> = link
                .rule
                .pairs
                .iter()
                .map(|pair| {
                    let within = match pair.within {
                        Some(within) if pair.rule != LinkRule::Equal => {
                            format!(", within {within} (milliseconds for times)")
                        }
                        _ => String::new(),
                    };
                    format!(
                        "its `{}` {} this table's `{}`{within}",
                        pair.other,
                        pair.rule.label(),
                        pair.column
                    )
                })
                .chain(link.rule.condition.as_ref().map(|condition| {
                    format!("this formula is true, `this` being this table's row: `{condition}`")
                }))
                .collect();
            text.push_str(&format!(
                "\nLink \"{}\": a row of {} matches where {}. {}\n",
                link.name,
                match &link.rule.view {
                    Some(view) => format!("the view \"{view}\" of {}", link.rule.to),
                    None => link.rule.to.clone(),
                },
                pairs.join(" and "),
                match &link.rule.several {
                    Several::Summarise =>
                        "Several matches are summarised: give each column a summary.".to_owned(),
                    Several::First { by } =>
                        format!("Of several matches, the one with the lowest `{by}` is taken."),
                    Several::Last { by } =>
                        format!("Of several matches, the one with the highest `{by}` is taken."),
                    Several::Smallest { of } =>
                        format!("Of several matches, the one with the smallest `{of}` is taken."),
                    Several::Repeat =>
                        "A row that matches several is repeated for each, so the table gets \
                         longer."
                            .to_owned(),
                    Several::Stop if self.proposes_several =>
                        "What to do with a row that matches several is open: if some can, give \
                         \"several\", which the user will be asked to agree to; without it the \
                         link stops at such a row."
                            .to_owned(),
                    Several::Stop =>
                        "What to do with a row that matches several is for the user to decide: \
                         leave out \"several\" and summaries."
                            .to_owned(),
                }
            ));
            let names: Vec<String> = link.columns.iter().map(|(name, _)| name.clone()).collect();
            let mentioned = mentions(&names);
            let described =
                |name: &String| names.len() <= super::DESCRIBED_COLUMNS || mentioned.contains(name);
            text.push_str(&format!("Its columns ({}):\n", names.len()));
            for (name, kind) in link.columns.iter().filter(|(name, _)| described(name)) {
                text.push_str(&format!("- `{name}`: {}\n", kind_name(*kind)));
            }
            let others: Vec<_> = names
                .iter()
                .filter(|name| !described(name))
                .map(|name| format!("`{name}`"))
                .collect();
            if !others.is_empty() {
                text.push_str(&format!(
                    "Other columns, by name only: {}\n",
                    others.join(", ")
                ));
            }
        }
        text
    }

    /// A step of a reply, or None if it does not use a link.
    pub(super) fn step(&self, given: &serde_json::Value) -> Option<Result<TableEdit>> {
        let object = given.as_object()?;
        if object.get("operation")?.as_str()? != OPERATION {
            return None;
        }
        let mut object = object.clone();
        object.remove("operation");
        Some(
            serde_json::from_value(serde_json::Value::Object(object))
                .map_err(Into::into)
                .and_then(|step| self.link(step)),
        )
    }

    fn link(&self, step: UseLink) -> Result<TableEdit> {
        let link = self
            .links
            .iter()
            .find(|link| link.name == step.link)
            .with_context(|| {
                let names: Vec<_> = self
                    .links
                    .iter()
                    .map(|link| format!("{:?}", link.name))
                    .collect();
                if names.is_empty() {
                    "there are no links to use: this view's dataset has none in an open project"
                        .to_owned()
                } else {
                    format!(
                        "there is no link {:?}; there are {}",
                        step.link,
                        names.join(", ")
                    )
                }
            })?;
        let other = &link.rule.to;
        let kind_of = |name: &str| {
            let mut columns = link.columns.iter();
            columns
                .find(|(column, _)| column == name)
                .map(|(_, kind)| *kind)
                .with_context(|| format!("{other} has no column {name:?}"))
        };
        let several = match (&link.rule.several, step.several) {
            (Several::Stop, None | Some(Several::Stop)) => {
                ensure!(
                    step.columns.iter().all(|column| column.summary.is_none()),
                    "a summary is only for matches that are summarised, and the link {:?} does \
                     not summarise them",
                    link.name
                );
                Several::Stop
            }
            (Several::Stop, Some(several)) => {
                ensure!(
                    self.proposes_several,
                    "what to do with a row that matches several is for the user to decide: \
                     leave out \"several\" and summaries"
                );
                if let Several::First { by } | Several::Last { by } = &several {
                    kind_of(by)?;
                }
                if let Several::Smallest { of } = &several {
                    let names = crate::query::link_formula::names(of)?;
                    names
                        .other
                        .iter()
                        .try_for_each(|name| kind_of(name).map(|_| ()))?;
                }
                several
            }
            (said, None) => said.clone(),
            (said, Some(several)) if *said == several => several,
            _ => bail!(
                "the link {:?} already says what to do with several matches: leave out \
                 \"several\"",
                link.name
            ),
        };
        let columns = step
            .columns
            .into_iter()
            .map(|column| {
                let kind = kind_of(&column.column)?;
                let summary = match (&several, column.summary) {
                    (Several::Summarise, None) => {
                        bail!("give {:?} a summary", column.column)
                    }
                    (Several::Summarise, summary) => summary,
                    // The matches make one value already.
                    _ => None,
                };
                Ok(LinkColumn {
                    kind: brought_kind(kind, summary)
                        .with_context(|| format!("the column {:?}", column.column))?,
                    name: column.name.unwrap_or_else(|| column.column.clone()),
                    column: column.column,
                    summary,
                })
            })
            .collect::<Result<_>>()?;
        Ok(TableEdit::ColumnValues {
            edit: ColumnEdit::Link {
                link: Box::new(DatasetLink {
                    several,
                    ..link.rule.with_columns(link.dataset.clone(), columns)
                }),
            },
        })
    }
}

/// What a link step does with a row that matches several, for the user to
/// see before applying it. None for any other step.
pub fn several_in_words(step: &TableEdit) -> Option<String> {
    let link = step.link()?;
    let once = if link.once {
        " It also stops if two rows match the same one."
    } else {
        ""
    };
    let several = match &link.several {
        Several::Stop => "It stops if a row matches several.".into(),
        Several::First { by } => {
            format!("Of several matches, it takes the one with the lowest {by}.")
        }
        Several::Last { by } => {
            format!("Of several matches, it takes the one with the highest {by}.")
        }
        Several::Smallest { of } => {
            format!("Of several matches, it takes the one with the smallest {of}.")
        }
        Several::Repeat => {
            "It repeats a row that matches several, once for each: the table gets longer.".into()
        }
        Several::Summarise => {
            let columns: Vec<_> = link
                .columns
                .iter()
                .filter_map(|column| {
                    let summary = column.summary?.label().to_lowercase();
                    Some(format!("{} ({summary})", column.name))
                })
                .collect();
            format!("It summarises several matches: {}.", columns.join(", "))
        }
    };
    Some(several + once)
}
