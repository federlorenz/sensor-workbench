use crate::model::*;
use anyhow::{bail, ensure, Context, Result};
use calamine::{open_workbook, DataRef, Reader, Xlsx, XlsxCellReader};
use polars::prelude::{Column, DataFrame, ParquetWriter};
use rayon::prelude::*;
use rusqlite::{params, OptionalExtension};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{BufRead, BufReader, Read, Seek},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use walkdir::WalkDir;

mod cache;
mod sums;
pub mod table_import;

pub use sums::{ProcessorCount, ProcessorQuestion};

const MAX_SCAN_WORKERS: usize = 4;
const BATCH_CELLS: usize = 512_000;
const PARSER_VERSION: u32 = 1;

fn next_csv(reader: &mut csv::Reader<impl Read>) -> Result<Option<Vec<String>>> {
    let mut row = csv::StringRecord::new();
    Ok(reader
        .read_record(&mut row)?
        .then(|| row.iter().map(str::to_owned).collect()))
}

fn csv_at(path: &Path, schema: &Schema, line: u32) -> Result<csv::Reader<BufReader<File>>> {
    csv_at_delimiter(path, schema.delimiter as u8, line)
}

fn csv_at_delimiter(path: &Path, delimiter: u8, line: u32) -> Result<csv::Reader<BufReader<File>>> {
    let mut input = BufReader::new(File::open(path)?);
    for _ in 1..line {
        ensure!(input.skip_until(b'\n')? > 0, "CSV ends before row {line}");
    }
    Ok(csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .has_headers(false)
        .flexible(true)
        .from_reader(input))
}

fn upas_preamble_volume(path: &Path, schema: &Schema) -> Result<Option<f64>> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut volume = None;
    let mut line = Vec::new();
    for _ in 1..schema.csv.header_row() {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        let text = String::from_utf8_lossy(&line);
        let mut parts = text.split(schema.delimiter);
        let name = parts.next().unwrap_or_default().trim();
        if matches!(name, "SampledVolumeOffset" | "SampledVolume") {
            if let Some(value) = parts
                .next()
                .and_then(|text| text.trim().parse::<f64>().ok())
                .filter(|value| value.is_finite())
            {
                volume = Some(value / 1000.0);
                if name == "SampledVolumeOffset" {
                    break;
                }
            }
        }
    }
    Ok(volume)
}

fn csv_header(path: &Path, schema: &Schema) -> Result<Option<Vec<String>>> {
    let mut input = BufReader::new(File::open(path)?);
    for _ in 1..schema.csv.header_row() {
        ensure!(input.skip_until(b'\n')? > 0, "CSV ends before header");
    }
    let mut line = String::new();
    ensure!(input.read_line(&mut line)? > 0, "Missing CSV header");
    let line = line.trim_start_matches('\u{feff}');
    if line.trim().is_empty() {
        return Ok(None);
    }
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(schema.delimiter as u8)
        .has_headers(false)
        .from_reader(line.as_bytes());
    Ok(reader
        .records()
        .next()
        .transpose()?
        .map(|record| record.iter().map(str::to_owned).collect()))
}

struct ExcelRows<'a, R: Read + Seek> {
    reader: XlsxCellReader<'a, R>,
    pending: Option<calamine::Cell<DataRef<'a>>>,
    exhausted: bool,
}

impl<'a, R: Read + Seek> ExcelRows<'a, R> {
    fn next(&mut self) -> Result<Option<(u32, Vec<String>)>> {
        if self.exhausted {
            return Ok(None);
        }
        let Some(mut cell) = self
            .pending
            .take()
            .map(|cell| Ok(Some(cell)))
            .unwrap_or_else(|| self.reader.next_cell())?
        else {
            self.exhausted = true;
            return Ok(None);
        };
        let row_number = cell.get_position().0;
        let mut row = Vec::new();
        loop {
            let column = cell.get_position().1 as usize;
            row.resize(column + 1, String::new());
            let value = cell.get_value();
            row[column] = if let DataRef::DateTime(date) = value {
                date.as_datetime()
                    .map(|time| time.format("%Y-%m-%d %H:%M:%S%.f").to_string())
                    .context("Excel date cannot be represented")?
            } else {
                calamine::Data::from(value.clone()).to_string()
            };
            let Some(next) = self.reader.next_cell()? else {
                self.exhausted = true;
                break;
            };
            if next.get_position().0 != row_number {
                self.pending = Some(next);
                break;
            }
            cell = next;
        }
        Ok(Some((row_number + 1, row)))
    }
}

fn header_map(row: Vec<String>) -> Result<BTreeMap<String, usize>> {
    let mut columns = BTreeMap::new();
    for (index, value) in row.iter().enumerate() {
        let name = value.trim();
        if !name.is_empty() {
            ensure!(
                columns.insert(name.to_owned(), index).is_none(),
                "Duplicate header {name}"
            );
        }
    }
    ensure!(!columns.is_empty(), "Missing header");
    Ok(columns)
}

fn matches(schema: &Schema, header: &BTreeMap<String, usize>) -> bool {
    header.contains_key(&schema.timestamp)
        && schema
            .fields
            .iter()
            .all(|field| field.optional || header.contains_key(&field.source))
}

fn validate_header(schema: &Schema, header: &BTreeMap<String, usize>) -> Result<()> {
    let missing = std::iter::once(schema.timestamp.as_str())
        .chain(
            schema
                .fields
                .iter()
                .filter(|field| !field.optional)
                .map(|field| field.source.as_str()),
        )
        .filter(|name| !header.contains_key(*name))
        .collect::<Vec<_>>();
    ensure!(
        missing.is_empty(),
        "The selected schema needs these missing columns: {}",
        missing.join(", ")
    );
    Ok(())
}

fn resolve_csv_header(path: &Path, schema: &Schema) -> Result<(Vec<String>, bool)> {
    if let Some(header) = csv_header(path, schema)? {
        validate_header(schema, &header_map(header.clone())?)?;
        return Ok((header, false));
    }
    ensure!(schema.csv.blank_header_from_sibling, "CSV header is blank");
    let mut layouts = BTreeSet::new();
    for sibling in fs::read_dir(path.parent().context("Missing source folder")?)? {
        let Ok(sibling) = sibling else { continue };
        let candidate = sibling.path();
        if candidate == path
            || !candidate
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("csv"))
            || !sibling.file_type().is_ok_and(|kind| kind.is_file())
        {
            continue;
        }
        if let Ok(Some(header)) = csv_header(&candidate, schema) {
            if header_map(header.clone()).is_ok_and(|columns| matches(schema, &columns)) {
                layouts.insert(header);
            }
        }
    }
    ensure!(
        layouts.len() == 1,
        "Blank header requires one distinct matching layout from sibling CSV files (found {})",
        layouts.len()
    );
    let header = layouts.into_iter().next().unwrap();
    let map = header_map(header.clone())?;
    let mut reader = csv_at(path, schema, schema.csv.data_row())?;
    let first = next_csv(&mut reader)?.context("No data after the blank header")?;
    ensure!(
        first.len() == header.len(),
        "First data record does not have the same width as the sibling header"
    );
    schema
        .parse_timestamp(first[map[&schema.timestamp]].trim())
        .context("First timestamp does not match the sibling header")?;
    Ok((header, true))
}

fn next_import_csv(
    reader: &mut csv::Reader<impl Read>,
    schema: &Schema,
    width: usize,
) -> Result<Option<(u32, Vec<String>)>> {
    let mut row = csv::StringRecord::new();
    if !reader.read_record(&mut row)? {
        return Ok(None);
    }
    let record = u32::try_from(row.position().context("Missing CSV row position")?.record())?
        .checked_add(schema.csv.data_row())
        .context("CSV record number exceeds supported range")?;
    ensure!(
        row.len() <= width && (row.len() == width || schema.csv.allow_short_rows),
        "CSV row {record} has {} fields, expected {}",
        row.len(),
        width
    );
    Ok(Some((
        record,
        row.iter()
            .map(|value| {
                if schema.csv.trim_substitute {
                    value.trim_end_matches('\u{1a}').to_owned()
                } else {
                    value.to_owned()
                }
            })
            .collect(),
    )))
}

