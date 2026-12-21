use super::*;
use polars::{
    io::parquet::read::{FileMetadata, ParallelStrategy},
    prelude::{ParquetReader, SerReader},
};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex},
};

// Per sorted view. Cache decoded columns, with a separate small footer cache.
const MAX_BYTES: usize = 128 * 1024 * 1024;
const MAX_GROUPS: usize = 512;
const MAX_LAYOUTS: usize = 512;

#[derive(Default)]
pub(super) struct PageCache {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    layouts: VecDeque<(PathBuf, Arc<ShardLayout>)>,
    frames: VecDeque<ProjectedGroup>,
    bytes: usize,
}

struct ShardLayout {
    metadata: Arc<FileMetadata>,
    boundaries: Vec<usize>,
}

struct ProjectedGroup {
    path: PathBuf,
    group: usize,
    columns: Vec<String>,
    frame: DataFrame,
    bytes: usize,
}

fn parquet_reader(
    path: &Path,
) -> Result<ParquetReader<Box<dyn polars::io::mmap::MmapBytesReader>>> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .context("Invalid Parquet filename")?;
    let workspace = path
        .parent()
        .and_then(Path::parent)
        .context("Missing Parquet workspace")?;
    Ok(ParquetReader::new(crate::project::open_shard(
        workspace, name,
    )?))
}

impl PageCache {
    /// The decoded columns kept, in bytes.
    pub(super) fn bytes(&self) -> usize {
        self.state.lock().map_or(0, |state| state.bytes)
    }

    fn state(&self) -> Result<std::sync::MutexGuard<'_, State>> {
        self.state
            .lock()
            .map_err(|_| anyhow::anyhow!("Sorted page cache is unavailable"))
    }

    fn layout(&self, path: &Path, rows: usize) -> Result<Arc<ShardLayout>> {
        {
            let mut state = self.state()?;
            if let Some(index) = state.layouts.iter().position(|(key, _)| key == path) {
                let entry = state
                    .layouts
                    .remove(index)
                    .context("Missing cached Parquet footer")?;
                let layout = Arc::clone(&entry.1);
                state.layouts.push_back(entry);
                return Ok(layout);
            }
        }
        let metadata = parquet_reader(path)?.get_metadata()?.clone();
        let mut boundaries = Vec::with_capacity(metadata.row_groups.len() + 1);
        boundaries.push(0usize);
        let mut end = 0usize;
        for group in &metadata.row_groups {
            end = end
                .checked_add(group.num_rows())
                .context("Parquet row count overflow")?;
            boundaries.push(end);
        }
        ensure!(
            end == rows,
            "Parquet row count differs from the dataset catalog"
        );
        let layout = Arc::new(ShardLayout {
            metadata,
            boundaries,
        });
        let mut state = self.state()?;
        if state.layouts.len() == MAX_LAYOUTS {
            state.layouts.pop_front();
        }
        state
            .layouts
            .push_back((path.to_owned(), Arc::clone(&layout)));
        Ok(layout)
    }

    fn frame(
        &self,
        path: &Path,
        layout: &ShardLayout,
        group: usize,
        columns: &[String],
    ) -> Result<DataFrame> {
        let matches = |entry: &ProjectedGroup| {
            entry.path == path && entry.group == group && entry.columns == columns
        };
        {
            let mut state = self.state()?;
            if let Some(index) = state.frames.iter().position(&matches) {
                let entry = state
                    .frames
                    .remove(index)
                    .context("Missing cached Parquet row group")?;
                let frame = entry.frame.clone();
                state.frames.push_back(entry);
                return Ok(frame);
            }
        }
        let start = layout.boundaries[group];
        let len = layout.boundaries[group + 1] - start;
        let mut reader = parquet_reader(path)?
            .read_parallel(ParallelStrategy::None)
            .with_slice(Some((start, len)))
            .with_columns(Some(columns.to_vec()));
        reader.set_metadata(Arc::clone(&layout.metadata));
        let frame = reader.finish()?;
        check_cancelled()?;
        let bytes = frame.estimated_size();
        if bytes <= MAX_BYTES {
            let mut state = self.state()?;
            // A concurrent reader may have finished decoding the same group.
            if !state.frames.iter().any(matches) {
                while state.bytes + bytes > MAX_BYTES || state.frames.len() >= MAX_GROUPS {
                    let entry = state
                        .frames
                        .pop_front()
                        .context("Invalid sorted page cache size")?;
                    state.bytes -= entry.bytes;
                }
                state.bytes += bytes;
                state.frames.push_back(ProjectedGroup {
                    path: path.to_owned(),
                    group,
                    columns: columns.to_vec(),
                    frame: frame.clone(),
                    bytes,
                });
            }
        }
        Ok(frame)
    }

    pub(super) fn visit(
        &self,
        workspace: &Path,
        shard: &Shard,
        selection: &Selection,
        range: Range<usize>,
        columns: &[String],
        mut visit: impl FnMut(&DataFrame, Range<usize>, usize) -> Result<()>,
    ) -> Result<()> {
        check_cancelled()?;
        let path = workspace.join("parquet").join(&shard.file);
        let layout = self.layout(&path, shard.rows)?;
        let mut start = range.start;
        while start < range.end {
            check_cancelled()?;
            let row = selection.offset(start);
            let group = layout
                .boundaries
                .partition_point(|&boundary| boundary <= row)
                - 1;
            let end_row = *layout
                .boundaries
                .get(group + 1)
                .context("Row outside Parquet shard")?;
            let mut end = start + 1;
            while end < range.end && selection.offset(end) < end_row {
                end += 1;
            }
            let frame = self.frame(&path, &layout, group, columns)?;
            visit(&frame, start..end, layout.boundaries[group])?;
            start = end;
        }
        Ok(())
    }
}

