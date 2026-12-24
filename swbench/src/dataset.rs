//! A form's submissions saved as an SWBench dataset that remembers
//! where it came from, so it can be refreshed.
//!
//! The dataset keeps its [`Origin`] with it: the server and form, or that it
//! came from files, and the choices it was made with. A refresh imports a
//! newer download with the same choices under the dataset's own views and
//! figures. The views and info made at import are rebuilt for the new data
//! unless they were changed since, the views deleted stay deleted, and
//! everything else is kept as it is.
use crate::{
    entities::EntityList,
    export::{prepare, Export, Imported, Options, Prepared, SUBMISSIONS},
    form::{Form, MediaKind},
    workbook::Workbook,
};
use anyhow::{ensure, Context, Result};
use sensor_workbench::{ingest::ScanCancellation, model::Document, project};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// Under which a dataset keeps its origin: the slug of the app this began
/// as, which datasets made since have. It must not change.
pub const APP: &str = "odk-workbench";
/// Under which a dataset keeps its form's Excel file, apart from its media.
const FORM_FILE: &str = "odk-workbench-form";

/// The name the file of a form's version is kept by.
fn form_file(version: &str) -> String {
    format!("version {version}")
}

/// The Excel file of the dataset's form that its file at `path` keeps, if it
/// has the version the dataset was made with.
pub fn workbook(path: &Path, origin: &Origin) -> Result<Option<Workbook>> {
    let file = project::read_file(path, FORM_FILE, &form_file(&origin.form_version))?;
    Ok(file.map(Workbook::new))
}

/// Keep the form's Excel file, if it is known, in the dataset at `path`, in
/// place of another version's.
fn keep_workbook(path: &Path, form: &Form) -> Result<()> {
    let Some(workbook) = &form.workbook else {
        return Ok(());
    };
    let name = form_file(&form.version);
    if project::files(path, FORM_FILE)?
        .keys()
        .any(|kept| *kept != name)
    {
        project::remove_files(path, FORM_FILE)?;
    }
    if project::read_file(path, FORM_FILE, &name)?.as_deref() != Some(workbook.bytes()) {
        project::write_files(path, FORM_FILE, [Ok((name, workbook.bytes().to_vec()))])?;
    }
    Ok(())
}

/// Where a dataset's submissions came from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Source {
    /// An export and a form definition read from files, where they were.
    Files {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        export: Option<PathBuf>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        form: Option<PathBuf>,
    },
    /// A form on a Central server.
    Server {
        /// The server's address, such as `https://central.example.org`.
        url: String,
        project: u64,
        /// The form's ID.
        form: String,
    },
    /// An entity list on a Central server.
    Entities {
        url: String,
        project: u64,
        /// The list's name.
        list: String,
    },
}

/// What a dataset keeps about where it came from and how it was made.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Origin {
    pub source: Source,
    pub form_id: String,
    pub form_version: String,
    pub options: Options,
    /// When the submissions were read, as RFC 3339 in UTC.
    pub read_at: String,
    /// How many submissions there were.
    pub submissions: usize,
    /// The info and views as made at import, to tell later whether they were
    /// changed since.
    pub generated: Generated,
    /// The columns holding media files' names, and what the files are.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub media: BTreeMap<String, MediaKind>,
    /// The question each column holds answers to, as asked.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub questions: BTreeMap<String, String>,
}

/// The info and views an import made.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Generated {
    pub info: String,
    pub views: BTreeMap<String, serde_json::Value>,
}

impl Origin {
    /// The origin `document` keeps, if it was made by SWBench.
    pub fn of(document: &Document) -> Option<Self> {
        serde_json::from_value(document.app_data(APP)?.clone()).ok()
    }

    fn new(source: Source, prepared: &Prepared, imported: &Imported) -> Result<Self> {
        let views = imported
            .views
            .iter()
            .map(|(name, history)| Ok((name.clone(), serde_json::to_value(history)?)))
            .collect::<Result<_>>()?;
        Ok(Self {
            source,
            form_id: prepared.form.id.clone(),
            form_version: prepared.form.version.clone(),
            options: prepared.options.clone(),
            read_at: now(),
            submissions: submissions(prepared),
            media: prepared.media_columns(),
            questions: prepared.questions(),
            generated: Generated {
                info: imported.info.trim().to_owned(),
                views,
            },
        })
    }

    fn keep_in(&self, document: &mut Document) -> Result<()> {
        document.set_app_data(APP, serde_json::to_value(self)?);
        Ok(())
    }
}

/// What a refresh did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Refreshed {
    /// How many submissions there were, and are now.
    pub submissions_before: usize,
    pub submissions: usize,
    /// Views made at import that were rebuilt, or added for new tables.
    pub views_updated: Vec<String>,
    pub views_added: Vec<String>,
    /// Views made at import and changed since, kept as they are.
    pub views_kept: Vec<String>,
    /// Whether the info was changed since import, and so kept as it is.
    pub info_kept: bool,
    /// Encrypted submissions that came without answers.
    pub not_decrypted: usize,
    /// How the submissions were downloaded, if they were.
    pub fetched: Option<crate::changes::Fetched>,
    /// Whether they are a list's entities, rather than submissions.
    pub entities: bool,
}