fn decided_schemas<'a>(
    schemas: &'a [Schema],
    input: &ScanInput,
    decisions: &[ImportRepair],
) -> Result<(Cow<'a, [Schema]>, bool)> {
    let decision = decisions
        .iter()
        .find(|repair| repair.input == *input)
        .and_then(|repair| repair.decision.as_ref());
    let Some(decision) = decision else {
        return Ok((Cow::Borrowed(schemas), false));
    };
    let ImportDecision::UseSettings {
        schema,
        utc_offset_minutes,
        time_zone,
        ..
    } = decision
    else {
        bail!("Set aside by you");
    };
    let selected = if let Some((id, version)) = schema {
        let selected = schemas
            .iter()
            .find(|s| &s.id == id && s.version == *version)
            .with_context(|| format!("Assigned schema {id} v{version} is unavailable"))?;
        std::slice::from_ref(selected)
    } else {
        schemas
    };
    let adjusted = if utc_offset_minutes.is_some() || time_zone.is_some() {
        Cow::Owned(
            selected
                .iter()
                .cloned()
                .map(|mut schema| {
                    schema.utc_offset_minutes = utc_offset_minutes.unwrap_or(0);
                    schema.time_zone = *time_zone;
                    schema
                })
                .collect(),
        )
    } else {
        Cow::Borrowed(selected)
    };
    Ok((adjusted, schema.is_some()))
}

// PurpleAir can log using an epoch-based clock before it synchronizes.
const PLAUSIBLE_PURPLEAIR_START: i64 = 946_684_800_000; // 2000-01-01 00:00:00 UTC

fn include_source(
    source: Source,
    input: ScanInput,
    decisions: &[ImportRepair],
    sources: &mut Vec<Source>,
    issues: &mut Vec<Issue>,
) {
    let accepted = decisions.iter().any(|repair| {
        repair.input == input
            && matches!(
                repair.decision,
                Some(ImportDecision::UseSettings {
                    accept_unset_clock: true,
                    ..
                })
            )
    });
    let first = source.shards.iter().filter_map(|shard| shard.min).min();
    if let Some(first) = first.filter(|time| {
        source.schema.id.eq_ignore_ascii_case("purpleair")
            && *time < PLAUSIBLE_PURPLEAIR_START
            && !accepted
    }) {
        issues.push(Issue {
            path: input.sheet.as_ref().map_or_else(
                || source.path.clone(),
                |sheet| format!("{} [{sheet}]", source.path),
            ),
            detail: format!(
                "Possible unset sensor clock. Earliest timestamp is {} UTC (before 2000-01-01). This file was excluded from the dataset.",
                time_label(first)
            ),
            input: Some(input),
            clock_unset: true,
        });
    } else {
        if let Some(skipped) = &source.skipped_times {
            issues.push(Issue {
                path: input.sheet.as_ref().map_or_else(
                    || source.path.clone(),
                    |sheet| format!("{} [{sheet}]", source.path),
                ),
                detail: format!(
                    "{} {} left out: local times that do not exist in {}, because the clock moved \
                     forward past them (the first is {:?} at source record {}). The rest of the \
                     file was imported.",
                    skipped.rows,
                    if skipped.rows == 1 {
                        "reading was"
                    } else {
                        "readings were"
                    },
                    source.schema.time_zone.map_or_else(
                        || "the schema's time zone".to_owned(),
                        |zone| zone.to_string()
                    ),
                    skipped.first_value,
                    skipped.first_record,
                ),
                input: None,
                clock_unset: false,
            });
        }
        sources.push(source);
    }
}

fn repair_path(root: &Path, input: &ScanInput) -> Result<PathBuf> {
    ensure!(
        input.file.is_relative(),
        "Expected a relative source file path"
    );
    let path = root
        .join(&input.file)
        .canonicalize()
        .context("Open source file")?;
    ensure!(
        path.starts_with(root),
        "Source file is outside the scan folder"
    );
    Ok(path)
}

pub fn inspect_input(
    settings: &ScanSettings,
    input: &ScanInput,
    selection: Option<&(String, u32)>,
) -> Result<Vec<Vec<String>>> {
    let path = repair_path(&settings.root, input)?;
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("xlsx"))
    {
        let mut book: Xlsx<_> = open_workbook(&path)?;
        let sheet = input
            .sheet
            .as_deref()
            .context("Select a worksheet issue to preview data")?;
        let mut rows = ExcelRows {
            reader: book.worksheet_cells_reader(sheet)?,
            pending: None,
            exhausted: false,
        };
        let mut preview = Vec::new();
        while preview.len() < 6 {
            let Some((_, row)) = rows.next()? else { break };
            preview.push(row);
        }
        return Ok(preview);
    }

    let mut schemas = settings
        .config
        .schemas
        .iter()
        .filter(|schema| schema.sheet.is_none());
    let schema = if let Some((id, version)) = selection {
        schemas.find(|schema| &schema.id == id && schema.version == *version)
    } else {
        schemas
            .find(|schema| {
                csv_header(&path, schema)
                    .ok()
                    .flatten()
                    .and_then(|row| header_map(row).ok())
                    .is_some_and(|header| matches(schema, &header))
            })
            .or_else(|| {
                settings
                    .config
                    .schemas
                    .iter()
                    .filter(|schema| schema.sheet.is_none())
                    .min_by_key(|schema| schema.csv.header_row())
            })
    }
    .context("No CSV schema is available to preview this file")?;
    let header = match csv_header(&path, schema)? {
        Some(header) => header,
        None => resolve_csv_header(&path, schema)
            .map(|(header, _)| header)
            .unwrap_or_default(),
    };
    let mut preview = vec![header];
    let mut rows = csv_at(&path, schema, schema.csv.data_row())?;
    while preview.len() < 6 {
        let Some(row) = next_csv(&mut rows)? else {
            break;
        };
        preview.push(row);
    }
    Ok(preview)
}

#[derive(Debug)]
pub struct SchemaCheck {
    pub id: String,
    pub version: u32,
    pub result: Result<usize, String>,
}

const SCHEMA_TEST_ROWS: usize = 100;

pub fn check_schemas(
    settings: &ScanSettings,
    input: &ScanInput,
    selected: Option<&(String, u32)>,
    offset: Option<i32>,
    zone: Option<chrono_tz::Tz>,
) -> Result<Vec<SchemaCheck>> {
    ensure!(
        offset.is_none() || zone.is_none(),
        "Choose a time zone or a fixed UTC offset"
    );
    let path = repair_path(&settings.root, input)?;
    let is_excel = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("xlsx"));
    let mut book: Option<Xlsx<_>> = is_excel.then(|| open_workbook(&path)).transpose()?;
    let mut checks = Vec::new();
    for schema in &settings.config.schemas {
        if selected.is_some_and(|(id, version)| id != &schema.id || *version != schema.version) {
            continue;
        }
        let mut schema = schema.clone();
        if offset.is_some() || zone.is_some() {
            schema.time_zone = zone;
            schema.utc_offset_minutes = offset.unwrap_or(0);
        }
        let mut test = || {
            if let Some(book) = &mut book {
                let sheet = input
                    .sheet
                    .as_deref()
                    .context("Select a worksheet to check")?;
                ensure!(
                    schema.sheet.as_deref().is_none_or(|name| name == sheet),
                    "Schema is configured for a different worksheet"
                );
                let mut reader = ExcelRows {
                    reader: book.worksheet_cells_reader(sheet)?,
                    pending: None,
                    exhausted: false,
                };
                let (_, header) = reader.next()?.context("Missing worksheet header")?;
                check_records(&schema, header_map(header)?, || reader.next())
            } else {
                ensure!(
                    schema.sheet.is_none(),
                    "Schema is configured for a worksheet"
                );
                let (header, _) = resolve_csv_header(&path, &schema)?;
                let width = header.len();
                let mut reader = csv_at(&path, &schema, schema.csv.data_row())?;
                check_records(&schema, header_map(header)?, || {
                    next_import_csv(&mut reader, &schema, width)
                })
            }
        };
        checks.push(SchemaCheck {
            result: test().map_err(|error| format!("{error:#}")),
            id: schema.id,
            version: schema.version,
        });
    }
    ensure!(
        !checks.is_empty(),
        "No matching schema is available to check"
    );
    Ok(checks)
}

fn check_records(
    schema: &Schema,
    header: BTreeMap<String, usize>,
    mut next: impl FnMut() -> Result<Option<(u32, Vec<String>)>>,
) -> Result<usize> {
    validate_header(schema, &header)?;
    let numbers: Vec<_> = schema
        .fields
        .iter()
        .filter(|field| field.kind == Kind::Number)
        .map(|field| (field, header.get(&field.source).copied()))
        .collect();
    let mut checked = 0;
    let mut clock = SourceClock::default();
    for _ in 0..SCHEMA_TEST_ROWS {
        let Some((record, row)) = next()? else { break };
        if row.iter().all(|cell| cell.trim().is_empty()) {
            continue;
        }
        clock.time(schema, header[&schema.timestamp], record, &row)?;
        for (field, column) in &numbers {
            numeric_value(field, present(&row, *column, schema), record)?;
        }
        checked += 1;
    }
    ensure!(checked > 0, "No data records in the sample");
    Ok(checked)
}

