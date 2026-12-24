//! Downloading only what changed in a form's submissions since they were
//! last downloaded.
//!
//! Each form's last download is kept on this computer with the server's
//! list of its submissions. A later download asks for that list again,
//! which is far smaller than the submissions, and compares the two. It then
//! exports only from the oldest change on, and puts the rest together from
//! what was kept. The result is always what a full download gives: whenever
//! that isn't certain, such as after a new version of the form, everything
//! is downloaded.
//!
//! Submissions decrypted with a passphrase are never kept, so an encrypted
//! form is downloaded in full.
use crate::{
    central::{
        Definition, Download, ExportQuery, Session, SessionEnded, Stopped, SubmissionSummary,
    },
    export::{Export, ExportTable},
    media::{safe_part, write_whole},
};
use anyhow::{ensure, Context, Result};
use sensor_workbench::ingest::ScanCancellation;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    io::{Read, Write},
    path::{Path, PathBuf},
};

/// The kept file's layout; another is ignored.
const LAYOUT: u32 = 2;
/// The most submissions still waiting for media files that are asked about
/// one by one: with more, everything is downloaded.
const MOST_WAITING: usize = 25;

/// How a download was made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fetched {
    Everything,
    /// Only what changed: how many submissions were new, changed (edited or
    /// reviewed) and deleted.
    Changes {
        new: usize,
        changed: usize,
        deleted: usize,
    },
}

/// Where each form's last download is kept on this computer.
#[derive(Clone, Debug)]
pub struct Downloads {
    root: PathBuf,
}

/// A form's last download.
#[derive(Serialize, Deserialize)]
struct Kept {
    layout: u32,
    /// The form's definition and its earlier versions', as they were.
    definition: Definition,
    /// Whether the answers to questions taken out of the form are there.
    removed_questions: bool,
    /// The submissions as the server listed them just before.
    listed: Vec<SubmissionSummary>,
    form_id: String,
    tables: Vec<ExportTable>,
}

impl Downloads {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn path(&self, session: &Session, project: u64, form: &str) -> PathBuf {
        self.root
            .join(safe_part(session.server().host()))
            .join(project.to_string())
            .join(format!("{}.zip", safe_part(form)))
    }

    /// What was kept, unless it can't be read.
    fn read(&self, path: &Path) -> Option<Kept> {
        let mut archive = zip::ZipArchive::new(std::fs::File::open(path).ok()?).ok()?;
        let mut json = Vec::new();
        archive.by_index(0).ok()?.read_to_end(&mut json).ok()?;
        let kept: Kept = serde_json::from_slice(&json).ok()?;
        (kept.layout == LAYOUT).then_some(kept)
    }

    fn keep(&self, path: &Path, kept: &Kept) -> Result<()> {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.start_file("download.json", zip::write::SimpleFileOptions::default())?;
        zip.write_all(&serde_json::to_vec(kept)?)?;
        write_whole(path, &zip.finish()?.into_inner())
    }

    /// A form's definition and submissions, as [`Session::download`] gives
    /// them, downloading only what changed since the last time when it can.
    /// Stops when `cancellation` asks.
    pub fn download(
        &self,
        session: &Session,
        project: u64,
        form: &str,
        query: &ExportQuery,
        cancellation: &ScanCancellation,
    ) -> Result<(Download, Fetched)> {
        // Decrypted answers aren't kept, nor part of the submissions.
        if *query != ExportQuery::default() {
            let download = session.download(project, form, query, cancellation)?;
            return Ok((download, Fetched::Everything));
        }
        let path = self.path(session, project, form);
        let kept = self.read(&path);
        let known = kept.as_ref().map_or(&[][..], |kept| &kept.definition.older);
        let definition = session.definition(project, form, known, cancellation)?;
        // Listed before the export: what arrives between the two is in the
        // export, and new again next time.
        let listed = match session.submissions(project, form, cancellation) {
            Ok(listed) => Some(listed),
            Err(error) if ends(&error) => return Err(error),
            Err(_) => None,
        };
        let mut merged = None;
        if let (Some(kept), Some(listed)) = (kept, &listed) {
            if kept.definition == definition {
                let removed_questions = kept.removed_questions;
                merged = match merge(session, project, form, kept, listed, cancellation) {
                    Ok(merged) => merged.map(|merged| (merged, removed_questions)),
                    Err(error) if ends(&error) => return Err(error),
                    // Whatever didn't fit, a full download puts right.
                    Err(_) => None,
                };
            }
        }
        let mut parsed = definition.form()?;
        session.add_workbook(project, &mut parsed, cancellation)?;
        let (download, fetched) = match merged {
            Some(((export, fetched), removed_questions)) => {
                if !removed_questions {
                    parsed.older = Vec::new();
                }
                let download = Download {
                    form: parsed,
                    export,
                };
                (download, fetched)
            }
            None => {
                let download = session.export_of(project, form, parsed, query, cancellation)?;
                (download, Fetched::Everything)
            }
        };
        if let Some(listed) = listed {
            let kept = Kept {
                layout: LAYOUT,
                definition,
                removed_questions: !download.form.older.is_empty(),
                listed,
                form_id: download.export.form_id.clone(),
                tables: download.export.tables.clone(),
            };
            // Without it the next download is a full one, no worse.
            if self.keep(&path, &kept).is_err() {
                let _ = std::fs::remove_file(&path);
            }
        }
        Ok((download, fetched))
    }
}

