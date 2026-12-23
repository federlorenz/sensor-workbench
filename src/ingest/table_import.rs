//! Import one CSV file or Excel worksheet as sources: **Dataset → Import CSV
//! or Excel…**. The file's layout and each column's type are worked out from
//! the file, then corrected on the import screen; an identifier column splits
//! the rows into sources and a sensor column into sensor types.
use super::{cache, file_hash, ExcelRows, ScanCancellation, BATCH_CELLS};
use crate::model::*;
use anyhow::{bail, ensure, Context, Result};
use calamine::{open_workbook, Reader, Xlsx};
use chrono::{DateTime, NaiveDate, Utc};
use polars::prelude::{Column, DataFrame, ParquetWriter};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::{
    collections::{hash_map::Entry, BTreeMap, BTreeSet, HashMap},
    fs::{self, File},
    io::{BufReader, Read},
    path::{Path, PathBuf},
};

/// Bumped when the same file and choices would import differently.
const IMPORT_VERSION: u32 = 1;
/// Values that are blank besides empty cells, ignoring case.
pub const DEFAULT_BLANKS: [&str; 5] = ["NA", "N/A", "NaN", "null", "None"];
/// The most sources the import screen tells apart before it stops counting.
const MAX_GROUPS: usize = 50_000;
/// Rows read for the datetime format before only the best one is tried.
const FORMAT_SAMPLE: usize = 1_000;
/// Examples kept of values that can't be read.
const EXAMPLES: usize = 3;

/// The datetime layouts tried, besides ISO 8601 (`None`), in order of
/// preference when several read every value: day-first before month-first.
const DATETIME_FORMATS: [&str; 19] = [
    "%Y-%m-%d %H:%M",
    "%Y-%m-%dT%H:%M",
    "%Y/%m/%d %H:%M:%S%.f",
    "%Y/%m/%d %H:%M",
    "%d/%m/%Y %H:%M:%S%.f",
    "%d/%m/%Y %H:%M",
    "%d/%m/%Y",
    "%m/%d/%Y %H:%M:%S%.f",
    "%m/%d/%Y %H:%M",
    "%m/%d/%Y %I:%M:%S %p",
    "%m/%d/%Y %I:%M %p",
    "%m/%d/%Y",
    "%d-%m-%Y %H:%M:%S%.f",
    "%d-%m-%Y %H:%M",
    "%d.%m.%Y %H:%M:%S%.f",
    "%d.%m.%Y %H:%M",
    "%d.%m.%Y",
    "%Y%m%d %H:%M:%S",
    "%Y%m%d%H%M%S",
];

/// A column's type on the import screen. Measurements are stored as numbers
/// or text: datetimes, true/false and durations are written as text a view
/// can cast (**Cast column values**).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColumnType {
    Datetime,
    Number,
    Boolean,
    Duration,
    Text,
}

impl ColumnType {
    pub const ALL: [Self; 5] = [
        Self::Datetime,
        Self::Number,
        Self::Boolean,
        Self::Duration,
        Self::Text,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Datetime => "Datetime",
            Self::Number => "Number",
            Self::Boolean => "True/false",
            Self::Duration => "Duration",
            Self::Text => "Text",
        }
    }

    /// The type a metadata column of this type gets. Metadata has no
    /// true/false or duration type, so those are text.
    fn metadata_kind(self) -> Kind {
        match self {
            Self::Datetime => Kind::Datetime,
            Self::Number => Kind::Number,
            _ => Kind::Text,
        }
    }
}

/// What a column becomes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// The readings' time. At most one column: without one, rows keep the
    /// file's order and have no time.
    Timestamp,
    /// One source per value.
    Identifier,
    /// One sensor type per value.
    Sensor,
    Measurement,
    /// A source's metadata: its first value in the source's rows.
    Metadata,
    Ignore,
}

impl Role {
    pub const ALL: [Self; 6] = [
        Self::Timestamp,
        Self::Identifier,
        Self::Sensor,
        Self::Measurement,
        Self::Metadata,
        Self::Ignore,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Timestamp => "Timestamp",
            Self::Identifier => "Identifier",
            Self::Sensor => "Sensor",
            Self::Measurement => "Measurement",
            Self::Metadata => "Metadata",
            Self::Ignore => "Ignore",
        }
    }
}

/// The file, and for an Excel workbook the worksheet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportFile {
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet: Option<String>,
}

impl ImportFile {
    pub fn is_excel(&self) -> bool {
        is_excel(&self.path)
    }

    /// The file's name, with the worksheet for a workbook.
    pub fn label(&self) -> String {
        let name = self.path.file_name().map_or_else(
            || self.path.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
        match &self.sheet {
            Some(sheet) => format!("{name} [{sheet}]"),
            None => name,
        }
    }

    /// The file's name without its extension, for the sensor type and
    /// identifier of a file without those columns.
    pub fn stem(&self) -> String {
        let stem = self.path.file_stem().map_or_else(
            || "import".to_owned(),
            |stem| stem.to_string_lossy().into_owned(),
        );
        match &self.sheet {
            Some(sheet) => format!("{stem} {sheet}"),
            None => stem,
        }
    }
}

pub fn is_excel(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("xlsx"))
}

/// A workbook's worksheets, in order.
pub fn worksheets(path: &Path) -> Result<Vec<String>> {
    let book: Xlsx<_> =
        open_workbook(path).with_context(|| format!("Open workbook {}", path.display()))?;
    Ok(book.sheet_names())
}

/// How the file is written.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Layout {
    /// The CSV delimiter: comma, semicolon, tab or bar.
    pub delimiter: char,
    /// The one-based row of column names; the data follow it.
    pub header_row: u32,
    /// Numbers are written with a decimal comma, as `12,5`.
    pub decimal_comma: bool,
    /// Values that mean blank besides empty cells, ignoring case.
    pub blanks: Vec<String>,
    /// A datetime layout to try first, in chrono's notation such as
    /// `%d/%m/%Y %H:%M`, for datetimes written in a layout not detected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datetime_format: Option<String>,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            delimiter: ',',
            header_row: 1,
            decimal_comma: false,
            blanks: DEFAULT_BLANKS.map(str::to_owned).to_vec(),
            datetime_format: None,
        }
    }
}

impl Layout {
    fn is_blank(&self, value: &str) -> bool {
        value.is_empty()
            || self
                .blanks
                .iter()
                .any(|blank| blank.eq_ignore_ascii_case(value))
    }

    /// The datetime layouts to try, the custom one first.
    fn datetime_formats(&self) -> Vec<Option<String>> {
        self.datetime_format
            .iter()
            .map(|format| Some(format.clone()))
            .chain(std::iter::once(None))
            .chain(
                DATETIME_FORMATS
                    .iter()
                    .map(|format| Some((*format).to_owned())),
            )
            .collect()
    }
}

/// How a datetime layout reads, for the import screen: ISO 8601, or how
/// 31 December 2026 at 13:59:58 is written in it.
pub fn datetime_format_label(format: Option<&str>) -> String {
    let Some(format) = format else {
        return "ISO 8601".into();
    };
    let example = NaiveDate::from_ymd_opt(2026, 12, 31)
        .and_then(|date| date.and_hms_opt(13, 59, 58))
        .expect("valid example");
    let mut written = String::new();
    use std::fmt::Write;
    match write!(written, "{}", example.format(format)) {
        Ok(()) => written,
        Err(_) => format.to_owned(),
    }
}

/// Read every row from the header row on, in order: the one-based row
/// number and its cells.
fn read_rows(
    file: &ImportFile,
    layout: &Layout,
    cancellation: &ScanCancellation,
    mut visit: impl FnMut(u32, Vec<String>) -> Result<()>,
) -> Result<()> {
    if file.is_excel() {
        let mut book: Xlsx<_> = open_workbook(&file.path)
            .with_context(|| format!("Open workbook {}", file.path.display()))?;
        let sheet = match &file.sheet {
            Some(sheet) => sheet.clone(),
            None => book
                .sheet_names()
                .into_iter()
                .next()
                .context("The workbook has no worksheets")?,
        };
        let mut rows = ExcelRows {
            reader: book
                .worksheet_cells_reader(&sheet)
                .with_context(|| format!("Read worksheet {sheet:?}"))?,
            pending: None,
            exhausted: false,
        };
        while let Some((number, row)) = rows.next()? {
            cancellation.check()?;
            if number >= layout.header_row {
                visit(number, row)?;
            }
        }
        return Ok(());
    }
    ensure!(
        layout.delimiter.is_ascii() && !matches!(layout.delimiter, '\r' | '\n' | '"' | '\0'),
        "Unsupported CSV delimiter"
    );
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(layout.delimiter as u8)
        .has_headers(false)
        .flexible(true)
        .from_reader(BufReader::with_capacity(
            256 * 1024,
            File::open(&file.path).with_context(|| format!("Open {}", file.path.display()))?,
        ));
    let mut record = csv::ByteRecord::new();
    let mut first = true;
    let mut lines = LineCounter::new(&file.path)?;
    while reader.read_byte_record(&mut record)? {
        cancellation.check()?;
        let number = lines.line_at(record.position().map_or(0, csv::Position::byte))?;
        if number < layout.header_row {
            first = false;
            continue;
        }
        let mut row: Vec<String> = record
            .iter()
            .map(|cell| String::from_utf8_lossy(cell).into_owned())
            .collect();
        if first {
            if let Some(cell) = row.first_mut() {
                if let Some(rest) = cell.strip_prefix('\u{feff}') {
                    *cell = rest.to_owned();
                }
            }
            first = false;
        }
        visit(number, row)?;
    }
    Ok(())
}