pub fn propose_for_input(
    settings: &ScanSettings,
    input: &ScanInput,
    timestamp: &str,
    delimiter: char,
    layout: CsvLayout,
) -> Result<String> {
    let path = repair_path(&settings.root, input)?;
    propose_with_layout(
        &path,
        timestamp,
        settings.config.tag_levels.clone(),
        input.sheet.as_deref(),
        delimiter,
        layout,
    )
}

fn choose(candidates: Vec<&Schema>) -> Result<&Schema> {
    match candidates.as_slice() {
        [schema] => Ok(*schema),
        [] => bail!("No configured schema matches the header"),
        _ => bail!(
            "Ambiguous header. Matching schemas: {}",
            candidates
                .iter()
                .map(|s| format!("{} v{}", s.id, s.version))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

#[derive(Debug, Default)]
pub struct ScanCancellation(AtomicBool);

#[derive(Debug)]
pub struct ScanCancelled;

impl std::fmt::Display for ScanCancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Scan cancelled")
    }
}

impl std::error::Error for ScanCancelled {}

impl ScanCancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn requested(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    pub(crate) fn check(&self) -> Result<()> {
        if self.requested() {
            return Err(ScanCancelled.into());
        }
        Ok(())
    }
}

fn file_hash(path: &Path, cancellation: &ScanCancellation) -> Result<String> {
    let mut hash = blake3::Hasher::new();
    let mut reader = BufReader::with_capacity(64 * 1024, File::open(path)?);
    loop {
        cancellation.check()?;
        let bytes = reader.fill_buf()?;
        if bytes.is_empty() {
            break;
        }
        hash.update(bytes);
        let length = bytes.len();
        reader.consume(length);
    }
    Ok(hash.finalize().to_hex().to_string())
}

fn present<'a>(row: &'a [String], column: Option<usize>, schema: &Schema) -> Option<&'a str> {
    column
        .and_then(|index| row.get(index))
        .map(|value| value.trim())
        .filter(|value| {
            !value.is_empty() && !schema.missing.iter().any(|missing| missing == *value)
        })
}

/// Reads a source's timestamps in file order, placing local times around a
/// clock change: a time the clock passed twice is the first time until the
/// readings have passed it, then the second; a time the clock skipped is a
/// reading left out, counted for the scan to report.
#[derive(Default)]
struct SourceClock {
    last: Option<i64>,
    skipped: usize,
    first_skipped: Option<(u32, String)>,
}

impl SourceClock {
    /// The reading's time, or `None` for a local time the clock skipped.
    fn time(
        &mut self,
        schema: &Schema,
        column: usize,
        record: u32,
        row: &[String],
    ) -> Result<Option<i64>> {
        let raw = present(row, Some(column), schema)
            .with_context(|| format!("Missing timestamp at source record {record}"))?;
        let parsed = schema
            .parse_source_time(raw)
            .with_context(|| format!("Invalid timestamp {raw:?} at source record {record}"))?;
        let time = match parsed {
            SourceTime::At(time) => time,
            SourceTime::Repeated(first, second) => {
                if self.last.is_some_and(|last| last > first) {
                    second
                } else {
                    first
                }
            }
            SourceTime::Skipped => {
                self.skipped += 1;
                self.first_skipped
                    .get_or_insert_with(|| (record, raw.to_owned()));
                return Ok(None);
            }
        };
        self.last = Some(time);
        Ok(Some(time))
    }

    fn skipped(&self) -> Option<SkippedTimes> {
        let (record, value) = self.first_skipped.clone()?;
        Some(SkippedTimes {
            rows: self.skipped,
            first_record: record,
            first_value: value,
        })
    }
}

fn numeric_value(field: &Field, value: Option<&str>, record: u32) -> Result<Option<f64>> {
    value
        .map(finite)
        .transpose()
        .map(Option::flatten)
        .with_context(|| {
            format!(
                "Invalid value {value:?} in {} at source record {record}",
                field.source
            )
        })
}

/// A number, or missing for NaN, which loggers write for a reading they
/// could not take.
fn finite(value: &str) -> Result<Option<f64>> {
    let number: f64 = value.parse()?;
    if number.is_nan() {
        return Ok(None);
    }
    ensure!(number.is_finite(), "Expected a finite number");
    Ok(Some(number))
}

enum Values {
    Number(Vec<Option<f64>>),
    Text(Vec<Option<String>>),
}

struct ImportedRows {
    shards: Vec<Shard>,
    field_cadence_ms: BTreeMap<String, i64>,
    skipped_times: Option<SkippedTimes>,
}

fn import_rows(
    staging: &Path,
    key: &str,
    schema: &Schema,
    header: &BTreeMap<String, usize>,
    mut next: impl FnMut() -> Result<Option<(u32, Vec<String>)>>,
) -> Result<ImportedRows> {
    let indexes: Vec<_> = schema
        .fields
        .iter()
        .map(|f| header.get(&f.source).copied())
        .collect();
    let chunk_rows = (BATCH_CELLS / (schema.fields.len() + 2)).max(1);
    let mut shards = Vec::new();
    let mut cadence: Vec<_> = schema
        .fields
        .iter()
        .map(|field| {
            (field.kind == Kind::Number && field.sampling_seconds.is_none())
                .then(crate::cadence::Spacing::default)
        })
        .collect();
    let mut clock = SourceClock::default();
    loop {
        let mut records = Vec::new();
        let mut timestamps = Vec::new();
        let mut values: Vec<_> = schema
            .fields
            .iter()
            .map(|f| match f.kind {
                Kind::Number => Values::Number(Vec::new()),
                // Schemas refuse datetime measurement fields.
                Kind::Text | Kind::Datetime => Values::Text(Vec::new()),
            })
            .collect();
        while records.len() < chunk_rows {
            let Some((record, row)) = next()? else { break };
            if row.iter().all(|cell| cell.trim().is_empty()) {
                continue;
            }
            let Some(time) = clock.time(schema, header[&schema.timestamp], record, &row)? else {
                continue;
            };
            for (((field, index), values), spacing) in schema
                .fields
                .iter()
                .zip(&indexes)
                .zip(&mut values)
                .zip(&mut cadence)
            {
                let value = present(&row, *index, schema);
                match values {
                    Values::Number(column) => {
                        let number = numeric_value(field, value, record)?;
                        if let (Some(spacing), Some(_)) = (spacing, number) {
                            spacing.observe(time);
                        }
                        column.push(number);
                    }
                    Values::Text(column) => column.push(value.map(str::to_owned)),
                }
            }
            records.push(i64::from(record));
            timestamps.push(time);
        }
        if records.is_empty() {
            break;
        }
        let rows = records.len();
        let min = *timestamps.iter().min().unwrap();
        let max = *timestamps.iter().max().unwrap();
        let mut columns = vec![
            Column::new(ROW.into(), records),
            Column::new(TIME.into(), timestamps),
        ];
        for (field, values) in schema.fields.iter().zip(values) {
            let name = field.name.as_str().into();
            columns.push(match values {
                Values::Number(values) => Column::new(name, values),
                Values::Text(values) => Column::new(name, values),
            });
        }
        let mut frame = DataFrame::new(columns)?;
        let filename = format!("{key}-{}.parquet", shards.len());
        let mut file = tempfile::NamedTempFile::new_in(staging)?;
        ParquetWriter::new(file.as_file_mut()).finish(&mut frame)?;
        file.as_file().sync_all()?;
        file.persist(staging.join(&filename))?;
        shards.push(Shard {
            file: filename,
            rows,
            min: Some(min),
            max: Some(max),
            origin: None,
            columns: None,
        });
    }
    if let (true, Some(skipped)) = (shards.is_empty(), clock.skipped()) {
        bail!(
            "All {} readings have local times that do not exist in {}, because the clock \
             moved forward past them (the first is {:?} at source record {})",
            skipped.rows,
            schema.time_zone.map_or_else(
                || "the schema's time zone".to_owned(),
                |zone| zone.to_string()
            ),
            skipped.first_value,
            skipped.first_record,
        );
    }
    ensure!(!shards.is_empty(), "The file contains no data records");
    let field_cadence_ms = schema
        .fields
        .iter()
        .zip(cadence)
        .filter_map(|(field, spacing)| Some((field.name.clone(), spacing?.interval()?)))
        .collect();
    Ok(ImportedRows {
        shards,
        field_cadence_ms,
        skipped_times: clock.skipped(),
    })
}

/// Tags captured from a CSV preamble: names in file order and their unit/info text.
#[derive(Default)]
struct HeaderTags {
    names: Vec<String>,
    info: BTreeMap<String, String>,
    types: BTreeMap<String, MetadataType>,
}

