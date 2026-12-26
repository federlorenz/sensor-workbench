//! Portable datasets containing one scanned revision and its document state.

use crate::model::{Document, Revision};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OpenFlags};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{Read, Write},
    path::Path,
};

pub const EXTENSION: &str = "swb";
const APPLICATION_ID: u32 = u32::from_be_bytes(*b"SWBP");
/// The format of datasets whose every reading has a time; older versions of
/// the app read these.
const FORMAT_VERSION: u32 = 1;
/// The format of datasets with rows that have no time, such as a table
/// imported without a timestamp column ([`crate::model::Shard::min`] is
/// `None`). Versions before it refuse these files instead of misreading them.
pub const UNTIMED_FORMAT_VERSION: u32 = 2;

/// The oldest format that holds `revision`: datasets without untimed rows
/// stay readable by older versions of the app.
fn format_version(revision: &Revision) -> u32 {
    if revision
        .sources
        .iter()
        .flat_map(|source| &source.shards)
        .any(|shard| shard.min.is_none())
    {
        UNTIMED_FORMAT_VERSION
    } else {
        FORMAT_VERSION
    }
}
const CHUNK_SIZE: usize = 1024 * 1024;
mod backing;
pub use backing::ProjectWorkspace;
pub(crate) use backing::{open_shard, shard_sizes};

pub fn is_project_path(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(EXTENSION))
}

fn shard_names(revision: &Revision) -> Result<BTreeSet<&str>> {
    ensure!(
        !revision.sources.is_empty() || revision.columns.is_some(),
        "The dataset has no imported sources"
    );
    let mut names = BTreeSet::new();
    for shard in revision.sources.iter().flat_map(|source| &source.shards) {
        let name = &shard.file;
        ensure!(
            name.ends_with(".parquet")
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b".-_".contains(&byte)),
            "Invalid Parquet filename in dataset"
        );
        names.insert(name.as_str());
    }
    ensure!(
        !names.is_empty() || revision.columns.is_some(),
        "The dataset has no imported data files"
    );
    Ok(names)
}

fn payload(document: &Document, revision: &Revision) -> Result<(String, String)> {
    let mut portable = document.dataset_snapshot();
    portable.workspace.clear();
    let mut snapshot = revision.clone();
    if let Some(settings) = &mut snapshot.scan_settings {
        settings.root.clear();
    }
    Ok((
        serde_json::to_string(&portable)?,
        serde_json::to_string(&snapshot)?,
    ))
}

/// What a save of this dataset keeps, to tell whether it has changes a save
/// would keep: the document and the revision as saved, without the tab that
/// happened to be selected.
pub fn saved_form(document: &Document, revision: &Revision) -> Result<serde_json::Value> {
    let (document, revision) = payload(document, revision)?;
    let mut document: serde_json::Value = serde_json::from_str(&document)?;
    if let Some(document) = document.as_object_mut() {
        document.remove("active_view");
    }
    Ok(serde_json::json!([
        document,
        serde_json::from_str::<serde_json::Value>(&revision)?
    ]))
}

fn fingerprint(payload: &(String, String)) -> blake3::Hash {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&(payload.0.len() as u64).to_le_bytes());
    hasher.update(payload.0.as_bytes());
    hasher.update(payload.1.as_bytes());
    hasher.finalize()
}

