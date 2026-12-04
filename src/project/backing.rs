//! Storage for an open portable dataset. Its workspace remains writable for
//! new shards, while existing shards are read from the archive on demand.
use super::*;
use polars::io::mmap::MmapBytesReader;
use std::{
    collections::{BTreeMap, VecDeque},
    io::{Cursor, Seek},
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, OnceLock, Weak},
};
use tempfile::TempDir;

const MEMORY_FILE_LIMIT: usize = 8 * 1024 * 1024;
/// Shards kept in memory once read. A scan reads every shard in order, so a
/// cache smaller than the dataset keeps none of them for the next scan.
const MEMORY_CACHE_LIMIT: usize = 256 * 1024 * 1024;
const MAX_CACHED_FILES: usize = 4096;
/// Further read-only connections, so shards can be read and verified on
/// several cores at once.
const MAX_READERS: usize = 8;

type Stores = Mutex<BTreeMap<PathBuf, Weak<Backing>>>;
fn stores() -> &'static Stores {
    static STORES: OnceLock<Stores> = OnceLock::new();
    STORES.get_or_init(Mutex::default)
}

pub struct ProjectWorkspace {
    _directory: TempDir,
    path: PathBuf,
    backing: Option<Arc<Backing>>,
}

impl std::fmt::Debug for ProjectWorkspace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectWorkspace")
            .field("path", &self.path)
            .finish()
    }
}

impl ProjectWorkspace {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn local(directory: TempDir) -> Result<Self> {
        let path = directory.path().canonicalize()?;
        Ok(Self {
            _directory: directory,
            path,
            backing: None,
        })
    }

    pub(super) fn portable(
        directory: TempDir,
        path: PathBuf,
        db: Connection,
        fingerprint: blake3::Hash,
    ) -> Result<Self> {
        let mut workspace = Self::local(directory)?;
        let readers = (1..rayon::current_num_threads().min(MAX_READERS))
            .filter_map(|_| reader(&path, fingerprint))
            .collect();
        let backing = Arc::new(Backing {
            path,
            readers: Mutex::new(readers),
            state: Mutex::new(State {
                db,
                fingerprint,
                files: VecDeque::new(),
                bytes: 0,
            }),
        });
        stores()
            .lock()
            .map_err(|_| anyhow::anyhow!("Dataset storage registry is unavailable"))?
            .insert(workspace.path.clone(), Arc::downgrade(&backing));
        workspace.backing = Some(backing);
        Ok(workspace)
    }
}

impl Drop for ProjectWorkspace {
    fn drop(&mut self) {
        if self.backing.is_some() {
            if let Ok(mut stores) = stores().lock() {
                stores.remove(&self.path);
            }
        }
    }
}

// Let Polars create owned buffers instead of borrowing memory from a cursor
// that may be dropped or evicted before a decoded result.
struct EmbeddedBytes(Cursor<Arc<[u8]>>);

impl Read for EmbeddedBytes {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buffer)
    }
}

impl Seek for EmbeddedBytes {
    fn seek(&mut self, position: std::io::SeekFrom) -> std::io::Result<u64> {
        self.0.seek(position)
    }
}

impl MmapBytesReader for EmbeddedBytes {}

pub(super) struct Backing {
    pub path: PathBuf,
    /// Idle extra connections. They are opened with the dataset, so they
    /// read the same file even if it is later replaced by a save.
    readers: Mutex<Vec<Connection>>,
    state: Mutex<State>,
}

/// Another read-only connection to the dataset, if it still holds the
/// payload that was opened.
fn reader(path: &Path, opened: blake3::Hash) -> Option<Connection> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    db.pragma_update(None, "trusted_schema", false).ok()?;
    (fingerprint(&stored_payload(&db).ok()?) == opened).then_some(db)
}

/// A shard read from the archive: in memory, or spilled to a file.
enum Fetched {
    Memory(Arc<[u8]>),
    Spilled(File),
}

/// Read and verify a shard. Oversized shards spill individually to an
/// anonymous temporary file.
fn fetch(db: &Connection, workspace: &Path, name: &str) -> Result<Fetched> {
    let (id, bytes, hash) = shard_header(db, name)?;
    if bytes > MEMORY_FILE_LIMIT {
        let mut file = tempfile::tempfile_in(workspace)?;
        copy_embedded(db, name, id, bytes, &hash, &mut file)?;
        file.rewind()?;
        return Ok(Fetched::Spilled(file));
    }
    let mut data = Vec::with_capacity(bytes);
    copy_embedded(db, name, id, bytes, &hash, &mut data)?;
    Ok(Fetched::Memory(data.into()))
}