/// Read `name,value,unit/info` rows from a CSV preamble. Returns tag values and the tags.
fn read_header_metadata(
    path: &Path,
    schema: &Schema,
    spec: &HeaderMetadata,
    existing: &BTreeMap<String, String>,
) -> Result<(BTreeMap<String, String>, HeaderTags)> {
    let first = spec.first_row.unwrap_or(1);
    let last = spec
        .last_row
        .unwrap_or_else(|| schema.csv.header_row().saturating_sub(1));
    let mut reader = BufReader::new(File::open(path)?);
    let declarations: BTreeMap<_, _> = spec
        .columns
        .iter()
        .map(|column| (column.name(), column))
        .collect();
    let selected = |key: &str| {
        !spec.exclude.iter().any(|name| name == key)
            && (spec.include.is_empty() || spec.include.iter().any(|name| name == key))
    };
    let mut values = BTreeMap::new();
    let mut header = HeaderTags::default();
    let mut line = Vec::new();
    for number in 1..=last {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        if number < first {
            continue;
        }
        let text = String::from_utf8_lossy(&line);
        let text = text
            .trim_start_matches('\u{feff}')
            .trim_end_matches(['\r', '\n']);
        if text.trim().is_empty() {
            continue;
        }
        let mut csv = csv::ReaderBuilder::new()
            .delimiter(schema.delimiter as u8)
            .has_headers(false)
            .flexible(true)
            .from_reader(text.as_bytes());
        let Some(record) = csv.records().next().transpose()? else {
            continue;
        };
        if record.len() < 2 {
            continue;
        }
        let key = record[0].trim();
        if key.is_empty() || !selected(key) {
            continue;
        }
        let name = format!("{}{key}", spec.prefix);
        ensure!(
            !is_reserved_metadata_name(&name),
            "Header row {number}: {name:?} is a reserved name. Set a header_metadata prefix or exclude it"
        );
        ensure!(
            !existing.keys().any(|tag| tag.eq_ignore_ascii_case(&name))
                && !schema
                    .metadata_columns
                    .iter()
                    .any(|column| column.name().eq_ignore_ascii_case(&name)),
            "Header row {number}: {name:?} duplicates a folder tag or metadata column. Set a header_metadata prefix or exclude it"
        );
        ensure!(
            !values.contains_key(&name),
            "Header row {number}: {name:?} appears more than once. Exclude it or set a header_metadata prefix"
        );
        let value = record[1].trim();
        let value = if schema.missing.iter().any(|missing| missing == value) {
            ""
        } else {
            value
        };
        let note = record
            .iter()
            .skip(2)
            .collect::<Vec<_>>()
            .join(&schema.delimiter.to_string());
        let declaration = declarations.get(key).copied();
        let note = declaration
            .and_then(MetadataColumn::unit)
            .unwrap_or_else(|| strip_parentheses(note.trim()));
        if let Some(declaration) = declaration.and_then(MetadataColumn::declaration) {
            header.types.insert(name.clone(), declaration);
        }
        if !note.is_empty() {
            header.info.insert(name.clone(), note.to_owned());
        }
        header.names.push(name.clone());
        values.insert(name, value.to_owned());
    }
    for column in &spec.columns {
        let key = column.name();
        if !selected(key) {
            continue;
        }
        let name = format!("{}{key}", spec.prefix);
        if values.contains_key(&name) {
            continue;
        }
        ensure!(
            !existing.keys().any(|tag| tag.eq_ignore_ascii_case(&name)),
            "Header metadata column {name:?} duplicates a folder or scan tag"
        );
        if let Some(declaration) = column.declaration() {
            header.types.insert(name.clone(), declaration);
        }
        if let Some(unit) = column.unit() {
            header.info.insert(name.clone(), unit.to_owned());
        }
        header.names.push(name.clone());
        values.insert(name, String::new());
    }
    Ok((values, header))
}

/// Remove one pair of parentheses that wraps the whole text.
fn strip_parentheses(text: &str) -> &str {
    let Some(inner) = text
        .strip_prefix('(')
        .and_then(|text| text.strip_suffix(')'))
    else {
        return text;
    };
    let mut depth = 0_i32;
    for character in inner.chars() {
        match character {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if depth < 0 {
            return text;
        }
    }
    if depth == 0 {
        inner.trim()
    } else {
        text
    }
}

#[derive(Clone, Copy)]
struct Input<'a> {
    header: &'a HeaderTags,
    all_variables: bool,
    cancellation: &'a ScanCancellation,
    workspace: &'a Path,
    absolute: &'a Path,
    relative: &'a str,
    fingerprint: &'a cache::Fingerprint,
    tags: &'a BTreeMap<String, String>,
    db: &'a rusqlite::Connection,
    /// Check after each source that the file did not change while it was
    /// read. A zip of many sources checks once at the end instead.
    check_each: bool,
}

impl Input<'_> {
    /// The cache key of the source `schema` reads from this input. With all
    /// variables, `schema` already has the extra fields.
    fn source_key(
        &self,
        schema: &Schema,
        sheet: &Option<String>,
        header_identity: Option<&str>,
    ) -> Result<String> {
        let base_key = (
            PARSER_VERSION,
            self.relative,
            sheet,
            self.fingerprint.hash.as_str(),
            schema,
            self.tags,
        );
        if self.all_variables {
            digest(&("all_variables", base_key, header_identity))
        } else if header_identity.is_none() {
            digest(&base_key)
        } else {
            digest(&(base_key, header_identity))
        }
    }

    /// The source imported before under `key`, if its shards are still there.
    fn cached_source(&self, key: &str) -> Result<Option<Source>> {
        let cached: Option<String> = self
            .db
            .query_row(
                "SELECT payload FROM imported_sources WHERE id = ?1",
                [key],
                |row| row.get(0),
            )
            .optional()?;
        let Some(cached) = cached else {
            return Ok(None);
        };
        let mut source: Source = serde_json::from_str(&cached)?;
        // Catalog entries from before content hashes were kept lack them.
        source.content_hash = Some(self.fingerprint.hash.clone());
        source.imported_from = Some(self.absolute.to_owned());
        Ok(source
            .shards
            .iter()
            .all(|s| self.workspace.join("parquet").join(&s.file).is_file())
            .then_some(source))
    }

    fn ingest(
        &self,
        schema: &Schema,
        sheet: Option<String>,
        header: &BTreeMap<String, usize>,
        header_identity: Option<&str>,
        mut next: impl FnMut() -> Result<Option<(u32, Vec<String>)>>,
    ) -> Result<Source> {
        let expanded;
        let schema = if self.all_variables {
            expanded = schema_with_extra_fields(schema, header);
            &expanded
        } else {
            schema
        };
        let key = self.source_key(schema, &sheet, header_identity)?;
        let upas_volume_m3 = if schema.id.eq_ignore_ascii_case("upas") && sheet.is_none() {
            upas_preamble_volume(self.absolute, schema)?
        } else {
            None
        };
        if let Some(mut source) = self.cached_source(&key)? {
            source.upas_volume_m3 = upas_volume_m3;
            return Ok(source);
        }
        let cache = self.workspace.join("parquet");
        let staging = tempfile::tempdir_in(&cache)?;
        let ImportedRows {
            mut shards,
            field_cadence_ms,
            skipped_times,
        } = import_rows(staging.path(), &key, schema, header, || {
            self.cancellation.check()?;
            next()
        })?;
        if self.all_variables {
            let columns: Vec<_> = schema
                .fields
                .iter()
                .map(|field| field.name.clone())
                .collect();
            for shard in &mut shards {
                shard.columns = Some(columns.clone());
            }
        }
        if self.check_each {
            self.fingerprint
                .check_imported(self.absolute, self.cancellation)?;
        }
        self.cancellation.check()?;
        for shard in &shards {
            fs::rename(staging.path().join(&shard.file), cache.join(&shard.file))?;
        }
        let source = Source {
            key,
            path: self.relative.into(),
            sheet,
            schema: schema.clone(),
            tags: self.tags.clone(),
            source_time_zone: None,
            upas_volume_m3,
            shards,
            original_identifier: None,
            imported_bounds: None,
            field_cadence_ms: Some(field_cadence_ms),
            header_tags: self.header.names.clone(),
            tag_info: self.header.info.clone(),
            tag_types: self.header.types.clone(),
            scan_tags: Vec::new(),
            length_ms: None,
            median_gap_ms: None,
            skipped_times,
            content_hash: Some(self.fingerprint.hash.clone()),
            imported_from: Some(self.absolute.to_owned()),
        };
        self.db.execute(
            "INSERT OR REPLACE INTO imported_sources (id, payload) VALUES (?1, ?2)",
            params![source.key, serde_json::to_string(&source)?],
        )?;
        Ok(source)
    }

    fn csv(&self, schemas: &[Schema], forced: bool) -> Result<Source> {
        let mut candidates = Vec::new();
        for schema in schemas
            .iter()
            .filter(|schema| schema.sheet.is_none() && schema.sums_export.is_none())
        {
            match resolve_csv_header(self.absolute, schema) {
                Ok((header, inherited)) => candidates.push((schema, header, inherited)),
                Err(error) if forced => return Err(error),
                Err(_) => {}
            }
        }
        let schema = choose(candidates.iter().map(|(schema, _, _)| *schema).collect())?;
        let (_, header, inherited) = candidates.pop().unwrap();
        let columns = header_map(header.clone())?;
        let header_identity = inherited.then(|| digest(&header)).transpose()?;
        let mut reader = csv_at(self.absolute, schema, schema.csv.data_row())?;
        let (merged, captured);
        let input = match &schema.csv.header_metadata {
            Some(spec) => {
                let (values, names) = read_header_metadata(self.absolute, schema, spec, self.tags)?;
                let mut tags = self.tags.clone();
                tags.extend(values);
                merged = tags;
                captured = names;
                Input {
                    tags: &merged,
                    header: &captured,
                    ..*self
                }
            }
            None => *self,
        };
        input.ingest(schema, None, &columns, header_identity.as_deref(), || {
            next_import_csv(&mut reader, schema, header.len())
        })
    }

    fn excel(
        &self,
        schemas: &[Schema],
        sources: &mut Vec<Source>,
        issues: &mut Vec<Issue>,
        file: &Path,
        decisions: &[ImportRepair],
    ) -> Result<()> {
        let mut book: Xlsx<_> = open_workbook(self.absolute)?;
        for sheet in book.sheet_names() {
            self.cancellation.check()?;
            let input = ScanInput {
                file: file.to_owned(),
                sheet: Some(sheet.clone()),
            };
            let imported = (|| {
                let (schemas, forced) = decided_schemas(schemas, &input, decisions)?;
                let mut reader = ExcelRows {
                    reader: book.worksheet_cells_reader(&sheet)?,
                    pending: None,
                    exhausted: false,
                };
                let (_, header) = reader.next()?.context("Missing worksheet header")?;
                let header = header_map(header)?;
                if forced {
                    ensure!(
                        schemas[0].sheet.as_ref().is_none_or(|name| name == &sheet),
                        "The selected schema applies to a different worksheet"
                    );
                    validate_header(&schemas[0], &header)?;
                }
                let schema = choose(
                    schemas
                        .iter()
                        .filter(|s| {
                            s.sheet.as_ref().is_none_or(|name| name == &sheet)
                                && s.sums_export.is_none()
                                && matches(s, &header)
                        })
                        .collect(),
                )?;
                self.ingest(schema, Some(sheet.clone()), &header, None, || reader.next())
            })();
            match imported {
                Ok(source) => include_source(source, input, decisions, sources, issues),
                Err(error) if error.is::<ScanCancelled>() => return Err(error),
                Err(error) => issues.push(Issue {
                    path: format!("{} [{sheet}]", self.relative),
                    detail: format!("{error:#}"),
                    input: Some(input),
                    clock_unset: false,
                }),
            }
        }
        Ok(())
    }
}