fn stored_payload(db: &Connection) -> Result<(String, String)> {
    Ok(db.query_row(
        "SELECT document, revision FROM project WHERE id = 1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?)
}

/// A save back to the open archive can update metadata in one SQLite
/// transaction if it still references exactly the embedded Parquet data.
fn update_in_place(
    path: &Path,
    expected: blake3::Hash,
    payload: &(String, String),
    shards: &BTreeSet<&str>,
    workspace: &Path,
    version: u32,
) -> Result<bool> {
    let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.pragma_update(None, "trusted_schema", false)?;
    db.busy_timeout(std::time::Duration::from_secs(10))?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    ensure!(
        fingerprint(&stored_payload(&tx)?) == expected,
        "The dataset file changed since it was opened. Reopen it or save under a new name."
    );
    let embedded = {
        let mut statement = tx.prepare("SELECT filename FROM shards")?;
        let names = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<BTreeSet<_>>>()?;
        names
    };
    let embedded: BTreeSet<_> = embedded.iter().map(String::as_str).collect();
    if embedded != *shards
        || shards
            .iter()
            .any(|name| workspace.join("parquet").join(name).exists())
    {
        return Ok(false);
    }
    tx.execute(
        "UPDATE project SET document = ?1, revision = ?2 WHERE id = 1",
        params![payload.0, payload.1],
    )?;
    tx.pragma_update(None, "user_version", version)?;
    tx.commit()?;
    Ok(true)
}

/// The dataset file that `workspace` was opened from or last saved to;
/// none for a dataset not saved yet.
pub fn dataset_file(workspace: &Path) -> Option<std::path::PathBuf> {
    backing::get(workspace)
        .ok()
        .flatten()
        .map(|backing| backing.path.clone())
}

pub fn save(path: &Path, document: &Document, revision: &Revision) -> Result<()> {
    save_keeping_files(path, document, revision, None)
}

/// [`save`], keeping the app files ([`write_files`]) of `files_from`: the
/// file a new revision replaces, when its workspace isn't that file's. A
/// save keeps those of the file its workspace was opened from anyway.
pub fn save_keeping_files(
    path: &Path,
    document: &Document,
    revision: &Revision,
    files_from: Option<&Path>,
) -> Result<()> {
    ensure!(
        is_project_path(path),
        "Use a .swb filename to save a dataset"
    );
    ensure!(
        document.revision == revision.id,
        "The document refers to another dataset revision"
    );
    let shards = shard_names(revision)?;
    // Links are named from the dataset's folder, which this save may change.
    let mut relinked = document.clone();
    let from = dataset_file(&document.workspace);
    for link in relinked.links_mut() {
        for dataset in link.datasets_mut() {
            if let Some(moved) = crate::linked::moved(dataset, from.as_deref(), path) {
                *dataset = moved;
            }
        }
    }
    let payload = payload(&relinked, revision)?;
    let source = backing::get(&document.workspace)?
        .filter(|backing| path.canonicalize().is_ok_and(|path| path == backing.path));
    let expected = source
        .as_ref()
        .map(|source| source.fingerprint())
        .transpose()?;
    if let Some((source, expected)) = source.as_ref().zip(expected) {
        if update_in_place(
            path,
            expected,
            &payload,
            &shards,
            &document.workspace,
            format_version(revision),
        )? {
            source.mark_saved(fingerprint(&payload))?;
            return Ok(());
        }
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let staging = tempfile::NamedTempFile::new_in(parent)?;
    let mut db = Connection::open(staging.path())?;
    // The staging file is discarded on failure and is published only after sync.
    db.pragma_update(None, "journal_mode", "OFF")?;
    db.pragma_update(None, "application_id", APPLICATION_ID)?;
    db.pragma_update(None, "user_version", format_version(revision))?;
    let transaction = db.transaction()?;
    transaction.execute_batch(
        "CREATE TABLE project (id INTEGER PRIMARY KEY CHECK(id = 1), document TEXT NOT NULL, revision TEXT NOT NULL);
         CREATE TABLE shards (id INTEGER PRIMARY KEY, filename TEXT UNIQUE NOT NULL, bytes INTEGER NOT NULL, hash TEXT NOT NULL);
         CREATE TABLE chunks (shard INTEGER NOT NULL, part INTEGER NOT NULL, data BLOB NOT NULL, PRIMARY KEY (shard, part)) WITHOUT ROWID;"
    )?;
    transaction.execute(
        "INSERT INTO project VALUES (1, ?1, ?2)",
        params![payload.0, payload.1],
    )?;
    {
        let mut add_chunk = transaction.prepare("INSERT INTO chunks VALUES (?1, ?2, ?3)")?;
        let mut add_shard = transaction.prepare("INSERT INTO shards VALUES (?1, ?2, ?3, ?4)")?;
        let mut buffer = vec![0; CHUNK_SIZE];
        for (id, name) in (1_i64..).zip(shards) {
            let mut source = open_shard(&document.workspace, name)
                .with_context(|| format!("Could not read imported data file {name}"))?;
            let mut hash = blake3::Hasher::new();
            let mut total = 0_i64;
            for part in 0_i64.. {
                let count = source.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                let bytes = &buffer[..count];
                hash.update(bytes);
                add_chunk.execute(params![id, part, bytes])?;
                total += count as i64;
            }
            ensure!(total > 0, "Imported data file {name} is empty");
            add_shard.execute(params![id, name, total, hash.finalize().to_hex().as_str()])?;
        }
    }
    transaction.commit()?;
    // Apps' files come along from the file the dataset was opened from, or
    // the one it replaces.
    let opened_from = backing::get(&document.workspace)?.map(|backing| backing.path.clone());
    if let Some(from) = files_from.map(Path::to_path_buf).or(opened_from) {
        carry_files(&db, &from)?;
    }
    db.close().map_err(|(_, error)| error)?;
    staging.as_file().sync_all()?;
    if let Some(expected) = expected {
        let current = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        current.pragma_update(None, "trusted_schema", false)?;
        ensure!(
            fingerprint(&stored_payload(&current)?) == expected,
            "The dataset file changed while saving. Reopen it or save under a new name."
        );
    }
    // Windows can't replace a file that is open, as an open dataset's file is.
    if cfg!(windows) {
        backing::replacing(path, || Ok(staging.persist(path).map(drop)?))?;
    } else {
        staging.persist(path)?;
    }
    if let Some(source) = source {
        source.mark_saved(fingerprint(&payload))?;
    }
    Ok(())
}

/// The tables of apps' files in a dataset file.
const FILE_TABLES: &str = "CREATE TABLE IF NOT EXISTS app_files (app TEXT NOT NULL, name TEXT NOT NULL, bytes INTEGER NOT NULL, PRIMARY KEY (app, name)) WITHOUT ROWID;
     CREATE TABLE IF NOT EXISTS app_file_chunks (app TEXT NOT NULL, name TEXT NOT NULL, part INTEGER NOT NULL, data BLOB NOT NULL, PRIMARY KEY (app, name, part)) WITHOUT ROWID;";

/// Copy the apps' files of the dataset file `from`, if it has any, into
/// the file `db` is writing.
fn carry_files(db: &Connection, from: &Path) -> Result<()> {
    if !from.is_file() {
        return Ok(());
    }
    db.execute(
        "ATTACH DATABASE ?1 AS carried",
        params![from.to_string_lossy()],
    )?;
    let copied = (|| -> Result<()> {
        let has_files: bool = db.query_row(
            "SELECT count(*) = 2 FROM carried.sqlite_master WHERE type = 'table' AND name IN ('app_files', 'app_file_chunks')",
            [],
            |row| row.get(0),
        )?;
        if has_files {
            db.execute_batch(FILE_TABLES)?;
            db.execute_batch(
                "INSERT OR REPLACE INTO app_files SELECT app, name, bytes FROM carried.app_files;
                 INSERT OR REPLACE INTO app_file_chunks SELECT app, name, part, data FROM carried.app_file_chunks;",
            )?;
        }
        Ok(())
    })();
    db.execute("DETACH DATABASE carried", [])?;
    copied.with_context(|| format!("Could not keep the files kept in {}", from.display()))
}

/// A dataset file opened to read or write the files apps keep in it.
fn files_db(path: &Path, write: bool) -> Result<Connection> {
    let flags = if write {
        OpenFlags::SQLITE_OPEN_READ_WRITE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    let db = Connection::open_with_flags(path, flags)
        .with_context(|| format!("Could not open dataset {}", path.display()))?;
    db.pragma_update(None, "trusted_schema", false)?;
    db.busy_timeout(std::time::Duration::from_secs(10))?;
    let application: u32 = db.pragma_query_value(None, "application_id", |r| r.get(0))?;
    ensure!(
        application == APPLICATION_ID,
        "This file is not an SWBench dataset"
    );
    if write {
        db.execute_batch(FILE_TABLES)?;
    }
    Ok(db)
}

fn has_files(db: &Connection) -> Result<bool> {
    Ok(db.query_row(
        "SELECT count(*) > 0 FROM sqlite_master WHERE type = 'table' AND name = 'app_files'",
        [],
        |row| row.get(0),
    )?)
}

/// The files app `app` keeps in the dataset file at `path`, by name, with
/// their sizes in bytes.
pub fn files(path: &Path, app: &str) -> Result<std::collections::BTreeMap<String, u64>> {
    let db = files_db(path, false)?;
    if !has_files(&db)? {
        return Ok(Default::default());
    }
    let mut statement = db.prepare("SELECT name, bytes FROM app_files WHERE app = ?1")?;
    let files = statement
        .query_map(params![app], |row| {
            Ok((row.get(0)?, row.get::<_, i64>(1)? as u64))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(files)
}

/// A file app `app` keeps in the dataset file at `path`, if it has it.
pub fn read_file(path: &Path, app: &str, name: &str) -> Result<Option<Vec<u8>>> {
    let db = files_db(path, false)?;
    if !has_files(&db)? {
        return Ok(None);
    }
    let bytes: Option<i64> = db
        .query_row(
            "SELECT bytes FROM app_files WHERE app = ?1 AND name = ?2",
            params![app, name],
            |row| row.get(0),
        )
        .map(Some)
        .or_else(|error| match error {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            error => Err(error),
        })?;
    let Some(bytes) = bytes else {
        return Ok(None);
    };
    let mut data = Vec::with_capacity(bytes as usize);
    let mut statement =
        db.prepare("SELECT data FROM app_file_chunks WHERE app = ?1 AND name = ?2 ORDER BY part")?;
    let mut rows = statement.query(params![app, name])?;
    while let Some(row) = rows.next()? {
        data.extend_from_slice(row.get_ref(0)?.as_blob()?);
    }
    ensure!(
        data.len() as i64 == bytes,
        "The file {name} kept in the dataset is incomplete"
    );
    Ok(Some(data))
}

/// Keep files in the dataset file at `path`, for app `app`, replacing any
/// of the same name: such as an app's media, so the dataset holds them
/// when sent. They are written one at a time, each whole or not at all,
/// and kept through the dataset's later saves. Returns how many.
pub fn write_files(
    path: &Path,
    app: &str,
    files: impl IntoIterator<Item = Result<(String, Vec<u8>)>>,
) -> Result<usize> {
    let mut db = files_db(path, true)?;
    let mut written = 0;
    for file in files {
        let (name, bytes) = file?;
        let transaction = db.transaction()?;
        transaction.execute(
            "DELETE FROM app_file_chunks WHERE app = ?1 AND name = ?2",
            params![app, name],
        )?;
        {
            let mut add =
                transaction.prepare("INSERT INTO app_file_chunks VALUES (?1, ?2, ?3, ?4)")?;
            for (part, chunk) in (0_i64..).zip(bytes.chunks(CHUNK_SIZE)) {
                add.execute(params![app, name, part, chunk])?;
            }
        }
        transaction.execute(
            "INSERT OR REPLACE INTO app_files VALUES (?1, ?2, ?3)",
            params![app, name, bytes.len() as i64],
        )?;
        transaction.commit()?;
        written += 1;
    }
    Ok(written)
}

/// Remove the files app `app` keeps in the dataset file at `path`, and
/// give their room back.
pub fn remove_files(path: &Path, app: &str) -> Result<()> {
    let db = files_db(path, true)?;
    db.execute("DELETE FROM app_file_chunks WHERE app = ?1", params![app])?;
    db.execute("DELETE FROM app_files WHERE app = ?1", params![app])?;
    db.execute_batch("VACUUM")?;
    Ok(())
}

/// Opens the catalog and keeps the archive available for on-demand shard reads.
pub fn open(path: &Path) -> Result<(Document, Revision, ProjectWorkspace)> {
    let path = path.canonicalize().context("Could not locate dataset")?;
    let (db, payload, mut document, revision) = read(&path)?;
    for name in shard_names(&revision)? {
        backing::shard_header(&db, name)?;
    }
    let directory = tempfile::Builder::new()
        .prefix("sensor-workbench-")
        .tempdir()?;
    fs::create_dir(directory.path().join("parquet"))?;
    let workspace = ProjectWorkspace::portable(directory, path, db, fingerprint(&payload))?;
    document.workspace = workspace.path().to_owned();
    crate::model::temporary_catalog(&document.workspace)?.execute(
        "INSERT INTO revisions (id, payload) VALUES (?1, ?2)",
        params![revision.id, serde_json::to_string(&revision)?],
    )?;
    Ok((document, revision, workspace))
}

/// What the dataset file at `path` says of its views and sources, without
/// opening its data.
pub(crate) fn contents(path: &Path) -> Result<(Document, Revision)> {
    let (_db, _payload, document, revision) = read(path)?;
    Ok((document, revision))
}

fn read(path: &Path) -> Result<(Connection, (String, String), Document, Revision)> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("Could not open dataset {}", path.display()))?;
    db.pragma_update(None, "trusted_schema", false)?;
    let application: u32 = db.pragma_query_value(None, "application_id", |r| r.get(0))?;
    let version: u32 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
    ensure!(
        application == APPLICATION_ID,
        "This file is not an SWBench dataset"
    );
    ensure!(
        (FORMAT_VERSION..=UNTIMED_FORMAT_VERSION).contains(&version),
        "This dataset was saved by a newer version of SWBench (dataset format \
         {version}); this version reads formats up to {UNTIMED_FORMAT_VERSION}. Update the app \
         to open it."
    );
    let payload = stored_payload(&db)?;
    let mut document: Document = serde_json::from_str(&payload.0)?;
    let revision: Revision = serde_json::from_str(&payload.1)?;
    document.validate()?;
    document.restore_saved_tables();
    ensure!(
        document.revision == revision.id
            && revision.id.len() == 64
            && revision.id.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "Invalid dataset revision"
    );
    Ok((db, payload, document, revision))
}

pub fn open_document(path: &Path) -> Result<(Document, Revision, Option<ProjectWorkspace>)> {
    if is_project_path(path) {
        let (document, revision, workspace) = open(path)?;
        return Ok((document, revision, Some(workspace)));
    }
    let document = Document::open(path)?;
    let revision = crate::model::load_revision(&document.workspace, &document.revision)?;
    Ok((document, revision, None))
}

/// Check all embedded Parquet payloads and hashes without extracting them.
pub fn verify(path: &Path) -> Result<()> {
    let (doc, revision, _workspace) = open(path)?;
    backing::get(&doc.workspace)?
        .context("Missing archive storage")?
        .verify(shard_names(&revision)?)
}