/// The line of the file each record starts on. The CSV reader's own count
/// leaves out blank lines.
struct LineCounter {
    reader: BufReader<File>,
    offset: u64,
    line: u32,
}

impl LineCounter {
    fn new(path: &Path) -> Result<Self> {
        Ok(Self {
            reader: BufReader::with_capacity(256 * 1024, File::open(path)?),
            offset: 0,
            line: 1,
        })
    }

    /// The one-based line of the record the reader says starts at byte
    /// `offset`, which never goes back. The reader gives where it started
    /// looking, before the blank lines it skips.
    fn line_at(&mut self, offset: u64) -> Result<u32> {
        use std::io::BufRead;
        loop {
            let buffer = self.reader.fill_buf()?;
            let ahead = usize::try_from(offset.saturating_sub(self.offset)).unwrap_or(usize::MAX);
            if ahead == 0 {
                let blank = buffer
                    .iter()
                    .take_while(|&&byte| byte == b'\n' || byte == b'\r')
                    .count();
                let newlines = buffer[..blank]
                    .iter()
                    .filter(|&&byte| byte == b'\n')
                    .count();
                self.line = self
                    .line
                    .saturating_add(u32::try_from(newlines).unwrap_or(u32::MAX));
                let rest = buffer.len() - blank;
                self.reader.consume(blank);
                self.offset += blank as u64;
                if rest > 0 || blank == 0 {
                    return Ok(self.line);
                }
                continue;
            }
            if buffer.is_empty() {
                return Ok(self.line);
            }
            let wanted = ahead.min(buffer.len());
            let newlines = buffer[..wanted]
                .iter()
                .filter(|&&byte| byte == b'\n')
                .count();
            self.line = self
                .line
                .saturating_add(u32::try_from(newlines).unwrap_or(u32::MAX));
            self.reader.consume(wanted);
            self.offset += wanted as u64;
        }
    }
}

/// A row's one-based number and its cells.
type Row = (u32, Vec<String>);

/// Work out how the file is written: the delimiter, the header row and
/// decimal commas, from the first rows.
pub fn detect(file: &ImportFile) -> Result<Layout> {
    let mut layout = Layout::default();
    if file.is_excel() {
        let mut counts = Vec::new();
        first_rows(file, &layout, 60, |number, row| {
            let filled = row.iter().filter(|cell| !cell.trim().is_empty()).count();
            counts.push((number, filled));
        })?;
        layout.header_row = header_row(&counts);
        return Ok(layout);
    }
    let mut bytes = Vec::new();
    File::open(&file.path)
        .with_context(|| format!("Open {}", file.path.display()))?
        .take(256 * 1024)
        .read_to_end(&mut bytes)?;
    let full = bytes.len() == 256 * 1024;
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    if full {
        // The last line may be cut short.
        if let Some(end) = text.rfind('\n') {
            text.truncate(end);
        }
    }
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let mut best: Option<(char, usize, f64, Vec<Row>)> = None;
    for delimiter in [',', ';', '\t', '|'] {
        let mut reader = csv::ReaderBuilder::new()
            .delimiter(delimiter as u8)
            .has_headers(false)
            .flexible(true)
            .from_reader(text.as_bytes());
        let mut counted = (0_usize, 1_u32);
        let records: Vec<Row> = reader
            .records()
            .take(400)
            .filter_map(Result::ok)
            .map(|record| {
                let byte = record
                    .position()
                    .map_or(0, |position| usize::try_from(position.byte()).unwrap_or(0))
                    .min(text.len());
                let bytes = text.as_bytes();
                let (offset, line) = &mut counted;
                // The reader gives where it started looking, before blank lines.
                let start = byte.max(*offset);
                let start = start
                    + bytes[start..]
                        .iter()
                        .take_while(|&&b| b == b'\n' || b == b'\r')
                        .count();
                *line += bytes[*offset..start]
                    .iter()
                    .filter(|&&b| b == b'\n')
                    .count() as u32;
                *offset = start;
                (*line, record.iter().map(str::to_owned).collect())
            })
            .collect();
        let tail = &records[records.len() / 2..];
        let modal = modal(tail.iter().map(|(_, row)| row.len()));
        if modal < 2 {
            continue;
        }
        let consistency =
            tail.iter().filter(|(_, row)| row.len() == modal).count() as f64 / tail.len() as f64;
        if consistency < 0.8 {
            continue;
        }
        if best
            .as_ref()
            .is_none_or(|(_, count, share, _)| (modal, consistency) > (*count, *share))
        {
            best = Some((delimiter, modal, consistency, records));
        }
    }
    let Some((delimiter, columns, _, records)) = best else {
        return Ok(layout);
    };
    layout.delimiter = delimiter;
    layout.header_row = records
        .iter()
        .find(|(_, row)| row.len() == columns)
        .map_or(1, |(line, _)| *line);
    if delimiter != ',' {
        let (mut comma, mut dot) = (0, 0);
        for (_, row) in records.iter().filter(|(line, _)| *line > layout.header_row) {
            for cell in row {
                let cell = cell.trim();
                let digits =
                    |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
                let split = |separator| {
                    cell.trim_start_matches(['-', '+'])
                        .split_once(separator)
                        .is_some_and(|(whole, fraction): (&str, &str)| {
                            digits(whole) && digits(fraction)
                        })
                };
                if split(',') {
                    comma += 1;
                } else if split('.') {
                    dot += 1;
                }
            }
        }
        layout.decimal_comma = comma > dot;
    }
    Ok(layout)
}

/// Stops reading after the rows wanted.
#[derive(Debug)]
struct Enough;

impl std::fmt::Display for Enough {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("enough rows read")
    }
}

impl std::error::Error for Enough {}

/// Read the first `count` rows from the header row on.
fn first_rows(
    file: &ImportFile,
    layout: &Layout,
    count: usize,
    mut visit: impl FnMut(u32, Vec<String>),
) -> Result<()> {
    let mut read = 0;
    let result = read_rows(file, layout, &ScanCancellation::default(), |number, row| {
        visit(number, row);
        read += 1;
        if read >= count {
            bail!(Enough);
        }
        Ok(())
    });
    match result {
        Err(error) if !error.is::<Enough>() => Err(error),
        _ => Ok(()),
    }
}

/// The file's column names, made unique.
pub fn headers(file: &ImportFile, layout: &Layout) -> Result<Vec<String>> {
    let mut headers = None;
    first_rows(file, layout, 1, |_, row| {
        headers = Some(unique_headers(&row))
    })?;
    headers.context("The file has no header row")
}

/// Read the file for the import screen: its layout (detected unless
/// given), every column, the rows split by columns named `identifier` and
/// `sensor`, and the first choices.
pub fn read(
    file: &ImportFile,
    layout: Option<Layout>,
    cancellation: &ScanCancellation,
) -> Result<(Inspection, ImportPlan)> {
    let layout = match layout {
        Some(layout) => layout,
        None => detect(file)?,
    };
    let headers = headers(file, &layout)?;
    let named = |name: &str| {
        headers
            .iter()
            .position(|header| header.eq_ignore_ascii_case(name))
    };
    let inspection = inspect(
        file,
        &layout,
        named(IDENTIFIER),
        named(SENSOR),
        cancellation,
    )?;
    let plan = suggest(&inspection);
    Ok((inspection, plan))
}

/// The most common of `values`, the largest of equally common ones.
fn modal(values: impl Iterator<Item = usize>) -> usize {
    let mut counts = BTreeMap::<usize, usize>::new();
    for value in values {
        *counts.entry(value).or_default() += 1;
    }
    counts
        .into_iter()
        .max_by_key(|&(value, count)| (count, value))
        .map_or(0, |(value, _)| value)
}

/// The first row with as many filled cells as most rows of a worksheet.
fn header_row(counts: &[(u32, usize)]) -> u32 {
    let modal = modal(
        counts
            .iter()
            .map(|&(_, count)| count)
            .filter(|&count| count > 1),
    );
    counts
        .iter()
        .find(|&&(_, count)| count >= modal && count > 0)
        .map_or(1, |&(number, _)| number)
}

/// Values a type can't read: how many, and the first few with their rows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Failures {
    pub count: usize,
    pub examples: Vec<(u32, String)>,
}

impl Failures {
    fn add(&mut self, row: u32, value: &str) {
        self.count += 1;
        if self.examples.len() < EXAMPLES {
            self.examples.push((row, value.to_owned()));
        }
    }

    fn describe(&self) -> Vec<String> {
        self.examples
            .iter()
            .map(|(row, value)| format!("Row {row}: {value:?}"))
            .collect()
    }
}

/// What reading a column found.
#[derive(Clone, Debug, Default)]
pub struct ColumnStats {
    /// The first few different values.
    pub samples: Vec<String>,
    /// Values that are not blank.
    pub values: usize,
    pub blanks: usize,
    pub number: Failures,
    pub boolean: Failures,
    pub duration: Failures,
    /// The datetime layout that reads the most values, and the values it
    /// can't read; `None` if no layout reads any of the first values.
    pub datetime: Option<(Option<String>, Failures)>,
    /// Sources in which the column's value changes.
    pub varies: usize,
    pub varies_in: Vec<String>,
}