/// Whether trying again in full is no use: it was stopped, or the session
/// ended.
fn ends(error: &anyhow::Error) -> bool {
    error.is::<Stopped>() || error.is::<SessionEnded>()
}

/// The submissions now, from those kept and an export of what changed. None
/// when a full download is as good; an error when what came doesn't fit.
fn merge(
    session: &Session,
    project: u64,
    form: &str,
    kept: Kept,
    listed: &[SubmissionSummary],
    cancellation: &ScanCancellation,
) -> Result<Option<(Export, Fetched)>> {
    let mut old = Export {
        form_id: kept.form_id,
        tables: kept.tables,
    };
    let before: HashMap<&str, &SubmissionSummary> = kept
        .listed
        .iter()
        .map(|submission| (submission.instance_id.as_str(), submission))
        .collect();
    let have: HashSet<String> = keys(&old)?.into_iter().collect();
    let now: HashSet<&str> = listed.iter().map(|s| s.instance_id.as_str()).collect();
    let (mut new, mut changed) = (Vec::new(), Vec::new());
    for submission in listed {
        let id = submission.instance_id.as_str();
        match before.get(id) {
            Some(before) if have.contains(id) => {
                if *before != submission {
                    changed.push(submission);
                }
            }
            // One that came between the last list and its export counts as
            // new, since what the list said of it isn't known.
            _ => new.push(submission),
        }
    }
    let deleted = have.iter().filter(|id| !now.contains(id.as_str())).count();
    let refetched: BTreeSet<&str> = new
        .iter()
        .chain(&changed)
        .map(|submission| submission.instance_id.as_str())
        .collect();

    // The export's part from the oldest change on.
    let mut part = None;
    if !refetched.is_empty() {
        let since_created = new.iter().map(|s| s.created_at.as_str()).min();
        let since_updated = changed.iter().filter_map(|s| s.updated_at.as_deref()).min();
        let covered = listed
            .iter()
            .filter(|s| {
                since_created.is_some_and(|since| s.created_at.as_str() >= since)
                    || since_updated
                        .is_some_and(|since| s.updated_at.as_deref().is_some_and(|at| at >= since))
            })
            .count();
        if covered * 2 > listed.len() {
            return Ok(None);
        }
        let filter = [
            since_created.map(|since| format!("__system/submissionDate ge {since}")),
            since_updated.map(|since| format!("__system/updatedAt ge {since}")),
        ];
        let filter: Vec<String> = filter.into_iter().flatten().collect();
        if filter.is_empty() {
            return Ok(None);
        }
        let query = ExportQuery {
            filter: Some(filter.join(" or ")),
            deleted_fields: kept.removed_questions,
            ..ExportQuery::default()
        };
        let zip = session.submissions_zip(project, form, &query, cancellation)?;
        part = Some(Export::from_zip(&zip)?);
    }
    let came: HashSet<String> = match &part {
        Some(part) => keys(part)?.into_iter().collect(),
        None => HashSet::new(),
    };
    ensure!(
        refetched.iter().all(|id| came.contains(*id)),
        "Some of what changed didn't come"
    );

    // Media files can arrive later, and change only their count.
    update_waiting(session, project, form, &mut old, |id| {
        now.contains(id) && !came.contains(id)
    })?;
    let export = join(old, part, |id| now.contains(id) && !came.contains(id))?;
    ensure!(
        now.iter()
            .all(|id| came.contains(*id) || have.contains(*id)),
        "Some submissions are in neither"
    );
    Ok(Some((
        export,
        Fetched::Changes {
            new: new.len(),
            changed: changed.len(),
            deleted,
        },
    )))
}

/// The submissions' own table, which comes first.
fn root(export: &Export) -> Result<&ExportTable> {
    export
        .tables
        .iter()
        .find(|table| table.repeat.is_empty())
        .context("The export has no submissions file")
}