fn now() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64);
    chrono::DateTime::from_timestamp(seconds, 0)
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// How many submissions, or entities, there are.
fn submissions(prepared: &Prepared) -> usize {
    prepared
        .tables
        .iter()
        .filter(|table| table.name == SUBMISSIONS || prepared.entities)
        .map(|table| table.rows.len())
        .sum()
}

/// Read an export and its form from `source`, and save them as a dataset
/// at `path` that keeps where they came from.
pub fn save(
    form: &Form,
    export: &Export,
    options: &Options,
    source: Source,
    path: &Path,
    cancellation: &ScanCancellation,
) -> Result<Imported> {
    save_prepared(&prepare(form, export, options)?, source, path, cancellation)
}

/// [`save`] what was prepared, such as an entity list.
pub fn save_prepared(
    prepared: &Prepared,
    source: Source,
    path: &Path,
    cancellation: &ScanCancellation,
) -> Result<Imported> {
    let workspace = tempfile::tempdir()?;
    let imported = prepared.import(workspace.path(), cancellation)?;
    let mut document = Document::new(
        workspace.path().canonicalize()?,
        imported.revision.id.clone(),
    );
    document.set_info(&imported.info);
    for (name, history) in &imported.views {
        document.add_saved_table(name, history.clone())?;
    }
    Origin::new(source, prepared, &imported)?.keep_in(&mut document)?;
    ensure!(!cancellation.requested(), "The import was cancelled");
    project::save(path, &document, &imported.revision)?;
    keep_workbook(path, &prepared.form)?;
    Ok(imported)
}

/// Import a newer download of `document`'s form, with the choices it was
/// made with, under its views and figures, and save that at `path`. The
/// views and info made at import are rebuilt unless changed since.
pub fn refresh(
    document: &Document,
    form: &Form,
    export: &Export,
    path: &Path,
    cancellation: &ScanCancellation,
) -> Result<Refreshed> {
    update(document, form, export, None, path, cancellation)
}

/// [`refresh`] from a newer export, which `source` says came from where it
/// did; none keeps the dataset's own.
pub fn update(
    document: &Document,
    form: &Form,
    export: &Export,
    source: Option<Source>,
    path: &Path,
    cancellation: &ScanCancellation,
) -> Result<Refreshed> {
    let origin = origin_of(document)?;
    ensure!(
        form.id == origin.form_id,
        "The dataset holds form {:?}, not {:?}",
        origin.form_id,
        form.id
    );
    let prepared = prepare(form, export, &origin.options)?;
    rebuild(document, origin, &prepared, source, path, cancellation)
}

/// [`refresh`] of an entity list's dataset.
pub fn refresh_entities(
    document: &Document,
    list: &EntityList,
    path: &Path,
    cancellation: &ScanCancellation,
) -> Result<Refreshed> {
    let origin = origin_of(document)?;
    ensure!(
        list.name == origin.form_id,
        "The dataset holds the list {:?}, not {:?}",
        origin.form_id,
        list.name
    );
    let prepared = list.prepare(&origin.options)?;
    rebuild(document, origin, &prepared, None, path, cancellation)
}

fn origin_of(document: &Document) -> Result<Origin> {
    Origin::of(document).context(
        "This dataset doesn't say which form it holds: open the form again to make a \
         dataset that can be refreshed",
    )
}

fn rebuild(
    document: &Document,
    origin: Origin,
    prepared: &Prepared,
    source: Option<Source>,
    path: &Path,
    cancellation: &ScanCancellation,
) -> Result<Refreshed> {
    let workspace = tempfile::tempdir()?;
    let imported = prepared.import(workspace.path(), cancellation)?;
    let mut refreshed = Refreshed {
        submissions_before: origin.submissions,
        submissions: submissions(prepared),
        entities: prepared.entities,
        not_decrypted: prepared.not_decrypted,
        ..Refreshed::default()
    };
    let mut document = document.clone();
    document.workspace = workspace.path().canonicalize()?;
    document.revision = imported.revision.id.clone();
    for (name, history) in &imported.views {
        match document.saved_table(name) {
            Some(current) => {
                let unchanged =
                    origin.generated.views.get(name).is_some_and(|made| {
                        *made == serde_json::to_value(current).unwrap_or_default()
                    });
                if unchanged {
                    document.delete_table(name)?;
                    document.add_saved_table(name, history.clone())?;
                    refreshed.views_updated.push(name.clone());
                } else {
                    refreshed.views_kept.push(name.clone());
                }
            }
            // One made at import and deleted since stays deleted.
            None if origin.generated.views.contains_key(name) => {}
            None => {
                document.add_saved_table(name, history.clone())?;
                refreshed.views_added.push(name.clone());
            }
        }
    }
    if document.info() == origin.generated.info {
        document.set_info(&imported.info);
    } else {
        refreshed.info_kept = true;
    }
    Origin::new(source.unwrap_or(origin.source), prepared, &imported)?.keep_in(&mut document)?;
    // A stop asked for now still leaves the file as it was.
    ensure!(!cancellation.requested(), "The refresh was stopped");
    // Media kept in the dataset stay in it.
    project::save_keeping_files(
        path,
        &document,
        &imported.revision,
        path.is_file().then_some(path),
    )?;
    keep_workbook(path, &prepared.form)?;
    Ok(refreshed)
}