struct State {
    db: Connection,
    fingerprint: blake3::Hash,
    files: VecDeque<(String, Arc<[u8]>)>,
    bytes: usize,
}

impl Backing {
    fn lock(&self) -> Result<MutexGuard<'_, State>> {
        self.state
            .lock()
            .map_err(|_| anyhow::anyhow!("Dataset storage is unavailable"))
    }

    pub(super) fn fingerprint(&self) -> Result<blake3::Hash> {
        Ok(self.lock()?.fingerprint)
    }

    pub(super) fn mark_saved(&self, fingerprint: blake3::Hash) -> Result<()> {
        self.lock()?.fingerprint = fingerprint;
        Ok(())
    }

    fn cached(state: &mut State, name: &str) -> Option<Arc<[u8]>> {
        let index = state.files.iter().position(|(key, _)| key == name)?;
        let entry = state.files.remove(index)?;
        let bytes = Arc::clone(&entry.1);
        state.files.push_back(entry);
        Some(bytes)
    }

    fn open_shard(&self, workspace: &Path, name: &str) -> Result<Box<dyn MmapBytesReader>> {
        if let Some(bytes) = Self::cached(&mut *self.lock()?, name) {
            return Ok(Box::new(EmbeddedBytes(Cursor::new(bytes))));
        }
        // Read with an idle extra connection, without holding the cache, so
        // other shards can be read meanwhile; else with the main connection.
        let idle = self
            .readers
            .lock()
            .map_err(|_| anyhow::anyhow!("Dataset storage is unavailable"))?
            .pop();
        let fetched = if let Some(db) = idle {
            let fetched = fetch(&db, workspace, name);
            if let Ok(mut readers) = self.readers.lock() {
                readers.push(db);
            }
            fetched?
        } else {
            fetch(&self.lock()?.db, workspace, name)?
        };
        let data = match fetched {
            Fetched::Memory(data) => data,
            Fetched::Spilled(file) => return Ok(Box::new(file)),
        };
        let bytes = data.len();
        let mut state = self.lock()?;
        if let Some(bytes) = Self::cached(&mut state, name) {
            // Another thread read it meanwhile.
            return Ok(Box::new(EmbeddedBytes(Cursor::new(bytes))));
        }
        while state.bytes + bytes > MEMORY_CACHE_LIMIT || state.files.len() >= MAX_CACHED_FILES {
            let (_, evicted) = state
                .files
                .pop_front()
                .context("Invalid embedded shard cache size")?;
            state.bytes -= evicted.len();
        }
        state.bytes += bytes;
        state.files.push_back((name.to_owned(), Arc::clone(&data)));
        Ok(Box::new(EmbeddedBytes(Cursor::new(data))))
    }

    pub(super) fn verify(&self, names: BTreeSet<&str>) -> Result<()> {
        let state = self.lock()?;
        for name in names {
            let (id, bytes, hash) = shard_header(&state.db, name)?;
            copy_embedded(&state.db, name, id, bytes, &hash, &mut std::io::sink())?;
        }
        Ok(())
    }
}

/// A read-only connection to the dataset file at `path`.
fn connect(path: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("Could not open dataset {}", path.display()))?;
    db.pragma_update(None, "trusted_schema", false)?;
    Ok(db)
}

/// Replace the dataset file at `path` with `replace`, closing every open
/// dataset's connections to it first and opening them again on the file
/// then there. Windows can't replace a file that is open; elsewhere the
/// connections would go on reading the file that was replaced.
pub(super) fn replacing(path: &Path, replace: impl FnOnce() -> Result<()>) -> Result<()> {
    let Ok(path) = path.canonicalize() else {
        return replace();
    };
    let backings: Vec<Arc<Backing>> = stores()
        .lock()
        .map_err(|_| anyhow::anyhow!("Dataset storage registry is unavailable"))?
        .values()
        .filter_map(Weak::upgrade)
        .filter(|backing| backing.path == path)
        .collect();
    let mut held = Vec::new();
    for backing in &backings {
        let mut readers = backing
            .readers
            .lock()
            .map_err(|_| anyhow::anyhow!("Dataset storage is unavailable"))?;
        let count = readers.len();
        readers.clear();
        let mut state = backing.lock()?;
        // Shards already read stay in memory; the rest wait for the lock.
        state.db = Connection::open_in_memory()?;
        held.push((readers, state, count));
    }
    let replaced = replace();
    for (mut readers, mut state, count) in held {
        state.db = connect(&path)?;
        readers.extend((0..count).filter_map(|_| connect(&path).ok()));
    }
    replaced
}

