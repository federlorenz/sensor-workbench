//! Read-only access to the imported Parquet rows.
use crate::dataset::{field_kind, FieldKind};
use crate::model::*;
use anyhow::{ensure, Context, Result};
use polars::prelude::{AnyValue, DataFrame, ParquetReader, SerReader};
use std::{io::Seek, path::Path};

#[derive(Debug, Default)]
pub struct ReadCancellation(std::sync::atomic::AtomicBool);

#[derive(Debug)]
pub struct ReadCancelled;

impl std::fmt::Display for ReadCancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Read cancelled")
    }
}

impl std::error::Error for ReadCancelled {}

thread_local! {
    // Only the calling worker's query is affected. Polars may use its own threads.
    static READ_CANCELLATION: std::cell::RefCell<Option<std::sync::Arc<ReadCancellation>>> =
        const { std::cell::RefCell::new(None) };
}

impl ReadCancellation {
    pub fn cancel(&self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn requested(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn check(&self) -> Result<()> {
        if self.requested() {
            return Err(ReadCancelled.into());
        }
        Ok(())
    }

    pub fn run<T>(self: &std::sync::Arc<Self>, work: impl FnOnce() -> Result<T>) -> Result<T> {
        struct Restore(Option<std::sync::Arc<ReadCancellation>>);
        impl Drop for Restore {
            fn drop(&mut self) {
                READ_CANCELLATION.with(|active| active.replace(self.0.take()));
            }
        }
        self.check()?;
        let _restore = Restore(READ_CANCELLATION.with(|active| active.replace(Some(self.clone()))));
        work()
    }
}

/// Capture the current query token before dispatching work to other threads.
pub(crate) fn active_read_cancellation() -> Option<std::sync::Arc<ReadCancellation>> {
    READ_CANCELLATION.with(|active| active.borrow().clone())
}

pub fn check_cancelled() -> Result<()> {
    READ_CANCELLATION.with(|active| {
        active
            .borrow()
            .as_ref()
            .map_or(Ok(()), |token| token.check())
    })
}
pub struct TableIndex {
    revision: String,
    catalog: DatasetColumns,
    columns: Vec<String>,
    column_kinds: Vec<FieldKind>,
    row_count: usize,
    source_offsets: Vec<usize>,
}

impl TableIndex {
    pub fn new(revision: &Revision) -> Result<Self> {
        ensure!(
            !revision.sources.is_empty() || revision.columns.is_some(),
            "The dataset has no imported sources"
        );
        let catalog = DatasetColumns::new(revision);
        let columns: Vec<_> = catalog
            .schema
            .fields
            .iter()
            .map(|field| field.name.clone())
            .collect();
        let column_kinds = columns
            .iter()
            .map(|name| field_kind(&catalog, name))
            .collect::<Result<_>>()?;
        let mut row_count = 0;
        let mut source_offsets = Vec::with_capacity(revision.sources.len());
        for source in &revision.sources {
            source_offsets.push(row_count);
            row_count += source.shards.iter().map(|shard| shard.rows).sum::<usize>();
        }
        Ok(Self {
            revision: revision.id.clone(),
            catalog,
            columns,
            column_kinds,
            row_count,
            source_offsets,
        })
    }

    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    /// Datatypes in the same order as `columns()`.
    pub fn column_kinds(&self) -> &[FieldKind] {
        &self.column_kinds
    }

    pub fn row_count(&self) -> usize {
        self.row_count
    }

    pub fn read(
        &self,
        workspace: &Path,
        revision: &Revision,
        range: std::ops::Range<usize>,
    ) -> Result<Vec<Row>> {
        self.read_columns(workspace, revision, range, 0..self.columns.len())
    }

    /// Read the selected data columns along with the fixed row identifiers.
    pub fn read_columns(
        &self,
        workspace: &Path,
        revision: &Revision,
        range: std::ops::Range<usize>,
        columns: std::ops::Range<usize>,
    ) -> Result<Vec<Row>> {
        self.check_revision(revision)?;
        let fields = self
            .columns
            .get(columns)
            .context("Invalid imported column range")?;
        if range.is_empty() || range.start >= self.row_count {
            return Ok(Vec::new());
        }
        let range = range.start..range.end.min(self.row_count);
        let mut rows = Vec::with_capacity(range.len());
        self.visit_rows(workspace, revision, range, fields, |row| {
            rows.push(row);
            Ok(())
        })?;
        Ok(rows)
    }

    fn check_revision(&self, revision: &Revision) -> Result<()> {
        ensure!(
            self.revision == revision.id,
            "The document and dataset revision differ"
        );
        Ok(())
    }
}

pub struct Row {
    pub record: i64,
    /// The reading's time, `None` for a row of an untimed import.
    pub time: Option<i64>,
    pub source: String,
    pub identifier: String,
    pub values: Vec<String>,
}

pub fn source_label(source: &Source) -> String {
    source.sheet.as_ref().map_or_else(
        || source.path.clone(),
        |sheet| format!("{} [{sheet}]", source.path),
    )
}

pub(crate) fn read_shard(
    workspace: &Path,
    shard: &Shard,
    slice: Option<(usize, usize)>,
    columns: Option<Vec<String>>,
) -> Result<DataFrame> {
    check_cancelled()?;
    let mut source = crate::project::open_shard(workspace, &shard.file)?;
    // Footer parsing moves the cursor. Polars' streaming fallback reads
    // from the current position, so give it the footer and a rewound reader.
    let metadata = ParquetReader::new(&mut source).get_metadata()?.clone();
    source.rewind()?;
    let mut reader = ParquetReader::new(source)
        .with_slice(slice)
        .with_columns(columns);
    reader.set_metadata(metadata);
    let frame = reader.finish()?;
    check_cancelled()?;
    Ok(frame)
}

pub fn export_csv(doc: &Document, revision: &Revision, path: &Path) -> Result<()> {
    let index = TableIndex::new(revision)?;
    ensure!(
        doc.revision == revision.id,
        "The document and dataset revision differ"
    );
    atomic_write_with(path, |file| {
        let mut writer = csv::Writer::from_writer(file);
        writer.write_record(
            ["timestamp_utc", "source", "source_record"]
                .into_iter()
                .chain(index.columns().iter().map(String::as_str))
                .chain([IDENTIFIER]),
        )?;
        index.visit_rows(
            &doc.workspace,
            revision,
            0..index.row_count(),
            index.columns(),
            |row| {
                let time = row.time.map(time_label).unwrap_or_default();
                let record = row.record.to_string();
                writer.write_record(
                    [time.as_str(), &row.source, &record]
                        .into_iter()
                        .chain(row.values.iter().map(String::as_str))
                        .chain([row.identifier.as_str()]),
                )?;
                Ok(())
            },
        )?;
        writer.flush()?;
        check_cancelled()
    })
}

impl TableIndex {
    fn visit_rows(
        &self,
        workspace: &Path,
        revision: &Revision,
        range: std::ops::Range<usize>,
        fields: &[String],
        mut visit: impl FnMut(Row) -> Result<()>,
    ) -> Result<()> {
        if range.is_empty() {
            return Ok(());
        }
        let first_source = self
            .source_offsets
            .partition_point(|&offset| offset <= range.start)
            .saturating_sub(1);
        let mut offset = range.start - self.source_offsets[first_source];
        let mut remaining = range.end - range.start;
        let catalog = &self.catalog;
        for source in &revision.sources[first_source..] {
            let (start, end) = source.bounds().map_or((None, None), |(a, b)| {
                (Some(time_label(a)), Some(time_label(b)))
            });
            let tags: Vec<_> = fields
                .iter()
                .map(|field| {
                    source.tags.get(field).map(|value| {
                        crate::query::display_view_value(crate::dataset::metadata_value(
                            catalog, source, field, value,
                        ))
                    })
                })
                .collect();
            let physical_names: Vec<_> = fields
                .iter()
                .map(|field| {
                    if source.tags.contains_key(field) {
                        None
                    } else {
                        catalog.original_field(source, field)
                    }
                })
                .collect();
            for shard in &source.shards {
                if remaining == 0 {
                    return Ok(());
                }
                if offset >= shard.rows {
                    offset -= shard.rows;
                    continue;
                }
                let count = (shard.rows - offset).min(remaining);
                let projection = shard.columns.as_ref().map(|available| {
                    let mut names = vec![TIME.to_owned(), ROW.to_owned()];
                    names.extend(
                        physical_names
                            .iter()
                            .flatten()
                            .filter(|name| available.iter().any(|column| column == *name))
                            .map(|name| (*name).to_owned()),
                    );
                    names.sort_unstable();
                    names.dedup();
                    names
                });
                let frame = read_shard(workspace, shard, Some((offset, count)), projection)?;
                ensure!(
                    frame.height() == count,
                    "Imported row count differs from the scan catalog"
                );
                let physical_columns = physical_names
                    .iter()
                    .map(|name| name.and_then(|name| frame.column(name).ok()))
                    .collect::<Vec<_>>();
                let timestamps = frame.column(TIME)?.i64()?;
                let records = frame.column(ROW)?.i64()?;
                let label = shard
                    .origin
                    .as_ref()
                    .map_or_else(|| source_label(source), |origin| origin.path.clone());
                let identifier = source.tags.get(IDENTIFIER).cloned().unwrap_or_default();
                for index in 0..frame.height() {
                    if index % 1024 == 0 {
                        check_cancelled()?;
                    }
                    let values = fields
                        .iter()
                        .zip(&physical_columns)
                        .zip(&tags)
                        .map(|((field, physical), tag)| -> Result<String> {
                            if let Some(tag) = tag {
                                return Ok(tag.clone());
                            }
                            if let Some(column) = physical {
                                return Ok(match column.get(index)? {
                                    AnyValue::Null => String::new(),
                                    AnyValue::Float64(number) => number.to_string(),
                                    AnyValue::String(text) => text.to_owned(),
                                    AnyValue::StringOwned(text) => text.to_string(),
                                    value => value.to_string(),
                                });
                            }
                            Ok(match field.as_str() {
                                "start" => start.clone().unwrap_or_default(),
                                "end" => end.clone().unwrap_or_default(),
                                _ => String::new(),
                            })
                        })
                        .collect::<Result<_>>()?;
                    visit(Row {
                        record: records
                            .get(index)
                            .context("Missing imported record number")?,
                        time: timestamps.get(index),
                        source: label.clone(),
                        identifier: identifier.clone(),
                        values,
                    })?;
                }
                remaining -= count;
                offset = 0;
            }
        }
        Ok(())
    }
}
