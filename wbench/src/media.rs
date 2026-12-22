//! The media files of a form's submissions: the photos, recordings and
//! files whose names its media questions' columns hold.
//!
//! A dataset keeps only their names. The files are kept in a local store,
//! in the app's data folder, a folder for each server's form (or each
//! form exported to files): downloaded one at a time when first shown, or
//! all at once from an export with media. An export ZIP read from a file
//! can also give its files directly.
use crate::{
    central::Session,
    dataset::{Origin, Source},
};
use anyhow::{Context, Result};
use sensor_workbench::{
    dataset::{Condition, Value},
    ingest::ScanCancellation,
    model::Revision,
    query::ViewIndex,
    table_view::{OwnedFilter, TableEdit, TableHistory, TableLayout},
};
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

/// The column of a submission's ID, which a repeat's rows carry too.
pub const INSTANCE_ID: &str = "instanceID";

/// Where media files are kept on this computer.
#[derive(Clone, Debug)]
pub struct MediaStore {
    root: PathBuf,
}

impl MediaStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The folder for a dataset's form's files.
    pub fn folder(&self, origin: &Origin) -> PathBuf {
        let mut folder = self.root.clone();
        match &origin.source {
            Source::Server { url, project, form } => {
                let host = url.split_once("://").map_or(url.as_str(), |(_, host)| host);
                folder.push("server");
                folder.push(safe_part(host));
                folder.push(project.to_string());
                folder.push(safe_part(form));
            }
            // An entity list has no media.
            Source::Entities { list, .. } => {
                folder.push("entities");
                folder.push(safe_part(list));
            }
            Source::Files { .. } => {
                folder.push("files");
                folder.push(safe_part(&origin.form_id));
            }
        }
        folder
    }

    /// Where a file of `origin`'s form is kept, if `name` is a plain file
    /// name.
    pub fn path(&self, origin: &Origin, name: &str) -> Option<PathBuf> {
        Some(self.folder(origin).join(file_name(name)?))
    }

    /// The kept file, if it is here.
    pub fn get(&self, origin: &Origin, name: &str) -> Option<PathBuf> {
        self.path(origin, name).filter(|path| path.is_file())
    }

    /// Keep a file, whole or not at all.
    pub fn put(&self, origin: &Origin, name: &str, bytes: &[u8]) -> Result<PathBuf> {
        let path = self
            .path(origin, name)
            .with_context(|| format!("{name:?} is not a file name"))?;
        write_whole(&path, bytes)?;
        Ok(path)
    }

    /// Each form's last download, kept beside the media so both are measured
    /// and removed together.
    pub fn downloads(&self) -> crate::changes::Downloads {
        crate::changes::Downloads::new(self.root.join("downloads"))
    }

    /// How many bytes all the kept files take.
    pub fn size(&self) -> u64 {
        fn size(path: &Path) -> u64 {
            std::fs::read_dir(path)
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| match entry.file_type() {
                    Ok(kind) if kind.is_dir() => size(&entry.path()),
                    Ok(_) => entry.metadata().map_or(0, |metadata| metadata.len()),
                    Err(_) => 0,
                })
                .sum()
        }
        size(&self.root)
    }

    /// Remove every kept file.
    pub fn clear(&self) -> Result<()> {
        if self.root.exists() {
            std::fs::remove_dir_all(&self.root)
                .with_context(|| format!("Could not remove {}", self.root.display()))?;
        }
        Ok(())
    }

    /// Keep every media file of an export ZIP with media, for `origin`'s
    /// form; returns how many. `progress` counts the files kept.
    pub fn keep_from_zip(
        &self,
        origin: &Origin,
        zip: &Path,
        cancellation: &ScanCancellation,
        progress: &AtomicU64,
    ) -> Result<usize> {
        let file = std::fs::File::open(zip)
            .with_context(|| format!("Could not open {}", zip.display()))?;
        let mut archive = zip::ZipArchive::new(file).context("The export is not a ZIP file")?;
        let mut kept = 0;
        for index in 0..archive.len() {
            anyhow::ensure!(!cancellation.requested(), crate::central::Stopped);
            let mut entry = archive.by_index(index)?;
            let Some(name) = media_entry(&entry.name()?) else {
                continue;
            };
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes)?;
            self.put(origin, &name, &bytes)?;
            kept += 1;
            progress.fetch_add(1, Ordering::Relaxed);
        }
        Ok(kept)
    }
}

/// Signals that a file must come from a server that isn't signed in to.
/// Find it with `error.downcast_ref::<NeedsSignIn>()`.
#[derive(Debug)]
pub struct NeedsSignIn {
    /// The server's address.
    pub url: String,
}

impl std::fmt::Display for NeedsSignIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let host = self
            .url
            .split_once("://")
            .map_or(self.url.as_str(), |(_, host)| host);
        write!(
            f,
            "This file isn't on this computer yet: sign in to {host} in the Server tab to \
             download it"
        )
    }
}

impl std::error::Error for NeedsSignIn {}

