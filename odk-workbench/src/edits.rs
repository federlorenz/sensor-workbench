//! Changes to a server's submissions and entities: planned, shown, then
//! sent.
//!
//! [`plan_submissions`] and [`plan_entities`] only read. They look at each
//! row as it is on the server now and say what would change, from what to
//! what, or why it can't. [`Planned::send`] then makes one planned change.
//! A change to answers or to an entity names the version it was planned
//! from, so the server refuses it if someone else changed that since.
use crate::{
    answers::{self, Submission},
    central::{editor::Editor, EntityVersion, NewEntity, Session, SubmissionSummary},
    form::Form,
};
use anyhow::{bail, ensure, Context, Result};
use sensor_workbench::ingest::ScanCancellation;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

/// The most submissions or entities changed in one go.
pub const MOST: usize = 1000;

/// What a reviewer makes of a submission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Review {
    Approved,
    HasIssues,
    Rejected,
}

impl Review {
    pub const ALL: [Self; 3] = [Self::Approved, Self::HasIssues, Self::Rejected];

    /// As Central writes it.
    pub fn value(self) -> &'static str {
        match self {
            Self::Approved => "approved",
            Self::HasIssues => "hasIssues",
            Self::Rejected => "rejected",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Approved => "Approved",
            Self::HasIssues => "Has issues",
            Self::Rejected => "Rejected",
        }
    }
}

/// What to do to submissions.
#[derive(Clone, Debug, PartialEq)]
pub enum Submissions {
    Review(Review),
    Comment(String),
    /// Answer the question at this path with a value; blank takes the
    /// answer out.
    Answer {
        path: Vec<String>,
        value: String,
    },
    Delete,
}

/// What to do to entities.
#[derive(Clone, Debug, PartialEq)]
pub enum Entities {
    /// Set a property; blank empties it.
    Property {
        name: String,
        value: String,
    },
    Label(String),
    Delete,
}

/// A planned change to one submission or entity, or why there is none.
#[derive(Clone, Debug, PartialEq)]
pub struct Planned {
    /// The submission's or entity's ID.
    pub id: String,
    /// Which it is, for people: who sent it and when, or its label.
    pub about: String,
    pub before: String,
    pub after: String,
    /// What to send, or why nothing will be.
    pub change: Result<Change, String>,
}

/// A change ready to send. Made only by planning it.
#[derive(Clone, Debug, PartialEq)]
pub struct Change(Kind);

#[derive(Clone, Debug, PartialEq)]
enum Kind {
    Review(Review),
    Comment(String),
    Replace(String),
    DeleteSubmission,
    RestoreSubmission,
    Entity {
        base: u64,
        change: serde_json::Value,
    },
    DeleteEntity,
    RestoreEntity,
}

/// Where the rows are.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub project: u64,
    /// The form's ID, or the list's name.
    pub name: String,
}

impl Planned {
    /// Make the change. An error says it wasn't made, unless it is
    /// [`crate::central::Unsure`].
    pub fn send(&self, session: &Session, place: &Place) -> Result<()> {
        let change = match &self.change {
            Ok(change) => change,
            Err(why) => bail!("{why}"),
        };
        let (editor, project, name, id) =
            (Editor::new(session), place.project, &place.name, &self.id);
        match &change.0 {
            Kind::Review(review) => editor.review(project, name, id, review.value()),
            Kind::Comment(text) => editor.comment(project, name, id, text),
            Kind::Replace(xml) => editor.replace(project, name, id, xml),
            Kind::DeleteSubmission => editor.delete_submission(project, name, id),
            Kind::RestoreSubmission => editor.restore_submission(project, name, id),
            Kind::Entity { base, change } => editor.update_entity(project, name, id, *base, change),
            Kind::DeleteEntity => editor.delete_entity(project, name, id),
            Kind::RestoreEntity => editor.restore_entity(project, name, id),
        }
    }
}

fn about(submission: &SubmissionSummary) -> String {
    let who = submission
        .submitter
        .as_ref()
        .and_then(|submitter| submitter.display_name.as_deref())
        .unwrap_or("no name");
    let day = submission.created_at.replace('T', " ");
    format!("{who}, {}", day.get(..16).unwrap_or(&day))
}

/// How a review state shows, from Central's.
fn review_label(state: Option<&str>) -> String {
    match state {
        None => "Received".into(),
        Some("edited") => "Edited".into(),
        Some(state) => Review::ALL
            .into_iter()
            .find(|review| review.value() == state)
            .map_or_else(|| state.to_owned(), |review| review.label().to_owned()),
    }
}

fn one_each(ids: impl Iterator<Item = String>) -> Result<Vec<String>> {
    let mut seen = BTreeSet::new();
    let ids: Vec<String> = ids
        .filter(|id| !id.is_empty() && seen.insert(id.clone()))
        .collect();
    ensure!(!ids.is_empty(), "There are no rows to change");
    ensure!(
        ids.len() <= MOST,
        "That is {} at once: filter the view to {MOST} or fewer",
        ids.len()
    );
    Ok(ids)
}