pub fn scan(root: &Path, workspace: &Path, config: &Config) -> Result<Revision> {
    scan_with_progress(root, workspace, config, |_| {})
}

#[derive(Debug)]
pub enum ScanProgress {
    Discovered {
        total: usize,
    },
    Started {
        path: String,
    },
    Processed {
        path: String,
        sources: usize,
        issues: usize,
    },
    Issue {
        path: String,
        detail: String,
    },
    /// Missions imported so far from a SUMs export zip.
    Missions {
        path: String,
        done: usize,
        total: usize,
    },
}

pub fn scan_with_progress(
    root: &Path,
    workspace: &Path,
    config: &Config,
    progress: impl FnMut(ScanProgress),
) -> Result<Revision> {
    scan_cancellable(
        root,
        workspace,
        config,
        &ScanCancellation::default(),
        progress,
    )
}

pub fn scan_cancellable(
    root: &Path,
    workspace: &Path,
    config: &Config,
    cancellation: &ScanCancellation,
    progress: impl FnMut(ScanProgress),
) -> Result<Revision> {
    scan_with_metadata(root, workspace, config, &[], cancellation, progress)
}

pub fn scan_with_metadata(
    root: &Path,
    workspace: &Path,
    config: &Config,
    metadata: &[(String, String)],
    cancellation: &ScanCancellation,
    progress: impl FnMut(ScanProgress),
) -> Result<Revision> {
    scan_with_options(
        root,
        workspace,
        config,
        ScanOptions {
            metadata,
            ..ScanOptions::default()
        },
        cancellation,
        progress,
    )
}

#[derive(Default)]
pub struct ScanOptions<'a> {
    pub metadata: &'a [(String, String)],
    pub all_variables: bool,
    /// Optional analysis zone for the scanned sources.
    pub source_time_zone: Option<chrono_tz::Tz>,
    /// Calculate source length from the median gap instead of summing non-gap intervals.
    pub median_gap_length: bool,
    pub repair: Option<&'a ImportRepair>,
    /// Hash every candidate source file, regardless of cached file metadata.
    pub verify_contents: bool,
    /// Asked, while scanning, which processors' events to mark in a SUMs
    /// export that has several. Without it, all of them are.
    pub choose_processors: Option<ChooseProcessors<'a>>,
    /// Missions already in the dataset (upper-case IDs), which the scan skips.
    pub known_missions: Option<&'a BTreeSet<String>>,
    /// Told, from the import threads, how many missions of a SUMs export are done.
    pub mission_progress: Option<MissionProgress<'a>>,
}

/// Asks which processors' events to mark, and returns the chosen ones.
pub type ChooseProcessors<'a> = &'a (dyn Fn(&ProcessorQuestion) -> Result<Vec<String>> + Sync);
/// Told of progress from the threads importing a SUMs export.
pub type MissionProgress<'a> = &'a (dyn Fn(ScanProgress) + Sync);

struct ScanFiles<'a> {
    root: &'a Path,
    workspace: &'a Path,
    config: &'a Config,
    decisions: &'a [ImportRepair],
    cancellation: &'a ScanCancellation,
    all_variables: bool,
    verify_contents: bool,
    /// The processors chosen for each SUMs export with several.
    processors: BTreeMap<PathBuf, Vec<String>>,
    mission_progress: Option<MissionProgress<'a>>,
}

impl ScanFiles<'_> {
    fn process(
        &self,
        db: &rusqlite::Connection,
        path: &Path,
        extension: &str,
    ) -> Result<(Vec<Source>, Vec<Issue>)> {
        self.cancellation.check()?;
        let relative = path.strip_prefix(self.root)?;
        let tags = self
            .config
            .tag_levels
            .iter()
            .zip(relative.parent().context("Missing source folder")?.iter())
            .map(|(name, value)| {
                let tag = if value == "_" {
                    String::new()
                } else {
                    value.to_string_lossy().into_owned()
                };
                (name.clone(), tag)
            })
            .collect();
        let path_label = portable(relative);
        let repair_input = ScanInput {
            file: relative.to_owned(),
            sheet: None,
        };
        let mut sources = Vec::new();
        let mut issues = Vec::new();
        let result = (|| {
            let (schemas, forced) =
                decided_schemas(&self.config.schemas, &repair_input, self.decisions)?;
            let fingerprint =
                cache::Fingerprint::read(db, path, self.verify_contents, self.cancellation)?;
            let input = Input {
                header: &HeaderTags::default(),
                all_variables: self.all_variables,
                cancellation: self.cancellation,
                workspace: self.workspace,
                absolute: path,
                relative: &path_label,
                fingerprint: &fingerprint,
                tags: &tags,
                db,
                check_each: true,
            };
            if extension == "zip" {
                input.sums(
                    &schemas,
                    sums::ExportOptions {
                        file: relative,
                        decisions: self.decisions,
                        processors: self.processors.get(path).map(Vec::as_slice),
                        progress: self.mission_progress,
                    },
                    &mut sources,
                    &mut issues,
                )?;
            } else if extension == "xlsx" {
                input.excel(
                    &schemas,
                    &mut sources,
                    &mut issues,
                    relative,
                    self.decisions,
                )?;
            } else {
                let source = input.csv(&schemas, forced)?;
                include_source(
                    source,
                    repair_input.clone(),
                    self.decisions,
                    &mut sources,
                    &mut issues,
                );
            }
            if let Err(error) = fingerprint.check_unchanged(path) {
                sources.clear();
                issues.clear();
                return Err(error);
            }
            Ok::<(), anyhow::Error>(())
        })();
        if let Err(error) = result {
            if error.is::<ScanCancelled>() {
                return Err(error);
            }
            issues.push(Issue {
                path: path_label,
                detail: format!("{error:#}"),
                input: Some(repair_input),
                clock_unset: false,
            });
        }
        Ok((sources, issues))
    }
}