impl ColumnStats {
    /// The values `kind` can't read.
    pub fn failures(&self, kind: ColumnType) -> Failures {
        match kind {
            ColumnType::Number => self.number.clone(),
            ColumnType::Boolean => self.boolean.clone(),
            ColumnType::Duration => self.duration.clone(),
            ColumnType::Text => Failures::default(),
            ColumnType::Datetime => match &self.datetime {
                Some((_, failures)) => failures.clone(),
                None => Failures {
                    count: self.values,
                    examples: Vec::new(),
                },
            },
        }
    }

    /// Whether `kind` reads all but `share` of the values.
    fn fits(&self, kind: ColumnType, share: f64) -> bool {
        let failures = self.failures(kind).count;
        failures < self.values && failures as f64 <= share * self.values as f64
    }

    /// The strictest type that reads every value but the odd one: all but
    /// one in a hundred, which the import screen lists as problems.
    fn inferred(&self) -> ColumnType {
        [
            ColumnType::Datetime,
            ColumnType::Number,
            ColumnType::Boolean,
            ColumnType::Duration,
        ]
        .into_iter()
        .find(|&kind| self.fits(kind, 0.01))
        .unwrap_or(ColumnType::Text)
    }
}

/// How the rows split into sources and sensor types.
#[derive(Clone, Debug, Default)]
pub struct Groups {
    /// Sources: one per identifier and sensor pair.
    pub sources: usize,
    /// More sources than the screen counts.
    pub too_many: bool,
    /// For each sensor value: its sources, and which columns have values.
    pub sensors: BTreeMap<String, (usize, Vec<bool>)>,
    /// Rows without an identifier, and without a sensor, which are left out.
    pub missing_identifier: Failures,
    pub missing_sensor: Failures,
}

/// What reading the whole file found, for the import screen.
#[derive(Clone, Debug)]
pub struct Inspection {
    pub file: ImportFile,
    pub layout: Layout,
    /// Column names as written, made unique.
    pub headers: Vec<String>,
    pub columns: Vec<ColumnStats>,
    /// Data rows that are not blank.
    pub rows: usize,
    /// The identifier and sensor columns the rows were grouped by.
    pub identifier: Option<usize>,
    pub sensor: Option<usize>,
    pub groups: Groups,
}

/// Unique column names: blank ones named by position, repeats numbered.
fn unique_headers(row: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    row.iter()
        .enumerate()
        .map(|(index, name)| {
            let name = name.trim();
            let base = if name.is_empty() {
                format!("Column {}", index + 1)
            } else {
                name.to_owned()
            };
            let mut unique = base.clone();
            let mut suffix = 2;
            while !seen.insert(unique.to_lowercase()) {
                unique = format!("{base} ({suffix})");
                suffix += 1;
            }
            unique
        })
        .collect()
}

/// A number, `None` for NaN, which loggers write for a reading they could
/// not take; an error for anything else.
fn parse_number(value: &str, decimal_comma: bool) -> Result<Option<f64>, ()> {
    let parsed = if decimal_comma {
        value.replace(',', ".").parse::<f64>()
    } else {
        value.parse::<f64>()
    };
    match parsed {
        Ok(number) if number.is_nan() => Ok(None),
        Ok(number) if number.is_finite() => Ok(Some(number)),
        _ => Err(()),
    }
}

fn parse_time(
    value: &str,
    format: Option<&str>,
    zone: Option<chrono_tz::Tz>,
) -> Option<SourceTime> {
    parse_source_time(value, format, 0, zone).ok()
}