/// Plan a change to the submissions of the table rows with these `KEY`s.
/// `form` is the form with its earlier versions. `progress` counts the
/// submissions looked at.
pub fn plan_submissions(
    session: &Session,
    place: &Place,
    form: &Form,
    keys: &[String],
    what: &Submissions,
    cancellation: &ScanCancellation,
    progress: &AtomicU64,
) -> Result<Vec<Planned>> {
    let ids = one_each(
        keys.iter()
            .map(|key| answers::submission_of_key(key).to_owned()),
    )?;
    match what {
        Submissions::Comment(text) => ensure!(!text.trim().is_empty(), "Write a comment"),
        Submissions::Answer { path, value } => {
            let field = form.field(path).context("The form has no such question")?;
            answers::check(form, field, value)?;
        }
        _ => {}
    }
    let listed: HashMap<String, SubmissionSummary> = session
        .submissions(place.project, &place.name, cancellation)?
        .into_iter()
        .map(|submission| (submission.instance_id.clone(), submission))
        .collect();
    let mut planned = Vec::with_capacity(ids.len());
    for id in ids {
        ensure!(!cancellation.requested(), crate::central::Stopped);
        progress.fetch_add(1, Ordering::Relaxed);
        let Some(submission) = listed.get(&id) else {
            planned.push(Planned {
                id,
                about: String::new(),
                before: String::new(),
                after: String::new(),
                change: Err("It is no longer on the server".into()),
            });
            continue;
        };
        let state = review_label(submission.review_state.as_deref());
        let (before, after, change) = match what {
            Submissions::Review(review) => {
                let change = if submission.review_state.as_deref() == Some(review.value()) {
                    Err(format!("It is {} already", state.to_lowercase()))
                } else {
                    Ok(Kind::Review(*review))
                };
                (state, review.label().to_owned(), change)
            }
            Submissions::Comment(text) => {
                let text = text.trim().to_owned();
                (String::new(), text.clone(), Ok(Kind::Comment(text)))
            }
            Submissions::Delete => (state, "Deleted".into(), Ok(Kind::DeleteSubmission)),
            Submissions::Answer { path, value } => {
                let xml = session.submission_xml(place.project, &place.name, &id, cancellation)?;
                let rows: Vec<&String> = keys
                    .iter()
                    .filter(|key| answers::submission_of_key(key) == id)
                    .collect();
                match answer(form, &xml, &rows, path, value) {
                    Ok((before, Some(xml))) => (before, value.clone(), Ok(Kind::Replace(xml))),
                    Ok((before, None)) => (before, value.clone(), Err("It is that already".into())),
                    Err(error) => (String::new(), value.clone(), Err(format!("{error:#}"))),
                }
            }
        };
        planned.push(Planned {
            id,
            about: about(submission),
            before,
            after,
            change: change.map(Change),
        });
    }
    Ok(planned)
}

/// A submission with the answers of `rows` changed, and what they were;
/// none when they were that already.
fn answer(
    form: &Form,
    xml: &str,
    rows: &[&String],
    path: &[String],
    value: &str,
) -> Result<(String, Option<String>)> {
    let mut submission = Submission::read(xml)?;
    // The question must be in the version the submission was made with.
    let version = submission.form_version()?;
    let made_with = std::iter::once(form)
        .chain(&form.older)
        .find(|form| form.version == version)
        .with_context(|| format!("It was made with version {version:?}, which isn't known"))?;
    let field = made_with
        .field(path)
        .with_context(|| format!("Its version of the form, {version:?}, has no such question"))?;
    answers::check(made_with, field, value)?;
    let mut seen = Vec::new();
    let mut before: Vec<String> = Vec::new();
    for key in rows {
        let steps = answers::steps(made_with, key, path)?;
        // A question outside the repeat is one answer for all its rows.
        if seen.contains(&steps) {
            continue;
        }
        before.push(submission.answer(&steps, value)?);
        seen.push(steps);
    }
    let changed = before.iter().any(|before| before != value);
    before.dedup();
    let before = before.join("; ");
    if !changed {
        return Ok((before, None));
    }
    let id = format!("uuid:{}", uuid::Uuid::new_v4());
    Ok((before, Some(submission.new_version(&id)?)))
}