pub fn scan_with_options(
    root: &Path,
    workspace: &Path,
    config: &Config,
    options: ScanOptions<'_>,
    cancellation: &ScanCancellation,
    mut progress: impl FnMut(ScanProgress),
) -> Result<Revision> {
    cancellation.check()?;
    let mut names: BTreeSet<_> = config
        .tag_levels
        .iter()
        .map(|name| name.to_lowercase())
        .collect();
    names.extend(
        [
            IDENTIFIER,
            SENSOR,
            "timestamp",
            "start",
            "end",
            ELAPSED,
            "source",
            "source_record",
        ]
        .map(str::to_owned),
    );
    for schema in &config.schemas {
        names.extend(
            schema
                .metadata_columns
                .iter()
                .map(|column| column.name().to_lowercase()),
        );
    }
    let mut metadata_tags = BTreeMap::new();
    for (name, value) in options.metadata {
        let name = name.trim();
        let value = value.trim();
        ensure!(
            !name.is_empty() && !value.is_empty(),
            "Enter a name and value for each scan tag"
        );
        ensure!(names.insert(name.to_lowercase()), "Scan tag {name:?} duplicates a folder tag, a schema metadata column, another scan tag, or the generated identifier");
        metadata_tags.insert(name.to_owned(), value.to_owned());
    }
    let root = root.canonicalize().context("Open source folder")?;
    ensure!(root.is_dir(), "Source path must be a folder");
    let mut db = catalog(workspace)?;
    let workspace = workspace.canonicalize()?;
    ensure!(
        root != workspace,
        "Choose a cache folder separate from the source folder"
    );
    fs::create_dir_all(workspace.join("parquet"))?;
    let root_key = serde_json::to_string(&root)?;
    let previous_decisions: Option<String> = db
        .query_row(
            "SELECT payload FROM import_decisions WHERE root = ?1",
            [&root_key],
            |row| row.get(0),
        )
        .optional()?;
    let mut decisions: Vec<ImportRepair> = previous_decisions
        .as_deref()
        .map(serde_json::from_str)
        .transpose()?
        .unwrap_or_default();
    if let Some(repair) = options.repair {
        let path = repair_path(&root, &repair.input)?;
        ensure!(path.is_file(), "Source file is unavailable");
        if let Some(ImportDecision::UseSettings {
            schema,
            utc_offset_minutes,
            time_zone,
            ..
        }) = &repair.decision
        {
            if let Some((id, version)) = schema {
                ensure!(
                    config
                        .schemas
                        .iter()
                        .any(|s| &s.id == id && s.version == *version),
                    "The selected schema is unavailable"
                );
            }
            ensure!(
                time_zone.is_none() || utc_offset_minutes.is_none(),
                "Choose a time zone or a fixed UTC offset"
            );
            ensure!(
                utc_offset_minutes.is_none_or(|offset| (-1439..=1439).contains(&offset)),
                "Invalid UTC offset"
            );
        }
        decisions.retain(|existing| existing.input != repair.input);
        if repair.decision.is_some() {
            decisions.push(repair.clone());
        }
        decisions
            .sort_by(|a, b| (&a.input.file, &a.input.sheet).cmp(&(&b.input.file, &b.input.sheet)));
    }
    let mut sources = Vec::new();
    let mut issues = Vec::new();
    let mut files = Vec::new();
    for entry in WalkDir::new(&root)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| e.path() != workspace)
    {
        cancellation.check()?;
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                let issue = Issue {
                    path: error
                        .path()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default(),
                    detail: error.to_string(),
                    input: None,
                    clock_unset: false,
                };
                progress(ScanProgress::Issue {
                    path: issue.path.clone(),
                    detail: issue.detail.clone(),
                });
                issues.push(issue);
                continue;
            }
        };
        let path = entry.path();
        if !entry.file_type().is_file() {
            continue;
        }
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(extension.as_str(), "csv" | "txt" | "xlsx" | "zip") {
            continue;
        }
        files.push((entry.into_path(), extension));
    }
    progress(ScanProgress::Discovered { total: files.len() });
    // Ask which processors to use in exports with several, before importing.
    let mut processors = BTreeMap::new();
    if config.schemas.iter().any(|schema| {
        schema
            .sums_export
            .as_ref()
            .is_some_and(|sums| sums.events.is_some())
    }) {
        for (path, extension) in &files {
            cancellation.check()?;
            if extension != "zip" {
                continue;
            }
            // An unreadable zip is reported when it is imported.
            let Ok(Some(found)) = sums::processors(path) else {
                continue;
            };
            if found.len() < 2 {
                continue;
            }
            let chosen = match options.choose_processors {
                Some(choose) => choose(&ProcessorQuestion {
                    path: portable(path.strip_prefix(&root)?),
                    processors: found,
                })?,
                None => found.into_iter().map(|processor| processor.name).collect(),
            };
            cancellation.check()?;
            processors.insert(path.clone(), chosen);
        }
    }
    let scan_files = ScanFiles {
        root: &root,
        workspace: &workspace,
        config,
        decisions: &decisions,
        cancellation,
        all_variables: options.all_variables,
        verify_contents: options.verify_contents || options.repair.is_some(),
        processors,
        mission_progress: options.mission_progress,
    };
    let workers = std::thread::available_parallelism()
        .map_or(1, |count| count.get())
        .min(MAX_SCAN_WORKERS)
        .min(files.len().max(1));
    let pool = (workers > 1)
        .then(|| rayon::ThreadPoolBuilder::new().num_threads(workers).build())
        .transpose()?;
    // Publish progress and outcomes in discovery order, independently of worker completion.
    for batch in files.chunks(workers) {
        for (path, _) in batch {
            cancellation.check()?;
            progress(ScanProgress::Started {
                path: portable(path.strip_prefix(&root)?),
            });
        }
        cancellation.check()?;
        let outcomes = if let Some(pool) = &pool {
            pool.install(|| {
                batch
                    .par_iter()
                    .map(|(path, extension)| {
                        cancellation.check()?;
                        let connection = catalog(&workspace)?;
                        scan_files.process(&connection, path, extension)
                    })
                    .collect::<Vec<_>>()
            })
        } else {
            batch
                .iter()
                .map(|(path, extension)| scan_files.process(&db, path, extension))
                .collect()
        };
        for ((path, _), outcome) in batch.iter().zip(outcomes) {
            cancellation.check()?;
            let (file_sources, file_issues) = outcome?;
            progress(ScanProgress::Processed {
                path: portable(path.strip_prefix(&root)?),
                sources: file_sources.len(),
                issues: file_issues.len(),
            });
            sources.extend(file_sources);
            for issue in file_issues {
                progress(ScanProgress::Issue {
                    path: issue.path.clone(),
                    detail: issue.detail.clone(),
                });
                issues.push(issue);
            }
        }
    }
    cancellation.check()?;
    if let Some(repair) = options.repair {
        if matches!(repair.decision, Some(ImportDecision::UseSettings { .. })) {
            if let Some(issue) = issues
                .iter()
                .find(|issue| issue.input.as_ref() == Some(&repair.input))
            {
                bail!(
                    "Import settings did not resolve {}: {}",
                    issue.path,
                    issue.detail
                );
            }
            ensure!(
                sources
                    .iter()
                    .any(|source| Path::new(&source.path) == repair.input.file
                        && source.sheet == repair.input.sheet),
                "The selected source file or worksheet was not imported"
            );
        }
    }
    skip_repeated_missions(&mut sources, &mut issues, options.known_missions);
    // File-level offsets determine cached timestamps without changing the dataset schema.
    for source in &mut sources {
        if let Some(schema) = config
            .schemas
            .iter()
            .find(|schema| schema.id == source.schema.id && schema.version == source.schema.version)
        {
            source.schema.utc_offset_minutes = schema.utc_offset_minutes;
            source.schema.time_zone = schema.time_zone;
        }
    }
    if options.all_variables {
        let mut fields = BTreeMap::<_, BTreeMap<_, _>>::new();
        for source in &sources {
            let union = fields
                .entry((source.schema.id.clone(), source.schema.version))
                .or_default();
            for field in &source.schema.fields {
                union
                    .entry(field.name.clone())
                    .or_insert_with(|| field.clone());
            }
        }
        for source in &mut sources {
            let union = &fields[&(source.schema.id.clone(), source.schema.version)];
            let declared = &config
                .schemas
                .iter()
                .find(|schema| {
                    schema.id == source.schema.id && schema.version == source.schema.version
                })
                .expect("source matched a configured schema")
                .fields;
            let names: BTreeSet<_> = declared.iter().map(|field| &field.name).collect();
            source.schema.fields = declared
                .iter()
                .cloned()
                .chain(
                    union
                        .iter()
                        .filter(|(name, _)| !names.contains(name))
                        .map(|(_, field)| field.clone()),
                )
                .collect();
        }
    }
    let (mut sources, disagreements) = concatenate_sources(sources)?;
    issues.extend(disagreements);
    for source in &mut sources {
        source.source_time_zone = options.source_time_zone;
        for name in metadata_tags.keys() {
            ensure!(
                !source.tags.keys().any(|tag| tag.eq_ignore_ascii_case(name)),
                "Scan tag {name:?} duplicates header metadata in {}",
                source.path
            );
        }
        // Folder tags come first (those that apply to this source), then the scan's own tags.
        source.scan_tags = config
            .tag_levels
            .iter()
            .filter(|name| source.tags.contains_key(*name))
            .cloned()
            .chain(
                options
                    .metadata
                    .iter()
                    .map(|(name, _)| name.trim().to_owned()),
            )
            .collect();
        source.tags.extend(metadata_tags.clone());
        for column in &source.schema.metadata_columns {
            let name = column.name();
            source.tags.entry(name.to_owned()).or_default();
            if let Some(declaration) = column.declaration() {
                source.tag_types.insert(name.to_owned(), declaration);
            }
            if let Some(unit) = column.unit() {
                source.tag_info.insert(name.to_owned(), unit.to_owned());
            }
        }
        // Calculated columns use the metadata known at scan time, such as
        // header rows; Dataset → Evaluate columns updates them later.
        crate::calculated::add_to_source(&workspace, source)?;
        // Compute timing after any folder concatenation, including for cached imports.
        let timing = cache::source_timing(
            &db,
            &workspace,
            source,
            options.median_gap_length,
            cancellation,
        )?;
        source.length_ms = timing.length_ms;
        source.median_gap_ms = timing.median_gap_ms;
        // Combined sources and older import caches have no cadence for this shard set.
        if source.field_cadence_ms.is_none() {
            source.field_cadence_ms = Some(crate::cadence::load(
                &db,
                &workspace,
                source,
                source
                    .schema
                    .fields
                    .iter()
                    .filter(|field| field.kind == Kind::Number && field.sampling_seconds.is_none())
                    .map(|field| field.name.as_str()),
                || cancellation.check(),
            )?);
        }
    }
    let settings = ScanSettings {
        root,
        config: config.clone(),
        metadata: options.metadata.to_vec(),
        all_variables: options.all_variables,
        source_time_zone: options.source_time_zone,
        median_gap_length: options.median_gap_length,
    };
    // A metadata column's type applies to every source; values that can't
    // be read as it are kept as written and listed.
    issues.extend(crate::model::adopt_metadata_types(&mut sources, 0)?);
    let id = digest(&(&settings, &sources, &issues, &decisions))?;
    let mut revision = Revision {
        id,
        sources,
        issues,
        scan_settings: Some(settings),
        import_decisions: decisions,
        columns: None,
    };
    cancellation.check()?;
    let transaction = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if options.repair.is_some() {
        let current: Option<String> = transaction
            .query_row(
                "SELECT payload FROM import_decisions WHERE root = ?1",
                [&root_key],
                |row| row.get(0),
            )
            .optional()?;
        ensure!(
            current == previous_decisions,
            "Import settings changed in another scan. Rescan and retry."
        );
    }
    transaction.execute(
        "INSERT OR IGNORE INTO revisions (id, payload) VALUES (?1, ?2)",
        params![revision.id, serde_json::to_string(&revision)?],
    )?;
    if options.repair.is_some() {
        transaction.execute(
            "INSERT OR REPLACE INTO import_decisions (root, payload) VALUES (?1, ?2)",
            params![root_key, serde_json::to_string(&revision.import_decisions)?],
        )?;
    }
    revision.add_identifiers()?;
    transaction.commit()?;
    Ok(revision)
}