/// What a file can come from: the store, the dataset's own file, the export
/// ZIP the dataset was made from, or its server, with the dataset to find a
/// file's submission.
pub struct Fetch<'a> {
    pub store: &'a MediaStore,
    pub origin: &'a Origin,
    /// The dataset's file, which may keep its media in it.
    pub dataset: Option<&'a Path>,
    /// A session on the dataset's server, if signed in to it.
    pub session: Option<&'a Session>,
    pub workspace: &'a Path,
    pub revision: &'a Revision,
}

impl Fetch<'_> {
    /// The file named `name` in `column`, on this computer: from the store,
    /// else kept there from the export or the server.
    pub fn file(
        &self,
        column: &str,
        name: &str,
        cancellation: &ScanCancellation,
    ) -> Result<PathBuf> {
        if let Some(path) = self.store.get(self.origin, name) {
            return Ok(path);
        }
        if let Some(dataset) = self.dataset.filter(|dataset| dataset.is_file()) {
            if let Some(bytes) =
                sensor_workbench::project::read_file(dataset, crate::dataset::APP, name)?
            {
                return self.store.put(self.origin, name, &bytes);
            }
        }
        match &self.origin.source {
            Source::Files { export, .. } => {
                let zip = export
                    .as_deref()
                    .context("The dataset doesn't say which export it was made from")?;
                anyhow::ensure!(
                    zip.is_file(),
                    "The export the dataset was made from is no longer at {}",
                    zip.display()
                );
                let bytes = from_zip(zip, name)?.with_context(|| {
                    format!(
                        "{} has no {name}: download the export from Central with its media",
                        zip.display()
                    )
                })?;
                self.store.put(self.origin, name, &bytes)
            }
            Source::Entities { .. } => anyhow::bail!("An entity list has no media files"),
            Source::Server { url, project, form } => {
                let session = self
                    .session
                    .filter(|session| session.server().url() == url)
                    .ok_or_else(|| NeedsSignIn { url: url.clone() })?;
                let instance = submission_of(self.workspace, self.revision, column, name)?
                    .with_context(|| format!("No submission in the dataset has {name}"))?;
                let bytes = session.attachment(*project, form, &instance, name, cancellation)?;
                self.store.put(self.origin, name, &bytes)
            }
        }
    }
}

/// Every media file the dataset's rows name, with a column that names it.
pub fn names(
    workspace: &Path,
    revision: &Revision,
    columns: &[String],
) -> Result<std::collections::BTreeMap<String, String>> {
    let present = sensor_workbench::model::DatasetColumns::new(revision)
        .schema
        .fields
        .into_iter()
        .map(|field| field.name)
        .collect::<std::collections::BTreeSet<_>>();
    let columns: Vec<String> = columns
        .iter()
        .filter(|column| present.contains(*column))
        .cloned()
        .collect();
    let mut names = std::collections::BTreeMap::new();
    if columns.is_empty() {
        return Ok(names);
    }
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(TableEdit::Columns {
        fields: Some(columns.clone()),
    })?;
    let settings = history.settings()?;
    let index = ViewIndex::new(workspace, revision, &settings)?;
    let rows = index.read(workspace, revision, 0..index.row_count())?;
    for row in rows {
        for (column, value) in columns.iter().zip(row) {
            if let Value::Text(name) = value {
                if file_name(&name).is_some() {
                    names.entry(name).or_insert_with(|| column.clone());
                }
            }
        }
    }
    Ok(names)
}

/// Keep in the dataset's file every one of `names` (file names, each with a
/// column that names it) that it doesn't keep yet, getting each with
/// `fetch`. Returns how many it added, and the names it couldn't get with
/// why. `progress` counts the files done.
pub fn keep_in_dataset(
    fetch: &Fetch<'_>,
    dataset: &Path,
    names: &std::collections::BTreeMap<String, String>,
    cancellation: &ScanCancellation,
    progress: &AtomicU64,
) -> Result<(usize, Vec<(String, String)>)> {
    let kept = sensor_workbench::project::files(dataset, crate::dataset::APP)?;
    let mut missing = Vec::new();
    let files = names
        .iter()
        .filter(|(name, _)| !kept.contains_key(*name))
        .filter_map(|(name, column)| {
            if cancellation.requested() {
                return Some(Err(anyhow::Error::new(crate::central::Stopped)));
            }
            progress.fetch_add(1, Ordering::Relaxed);
            let read = fetch
                .file(column, name, cancellation)
                .and_then(|path| Ok(std::fs::read(path)?));
            match read {
                Ok(bytes) => Some(Ok((name.clone(), bytes))),
                Err(error) if error.is::<crate::central::Stopped>() => Some(Err(error)),
                Err(error) => {
                    missing.push((name.clone(), format!("{error:#}")));
                    None
                }
            }
        });
    let added = sensor_workbench::project::write_files(dataset, crate::dataset::APP, files)?;
    Ok((added, missing))
}