fn column(table: &ExportTable, name: &str) -> Result<usize> {
    table
        .headers
        .iter()
        .position(|header| header == name)
        .with_context(|| format!("The export has no {name} column"))
}

fn cell(row: &[String], column: usize) -> &str {
    row.get(column).map_or("", String::as_str)
}

/// The IDs of the submissions an export holds.
fn keys(export: &Export) -> Result<Vec<String>> {
    let table = root(export)?;
    let key = column(table, "KEY")?;
    Ok(table
        .rows
        .iter()
        .map(|row| cell(row, key).to_owned())
        .collect())
}

/// Ask how many media files have arrived for the kept submissions that
/// still waited for some.
fn update_waiting(
    session: &Session,
    project: u64,
    form: &str,
    export: &mut Export,
    stays: impl Fn(&str) -> bool,
) -> Result<()> {
    let table = root(export)?;
    let key = column(table, "KEY")?;
    let (Ok(present), Ok(expected)) = (
        column(table, "AttachmentsPresent"),
        column(table, "AttachmentsExpected"),
    ) else {
        return Ok(());
    };
    let waiting: Vec<(usize, String)> = table
        .rows
        .iter()
        .enumerate()
        .filter(|(_, row)| cell(row, present) != cell(row, expected) && stays(cell(row, key)))
        .map(|(index, row)| (index, cell(row, key).to_owned()))
        .collect();
    ensure!(
        waiting.len() <= MOST_WAITING,
        "Too many submissions wait for media files"
    );
    let mut counts = Vec::new();
    for (index, id) in waiting {
        let files = session.attachments(project, form, &id)?;
        counts.push((index, files.iter().filter(|file| file.exists).count()));
    }
    let table = export
        .tables
        .iter_mut()
        .find(|table| table.repeat.is_empty())
        .context("The export has no submissions file")?;
    for (index, count) in counts {
        table.rows[index][present] = count.to_string();
    }
    Ok(())
}

/// The kept submissions that `stay`, with those of `part`, in the order the
/// server exports them: by when they arrived.
fn join(old: Export, part: Option<Export>, stays: impl Fn(&str) -> bool) -> Result<Export> {
    let ascending = {
        let table = root(&old)?;
        let date = column(table, "SubmissionDate")?;
        match (table.rows.first(), table.rows.last()) {
            (Some(first), Some(last)) => cell(first, date) < cell(last, date),
            _ => false,
        }
    };
    let mut order: BTreeMap<String, usize> = BTreeMap::new();
    let mut tables = Vec::with_capacity(old.tables.len());
    let mut parts: BTreeMap<String, ExportTable> = part
        .map(|part| part.tables)
        .unwrap_or_default()
        .into_iter()
        .map(|table| (table.repeat.clone(), table))
        .collect();
    let any = !parts.is_empty();
    // The submissions first: the repeats' rows follow their order.
    let (roots, repeats): (Vec<_>, Vec<_>) = old
        .tables
        .into_iter()
        .partition(|table| table.repeat.is_empty());
    for mut table in roots.into_iter().chain(repeats) {
        let is_root = table.repeat.is_empty();
        let key = column(&table, "KEY")?;
        // A repeat's row is keyed by its submission's ID and its own path.
        let submission = |row: &[String]| -> String {
            let key = cell(row, key);
            if is_root {
                key.to_owned()
            } else {
                key.split('/').next().unwrap_or_default().to_owned()
            }
        };
        table.rows.retain(|row| stays(&submission(row)));
        if any {
            let part = parts
                .remove(&table.repeat)
                .context("A repeat's file didn't come")?;
            ensure!(part.headers == table.headers, "The columns changed");
            table.rows.extend(part.rows);
        }
        if is_root {
            let date = column(&table, "SubmissionDate")?;
            table.rows.sort_by(|a, b| {
                let (a, b) = (cell(a, date), cell(b, date));
                if ascending {
                    a.cmp(b)
                } else {
                    b.cmp(a)
                }
            });
            for (index, row) in table.rows.iter().enumerate() {
                let twice = order.insert(submission(row), index).is_some();
                ensure!(!twice, "A submission came twice");
            }
        } else {
            ensure!(
                table
                    .rows
                    .iter()
                    .all(|row| order.contains_key(&submission(row))),
                "A repeat's row has no submission"
            );
            table.rows.sort_by_key(|row| order[&submission(row)]);
        }
        tables.push(table);
    }
    ensure!(parts.is_empty(), "A repeat's file is new");
    Ok(Export {
        form_id: old.form_id,
        tables,
    })
}
