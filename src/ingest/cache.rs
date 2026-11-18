use super::*;
use crate::length::SourceTiming;

pub(super) struct Fingerprint {
    pub hash: String,
    stamp: Option<String>,
}

fn stamp(path: &Path) -> Result<Option<String>> {
    let metadata = fs::metadata(path)?;
    let Ok(modified) = metadata.modified() else {
        return Ok(None);
    };
    let Ok(modified) = modified.duration_since(std::time::UNIX_EPOCH) else {
        return Ok(None);
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // ctime also catches normal replacements or edits that preserve mtime.
        Ok(Some(format!(
            "{}:{}:{}:{}:{}:{}:{}",
            metadata.len(),
            modified.as_secs(),
            modified.subsec_nanos(),
            metadata.dev(),
            metadata.ino(),
            metadata.ctime(),
            metadata.ctime_nsec()
        )))
    }
    #[cfg(not(unix))]
    {
        Ok(Some(format!(
            "{}:{}:{}",
            metadata.len(),
            modified.as_secs(),
            modified.subsec_nanos()
        )))
    }
}

impl Fingerprint {
    pub(super) fn read(
        db: &rusqlite::Connection,
        path: &Path,
        verify: bool,
        cancellation: &ScanCancellation,
    ) -> Result<Self> {
        cancellation.check()?;
        let stamp = stamp(path)?;
        let key = path.as_os_str().as_encoded_bytes();
        if let Some(stamp) = &stamp {
            if !verify {
                let cached = db
                    .query_row(
                        "SELECT digest FROM scan_fingerprints WHERE path = ?1 AND stamp = ?2",
                        params![key, stamp],
                        |row| row.get(0),
                    )
                    .optional()?;
                if let Some(hash) = cached {
                    return Ok(Self {
                        hash,
                        stamp: Some(stamp.clone()),
                    });
                }
            }
        }
        let fingerprint = Self {
            hash: file_hash(path, cancellation)?,
            stamp,
        };
        fingerprint.check_unchanged(path)?;
        if let Some(stamp) = &fingerprint.stamp {
            db.execute(
                "INSERT INTO scan_fingerprints (path, stamp, digest) VALUES (?1, ?2, ?3)
                 ON CONFLICT(path) DO UPDATE SET stamp = excluded.stamp, digest = excluded.digest
                 WHERE stamp != excluded.stamp OR digest != excluded.digest",
                params![key, stamp, fingerprint.hash],
            )?;
        }
        Ok(fingerprint)
    }

    pub(super) fn check_imported(
        &self,
        path: &Path,
        cancellation: &ScanCancellation,
    ) -> Result<()> {
        // Unix stamps include change time and file identity. On other systems
        // keep the post-import content check when the stamp cannot detect a
        // write that preserves the modification time and length.
        if cfg!(unix) && self.stamp.is_some() {
            return self.check_unchanged(path);
        }
        ensure!(
            file_hash(path, cancellation)? == self.hash,
            "Source changed during import. Rescan when it is stable."
        );
        Ok(())
    }

    pub(super) fn check_unchanged(&self, path: &Path) -> Result<()> {
        if let Some(expected) = &self.stamp {
            ensure!(
                stamp(path)?.as_ref() == Some(expected),
                "Source changed during import. Rescan when it is stable."
            );
        }
        Ok(())
    }
}

pub(super) fn source_timing(
    db: &rusqlite::Connection,
    workspace: &Path,
    source: &Source,
    median_gap: bool,
    cancellation: &ScanCancellation,
) -> Result<SourceTiming> {
    cancellation.check()?;
    // Use shard identities after concatenation. Adding or replacing a member
    // of a logical source invalidates timing even when the folder name is unchanged.
    let key = digest(&(
        "source_timing_v1",
        source
            .shards
            .iter()
            .map(|shard| shard.file.as_str())
            .collect::<Vec<_>>(),
        source.schema.sampling_seconds,
        median_gap,
    ))?;
    if let Some(timing) = db
        .query_row(
            "SELECT length_ms, median_gap_ms FROM scan_timings WHERE id = ?1",
            [&key],
            |row| {
                Ok(SourceTiming {
                    length_ms: row.get(0)?,
                    median_gap_ms: row.get(1)?,
                })
            },
        )
        .optional()?
    {
        return Ok(timing);
    }
    let timing = crate::length::source_timing(workspace, source, median_gap, cancellation)?;
    cancellation.check()?;
    db.execute(
        "INSERT OR IGNORE INTO scan_timings (id, length_ms, median_gap_ms) VALUES (?1, ?2, ?3)",
        params![key, timing.length_ms, timing.median_gap_ms],
    )?;
    Ok(timing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_rehashes_a_cached_file_and_changes_invalidate_its_digest() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("monitor.csv");
        fs::write(&path, b"previous")?;
        let db = catalog(temp.path())?;
        let cancellation = ScanCancellation::default();
        let expected = Fingerprint::read(&db, &path, false, &cancellation)?.hash;
        db.execute("UPDATE scan_fingerprints SET digest = 'stale'", [])?;
        assert_eq!(
            Fingerprint::read(&db, &path, false, &cancellation)?.hash,
            "stale"
        );
        assert_eq!(
            Fingerprint::read(&db, &path, true, &cancellation)?.hash,
            expected
        );
        fs::write(&path, b"new content")?;
        assert_ne!(
            Fingerprint::read(&db, &path, false, &cancellation)?.hash,
            expected
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn stamp_detects_a_same_size_edit_with_preserved_mtime() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("monitor.csv");
        fs::write(&path, b"10")?;
        let before = stamp(&path)?;
        let modification = fs::metadata(&path)?.modified()?;
        let db = catalog(temp.path())?;
        let cancellation = ScanCancellation::default();
        let previous = Fingerprint::read(&db, &path, false, &cancellation)?;
        std::thread::sleep(std::time::Duration::from_millis(2));
        fs::write(&path, b"20")?;
        File::options()
            .write(true)
            .open(&path)?
            .set_modified(modification)?;
        assert_ne!(stamp(&path)?, before);
        assert!(previous.check_imported(&path, &cancellation).is_err());
        assert_ne!(
            Fingerprint::read(&db, &path, false, &cancellation)?.hash,
            previous.hash
        );
        Ok(())
    }

    #[test]
    fn unchanged_shard_set_reuses_timing_without_decoding_timestamps() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("cache");
        let revision = scan(
            Path::new("demo/logs"),
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let source = &revision.sources[0];
        let db = catalog(&workspace)?;
        let cancellation = ScanCancellation::default();
        for shard in &source.shards {
            fs::remove_file(workspace.join("parquet").join(&shard.file))?;
        }
        let cached = source_timing(&db, &workspace, source, false, &cancellation)?;
        assert_eq!(cached.length_ms, source.length_ms);
        assert_eq!(cached.median_gap_ms, source.median_gap_ms);
        assert!(source_timing(&db, &workspace, source, true, &cancellation).is_err());
        Ok(())
    }
}