/// Copy every one of `names` into `folder`, getting each with `fetch`.
/// Returns how many, and the names it couldn't get with why.
pub fn copy_to_folder(
    fetch: &Fetch<'_>,
    folder: &Path,
    names: &std::collections::BTreeMap<String, String>,
    cancellation: &ScanCancellation,
    progress: &AtomicU64,
) -> Result<(usize, Vec<(String, String)>)> {
    std::fs::create_dir_all(folder)
        .with_context(|| format!("Could not make {}", folder.display()))?;
    let (mut copied, mut missing) = (0, Vec::new());
    for (name, column) in names {
        anyhow::ensure!(!cancellation.requested(), crate::central::Stopped);
        progress.fetch_add(1, Ordering::Relaxed);
        match fetch.file(column, name, cancellation) {
            Ok(path) => {
                std::fs::copy(&path, folder.join(name))
                    .with_context(|| format!("Could not copy {name}"))?;
                copied += 1;
            }
            Err(error) if error.is::<crate::central::Stopped>() => return Err(error),
            Err(error) => missing.push((name.clone(), format!("{error:#}"))),
        }
    }
    Ok((copied, missing))
}

/// A file of an export ZIP's media, by its name, if the ZIP has it.
pub fn from_zip(zip: &Path, name: &str) -> Result<Option<Vec<u8>>> {
    let name = file_name(name).with_context(|| format!("{name:?} is not a file name"))?;
    let file =
        std::fs::File::open(zip).with_context(|| format!("Could not open {}", zip.display()))?;
    let mut archive = zip::ZipArchive::new(file).context("The export is not a ZIP file")?;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        if media_entry(&entry.name()?).as_deref() == Some(name) {
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes)?;
            return Ok(Some(bytes));
        }
    }
    Ok(None)
}

/// The submission whose row has `name` in `column`, by its ID.
pub fn submission_of(
    workspace: &Path,
    revision: &Revision,
    column: &str,
    name: &str,
) -> Result<Option<String>> {
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(TableEdit::AddFilter {
        filter: OwnedFilter {
            field: column.into(),
            condition: Condition::Eq(Value::Text(name.into())),
        },
    })?;
    history.push(TableEdit::Columns {
        fields: Some(vec![INSTANCE_ID.into()]),
    })?;
    let settings = history.settings()?;
    let index = ViewIndex::new(workspace, revision, &settings)?;
    if index.row_count() == 0 {
        return Ok(None);
    }
    let rows = index.read(workspace, revision, 0..1)?;
    Ok(rows
        .into_iter()
        .next()
        .and_then(|row| row.into_iter().next())
        .and_then(|value| match value {
            Value::Text(id) if !id.is_empty() => Some(id),
            _ => None,
        }))
}

/// A ZIP entry's file name, if it is one of the export's media files: under
/// a `media` folder, flat or in folders of their own.
fn media_entry(entry: &str) -> Option<String> {
    let entry = entry.replace('\\', "/");
    let mut parts = entry.split('/').filter(|part| !part.is_empty());
    let first = parts.next()?;
    let rest: Vec<&str> = std::iter::once(first).chain(parts).collect();
    let media = rest.iter().position(|part| *part == "media")?;
    let name = *rest.last()?;
    (rest.len() > media + 1)
        .then(|| file_name(name).map(str::to_owned))
        .flatten()
}

/// `name` if it is a plain file name, with no folders in it.
pub fn file_name(name: &str) -> Option<&str> {
    let name = name.trim();
    (!name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', '\0'])
        && !name.starts_with('.'))
    .then_some(name)
}

/// A name as a folder name: letters, digits and `-._` kept, others `_`.
pub(crate) fn safe_part(text: &str) -> String {
    let safe: String = text
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || "-._".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    match safe.trim_matches('.') {
        "" => "_".into(),
        safe => safe.to_owned(),
    }
}

/// Write `bytes` to `path` whole: to a file beside it, then in its place.
pub(crate) fn write_whole(path: &Path, bytes: &[u8]) -> Result<()> {
    let folder = path.parent().context("No folder to keep the file in")?;
    std::fs::create_dir_all(folder)
        .with_context(|| format!("Could not make {}", folder.display()))?;
    let mut temporary = tempfile::NamedTempFile::new_in(folder)?;
    std::io::Write::write_all(&mut temporary, bytes)?;
    temporary
        .persist(path)
        .with_context(|| format!("Could not keep {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_names_are_files() {
        for name in ["1717000000001.jpg", "photo 2.png", "voice-note.m4a"] {
            assert_eq!(file_name(name), Some(name));
        }
        for name in ["", "..", "../x.jpg", "a/b.jpg", "a\\b.jpg", ".hidden"] {
            assert_eq!(file_name(name), None, "{name}");
        }
    }

    #[test]
    fn media_entries_are_under_a_media_folder() {
        assert_eq!(media_entry("media/1.jpg").as_deref(), Some("1.jpg"));
        assert_eq!(
            media_entry("site_photos/media/uuid_1/2.png").as_deref(),
            Some("2.png")
        );
        assert_eq!(media_entry("site_photos.csv"), None);
        assert_eq!(media_entry("media/"), None);
        assert_eq!(media_entry("media/../x.jpg").as_deref(), Some("x.jpg"));
    }
}