/// Plan a change to the entities with these IDs.
pub fn plan_entities(
    session: &Session,
    place: &Place,
    ids: &[String],
    what: &Entities,
    cancellation: &ScanCancellation,
    progress: &AtomicU64,
) -> Result<Vec<Planned>> {
    let ids = one_each(ids.iter().cloned())?;
    if let Entities::Label(label) = what {
        ensure!(!label.trim().is_empty(), "An entity needs a label");
    }
    let mut planned = Vec::with_capacity(ids.len());
    for id in ids {
        ensure!(!cancellation.requested(), crate::central::Stopped);
        progress.fetch_add(1, Ordering::Relaxed);
        let entity = match session.entity(place.project, &place.name, &id) {
            Ok(entity) if entity.deleted_at.is_none() => entity.current_version,
            Err(error) if !error.is::<crate::central::Unavailable>() => return Err(error),
            _ => {
                planned.push(Planned {
                    id,
                    about: String::new(),
                    before: String::new(),
                    after: String::new(),
                    change: Err("It is no longer on the server".into()),
                });
                continue;
            }
        };
        let EntityVersion {
            label,
            version,
            data,
        } = entity;
        let update = |before: String, after: String, change: serde_json::Value| {
            let kind = if before == after {
                Err("It is that already".to_owned())
            } else {
                Ok(Kind::Entity {
                    base: version,
                    change,
                })
            };
            (before, after, kind)
        };
        let (before, after, change) = match what {
            Entities::Property { name, value } => update(
                data.get(name).cloned().flatten().unwrap_or_default(),
                value.clone(),
                serde_json::json!({ "data": { name.as_str(): value } }),
            ),
            Entities::Label(new) => {
                let new = new.trim();
                update(
                    label.clone(),
                    new.to_owned(),
                    serde_json::json!({ "label": new }),
                )
            }
            Entities::Delete => (String::new(), "Deleted".into(), Ok(Kind::DeleteEntity)),
        };
        planned.push(Planned {
            id,
            about: label,
            before,
            after,
            change: change.map(Change),
        });
    }
    Ok(planned)
}

/// A form's deleted submissions, each planned to be restored.
pub fn deleted_submissions(session: &Session, place: &Place) -> Result<Vec<Planned>> {
    let deleted =
        session.deleted_submissions(place.project, &place.name, &ScanCancellation::default())?;
    Ok(deleted
        .iter()
        .map(|submission| Planned {
            id: submission.instance_id.clone(),
            about: about(submission),
            before: deleted_when(submission.deleted_at.as_deref()),
            after: "Restored".into(),
            change: Ok(Change(Kind::RestoreSubmission)),
        })
        .collect())
}

/// A list's deleted entities, each planned to be restored.
pub fn deleted_entities(session: &Session, place: &Place) -> Result<Vec<Planned>> {
    let deleted = session.deleted_entities(place.project, &place.name)?;
    Ok(deleted
        .into_iter()
        .map(|entity| Planned {
            id: entity.uuid,
            about: entity.current_version.label,
            before: deleted_when(entity.deleted_at.as_deref()),
            after: "Restored".into(),
            change: Ok(Change(Kind::RestoreEntity)),
        })
        .collect())
}

fn deleted_when(at: Option<&str>) -> String {
    match at.and_then(|at| at.get(..10)) {
        Some(day) => format!("Deleted {day}"),
        None => "Deleted".into(),
    }
}

/// An entity to add, with an ID of its own. Blank properties are left out.
pub fn new_entity(label: &str, data: &BTreeMap<String, String>) -> Result<NewEntity> {
    let label = label.trim();
    ensure!(!label.is_empty(), "An entity needs a label");
    Ok(NewEntity {
        uuid: uuid::Uuid::new_v4().to_string(),
        label: label.to_owned(),
        data: data
            .iter()
            .filter(|(_, value)| !value.is_empty())
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect(),
    })
}

/// The entities to add from a CSV file: a `label` column, and a column for
/// any of the list's `properties`.
pub fn entities_from_csv(path: &Path, properties: &[String]) -> Result<Vec<NewEntity>> {
    let bytes = std::fs::read(path).with_context(|| format!("Reading {}", path.display()))?;
    let bytes = bytes.strip_prefix("\u{feff}".as_bytes()).unwrap_or(&bytes);
    let mut reader = csv::Reader::from_reader(bytes);
    let headers: Vec<String> = reader
        .headers()?
        .iter()
        .map(|header| header.trim().to_owned())
        .collect();
    let label = headers
        .iter()
        .position(|header| header == "label")
        .context("The file has no label column")?;
    let unknown: Vec<&str> = headers
        .iter()
        .filter(|header| *header != "label" && !properties.contains(header))
        .map(String::as_str)
        .collect();
    ensure!(
        unknown.is_empty(),
        "The list has no properties {}: it has {}",
        unknown.join(", "),
        properties.join(", ")
    );
    ensure!(
        headers.iter().collect::<BTreeSet<_>>().len() == headers.len(),
        "Two columns of the file have the same name"
    );
    let mut entities = Vec::new();
    for (index, record) in reader.records().enumerate() {
        let record = record?;
        let data = headers
            .iter()
            .zip(&record)
            .filter(|(header, _)| *header != "label")
            .map(|(header, value)| (header.clone(), value.to_owned()))
            .collect();
        entities.push(
            new_entity(&record[label], &data)
                .with_context(|| format!("Row {} of the file", index + 2))?,
        );
    }
    ensure!(!entities.is_empty(), "The file has no rows");
    Ok(entities)
}

/// Add entities to a list: all of them, or none.
pub fn add_entities(
    session: &Session,
    place: &Place,
    entities: &[NewEntity],
    source: &str,
) -> Result<()> {
    Editor::new(session).add_entities(place.project, &place.name, entities, source)
}