/// The sorted path reads only the occupied row groups. Other queries keep their
/// existing slice reads, and projections of metadata alone require no file I/O.
pub(super) fn visit_projection(
    workspace: &Path,
    shard: &Shard,
    selection: &Selection,
    range: Range<usize>,
    columns: &[String],
    cache: Option<&PageCache>,
    mut visit: impl FnMut(&DataFrame, Range<usize>, usize) -> Result<()>,
) -> Result<()> {
    if range.is_empty() {
        return Ok(());
    }
    if columns.is_empty() {
        return visit(&DataFrame::empty(), range, 0);
    }
    if let Some(cache) = cache {
        return cache.visit(workspace, shard, selection, range, columns, visit);
    }
    let start = selection.offset(range.start);
    let end = selection.offset(range.end - 1) + 1;
    let frame = read_shard(
        workspace,
        shard,
        Some((start, end - start)),
        Some(columns.to_vec()),
    )?;
    visit(&frame, range, start)
}

#[cfg(test)]
mod tests {
    use super::*;
    use polars::prelude::ParquetWriter;
    use std::fs::File;

    #[test]
    fn sparse_pages_load_only_touched_groups_and_reuse_the_projection() -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let parquet = workspace.path().join("parquet");
        std::fs::create_dir(&parquet)?;
        let path = parquet.join("measurements.parquet");
        let mut data = DataFrame::new(vec![Column::new(
            "a".into(),
            [0i64, 1, 2, 3, 4, 5].as_slice(),
        )])?;
        ParquetWriter::new(File::create(&path)?)
            .with_row_group_size(Some(2))
            .finish(&mut data)?;
        let shard = Shard {
            file: "measurements.parquet".into(),
            rows: 6,
            min: Some(0),
            max: Some(5),
            origin: None,
            columns: None,
        };
        let cache = PageCache::default();
        let selection = Selection::Rows(vec![0, 5]);
        let projection = ["a".to_owned()];
        let read = || -> Result<Vec<i64>> {
            let mut result = Vec::new();
            cache.visit(
                workspace.path(),
                &shard,
                &selection,
                0..2,
                &projection,
                |frame, range, start| {
                    for row in range {
                        let value = frame
                            .column("a")?
                            .i64()?
                            .get(selection.offset(row) - start)
                            .context("Expected test measurement")?;
                        result.push(value);
                    }
                    Ok(())
                },
            )?;
            Ok(result)
        };
        assert_eq!(read()?, [0, 5]);
        let groups: Vec<_> = cache
            .state()?
            .frames
            .iter()
            .map(|entry| entry.group)
            .collect();
        assert_eq!(groups, [0, 2]);

        // Repeat with the source unavailable to prove the cached read does not reopen it.
        std::fs::rename(&path, parquet.join("moved.parquet"))?;
        assert_eq!(read()?, [0, 5]);
        Ok(())
    }
}