fn schema_with_extra_fields(schema: &Schema, header: &BTreeMap<String, usize>) -> Schema {
    let mut expanded = schema.clone();
    let reserved = [
        TIME,
        ROW,
        IDENTIFIER,
        "timestamp_utc",
        "source",
        "source_record",
        "interval_start_utc",
        "weekday",
        "group",
        "statistics",
    ];
    let mut prefix = "extra:".to_owned();
    while schema
        .fields
        .iter()
        .any(|field| field.name.starts_with(&prefix))
    {
        prefix.push(':');
    }
    for source in header.keys() {
        if source == &schema.timestamp || schema.fields.iter().any(|field| &field.source == source)
        {
            continue;
        }
        let name = if source.starts_with(&prefix)
            || reserved
                .iter()
                .any(|reserved| reserved.eq_ignore_ascii_case(source))
            || schema
                .fields
                .iter()
                .any(|field| field.name.eq_ignore_ascii_case(source))
        {
            format!("{prefix}{source}")
        } else {
            source.clone()
        };
        expanded.fields.push(Field {
            name,
            source: source.clone(),
            kind: Kind::Text,
            optional: true,
            simplified_view: false,
            unit: String::new(),
            sampling_seconds: None,
        });
    }
    expanded
}

/// Keep one source per SUMs mission: a mission already in the dataset, or
/// imported earlier in this scan (in discovery order), is skipped and listed.
fn skip_repeated_missions(
    sources: &mut Vec<Source>,
    issues: &mut Vec<Issue>,
    known: Option<&BTreeSet<String>>,
) {
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    sources.retain(|source| {
        if source.schema.sums_export.is_none() {
            return true;
        }
        let Some(mission) = source.tags.get("mission_id").map(|id| id.to_uppercase()) else {
            return true;
        };
        let label = format!(
            "{} [{}]",
            source.path,
            source.sheet.as_deref().unwrap_or_default()
        );
        let detail = if known.is_some_and(|known| known.contains(&mission)) {
            "This mission is already in the dataset, so it was skipped".to_owned()
        } else if let Some(first) = seen.get(&mission) {
            format!(
                "This mission was imported from {first} earlier in this scan, so it was skipped"
            )
        } else {
            seen.insert(mission, label);
            return true;
        };
        issues.push(Issue {
            path: label,
            detail,
            input: None,
            clock_unset: false,
        });
        false
    });
}

/// Join the sources of a folder whose schema concatenates by folder into
/// one source per folder. Tags the files agree on are kept; where they
/// disagree the first file's value is kept and the disagreement is listed.
/// Types, units and skipped readings are merged.
fn concatenate_sources(sources: Vec<Source>) -> Result<(Vec<Source>, Vec<Issue>)> {
    let mut output = Vec::new();
    let mut folders: BTreeMap<_, Vec<Source>> = BTreeMap::new();
    for source in sources {
        if !source.schema.csv.concatenate_by_folder || source.sheet.is_some() {
            output.push(source);
            continue;
        }
        let folder = portable(Path::new(&source.path).parent().unwrap_or(Path::new("")));
        let group = (source.schema.id.clone(), source.schema.version, folder);
        folders.entry(group).or_default().push(source);
    }
    let mut issues = Vec::new();
    for (group, mut members) in folders {
        members.sort_by(|a, b| a.path.cmp(&b.path));
        let folder = &group.2;
        let path = if folder.is_empty() {
            ".".to_owned()
        } else {
            folder.clone()
        };
        let file_name = |source: &Source| {
            Path::new(&source.path).file_name().map_or_else(
                || source.path.clone(),
                |name| name.to_string_lossy().into_owned(),
            )
        };
        // Each tag's non-blank values, by file, in file order.
        let mut values: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
        for member in &members {
            for (name, value) in &member.tags {
                let entry = values.entry(name.clone()).or_default();
                if !value.trim().is_empty() {
                    entry.push((file_name(member), value.clone()));
                }
            }
        }
        let mut tags = BTreeMap::new();
        for (name, found) in values {
            let first = found
                .first()
                .map(|(_, value)| value.clone())
                .unwrap_or_default();
            if found.iter().any(|(_, value)| *value != first) {
                let listed = found
                    .iter()
                    .map(|(file, value)| format!("{file} {value:?}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                issues.push(Issue {
                    path: path.clone(),
                    detail: format!(
                        "The files in this folder disagree on {name}: {listed}. The first value is kept."
                    ),
                    input: None,
                    clock_unset: false,
                });
            }
            tags.insert(name, first);
        }
        let mut header_tags = Vec::new();
        let mut tag_info = BTreeMap::new();
        let mut tag_types = BTreeMap::new();
        let mut skipped_times: Option<SkippedTimes> = None;
        let mut shards = Vec::new();
        let mut hashes = Vec::new();
        let imported_from = members[0]
            .imported_from
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        let schema = members[0].schema.clone();
        for member in members {
            for name in member.header_tags {
                if !header_tags.contains(&name) {
                    header_tags.push(name);
                }
            }
            for (name, info) in member.tag_info {
                tag_info.entry(name).or_insert(info);
            }
            for (name, declaration) in member.tag_types {
                tag_types.entry(name).or_insert(declaration);
            }
            if let Some(skipped) = member.skipped_times {
                match &mut skipped_times {
                    Some(total) => total.rows += skipped.rows,
                    None => skipped_times = Some(skipped),
                }
            }
            hashes.push(member.content_hash.clone());
            for mut shard in member.shards {
                shard.origin = Some(ShardOrigin {
                    key: member.key.clone(),
                    path: member.path.clone(),
                });
                shards.push(shard);
            }
        }
        shards.sort_by_key(|shard| shard.min);
        // The folder's contents, whatever the files are called or where
        // the folder is.
        hashes.sort();
        let content_hash = hashes
            .iter()
            .all(Option::is_some)
            .then(|| digest(&("concatenated_v1", &hashes)))
            .transpose()?;
        output.push(Source {
            key: digest(&group)?,
            path,
            sheet: None,
            schema,
            tags,
            source_time_zone: None,
            upas_volume_m3: None,
            shards,
            original_identifier: None,
            imported_bounds: None,
            field_cadence_ms: None,
            header_tags,
            tag_info,
            tag_types,
            scan_tags: Vec::new(),
            length_ms: None,
            median_gap_ms: None,
            skipped_times,
            content_hash,
            imported_from,
        });
    }
    output.sort_by(|a, b| a.path.cmp(&b.path));
    Ok((output, issues))
}