/// Read the whole file: each column's values under every type, and how the
/// rows split by the `identifier` and `sensor` columns.
pub fn inspect(
    file: &ImportFile,
    layout: &Layout,
    identifier: Option<usize>,
    sensor: Option<usize>,
    cancellation: &ScanCancellation,
) -> Result<Inspection> {
    struct Reading {
        stats: ColumnStats,
        /// Successes of each layout over the first values.
        format_hits: Vec<usize>,
        format_failures: Vec<Failures>,
        chosen: Option<usize>,
        /// For each source: the hash of its first value, and whether it changed.
        first: Vec<Option<(u64, bool)>>,
    }
    let formats = layout.datetime_formats();
    let mut headers = None;
    let mut readings: Vec<Reading> = Vec::new();
    let mut rows = 0;
    let mut groups = Groups::default();
    let mut index = HashMap::<(String, String), usize>::new();
    let mut labels = Vec::new();
    read_rows(file, layout, cancellation, |number, row| {
        let Some(headers) = &headers else {
            let names = unique_headers(&row);
            readings = names
                .iter()
                .map(|_| Reading {
                    stats: ColumnStats::default(),
                    format_hits: vec![0; formats.len()],
                    format_failures: vec![Failures::default(); formats.len()],
                    chosen: None,
                    first: Vec::new(),
                })
                .collect();
            headers = Some(names);
            return Ok(());
        };
        if row.iter().all(|cell| cell.trim().is_empty()) {
            return Ok(());
        }
        rows += 1;
        let cell = |column: usize| -> Option<&str> {
            row.get(column)
                .map(|value| value.trim())
                .filter(|value| !layout.is_blank(value))
        };
        let identity = match (identifier.map(cell), sensor.map(cell)) {
            (Some(None), _) => {
                groups.missing_identifier.add(number, "");
                None
            }
            (_, Some(None)) => {
                groups.missing_sensor.add(number, "");
                None
            }
            (id, kind) => Some((
                id.flatten().unwrap_or_default().to_owned(),
                kind.flatten().unwrap_or_default().to_owned(),
            )),
        };
        let full = index.len() >= MAX_GROUPS;
        let group = identity.and_then(|identity| match index.entry(identity) {
            Entry::Occupied(entry) => Some(*entry.get()),
            Entry::Vacant(_) if full => {
                groups.too_many = true;
                None
            }
            Entry::Vacant(entry) => {
                let (id, kind) = entry.key().clone();
                let next = labels.len();
                let sensor_entry = groups
                    .sensors
                    .entry(kind.clone())
                    .or_insert_with(|| (0, vec![false; headers.len()]));
                sensor_entry.0 += 1;
                labels.push((id, kind));
                entry.insert(next);
                Some(next)
            }
        });
        for (column, reading) in readings.iter_mut().enumerate() {
            let Some(value) = cell(column) else {
                reading.stats.blanks += 1;
                continue;
            };
            let stats = &mut reading.stats;
            stats.values += 1;
            if stats.samples.len() < 5 && !stats.samples.iter().any(|sample| sample == value) {
                stats.samples.push(value.to_owned());
            }
            if parse_number(value, layout.decimal_comma).is_err() {
                stats.number.add(number, value);
            }
            if crate::dataset::parse_bool(value).is_none() {
                stats.boolean.add(number, value);
            }
            if crate::duration::parse(value).is_err() {
                stats.duration.add(number, value);
            }
            match reading.chosen {
                Some(chosen) => {
                    if parse_time(value, formats[chosen].as_deref(), None).is_none() {
                        reading.format_failures[chosen].add(number, value);
                    }
                }
                None => {
                    for (format, (hits, failures)) in formats.iter().zip(
                        reading
                            .format_hits
                            .iter_mut()
                            .zip(&mut reading.format_failures),
                    ) {
                        if parse_time(value, format.as_deref(), None).is_some() {
                            *hits += 1;
                        } else {
                            failures.add(number, value);
                        }
                    }
                    if stats.values == FORMAT_SAMPLE {
                        reading.chosen = best_format(&reading.format_hits);
                    }
                }
            }
            if let Some(group) = group {
                if let Some((_, kind)) = labels.get(group) {
                    if let Some((_, present)) = groups.sensors.get_mut(kind) {
                        present[column] = true;
                    }
                }
                if reading.first.len() <= group {
                    reading.first.resize(group + 1, None);
                }
                let hash = {
                    use std::hash::{Hash, Hasher};
                    let mut hasher = std::collections::hash_map::DefaultHasher::new();
                    value.hash(&mut hasher);
                    hasher.finish()
                };
                match &mut reading.first[group] {
                    slot @ None => *slot = Some((hash, false)),
                    Some((first, changed)) => {
                        if *first != hash && !*changed {
                            *changed = true;
                            reading.stats.varies += 1;
                            if reading.stats.varies_in.len() < EXAMPLES {
                                reading.stats.varies_in.push(group_label(&labels[group]));
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    })?;
    let headers = headers.context("The file has no header row")?;
    groups.sources = index.len();
    let columns = readings
        .into_iter()
        .map(|reading| {
            let mut stats = reading.stats;
            let chosen = reading.chosen.or_else(|| best_format(&reading.format_hits));
            stats.datetime = chosen.map(|chosen| {
                (
                    formats[chosen].clone(),
                    reading.format_failures[chosen].clone(),
                )
            });
            stats
        })
        .collect();
    Ok(Inspection {
        file: file.clone(),
        layout: layout.clone(),
        headers,
        columns,
        rows,
        identifier,
        sensor,
        groups,
    })
}

/// The layout that read the most values, the earliest of equals; `None`
/// if none read any.
fn best_format(hits: &[usize]) -> Option<usize> {
    let most = *hits.iter().max()?;
    (most > 0).then(|| hits.iter().position(|&count| count == most))?
}

fn group_label((identifier, sensor): &(String, String)) -> String {
    match (identifier.is_empty(), sensor.is_empty()) {
        (false, false) => format!("{identifier} · {sensor}"),
        (false, true) => identifier.clone(),
        (true, false) => sensor.clone(),
        (true, true) => "the file".into(),
    }
}

/// One column's choices on the import screen.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImportColumn {
    /// The column's name in the file.
    pub header: String,
    /// Its name in the dataset.
    pub name: String,
    pub kind: ColumnType,
    pub role: Role,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub unit: String,
    /// The datetime layout, `None` for ISO 8601.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
}

/// Everything the import needs: the file, how it is written and each
/// column's choices.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImportPlan {
    pub file: ImportFile,
    pub layout: Layout,
    pub columns: Vec<ImportColumn>,
    /// The zone of timestamps written without an offset; `None` for UTC.
    pub time_zone: Option<chrono_tz::Tz>,
    /// The zone for tables and aggregation, as **Sources time zone** when
    /// scanning; `None` for the timestamps' zone.
    pub source_time_zone: Option<chrono_tz::Tz>,
    /// The sensor type of a file without a sensor column.
    pub sensor_type: String,
    /// Metadata tags given to every source.
    pub tags: Vec<(String, String)>,
    /// Name the columns in the dataset without the sensor type before them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unprefixed: bool,
}

/// Split `PM2.5 (µg/m³)` or `Temp [C]` into a name and a unit.
fn name_and_unit(header: &str) -> (String, String) {
    let header = header.trim();
    for (open, close) in [('(', ')'), ('[', ']')] {
        if let Some(inner) = header.strip_suffix(close) {
            if let Some(start) = inner.rfind(open) {
                let (name, unit) = (inner[..start].trim(), inner[start + 1..].trim());
                if !name.is_empty() && !unit.is_empty() {
                    return (name.to_owned(), unit.to_owned());
                }
            }
        }
    }
    (header.to_owned(), String::new())
}

const TIMESTAMP_NAMES: [&str; 6] = [
    "timestamp",
    "datetime",
    "date_time",
    "date time",
    "time",
    "date",
];

/// The import screen's first choices: each column's inferred type, the
/// timestamp, identifier and sensor columns by name, and columns whose value
/// never changes within a source as metadata.
pub fn suggest(inspection: &Inspection) -> ImportPlan {
    let headers = &inspection.headers;
    let named = |name: &str| {
        headers
            .iter()
            .position(|header| header.eq_ignore_ascii_case(name))
    };
    let mut kinds: Vec<_> = inspection
        .columns
        .iter()
        .map(ColumnStats::inferred)
        .collect();
    // A column named as a timestamp is one if most of it reads as datetimes;
    // the rest are rows left out, which the screen lists.
    let timestamp = TIMESTAMP_NAMES
        .iter()
        .find_map(|name| {
            named(name).filter(|&index| inspection.columns[index].fits(ColumnType::Datetime, 0.5))
        })
        .or_else(|| kinds.iter().position(|&kind| kind == ColumnType::Datetime));
    if let Some(timestamp) = timestamp {
        kinds[timestamp] = ColumnType::Datetime;
    }
    let identifier = named(IDENTIFIER);
    let sensor = named(SENSOR);
    let columns = headers
        .iter()
        .zip(&inspection.columns)
        .zip(&kinds)
        .enumerate()
        .map(|(index, ((header, stats), &kind))| {
            let role = if Some(index) == timestamp {
                Role::Timestamp
            } else if Some(index) == identifier {
                Role::Identifier
            } else if Some(index) == sensor {
                Role::Sensor
            } else if stats.values == 0 {
                Role::Ignore
            } else if stats.varies == 0
                && inspection.groups.sources > 0
                && stats.values > 1
                && !inspection.groups.too_many
            {
                Role::Metadata
            } else {
                Role::Measurement
            };
            let (name, unit) = name_and_unit(header);
            ImportColumn {
                header: header.clone(),
                name,
                kind: if matches!(role, Role::Identifier | Role::Sensor) {
                    ColumnType::Text
                } else {
                    kind
                },
                role,
                unit,
                format: stats
                    .datetime
                    .as_ref()
                    .and_then(|(format, _)| format.clone()),
            }
        })
        .collect();
    ImportPlan {
        file: inspection.file.clone(),
        layout: inspection.layout.clone(),
        columns,
        time_zone: None,
        source_time_zone: None,
        sensor_type: inspection.file.stem(),
        tags: Vec::new(),
        unprefixed: false,
    }
}

/// A column's problem on the import screen, with examples for its hover.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub message: String,
    pub examples: Vec<String>,
}

fn thousands(count: usize) -> String {
    let digits = count.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// `1 row` or `2 rows`, with commas between thousands.
fn counted(count: usize, one: &str, many: &str) -> String {
    format!(
        "{} {}",
        thousands(count),
        if count == 1 { one } else { many }
    )
}

/// What a value that doesn't fit `kind` isn't: ("a number", "numbers").
fn not_a(kind: ColumnType, count: usize) -> String {
    let (one, many) = match kind {
        ColumnType::Datetime => ("isn't a datetime", "aren't datetimes"),
        ColumnType::Number => ("isn't a number", "aren't numbers"),
        ColumnType::Boolean => ("isn't true or false", "aren't true or false"),
        ColumnType::Duration => ("isn't a duration", "aren't durations"),
        ColumnType::Text => ("isn't text", "aren't text"),
    };
    (if count == 1 { one } else { many }).to_owned()
}

impl ImportPlan {
    /// The identifier and sensor columns.
    pub fn grouping(&self) -> (Option<usize>, Option<usize>) {
        let find = |role| self.columns.iter().position(|column| column.role == role);
        (find(Role::Identifier), find(Role::Sensor))
    }

    fn timestamp(&self) -> Option<usize> {
        self.columns
            .iter()
            .position(|column| column.role == Role::Timestamp)
    }

    /// What will go wrong with column `index`, if anything.
    pub fn problem(&self, inspection: &Inspection, index: usize) -> Option<Problem> {
        let column = self.columns.get(index)?;
        let stats = inspection.columns.get(index)?;
        let rows = thousands(inspection.rows);
        let problem = |message: String, examples: Vec<String>| Some(Problem { message, examples });
        match column.role {
            Role::Ignore => None,
            _ if stats.values == 0 => problem("No values".into(), Vec::new()),
            Role::Timestamp => {
                if column.kind != ColumnType::Datetime {
                    return problem("The timestamp must be a datetime".into(), Vec::new());
                }
                let Some((_, failures)) = &stats.datetime else {
                    return problem(
                        "No datetimes this screen can read; enter the layout under Datetime \
                         format"
                            .into(),
                        stats
                            .samples
                            .iter()
                            .map(|value| format!("{value:?}"))
                            .collect(),
                    );
                };
                let left_out = failures.count + stats.blanks;
                (left_out > 0).then(|| Problem {
                    message: format!(
                        "{} of {rows} {} no readable timestamp and will be left out",
                        thousands(left_out),
                        if left_out == 1 {
                            "rows has"
                        } else {
                            "rows have"
                        }
                    ),
                    examples: failures.describe(),
                })
            }
            Role::Identifier | Role::Sensor => {
                let missing = if column.role == Role::Identifier {
                    &inspection.groups.missing_identifier
                } else {
                    &inspection.groups.missing_sensor
                };
                (stats.blanks > 0).then(|| Problem {
                    message: format!(
                        "{} no {} and will be left out",
                        counted(stats.blanks, "row has", "rows have"),
                        column.role.label().to_lowercase()
                    ),
                    examples: missing
                        .examples
                        .iter()
                        .map(|(row, _)| format!("Row {row}"))
                        .collect(),
                })
            }
            Role::Measurement | Role::Metadata => {
                let mut messages = Vec::new();
                let failures = stats.failures(column.kind);
                if failures.count > 0 {
                    let mut message = format!(
                        "{} of {} values {}",
                        thousands(failures.count),
                        thousands(stats.values),
                        not_a(column.kind, failures.count)
                    );
                    message.push_str(match (column.role, failures.count) {
                        (Role::Measurement, 1) => "; it will be left blank",
                        (Role::Measurement, _) => "; they will be left blank",
                        _ => "; they will be kept as written and listed under Needs attention",
                    });
                    messages.push(message);
                }
                if column.role == Role::Metadata && stats.varies > 0 {
                    messages.push(format!(
                        "Changes within {}; each keeps its first value",
                        counted(stats.varies, "source", "sources")
                    ));
                }
                let mut examples = failures.describe();
                if column.role == Role::Metadata && stats.varies > 0 {
                    examples.extend(
                        stats
                            .varies_in
                            .iter()
                            .map(|label| format!("Changes in {label}")),
                    );
                }
                (!messages.is_empty()).then(|| Problem {
                    message: messages.join(". "),
                    examples,
                })
            }
        }
    }

    /// Why the import can't go ahead, if it can't.
    pub fn check(&self) -> Result<()> {
        let count = |role| {
            self.columns
                .iter()
                .filter(|column| column.role == role)
                .count()
        };
        ensure!(
            count(Role::Timestamp) <= 1,
            "Choose at most one Timestamp column"
        );
        if let Some(timestamp) = self.timestamp() {
            let timestamp = &self.columns[timestamp];
            ensure!(
                timestamp.kind == ColumnType::Datetime,
                "The Timestamp column {:?} must be a Datetime",
                timestamp.header
            );
        }
        ensure!(
            count(Role::Identifier) <= 1,
            "Choose at most one Identifier column"
        );
        ensure!(count(Role::Sensor) <= 1, "Choose at most one Sensor column");
        ensure!(
            count(Role::Measurement) >= 1,
            "Choose at least one Measurement column"
        );
        if self.grouping().1.is_none() {
            ensure!(
                !self.sensor_type.trim().is_empty(),
                "Enter a sensor type for the file"
            );
        }
        let mut names = BTreeSet::new();
        for column in &self.columns {
            if !matches!(column.role, Role::Measurement | Role::Metadata) {
                continue;
            }
            let name = column.name.as_str();
            ensure!(
                !name.is_empty() && name.trim() == name,
                "Name every column, without spaces at the start or end ({:?})",
                column.header
            );
            ensure!(
                names.insert(name.to_lowercase()),
                "Two columns are named {name:?}"
            );
            if column.role == Role::Metadata {
                ensure!(
                    !is_reserved_metadata_name(name),
                    "Metadata column {name:?} uses a reserved name"
                );
            } else {
                ensure!(
                    !["timestamp", "start", "end"].contains(&name.to_lowercase().as_str()),
                    "Measurement column {name:?} uses a reserved name"
                );
            }
        }
        let metadata: BTreeSet<_> = self
            .columns
            .iter()
            .filter(|column| column.role == Role::Metadata)
            .map(|column| column.name.to_lowercase())
            .collect();
        let mut tags = BTreeSet::new();
        for (name, value) in &self.tags {
            let (name, value) = (name.trim(), value.trim());
            ensure!(
                !name.is_empty() && !value.is_empty(),
                "Enter a name and value for each metadata tag"
            );
            ensure!(
                !is_reserved_metadata_name(name),
                "Metadata tag {name:?} uses a reserved name"
            );
            ensure!(
                !metadata.contains(&name.to_lowercase()) && tags.insert(name.to_lowercase()),
                "Metadata tag {name:?} repeats a metadata column or another tag"
            );
        }
        Ok(())
    }

    /// What the import will make, such as "24 sources of 2 sensor types
    /// (particle: 16 sources, 5 columns; climate: 8 sources, 3 columns)".
    pub fn preview(&self, inspection: &Inspection) -> String {
        if self.grouping() != (inspection.identifier, inspection.sensor) {
            return "Reading the file again…".into();
        }
        let groups = &inspection.groups;
        let measured = |present: &[bool]| {
            self.columns
                .iter()
                .zip(present)
                .filter(|(column, present)| column.role == Role::Measurement && **present)
                .count()
        };
        let plural = |count: usize, one: &str, many: &str| {
            format!(
                "{} {}",
                thousands(count),
                if count == 1 { one } else { many }
            )
        };
        let mut types: Vec<_> = groups
            .sensors
            .iter()
            .map(|(name, (sources, present))| {
                let name = if self.grouping().1.is_some() {
                    name.clone()
                } else {
                    self.sensor_type.trim().to_owned()
                };
                format!(
                    "{name}: {}, {}",
                    plural(*sources, "source", "sources"),
                    plural(measured(present), "column", "columns")
                )
            })
            .collect();
        types.truncate(12);
        if groups.sensors.len() > types.len() {
            types.push("…".into());
        }
        let more = if groups.too_many { "More than " } else { "" };
        let untimed = if self.timestamp().is_none() {
            ", without times: rows keep the file's order"
        } else {
            ""
        };
        format!(
            "Will create {more}{} of {} ({}) from {}{untimed}.",
            plural(groups.sources, "source", "sources"),
            plural(groups.sensors.len(), "sensor type", "sensor types"),
            types.join("; "),
            plural(inspection.rows, "row", "rows"),
        )
    }

    /// Take the choices of saved settings: the layout, zones, sensor type and
    /// tags, and each column's choices by its name in the file. Returns how
    /// many columns matched.
    pub fn apply(&mut self, settings: &ImportSettings) -> usize {
        self.layout = settings.layout.clone();
        self.time_zone = settings.time_zone;
        self.source_time_zone = settings.source_time_zone;
        if !settings.sensor_type.trim().is_empty() {
            self.sensor_type = settings.sensor_type.clone();
        }
        self.tags = settings.tags.clone();
        let mut matched = 0;
        for column in &mut self.columns {
            if let Some(saved) = settings
                .columns
                .iter()
                .find(|saved| saved.header == column.header)
            {
                *column = saved.clone();
                matched += 1;
            }
        }
        matched
    }

    pub fn settings(&self) -> ImportSettings {
        ImportSettings {
            layout: self.layout.clone(),
            time_zone: self.time_zone,
            source_time_zone: self.source_time_zone,
            sensor_type: self.sensor_type.clone(),
            tags: self.tags.clone(),
            columns: self.columns.clone(),
        }
    }
}

/// The import screen's choices, saved to import other files written the
/// same way without correcting them again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImportSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_zone: Option<chrono_tz::Tz>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_time_zone: Option<chrono_tz::Tz>,
    #[serde(default)]
    pub sensor_type: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<(String, String)>,
    pub layout: Layout,
    pub columns: Vec<ImportColumn>,
}

impl ImportSettings {
    pub fn save(&self, path: &Path) -> Result<()> {
        fs::write(path, toml::to_string_pretty(self)?)
            .with_context(|| format!("Save import settings {}", path.display()))
    }

    pub fn load(path: &Path) -> Result<Self> {
        toml::from_str(
            &fs::read_to_string(path)
                .with_context(|| format!("Read import settings {}", path.display()))?,
        )
        .with_context(|| format!("Read import settings {}", path.display()))
    }
}

/// A source's rows while the file is read.
enum Buffer {
    Number(Vec<Option<f64>>),
    Text(Vec<Option<String>>),
}

struct Group {
    identifier: String,
    sensor: String,
    records: Vec<i64>,
    /// Each row's time; `None` throughout without a timestamp column.
    times: Vec<Option<i64>>,
    values: Vec<Buffer>,
    metadata: Vec<Option<String>>,
    /// The latest time read, to place local times the clock passed twice.
    last: Option<i64>,
}

/// A datetime as text a view casts back exactly: in the timestamps' zone,
/// with its offset.
fn instant_text(millis: i64, zone: Option<chrono_tz::Tz>) -> String {
    let Some(time) = DateTime::<Utc>::from_timestamp_millis(millis) else {
        return millis.to_string();
    };
    let format = if millis % 1000 == 0 {
        "%Y-%m-%d %H:%M:%S%:z"
    } else {
        "%Y-%m-%d %H:%M:%S%.3f%:z"
    };
    match zone {
        Some(zone) => time.with_timezone(&zone).format(format).to_string(),
        None => time.format(format).to_string(),
    }
}

/// A value as stored for a column of `kind`, `Ok(None)` for blank and an
/// error if it can't be read.
fn stored_text(
    value: &str,
    column: &ImportColumn,
    layout: &Layout,
    zone: Option<chrono_tz::Tz>,
) -> Result<Option<String>, ()> {
    Ok(Some(match column.kind {
        ColumnType::Text => value.to_owned(),
        ColumnType::Number => match parse_number(value, layout.decimal_comma)? {
            Some(number) => number.to_string(),
            None => return Ok(None),
        },
        ColumnType::Boolean => crate::dataset::parse_bool(value).ok_or(())?.to_string(),
        ColumnType::Duration => {
            crate::duration::display(crate::duration::parse(value).map_err(|_| ())?)
        }
        ColumnType::Datetime => {
            match parse_time(value, column.format.as_deref(), zone).ok_or(())? {
                SourceTime::At(time) | SourceTime::Repeated(time, _) => instant_text(time, zone),
                SourceTime::Skipped => return Err(()),
            }
        }
    }))
}

/// Import the file as `plan` says into `workspace` (a scan cache folder), as
/// a scan would: one source per identifier and sensor pair, rows in time
/// order (in the file's order without a timestamp column, when they have no
/// time), and what was left out or left blank under Needs attention.
pub fn import(
    plan: &ImportPlan,
    workspace: &Path,
    cancellation: &ScanCancellation,
) -> Result<Revision> {
    plan.check()?;
    let path = plan
        .file
        .path
        .canonicalize()
        .with_context(|| format!("Open {}", plan.file.path.display()))?;
    let db = catalog(workspace)?;
    let workspace = workspace.canonicalize()?;
    let parquet = workspace.join("parquet");
    fs::create_dir_all(&parquet)?;
    let hash = file_hash(&path, cancellation)?;
    let layout = &plan.layout;
    let zone = plan.time_zone;
    let label = plan.file.label();
    let timestamp = plan.timestamp();
    let (identifier, sensor) = plan.grouping();
    let measured: Vec<usize> = (0..plan.columns.len())
        .filter(|&index| plan.columns[index].role == Role::Measurement)
        .collect();
    let described: Vec<usize> = (0..plan.columns.len())
        .filter(|&index| plan.columns[index].role == Role::Metadata)
        .collect();
    let mut groups: Vec<Group> = Vec::new();
    let mut index = HashMap::<(String, String), usize>::new();
    // Which measurement columns have values, for each sensor type.
    let mut present = BTreeMap::<String, Vec<bool>>::new();
    let mut unreadable_time = Failures::default();
    let mut skipped_time = Failures::default();
    let mut missing_identifier = Failures::default();
    let mut missing_sensor = Failures::default();
    let mut blanked = vec![Failures::default(); measured.len()];
    let mut varies: Vec<Vec<String>> = vec![Vec::new(); described.len()];
    let mut header = true;
    read_rows(&plan.file, layout, cancellation, |number, row| {
        if std::mem::take(&mut header) {
            ensure!(
                unique_headers(&row)
                    .iter()
                    .eq(plan.columns.iter().map(|column| &column.header)),
                "The file's columns changed since it was read. Read it again."
            );
            return Ok(());
        }
        if row.iter().all(|cell| cell.trim().is_empty()) {
            return Ok(());
        }
        let cell = |column: usize| -> Option<&str> {
            row.get(column)
                .map(|value| value.trim())
                .filter(|value| !layout.is_blank(value))
        };
        let id = match identifier.map(cell) {
            Some(None) => {
                missing_identifier.add(number, "");
                return Ok(());
            }
            other => other.flatten().unwrap_or_default(),
        };
        let kind = match sensor.map(cell) {
            Some(None) => {
                missing_sensor.add(number, "");
                return Ok(());
            }
            Some(Some(kind)) => kind.to_owned(),
            None => plan.sensor_type.trim().to_owned(),
        };
        let written_time = match timestamp {
            Some(timestamp) => {
                let Some(written) = cell(timestamp) else {
                    unreadable_time.add(number, "");
                    return Ok(());
                };
                let Some(parsed) =
                    parse_time(written, plan.columns[timestamp].format.as_deref(), zone)
                else {
                    unreadable_time.add(number, written);
                    return Ok(());
                };
                Some((written, parsed))
            }
            None => None,
        };
        let slot = match index.entry((id.to_owned(), kind.clone())) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => {
                groups.push(Group {
                    identifier: id.to_owned(),
                    sensor: kind.clone(),
                    records: Vec::new(),
                    times: Vec::new(),
                    values: measured
                        .iter()
                        .map(|&column| match plan.columns[column].kind {
                            ColumnType::Number => Buffer::Number(Vec::new()),
                            _ => Buffer::Text(Vec::new()),
                        })
                        .collect(),
                    metadata: vec![None; described.len()],
                    last: None,
                });
                present
                    .entry(kind.clone())
                    .or_insert_with(|| vec![false; measured.len()]);
                *entry.insert(groups.len() - 1)
            }
        };
        let group = &mut groups[slot];
        let time = match written_time {
            None => None,
            Some((_, SourceTime::At(time))) => Some(time),
            Some((_, SourceTime::Repeated(first, second))) => {
                Some(if group.last.is_some_and(|last| last > first) {
                    second
                } else {
                    first
                })
            }
            Some((written, SourceTime::Skipped)) => {
                skipped_time.add(number, written);
                return Ok(());
            }
        };
        if time.is_some() {
            group.last = time;
        }
        group.records.push(i64::from(number));
        group.times.push(time);
        let has_values = present.get_mut(&kind).expect("added with the group");
        for (position, (&column, buffer)) in measured.iter().zip(&mut group.values).enumerate() {
            let value = cell(column);
            match buffer {
                Buffer::Number(values) => {
                    let number_value = value.and_then(|value| {
                        parse_number(value, layout.decimal_comma)
                            .map_err(|()| blanked[position].add(number, value))
                            .ok()
                            .flatten()
                    });
                    has_values[position] |= number_value.is_some();
                    values.push(number_value);
                }
                Buffer::Text(values) => {
                    let text = value.and_then(|value| {
                        stored_text(value, &plan.columns[column], layout, zone)
                            .map_err(|()| blanked[position].add(number, value))
                            .ok()
                            .flatten()
                    });
                    has_values[position] |= text.is_some();
                    values.push(text);
                }
            }
        }
        for (position, &column) in described.iter().enumerate() {
            let Some(value) = cell(column) else { continue };
            let stored = match plan.columns[column].kind.metadata_kind() {
                Kind::Text => value.to_owned(),
                // Values that can't be read are kept as written and listed.
                _ => stored_text(value, &plan.columns[column], layout, zone)
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| value.to_owned()),
            };
            let slot = &mut group.metadata[position];
            match slot {
                None => *slot = Some(stored),
                Some(first) if *first != stored => {
                    let label = group_label(&(group.identifier.clone(), group.sensor.clone()));
                    if !varies[position].contains(&label) {
                        varies[position].push(label);
                    }
                }
                Some(_) => {}
            }
        }
        Ok(())
    })?;
    ensure!(!header, "The file has no header row");
    let mut issues = Vec::new();
    let issue = |detail: String| Issue {
        path: label.clone(),
        detail,
        input: None,
        clock_unset: false,
    };
    let examples = |failures: &Failures| {
        let listed = failures
            .examples
            .iter()
            .map(|(row, value)| {
                if value.is_empty() {
                    format!("row {row}")
                } else {
                    format!("row {row}: {value:?}")
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!(" (the first: {listed})")
    };
    let zone_name = zone.map_or_else(|| "UTC".to_owned(), |zone| zone.to_string());
    let skipped_one = format!(
        "has a local time that doesn't exist in {zone_name}, because the clock moved forward \
         past it,"
    );
    let skipped_many = format!(
        "have local times that don't exist in {zone_name}, because the clock moved forward \
         past them,"
    );
    for (failures, what) in [
        (
            &unreadable_time,
            ("has no readable timestamp", "have no readable timestamp"),
        ),
        (&skipped_time, (skipped_one.as_str(), skipped_many.as_str())),
        (
            &missing_identifier,
            ("has no identifier", "have no identifier"),
        ),
        (&missing_sensor, ("has no sensor", "have no sensor")),
    ] {
        if failures.count > 0 {
            let (rows, verb, left) = if failures.count == 1 {
                ("row", what.0, "was")
            } else {
                ("rows", what.1, "were")
            };
            issues.push(issue(format!(
                "{} {rows} {verb} and {left} left out{}.",
                thousands(failures.count),
                examples(failures)
            )));
        }
    }
    for (failures, &column) in blanked.iter().zip(&measured) {
        if failures.count > 0 {
            let column = &plan.columns[column];
            issues.push(issue(format!(
                "{} of {} {} and {} left blank{}.",
                counted(failures.count, "value", "values"),
                column.name,
                not_a(column.kind, failures.count),
                if failures.count == 1 { "was" } else { "were" },
                examples(failures)
            )));
        }
    }
    for (labels, &column) in varies.iter().zip(&described) {
        if !labels.is_empty() {
            let shown: Vec<_> = labels.iter().take(EXAMPLES).cloned().collect();
            issues.push(issue(format!(
                "Metadata column {} changes within {} ({}{}); each keeps its first value.",
                plan.columns[column].name,
                counted(labels.len(), "source", "sources"),
                shown.join(", "),
                if labels.len() > shown.len() {
                    ", …"
                } else {
                    ""
                }
            )));
        }
    }
    ensure!(
        !groups.is_empty(),
        "No rows could be imported{}",
        if unreadable_time.count > 0 {
            format!(
                ": no row has a readable timestamp{}",
                examples(&unreadable_time)
            )
        } else {
            String::new()
        }
    );
    // Identifiers name sources, so they must differ: one shared by several
    // sensor types is told apart by the sensor type.
    let mut sensors_per_identifier = HashMap::<&str, usize>::new();
    for group in &groups {
        *sensors_per_identifier.entry(&group.identifier).or_default() += 1;
    }
    let stem = plan.file.stem();
    let identifiers: Vec<String> = groups
        .iter()
        .map(|group| {
            let base = if identifier.is_some() {
                group.identifier.clone()
            } else {
                stem.clone()
            };
            if sensors_per_identifier[group.identifier.as_str()] > 1 {
                format!("{base} · {}", group.sensor)
            } else {
                base
            }
        })
        .collect();
    let metadata_columns: Vec<MetadataColumn> = described
        .iter()
        .map(|&column| {
            let column = &plan.columns[column];
            MetadataColumn::WithUnit((
                column.name.clone(),
                column.kind.metadata_kind(),
                column.unit.clone(),
            ))
        })
        .collect();
    let schemas: BTreeMap<&String, Schema> = present
        .iter()
        .map(|(kind, has_values)| {
            let fields = measured
                .iter()
                .zip(has_values)
                .filter(|(_, has)| **has)
                .map(|(&column, _)| {
                    let column = &plan.columns[column];
                    Field {
                        sampling_seconds: None,
                        name: column.name.clone(),
                        source: column.header.clone(),
                        kind: if column.kind == ColumnType::Number {
                            Kind::Number
                        } else {
                            Kind::Text
                        },
                        optional: true,
                        simplified_view: true,
                        unit: column.unit.clone(),
                    }
                })
                .collect();
            let schema = Schema {
                id: kind.clone(),
                version: 1,
                // Empty without a timestamp column: the source's rows have no time.
                timestamp: timestamp.map_or_else(String::new, |timestamp| {
                    plan.columns[timestamp].header.clone()
                }),
                timestamp_format: timestamp
                    .and_then(|timestamp| plan.columns[timestamp].format.clone()),
                sampling_seconds: None,
                metadata_columns: metadata_columns.clone(),
                calculated_columns: Vec::new(),
                utc_offset_minutes: 0,
                time_zone: zone,
                delimiter: layout.delimiter,
                sheet: plan.file.sheet.clone(),
                missing: layout.blanks.clone(),
                fields,
                csv: CsvLayout {
                    header_row: Some(layout.header_row),
                    ..CsvLayout::default()
                },
                sums_export: None,
                unprefixed: plan.unprefixed,
            };
            (kind, schema)
        })
        .collect();
    let file_name = plan.file.path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    // The same file read again from another folder makes the same sources.
    let mut named = plan.clone();
    named.file.path = PathBuf::from(&file_name);
    let tag_names: Vec<String> = plan
        .tags
        .iter()
        .map(|(name, _)| name.trim().to_owned())
        .collect();
    let mut sources = Vec::new();
    for (group, identifier_tag) in groups.into_iter().zip(identifiers) {
        cancellation.check()?;
        let schema = &schemas[&group.sensor];
        if schema.fields.is_empty() {
            issues.push(issue(format!(
                "{} has no measurement values, so it was left out.",
                group_label(&(group.identifier.clone(), group.sensor.clone()))
            )));
            continue;
        }
        let key = digest(&(
            "table_import",
            IMPORT_VERSION,
            &hash,
            &named,
            &group.identifier,
            &group.sensor,
        ))?;
        let mut order: Vec<usize> = (0..group.times.len()).collect();
        // Rows without a time keep the file's order, after any with one.
        order.sort_by_key(|&row| {
            (
                group.times[row].is_none(),
                group.times[row],
                group.records[row],
            )
        });
        let kept: Vec<(usize, &str)> = measured
            .iter()
            .enumerate()
            .filter(|&(_, &column)| {
                schema
                    .fields
                    .iter()
                    .any(|field| field.source == plan.columns[column].header)
            })
            .map(|(position, &column)| (position, plan.columns[column].name.as_str()))
            .collect();
        let chunk_rows = (BATCH_CELLS / (kept.len() + 2)).max(1);
        let mut shards = Vec::new();
        for chunk in order.chunks(chunk_rows) {
            cancellation.check()?;
            let times: Vec<Option<i64>> = chunk.iter().map(|&row| group.times[row]).collect();
            let mut columns = vec![
                Column::new(
                    ROW.into(),
                    chunk
                        .iter()
                        .map(|&row| group.records[row])
                        .collect::<Vec<_>>(),
                ),
                Column::new(TIME.into(), times.clone()),
            ];
            for &(position, name) in &kept {
                columns.push(match &group.values[position] {
                    Buffer::Number(values) => Column::new(
                        name.into(),
                        chunk.iter().map(|&row| values[row]).collect::<Vec<_>>(),
                    ),
                    Buffer::Text(values) => Column::new(
                        name.into(),
                        chunk
                            .iter()
                            .map(|&row| values[row].clone())
                            .collect::<Vec<_>>(),
                    ),
                });
            }
            let mut frame = DataFrame::new(columns)?;
            let file = format!("import-{key}-{}.parquet", shards.len());
            let mut staging = tempfile::NamedTempFile::new_in(&parquet)?;
            ParquetWriter::new(staging.as_file_mut()).finish(&mut frame)?;
            staging.as_file().sync_all()?;
            staging.persist(parquet.join(&file))?;
            shards.push(Shard {
                file,
                rows: chunk.len(),
                min: times.iter().flatten().min().copied(),
                max: times.iter().flatten().max().copied(),
                origin: None,
                columns: None,
            });
        }
        let mut tags = BTreeMap::new();
        tags.insert(IDENTIFIER.to_owned(), identifier_tag);
        let mut tag_types = BTreeMap::new();
        let mut tag_info = BTreeMap::new();
        for (&column, value) in described.iter().zip(&group.metadata) {
            let column = &plan.columns[column];
            tags.insert(column.name.clone(), value.clone().unwrap_or_default());
            if let Some(declaration) = metadata_columns
                .iter()
                .find(|declared| declared.name() == column.name)
                .and_then(MetadataColumn::declaration)
            {
                tag_types.insert(column.name.clone(), declaration);
            }
            if !column.unit.is_empty() {
                tag_info.insert(column.name.clone(), column.unit.clone());
            }
        }
        for (name, value) in &plan.tags {
            tags.insert(name.trim().to_owned(), value.trim().to_owned());
        }
        sources.push(Source {
            key,
            path: file_name.clone(),
            sheet: plan.file.sheet.clone(),
            schema: schema.clone(),
            tags,
            source_time_zone: plan.source_time_zone,
            upas_volume_m3: None,
            shards,
            original_identifier: None,
            imported_bounds: None,
            field_cadence_ms: None,
            header_tags: Vec::new(),
            tag_info,
            tag_types,
            scan_tags: tag_names.clone(),
            length_ms: None,
            median_gap_ms: None,
            skipped_times: None,
            content_hash: Some(hash.clone()),
            imported_from: Some(path.clone()),
        });
    }
    ensure!(!sources.is_empty(), "No source has measurement values");
    for source in &mut sources {
        let timing = cache::source_timing(&db, &workspace, source, false, cancellation)?;
        source.length_ms = timing.length_ms;
        source.median_gap_ms = timing.median_gap_ms;
        source.field_cadence_ms = Some(crate::cadence::load(
            &db,
            &workspace,
            source,
            source
                .schema
                .fields
                .iter()
                .filter(|field| field.kind == Kind::Number)
                .map(|field| field.name.as_str()),
            || cancellation.check(),
        )?);
    }
    issues.extend(adopt_metadata_types(&mut sources, 0)?);
    let id = digest(&(
        "table_import",
        IMPORT_VERSION,
        plan,
        &hash,
        &sources,
        &issues,
    ))?;
    let mut revision = Revision {
        id,
        sources,
        issues,
        scan_settings: None,
        import_decisions: Vec::new(),
        columns: None,
    };
    cancellation.check()?;
    db.execute(
        "INSERT OR IGNORE INTO revisions (id, payload) VALUES (?1, ?2)",
        params![revision.id, serde_json::to_string(&revision)?],
    )?;
    revision.add_identifiers()?;
    Ok(revision)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, text: &str) -> ImportFile {
        let path = dir.join(name);
        fs::write(&path, text).unwrap();
        ImportFile { path, sheet: None }
    }

    fn read(file: &ImportFile) -> (Inspection, ImportPlan) {
        super::read(file, None, &ScanCancellation::default()).unwrap()
    }

    fn kinds(plan: &ImportPlan) -> Vec<(&str, ColumnType, Role)> {
        plan.columns
            .iter()
            .map(|column| (column.name.as_str(), column.kind, column.role))
            .collect()
    }

    #[test]
    fn layouts_are_detected_from_the_first_rows() {
        let dir = tempfile::tempdir().unwrap();
        let file = write(
            dir.path(),
            "semicolons.csv",
            "Logger export\nSerial;A17\n\nTime;PM2,5 (µg/m³);Note\n\
             02/12/2026 10:45;12,5;ok\n02/12/2026 10:46;13,25;\n02/12/2026 10:47;NA;door\n",
        );
        let layout = detect(&file).unwrap();
        assert_eq!(layout.delimiter, ';');
        assert_eq!(layout.header_row, 4);
        assert!(layout.decimal_comma);
        let (inspection, plan) = read(&file);
        assert_eq!(inspection.rows, 3);
        assert_eq!(
            kinds(&plan),
            [
                ("Time", ColumnType::Datetime, Role::Timestamp),
                ("PM2,5", ColumnType::Number, Role::Measurement),
                ("Note", ColumnType::Text, Role::Measurement),
            ]
        );
        assert_eq!(plan.columns[1].unit, "µg/m³");
        assert_eq!(plan.columns[0].format.as_deref(), Some("%d/%m/%Y %H:%M"));
        assert_eq!(
            datetime_format_label(plan.columns[0].format.as_deref()),
            "31/12/2026 13:59"
        );
        assert_eq!(inspection.columns[1].blanks, 1);
        let tabs = write(dir.path(), "tabs.txt", "a\tb\tc\n1\t2\t3\n4\t5\t6\n");
        let layout = detect(&tabs).unwrap();
        assert_eq!(
            (layout.delimiter, layout.header_row, layout.decimal_comma),
            ('\t', 1, false)
        );
    }

    #[test]
    fn types_are_the_strictest_that_read_every_value() {
        let dir = tempfile::tempdir().unwrap();
        let file = write(
            dir.path(),
            "types.csv",
            "timestamp,count,flag,on,run,label,switched,empty\n\
             2026-12-02T10:45:00Z,1,0,yes,01:30:00,a,2026-12-02 11:00,\n\
             2026-12-02T10:46:00Z,2,1,No,90m,b,2026-12-02 11:30,\n\
             2026-12-02T10:47:00Z,3.5,1,TRUE,0d 00:05:00,c,,\n",
        );
        let (_, plan) = read(&file);
        assert_eq!(
            kinds(&plan),
            [
                ("timestamp", ColumnType::Datetime, Role::Timestamp),
                ("count", ColumnType::Number, Role::Measurement),
                ("flag", ColumnType::Number, Role::Measurement),
                ("on", ColumnType::Boolean, Role::Measurement),
                ("run", ColumnType::Duration, Role::Measurement),
                ("label", ColumnType::Text, Role::Measurement),
                ("switched", ColumnType::Datetime, Role::Measurement),
                ("empty", ColumnType::Text, Role::Ignore),
            ]
        );
    }

    fn long_file(dir: &Path) -> ImportFile {
        write(
            dir,
            "readings.csv",
            "identifier,sensor,timestamp,site,PM2.5,temperature,battery\n\
             H01,particle,2026-12-02 10:01:00,North,12,,3.9\n\
             H01,particle,2026-12-02 10:00:00,North,11,,4.0\n\
             H01,climate,2026-12-02 10:00:00,North,,19.5,x\n\
             H02,particle,2026-12-02 10:00:00,South,30,,4.1\n\
             H02,particle,bad time,South,31,,4.1\n\
             ,particle,2026-12-02 10:02:00,South,32,,4.1\n\
             H02,particle,2026-12-02 10:01:00,East,err,,4.0\n",
        )
    }

    #[test]
    fn identifier_and_sensor_columns_split_sources_and_constant_columns_are_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let file = long_file(dir.path());
        let (inspection, mut plan) = read(&file);
        assert_eq!(
            kinds(&plan),
            [
                ("identifier", ColumnType::Text, Role::Identifier),
                ("sensor", ColumnType::Text, Role::Sensor),
                ("timestamp", ColumnType::Datetime, Role::Timestamp),
                ("site", ColumnType::Text, Role::Measurement),
                ("PM2.5", ColumnType::Text, Role::Measurement),
                ("temperature", ColumnType::Number, Role::Measurement),
                ("battery", ColumnType::Text, Role::Measurement),
            ]
        );
        // "site" changes within H02, so it is not suggested; the user picks it.
        plan.columns[3].role = Role::Metadata;
        plan.columns[4].kind = ColumnType::Number;
        plan.columns[6].kind = ColumnType::Number;
        assert_eq!(
            plan.preview(&inspection),
            "Will create 3 sources of 2 sensor types (climate: 1 source, 2 columns; particle: \
             2 sources, 2 columns) from 7 rows."
        );
        let problem = |index| {
            plan.problem(&inspection, index)
                .map(|problem| problem.message)
        };
        assert_eq!(
            problem(2).as_deref(),
            Some("1 of 7 rows has no readable timestamp and will be left out")
        );
        assert_eq!(
            problem(0).as_deref(),
            Some("1 row has no identifier and will be left out")
        );
        assert_eq!(
            problem(3).as_deref(),
            Some("Changes within 1 source; each keeps its first value")
        );
        assert_eq!(
            problem(4).as_deref(),
            Some("1 of 6 values isn't a number; it will be left blank")
        );
        let workspace = tempfile::tempdir().unwrap();
        let revision = import(&plan, workspace.path(), &ScanCancellation::default()).unwrap();
        let sources: Vec<_> = revision
            .sources
            .iter()
            .map(|source| {
                (
                    source.tags[IDENTIFIER].as_str(),
                    source.tags[SENSOR].as_str(),
                    source.tags["site"].as_str(),
                    source.shards.iter().map(|shard| shard.rows).sum::<usize>(),
                    source
                        .schema
                        .fields
                        .iter()
                        .map(|field| field.name.as_str())
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        assert_eq!(
            sources,
            [
                (
                    "H01 · particle",
                    "particle",
                    "North",
                    2,
                    vec!["PM2.5", "battery"]
                ),
                ("H01 · climate", "climate", "North", 1, vec!["temperature"]),
                ("H02", "particle", "South", 2, vec!["PM2.5", "battery"]),
            ]
        );
        let details: Vec<_> = revision
            .issues
            .iter()
            .map(|issue| issue.detail.as_str())
            .collect();
        assert_eq!(
            details,
            [
                "1 row has no readable timestamp and was left out (the first: row 6: \"bad time\").",
                "1 row has no identifier and was left out (the first: row 7).",
                "1 value of PM2.5 isn't a number and was left blank (the first: row 8: \"err\").",
                "1 value of battery isn't a number and was left blank (the first: row 4: \"x\").",
                "Metadata column site changes within 1 source (H02 · particle); each keeps its \
                 first value.",
            ]
        );
        // Rows are in time order within each source.
        let first = &revision.sources[0];
        let frame =
            crate::records::read_shard(workspace.path(), &first.shards[0], None, None).unwrap();
        let times: Vec<i64> = frame
            .column(TIME)
            .unwrap()
            .i64()
            .unwrap()
            .into_no_null_iter()
            .collect();
        assert!(times.windows(2).all(|pair| pair[0] < pair[1]));
        let records: Vec<i64> = frame
            .column(ROW)
            .unwrap()
            .i64()
            .unwrap()
            .into_no_null_iter()
            .collect();
        assert_eq!(records, [3, 2]);
    }

    #[test]
    fn a_file_without_identifier_or_sensor_is_one_source_named_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = write(
            dir.path(),
            "kitchen.csv",
            "Date,Temp [C],door,run\n\
             02/12/2026 10:45,19.5,yes,1:30:00\n\
             02/12/2026 10:46,19.75,no,0:05:00\n\
             02/12/2026 10:47,20,maybe,0:06:00\n",
        );
        let (inspection, mut plan) = read(&file);
        assert_eq!(plan.sensor_type, "kitchen");
        // Unchanging over the one source, but these are measurements.
        assert_eq!(plan.columns[2].kind, ColumnType::Text);
        plan.columns[2].kind = ColumnType::Boolean;
        plan.time_zone = Some(chrono_tz::Europe::London);
        plan.source_time_zone = Some(chrono_tz::Africa::Dar_es_Salaam);
        plan.tags = vec![("household".into(), "H07".into())];
        assert_eq!(
            plan.preview(&inspection),
            "Will create 1 source of 1 sensor type (kitchen: 1 source, 3 columns) from 3 rows."
        );
        let workspace = tempfile::tempdir().unwrap();
        let revision = import(&plan, workspace.path(), &ScanCancellation::default()).unwrap();
        let [source] = revision.sources.as_slice() else {
            panic!("one source")
        };
        assert_eq!(source.tags[IDENTIFIER], "kitchen");
        assert_eq!(source.tags[SENSOR], "kitchen");
        assert_eq!(source.tags["household"], "H07");
        assert_eq!(source.scan_tags, ["household"]);
        assert_eq!(source.time_zone_label(), "Africa/Dar_es_Salaam");
        assert_eq!(source.schema.fields[0].unit, "C");
        assert_eq!(source.shards[0].min, Some(1_796_208_300_000));
        let frame =
            crate::records::read_shard(workspace.path(), &source.shards[0], None, None).unwrap();
        let text = |name: &str| -> Vec<Option<String>> {
            frame
                .column(name)
                .unwrap()
                .str()
                .unwrap()
                .into_iter()
                .map(|value| value.map(str::to_owned))
                .collect()
        };
        assert_eq!(
            text("door"),
            [Some("true".into()), Some("false".into()), None]
        );
        assert_eq!(
            text("run"),
            [
                Some("0d 01:30:00".into()),
                Some("0d 00:05:00".into()),
                Some("0d 00:06:00".into())
            ]
        );
        assert_eq!(
            revision.issues[0].detail,
            "1 value of door isn't true or false and was left blank (the first: row 4: \
             \"maybe\")."
        );
    }

    #[test]
    fn checks_refuse_what_the_import_cannot_make() {
        let dir = tempfile::tempdir().unwrap();
        let (_, mut plan) = read(&long_file(dir.path()));
        assert!(plan.check().is_ok());
        // Without a timestamp the rows have no time, which an import allows.
        plan.columns[2].role = Role::Ignore;
        assert!(plan.check().is_ok());
        // A measurement can't take the timestamp's name.
        plan.columns[2].role = Role::Measurement;
        assert_eq!(
            plan.check().unwrap_err().to_string(),
            "Measurement column \"timestamp\" uses a reserved name"
        );
        plan.columns[2].role = Role::Timestamp;
        let site = plan.columns[3].role;
        plan.columns[3].role = Role::Timestamp;
        assert_eq!(
            plan.check().unwrap_err().to_string(),
            "Choose at most one Timestamp column"
        );
        plan.columns[3].role = site;
        plan.columns[2].kind = ColumnType::Text;
        assert_eq!(
            plan.check().unwrap_err().to_string(),
            "The Timestamp column \"timestamp\" must be a Datetime"
        );
        plan.columns[2].kind = ColumnType::Datetime;
        plan.columns[3].name = "PM2.5".into();
        assert_eq!(
            plan.check().unwrap_err().to_string(),
            "Two columns are named \"PM2.5\""
        );
        plan.columns[3].name = "site".into();
        plan.columns[5].role = Role::Metadata;
        plan.columns[5].name = "source".into();
        assert_eq!(
            plan.check().unwrap_err().to_string(),
            "Metadata column \"source\" uses a reserved name"
        );
        plan.columns[5].name = "temperature".into();
        plan.tags = vec![("temperature".into(), "1".into())];
        assert_eq!(
            plan.check().unwrap_err().to_string(),
            "Metadata tag \"temperature\" repeats a metadata column or another tag"
        );
    }

    #[test]
    fn settings_are_saved_and_applied_by_column_name() {
        let dir = tempfile::tempdir().unwrap();
        let (_, mut plan) = read(&long_file(dir.path()));
        plan.columns[4].kind = ColumnType::Number;
        plan.columns[4].unit = "µg/m³".into();
        plan.time_zone = Some(chrono_tz::Europe::London);
        let path = dir.path().join("settings.toml");
        plan.settings().save(&path).unwrap();
        let (_, mut again) = read(&long_file(dir.path()));
        assert_eq!(again.apply(&ImportSettings::load(&path).unwrap()), 7);
        assert_eq!(again, plan);
    }
}