pub(super) fn get(workspace: &Path) -> Result<Option<Arc<Backing>>> {
    let registry = stores()
        .lock()
        .map_err(|_| anyhow::anyhow!("Dataset storage registry is unavailable"))?;
    Ok(registry.get(workspace).and_then(Weak::upgrade))
}

/// The stored size of the shards `names`, in bytes: their files in the
/// workspace, else as embedded in the dataset file it was opened from.
pub(crate) fn shard_sizes<'a>(
    workspace: &Path,
    names: impl IntoIterator<Item = &'a str>,
) -> Result<u64> {
    let backing = get(workspace)?;
    let mut total = 0;
    for name in names {
        total += match std::fs::metadata(workspace.join("parquet").join(name)) {
            Ok(metadata) => metadata.len(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let backing = backing
                    .as_ref()
                    .with_context(|| format!("Missing imported data file {name}"))?;
                let (_, bytes, _) = shard_header(&backing.lock()?.db, name)?;
                bytes as u64
            }
            Err(e) => return Err(e.into()),
        };
    }
    Ok(total)
}

pub(crate) fn open_shard(workspace: &Path, name: &str) -> Result<Box<dyn MmapBytesReader>> {
    crate::records::check_cancelled()?;
    let path = workspace.join("parquet").join(name);
    match File::open(&path) {
        Ok(file) => Ok(Box::new(file)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(backing) = get(workspace)? {
                backing.open_shard(workspace, name)
            } else {
                Err(e).with_context(|| {
                    format!("Could not open imported data file {}", path.display())
                })
            }
        }
        Err(e) => {
            Err(e).with_context(|| format!("Could not open imported data file {}", path.display()))
        }
    }
}

pub(super) fn shard_header(db: &Connection, name: &str) -> Result<(i64, usize, String)> {
    let (id, bytes, hash): (i64, i64, String) = db
        .query_row(
            "SELECT id, bytes, hash FROM shards WHERE filename = ?1",
            [name],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .with_context(|| format!("Missing imported data file {name}"))?;
    ensure!(bytes > 0, "Invalid data size for {name}");
    Ok((
        id,
        usize::try_from(bytes).context("Parquet shard exceeds addressable size")?,
        hash,
    ))
}

fn copy_embedded(
    db: &Connection,
    name: &str,
    id: i64,
    bytes: usize,
    hash: &str,
    writer: &mut impl Write,
) -> Result<()> {
    let mut query =
        db.prepare_cached("SELECT part, data FROM chunks WHERE shard = ?1 ORDER BY part")?;
    let mut chunks = query.query([id])?;
    let mut remaining = bytes;
    let mut digest = blake3::Hasher::new();
    let mut expected = 0i64;
    while let Some(row) = chunks.next()? {
        crate::records::check_cancelled()?;
        let part: i64 = row.get(0)?;
        let data = row.get_ref(1)?.as_blob()?;
        ensure!(
            part == expected
                && !data.is_empty()
                && data.len() <= CHUNK_SIZE
                && data.len() <= remaining,
            "Invalid data chunk for {name}"
        );
        writer.write_all(data)?;
        digest.update(data);
        remaining -= data.len();
        expected += 1;
    }
    ensure!(
        remaining == 0 && digest.finalize().to_hex().as_str() == hash,
        "Imported data file {name} is incomplete or damaged"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A dataset's file replaced while it is open, as saving does: its
    /// connections are opened again on the new file, and shards still read.
    #[test]
    fn a_replaced_dataset_file_is_read_again_by_the_open_dataset() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (document, revision) = crate::demo::open(&temp.path().join("demo"))?;
        let opened = temp.path().join("opened.swb");
        let replacement = temp.path().join("replacement.swb");
        save(&opened, &document, &revision)?;
        let (mut edited, _, workspace) = open(&opened)?;
        let backing = get(workspace.path())?.expect("a portable dataset");
        let shards = shard_names(&revision)?;
        edited.add_saved_table(
            "Replacement",
            crate::table_view::TableHistory::new(crate::table_view::TableLayout::Full),
        )?;
        // Saved elsewhere, so this dataset's file stays as it was opened.
        let mut copy = edited.clone();
        copy.workspace = workspace.path().to_owned();
        save(&replacement, &copy, &revision)?;
        let before = stored_payload(&backing.lock()?.db)?;
        replacing(&opened, || Ok(fs::rename(&replacement, &opened)?))?;
        let after = stored_payload(&backing.lock()?.db)?;
        assert_ne!(before, after);
        assert!(after.0.contains("Replacement"));
        for name in shards {
            let mut bytes = Vec::new();
            open_shard(workspace.path(), name)?.read_to_end(&mut bytes)?;
            assert!(!bytes.is_empty());
        }
        Ok(())
    }
}