pub fn propose(
    path: &Path,
    timestamp: &str,
    tag_levels: Vec<String>,
    sheet: Option<&str>,
    delimiter: char,
) -> Result<String> {
    propose_with_layout(
        path,
        timestamp,
        tag_levels,
        sheet,
        delimiter,
        CsvLayout::default(),
    )
}

fn propose_with_layout(
    path: &Path,
    timestamp: &str,
    tag_levels: Vec<String>,
    sheet: Option<&str>,
    delimiter: char,
    layout: CsvLayout,
) -> Result<String> {
    ensure!(
        delimiter.is_ascii() && !matches!(delimiter, '\r' | '\n' | '\0' | '"'),
        "Invalid delimiter"
    );
    let (header, samples, sheet) = if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("xlsx"))
    {
        let mut book: Xlsx<_> = open_workbook(path)?;
        let sheet = sheet
            .map(str::to_owned)
            .or_else(|| book.sheet_names().into_iter().next())
            .context("Workbook has no sheets")?;
        let mut reader = ExcelRows {
            reader: book.worksheet_cells_reader(&sheet)?,
            pending: None,
            exhausted: false,
        };
        let (_, header) = reader.next()?.context("Missing worksheet header")?;
        let mut samples = Vec::new();
        for _ in 0..100 {
            let Some((_, row)) = reader.next()? else {
                break;
            };
            samples.push(row);
        }
        (header, samples, Some(sheet))
    } else {
        ensure!(
            layout.header_row() > 0 && layout.data_row() > layout.header_row(),
            "CSV data row must follow its one-based header row"
        );
        let mut reader = csv_at_delimiter(path, delimiter as u8, layout.header_row())?;
        let header = next_csv(&mut reader)?.context("Missing CSV header")?;
        let mut reader = csv_at_delimiter(path, delimiter as u8, layout.data_row())?;
        let mut samples = Vec::new();
        for _ in 0..100 {
            let Some(row) = next_csv(&mut reader)? else {
                break;
            };
            samples.push(row);
        }
        (header, samples, None)
    };
    let map = header_map(header)?;
    ensure!(
        map.contains_key(timestamp),
        "Timestamp header {timestamp:?} is unavailable. Available headers: {}",
        map.keys().cloned().collect::<Vec<_>>().join(", ")
    );
    let mut columns: Vec<_> = map.into_iter().collect();
    columns.sort_by_key(|(_, index)| *index);
    let fields = columns
        .into_iter()
        .filter(|(name, _)| name != timestamp)
        .map(|(name, index)| {
            let mut values = samples
                .iter()
                .filter_map(|row| row.get(index).map(|v| v.trim()))
                .filter(|v| !v.is_empty())
                .peekable();
            let kind = if values.peek().is_some() && values.all(|v| finite(v).is_ok()) {
                Kind::Number
            } else {
                Kind::Text
            };
            Field {
                source: name.clone(),
                name,
                kind,
                optional: false,
                simplified_view: false,
                unit: String::new(),
                sampling_seconds: None,
            }
        })
        .collect();
    let schema = Schema {
        id: "new-sensor".into(),
        version: 1,
        timestamp: timestamp.into(),
        timestamp_format: None,
        sampling_seconds: None,
        metadata_columns: Vec::new(),
        calculated_columns: Vec::new(),
        utc_offset_minutes: 0,
        time_zone: None,
        delimiter,
        sheet,
        missing: Vec::new(),
        fields,
        csv: layout,
        sums_export: None,
        unprefixed: false,
    };
    Ok(toml::to_string_pretty(&Config {
        tag_levels,
        schemas: vec![schema],
    })?)
}

/// A path below the scanned folder, written with `/` on every system, so a
/// dataset reads the same wherever it was made.
fn portable(path: &Path) -> String {
    path.components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_concatenation_keeps_agreed_tags_and_lists_disagreements() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("logs");
        fs::create_dir_all(root.join("home/kitchen"))?;
        for (name, value) in [("a.csv", 1), ("b.csv", 2)] {
            fs::write(
                root.join("home/kitchen").join(name),
                format!("timestamp,pm25\n2026-01-05T0{value}:00:00Z,{value}\n"),
            )?;
        }
        let config = Config::load(Path::new("demo/schemas.toml"))?;
        let mut sources = scan(&root, &temp.path().join("cache"), &config)?.sources;
        assert_eq!(sources.len(), 2);
        for source in &mut sources {
            source.schema.csv.concatenate_by_folder = true;
            source.tags.remove(IDENTIFIER);
        }
        let (a, b) = (0, 1);
        sources[a].tags.insert("operator".into(), "bof".into());
        sources[b].tags.insert("operator".into(), "Bof".into());
        sources[a].tags.insert("note".into(), String::new());
        sources[b]
            .tags
            .insert("note".into(), "filter changed".into());
        sources[a].tag_types.insert(
            "weight".into(),
            MetadataType {
                kind: Kind::Number,
                unit: None,
            },
        );
        sources[b].tag_info.insert("weight".into(), "kg".into());
        sources[a].skipped_times = Some(SkippedTimes {
            rows: 2,
            first_record: 4,
            first_value: "2026-03-29T01:00:00".into(),
        });
        sources[b].skipped_times = Some(SkippedTimes {
            rows: 3,
            first_record: 2,
            first_value: "2026-03-29T01:30:00".into(),
        });
        let reversed: Vec<_> = sources.iter().rev().cloned().collect();
        let (joined, issues) = concatenate_sources(sources)?;
        assert_eq!(joined.len(), 1);
        let source = &joined[0];
        assert_eq!(source.path, "home/kitchen");
        assert_eq!(source.tags["room"], "kitchen");
        assert_eq!(source.tags["operator"], "bof");
        assert_eq!(source.tags["note"], "filter changed");
        assert_eq!(source.tag_types["weight"].kind, Kind::Number);
        assert_eq!(source.tag_info["weight"], "kg");
        let skipped = source.skipped_times.as_ref().unwrap();
        assert_eq!((skipped.rows, skipped.first_record), (5, 4));
        assert_eq!(source.shards.len(), 2);
        assert_eq!(issues.len(), 1, "{issues:?}");
        assert_eq!(issues[0].path, "home/kitchen");
        assert!(
            issues[0].detail.contains(
                "disagree on operator: a.csv \"bof\", b.csv \"Bof\". The first value is kept"
            ),
            "{}",
            issues[0].detail
        );
        // The folder's contents decide its hash, not the order or names.
        let (again, _) = concatenate_sources(reversed)?;
        assert!(source.content_hash.is_some());
        assert_eq!(again[0].content_hash, source.content_hash);
        // Canonical: on macOS the temporary folder is behind a link.
        assert_eq!(
            source.imported_from.as_deref(),
            Some(root.canonicalize()?.join("home/kitchen").as_path())
        );
        Ok(())
    }
}
