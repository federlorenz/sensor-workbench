//! Stove use monitor (SUMs) export zips: a `metrics/` folder with one file of
//! readings per mission (`.json.gz` or `.csv`), and `missions.csv` (or
//! `mission.csv`), `tags.csv`, `sensors.csv` and `events.csv` beside it.
//! Each mission becomes one source.
use super::*;
use std::{collections::HashMap, io::Cursor};

/// The readings column of a channel: `ch{channel}_{measurement}`.
fn channel_column(channel: i64, measure: &str) -> String {
    format!("ch{channel}_{measure}")
}

/// The sensor types SUMs exports list in `sensors.csv`, for an export without it.
const STANDARD_SENSORS: [(i64, &str); 10] = [
    (0, "temperature"),
    (1, "temperature"),
    (2, "temperature"),
    (3, "temperature"),
    (4, "temperature"),
    (5, "power"),
    (6, "power"),
    (7, "current"),
    (8, "current"),
    (9, "temperature"),
];

/// One mission's metrics file in the zip.
struct MetricFile {
    /// The mission ID as the file names it.
    mission: String,
    entry: String,
}

/// An event from `events.csv`, in milliseconds since the epoch.
struct Event {
    processor: String,
    start: i64,
    stop: i64,
}

/// What a SUMs export zip holds besides the readings.
struct Export {
    metrics: Vec<MetricFile>,
    /// Rows of `missions.csv`, by upper-case mission ID: column name → value.
    missions: HashMap<String, HashMap<String, String>>,
    /// Tags by upper-case mission ID, in file order.
    tags: HashMap<String, Vec<String>>,
    /// Measurement name by sensor type ID.
    sensors: HashMap<i64, String>,
    events: Vec<(String, Event)>,
}

/// A processor in an export's `events.csv`, with how many events and
/// missions it has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessorCount {
    pub name: String,
    pub events: usize,
    pub missions: usize,
}

/// A question asked while scanning: which processors' events to mark in an
/// export that has several.
#[derive(Clone, Debug)]
pub struct ProcessorQuestion {
    /// The zip, relative to the scan folder.
    pub path: String,
    pub processors: Vec<ProcessorCount>,
}

fn missions_entry(archive: &zip::ZipArchive<File>) -> Option<&'static str> {
    ["missions.csv", "mission.csv"]
        .into_iter()
        .find(|name| archive.index_for_name(name).is_some())
}

fn metric_files(archive: &zip::ZipArchive<File>) -> Vec<MetricFile> {
    let mut files: Vec<_> = archive
        .file_names()
        .filter_map(|name| {
            let name = name.ok()?;
            let file = name.strip_prefix("metrics/")?;
            let mission = file
                .strip_suffix(".json.gz")
                .or_else(|| file.strip_suffix(".csv"))?;
            (!mission.is_empty() && !mission.contains('/')).then(|| MetricFile {
                mission: mission.to_owned(),
                entry: name.to_string(),
            })
        })
        .collect();
    files.sort_by(|a, b| a.entry.cmp(&b.entry));
    files
}

/// Open `path` as a SUMs export, or `None` when it is another kind of zip.
fn open(path: &Path) -> Result<Option<zip::ZipArchive<File>>> {
    let archive = zip::ZipArchive::new(File::open(path)?).context("Read zip file")?;
    let export = missions_entry(&archive).is_some() && !metric_files(&archive).is_empty();
    Ok(export.then_some(archive))
}

fn read_entry(archive: &mut zip::ZipArchive<File>, name: &str) -> Result<Vec<u8>> {
    let mut entry = archive
        .by_name(name)
        .with_context(|| format!("Read {name}"))?;
    let mut bytes = Vec::with_capacity(entry.size() as usize);
    entry
        .read_to_end(&mut bytes)
        .with_context(|| format!("Read {name}"))?;
    Ok(bytes)
}

/// The rows of a CSV in the zip as column name → value, or none when the
/// file is absent.
fn read_table(
    archive: &mut zip::ZipArchive<File>,
    name: &str,
) -> Result<Vec<HashMap<String, String>>> {
    if archive.index_for_name(name).is_none() {
        return Ok(Vec::new());
    }
    let bytes = read_entry(archive, name)?;
    let mut reader = csv::ReaderBuilder::new()
        .flexible(true)
        .from_reader(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes));
    let header: Vec<String> = reader
        .headers()
        .with_context(|| format!("Read {name}"))?
        .iter()
        .map(|name| name.trim().to_owned())
        .collect();
    let mut rows = Vec::new();
    for record in reader.records() {
        let record = record.with_context(|| format!("Read {name}"))?;
        rows.push(
            header
                .iter()
                .cloned()
                .zip(record.iter().map(|value| value.trim().to_owned()))
                .collect(),
        );
    }
    Ok(rows)
}

fn parse_utc(value: &str) -> Result<i64> {
    // `missions.csv` writes `2025-03-21 10:58:51+00`; the readings and events RFC 3339.
    let normalized = value.trim().replacen(' ', "T", 1);
    let normalized = match normalized.rfind(['+', '-']) {
        Some(sign) if sign > 10 && normalized[sign + 1..].len() == 2 => {
            format!("{normalized}:00")
        }
        _ => normalized,
    };
    Ok(chrono::DateTime::parse_from_rfc3339(&normalized)
        .with_context(|| format!("Unreadable time {value:?}"))?
        .timestamp_millis())
}

fn read_events(archive: &mut zip::ZipArchive<File>) -> Result<Vec<(String, Event)>> {
    let mut events = Vec::new();
    for (line, row) in read_table(archive, "events.csv")?.into_iter().enumerate() {
        let field = |name: &str| row.get(name).map(String::as_str).unwrap_or("");
        let event = (|| {
            let start = parse_utc(field("start_time"))?;
            let stop = parse_utc(field("stop_time"))?;
            ensure!(stop >= start, "The event stops before it starts");
            Ok(Event {
                processor: field("processor_name").to_owned(),
                start,
                stop,
            })
        })()
        .with_context(|| format!("events.csv row {}", line + 2))?;
        events.push((field("mission_id").to_uppercase(), event));
    }
    Ok(events)
}

/// The processors in the export at `path`, or `None` when it is not a
/// SUMs export.
pub fn processors(path: &Path) -> Result<Option<Vec<ProcessorCount>>> {
    let Some(mut archive) = open(path)? else {
        return Ok(None);
    };
    let mut counts: BTreeMap<String, (usize, BTreeSet<String>)> = BTreeMap::new();
    for (mission, event) in read_events(&mut archive)? {
        let (events, missions) = counts.entry(event.processor).or_default();
        *events += 1;
        missions.insert(mission);
    }
    Ok(Some(
        counts
            .into_iter()
            .map(|(name, (events, missions))| ProcessorCount {
                name,
                events,
                missions: missions.len(),
            })
            .collect(),
    ))
}

impl Export {
    fn read(archive: &mut zip::ZipArchive<File>) -> Result<Self> {
        let missions_name = missions_entry(archive).context("Missing missions.csv")?;
        let missions = read_table(archive, missions_name)?
            .into_iter()
            .filter_map(|row| Some((row.get("mission_id")?.to_uppercase(), row)))
            .collect();
        let mut tags: HashMap<String, Vec<String>> = HashMap::new();
        for row in read_table(archive, "tags.csv")? {
            if let (Some(mission), Some(tag)) = (row.get("mission_id"), row.get("tag")) {
                if !tag.is_empty() {
                    tags.entry(mission.to_uppercase())
                        .or_default()
                        .push(tag.clone());
                }
            }
        }
        let mut sensors: HashMap<i64, String> = read_table(archive, "sensors.csv")?
            .into_iter()
            .filter_map(|row| {
                let id = row.get("id")?.parse().ok()?;
                let measure = row.get("measure_name")?.trim();
                (!measure.is_empty()).then(|| (id, measure.replace(' ', "_")))
            })
            .collect();
        if sensors.is_empty() {
            sensors = STANDARD_SENSORS
                .iter()
                .map(|&(id, measure)| (id, measure.to_owned()))
                .collect();
        }
        Ok(Self {
            metrics: metric_files(archive),
            missions,
            tags,
            sensors,
            events: read_events(archive)?,
        })
    }

    fn measure(&self, sensor_type: Option<i64>) -> String {
        match sensor_type {
            Some(id) => self
                .sensors
                .get(&id)
                .cloned()
                .unwrap_or_else(|| format!("sensor{id}")),
            None => "value".to_owned(),
        }
    }
}

/// How one SUMs export zip is imported.
pub(super) struct ExportOptions<'a> {
    /// The zip, relative to the scan folder.
    pub file: &'a Path,
    pub decisions: &'a [ImportRepair],
    /// The processors whose events to mark; all of them when `None`.
    pub processors: Option<&'a [String]>,
    pub progress: Option<MissionProgress<'a>>,
}

/// The events column of a mission: its name, and the mission's event spans,
/// or `None` when the export has no events at all.
#[derive(Clone, Copy)]
struct EventMarks<'a> {
    column: &'a str,
    spans: Option<&'a [(i64, i64)]>,
}

/// One reading as the export writes it.
#[derive(serde::Deserialize)]
struct Reading {
    #[serde(default)]
    channel: Option<i64>,
    #[serde(default)]
    sensor_type_id: Option<i64>,
    timestamp: String,
    value: Option<f64>,
}

fn read_readings(archive: &mut zip::ZipArchive<File>, file: &MetricFile) -> Result<Vec<Reading>> {
    let bytes = read_entry(archive, &file.entry)?;
    if file.entry.ends_with(".json.gz") {
        let mut json = Vec::new();
        flate2::read::MultiGzDecoder::new(Cursor::new(bytes))
            .read_to_end(&mut json)
            .context("Decompress readings")?;
        return serde_json::from_slice(&json).context("Read readings");
    }
    let mut reader = csv::ReaderBuilder::new()
        .flexible(true)
        .from_reader(Cursor::new(bytes));
    let mut readings = Vec::new();
    for record in reader.deserialize() {
        readings.push(record.context("Read readings")?);
    }
    Ok(readings)
}

/// The reading columns of one mission, sorted.
fn channel_columns(export: &Export, readings: &[Reading]) -> Result<Vec<String>> {
    let mut columns: BTreeMap<String, Option<i64>> = BTreeMap::new();
    for reading in readings {
        let channel = reading.channel.unwrap_or(0);
        let column = channel_column(channel, &export.measure(reading.sensor_type_id));
        match columns.get(&column) {
            Some(sensor) if *sensor != reading.sensor_type_id => {
                bail!("Two sensors on channel {channel} both give {column}")
            }
            Some(_) => {}
            None => {
                columns.insert(column, reading.sensor_type_id);
            }
        }
    }
    Ok(columns.into_keys().collect())
}

/// The events column a schema adds, if any.
fn events_column(schema: &Schema) -> Option<&str> {
    let sums = schema.sums_export.as_ref()?;
    Some(sums.events.as_ref()?.column.as_str())
}

/// The rows to import for one mission: a header and its rows, sorted by time.
struct MissionRows {
    header: Vec<String>,
    rows: Vec<Vec<String>>,
}

fn mission_rows(
    export: &Export,
    readings: Vec<Reading>,
    timestamp: &str,
    events: Option<EventMarks>,
) -> Result<MissionRows> {
    let names = channel_columns(export, &readings)?;
    let mut parsed = Vec::with_capacity(readings.len());
    for (index, reading) in readings.into_iter().enumerate() {
        let time =
            parse_utc(&reading.timestamp).with_context(|| format!("Reading {}", index + 1))?;
        let column = channel_column(
            reading.channel.unwrap_or(0),
            &export.measure(reading.sensor_type_id),
        );
        parsed.push((time, column, reading.value));
    }
    let position: HashMap<&str, usize> = names
        .iter()
        .enumerate()
        .map(|(index, name)| (name.as_str(), index))
        .collect();
    // One row per time. A time repeated in a channel keeps its first reading.
    let mut times: BTreeMap<i64, Vec<Option<f64>>> = BTreeMap::new();
    for (time, column, value) in parsed {
        let slot = &mut times.entry(time).or_insert_with(|| vec![None; names.len()])
            [position[column.as_str()]];
        if slot.is_none() {
            *slot = value.filter(|value| value.is_finite());
        }
    }
    let mut header = vec![timestamp.to_owned()];
    header.extend(names.iter().cloned());
    if let Some(events) = events {
        header.push(events.column.to_owned());
    }
    let mut spans = events
        .and_then(|events| events.spans)
        .map(|spans| spans.iter().peekable());
    let rows = times
        .into_iter()
        .map(|(time, values)| {
            let mut row = Vec::with_capacity(header.len());
            row.push(
                chrono::DateTime::from_timestamp_millis(time)
                    .expect("parsed time")
                    .format("%Y-%m-%dT%H:%M:%S%.3fZ")
                    .to_string(),
            );
            row.extend(
                values
                    .into_iter()
                    .map(|value| value.map_or_else(String::new, |value| value.to_string())),
            );
            if events.is_some() {
                row.push(match &mut spans {
                    // The export has no events at all: unknown, not "none".
                    None => String::new(),
                    Some(spans) => {
                        // Spans are sorted by start and do not overlap after merging.
                        while spans.peek().is_some_and(|&&(_, stop)| stop <= time) {
                            spans.next();
                        }
                        let inside = spans
                            .peek()
                            .is_some_and(|&&(start, stop)| start <= time && time < stop);
                        if inside { "1" } else { "0" }.to_owned()
                    }
                });
            }
            row
        })
        .collect();
    Ok(MissionRows { header, rows })
}

/// Sort and merge a mission's event spans, so overlapping events from
/// several processors count once.
fn merge_spans(mut spans: Vec<(i64, i64)>) -> Vec<(i64, i64)> {
    spans.sort_unstable();
    let mut merged: Vec<(i64, i64)> = Vec::with_capacity(spans.len());
    for (start, stop) in spans {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(stop),
            _ => merged.push((start, stop)),
        }
    }
    merged
}

/// The metadata of one mission, in the schema's order.
fn mission_metadata(
    schema: &Schema,
    patterns: &[Option<regex::Regex>],
    export: &Export,
    file: &MetricFile,
    processors: &str,
) -> Vec<(String, String)> {
    let key = file.mission.to_uppercase();
    let row = export.missions.get(&key);
    let field = |name: &str| {
        row.and_then(|row| row.get(name))
            .cloned()
            .unwrap_or_default()
    };
    let tags = export.tags.get(&key).map(Vec::as_slice).unwrap_or(&[]);
    let sums = schema.sums_export.as_ref().expect("SUMs export schema");
    let mut values = Vec::new();
    for (name, _) in SUMS_METADATA {
        let value = match name {
            "mission_id" => row
                .and_then(|row| row.get("mission_id"))
                .cloned()
                .unwrap_or_else(|| file.mission.clone()),
            "mission_start" => field("start_time"),
            name => field(name),
        };
        values.push((name.to_owned(), value));
    }
    values.push((SUMS_TAGS.to_owned(), tags.join(", ")));
    for (column, pattern) in sums.tag_columns.iter().zip(patterns) {
        let matched: Vec<_> = tags
            .iter()
            .filter(|tag| column.matches(pattern.as_ref(), tag))
            .map(String::as_str)
            .collect();
        values.push((column.name.clone(), matched.join(", ")));
    }
    if sums.events.is_some() {
        values.push((SUMS_EVENT_PROCESSORS.to_owned(), processors.to_owned()));
    }
    values
}

impl Input<'_> {
    /// Import every mission of the SUMs export at `self.absolute`, marking
    /// events of `chosen` processors (all of them when `None`). Not a SUMs
    /// export: nothing.
    pub(super) fn sums(
        &self,
        schemas: &[Schema],
        options: ExportOptions,
        sources: &mut Vec<Source>,
        issues: &mut Vec<Issue>,
    ) -> Result<()> {
        let ExportOptions {
            file,
            decisions,
            processors: chosen,
            progress,
        } = options;
        let Some(mut archive) = open(self.absolute)? else {
            return Ok(());
        };
        let readers: Vec<Schema> = schemas
            .iter()
            .filter(|schema| schema.sums_export.is_some())
            .cloned()
            .collect();
        ensure!(
            !readers.is_empty(),
            "This is a SUMs export, but no schema reads SUMs exports. Add a [sums_export] \
             section to one, as in the bundled sums schema"
        );
        for schema in &readers {
            for (name, _) in schema.sums_metadata() {
                if let Some(tag) = self.tags.keys().find(|tag| tag.eq_ignore_ascii_case(&name)) {
                    bail!(
                        "The SUMs export column {name:?} repeats the folder tag {tag:?}. Rename \
                         the folder level, or the tag column in schema {}",
                        schema.id
                    );
                }
            }
        }
        let patterns = readers
            .iter()
            .map(|schema| {
                let sums = schema.sums_export.as_ref().expect("SUMs export schema");
                sums.tag_columns.iter().map(TagColumn::compile).collect()
            })
            .collect::<Result<Vec<Vec<_>>>>()?;
        let export = Export::read(&mut archive)?;
        let any_events = !export.events.is_empty();
        let mut processors: Vec<String> = match chosen {
            Some(chosen) => chosen.to_vec(),
            None => export
                .events
                .iter()
                .map(|(_, event)| event.processor.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
        };
        processors.sort();
        processors.dedup();
        let mut spans: HashMap<&str, Vec<(i64, i64)>> = HashMap::new();
        for (mission, event) in &export.events {
            if processors.contains(&event.processor) {
                spans
                    .entry(mission.as_str())
                    .or_default()
                    .push((event.start, event.stop));
            }
        }
        let spans: HashMap<&str, Vec<(i64, i64)>> = spans
            .into_iter()
            .map(|(mission, spans)| (mission, merge_spans(spans)))
            .collect();
        let listed = if any_events {
            processors.join(", ")
        } else {
            String::new()
        };
        // `self` holds this thread's catalog connection, which workers cannot
        // share; each worker opens its own.
        let (workspace, absolute, relative, cancellation, fingerprint, all_variables, folder_tags) = (
            self.workspace,
            self.absolute,
            self.relative,
            self.cancellation,
            self.fingerprint,
            self.all_variables,
            self.tags,
        );
        let file_path = file.to_owned();
        // Plain threads, not rayon workers: a rayon worker waiting for
        // Polars to write a shard would start another mission on the same
        // stack, nesting missions until the stack overflows.
        // A mission's metadata as tags, after the folder tags, with types.
        let described = |schema: &Schema, file: &MetricFile| {
            let mut tags = folder_tags.clone();
            let mut captured = HeaderTags::default();
            let reader = readers
                .iter()
                .position(|reader| reader.id == schema.id && reader.version == schema.version)
                .expect("a SUMs reader");
            let metadata = mission_metadata(schema, &patterns[reader], &export, file, &listed);
            for ((name, value), (_, number)) in metadata.into_iter().zip(schema.sums_metadata()) {
                let unit = (name == "sample_interval").then(|| "s".to_owned());
                if let Some(unit) = &unit {
                    captured.info.insert(name.clone(), unit.clone());
                }
                captured.types.insert(
                    name.clone(),
                    MetadataType {
                        kind: if number { Kind::Number } else { Kind::Text },
                        unit,
                    },
                );
                captured.names.push(name.clone());
                tags.insert(name, value);
            }
            (tags, captured)
        };
        let import = |db: &mut Result<rusqlite::Connection>,
                      archive: &mut Result<zip::ZipArchive<File>>,
                      file: &MetricFile| {
            let input = ScanInput {
                file: file_path.clone(),
                sheet: Some(file.mission.clone()),
            };
            let imported = (|| {
                cancellation.check()?;
                let db = db.as_ref().map_err(|error| anyhow::anyhow!("{error:#}"))?;
                let archive = archive
                    .as_mut()
                    .map_err(|error| anyhow::anyhow!("{error:#}"))?;
                let (candidates, forced) = decided_schemas(&readers, &input, decisions)?;
                // The zip's hash, the mission and the schema decide the
                // readings, so the cache needs no readings to be read.
                let identity = digest(&("sums_export_v1", &listed))?;
                let sheet = Some(file.mission.clone());
                // A macro, not a closure: each use borrows its own tags.
                macro_rules! input_for {
                    ($tags:expr, $captured:expr) => {
                        Input {
                            header: $captured,
                            all_variables,
                            cancellation,
                            workspace,
                            absolute,
                            relative,
                            fingerprint,
                            tags: $tags,
                            db,
                            check_each: false,
                        }
                    };
                }
                if !all_variables {
                    for schema in candidates.iter() {
                        let (tags, captured) = described(schema, file);
                        let input = input_for!(&tags, &captured);
                        let key = input.source_key(schema, &sheet, Some(&identity))?;
                        if let Some(source) = input.cached_source(&key)? {
                            return Ok(source);
                        }
                    }
                }
                let readings = read_readings(archive, file)?;
                ensure!(!readings.is_empty(), "The mission has no readings");
                // Choose the schema by the columns this mission has.
                let channels = channel_columns(&export, &readings)?;
                let header_of = |schema: &Schema| -> BTreeMap<String, usize> {
                    std::iter::once(schema.timestamp.clone())
                        .chain(channels.iter().cloned())
                        .chain(events_column(schema).map(str::to_owned))
                        .zip(0..)
                        .collect()
                };
                if forced {
                    validate_header(&candidates[0], &header_of(&candidates[0]))?;
                }
                let matching: Vec<_> = candidates
                    .iter()
                    .filter(|schema| matches(schema, &header_of(schema)))
                    .collect();
                ensure!(
                    !matching.is_empty(),
                    "No SUMs schema reads this mission's readings, which are in {}",
                    channels.join(", ")
                );
                let schema = choose(matching)?;
                let mission_spans = spans
                    .get(file.mission.to_uppercase().as_str())
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let events = events_column(schema).map(|column| EventMarks {
                    column,
                    spans: any_events.then_some(mission_spans),
                });
                let MissionRows { header, rows } =
                    mission_rows(&export, readings, &schema.timestamp, events)?;
                let (tags, captured) = described(schema, file);
                let columns = header_map(header)?;
                let mut rows = rows.into_iter().zip(1..);
                input_for!(&tags, &captured).ingest(
                    schema,
                    sheet,
                    &columns,
                    Some(&identity),
                    || Ok(rows.next().map(|(row, record)| (record, row))),
                )
            })();
            (input, imported)
        };
        let next = std::sync::atomic::AtomicUsize::new(0);
        let finished = std::sync::atomic::AtomicUsize::new(0);
        let total = export.metrics.len();
        let workers = std::thread::available_parallelism()
            .map_or(1, |count| count.get())
            .min(MAX_SCAN_WORKERS)
            .min(export.metrics.len())
            .max(1);
        let mut outcomes: Vec<(usize, (ScanInput, Result<Source>))> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..workers)
                .map(|_| {
                    scope.spawn(|| {
                        let mut db = catalog(workspace);
                        let mut archive = File::open(absolute)
                            .map_err(anyhow::Error::from)
                            .and_then(|file| Ok(zip::ZipArchive::new(file)?));
                        let mut done = Vec::new();
                        loop {
                            let index = next.fetch_add(1, Ordering::Relaxed);
                            let Some(file) = export.metrics.get(index) else {
                                break;
                            };
                            done.push((index, import(&mut db, &mut archive, file)));
                            let count = finished.fetch_add(1, Ordering::Relaxed) + 1;
                            if let Some(progress) = progress {
                                progress(ScanProgress::Missions {
                                    path: relative.to_owned(),
                                    done: count,
                                    total,
                                });
                            }
                        }
                        done
                    })
                })
                .collect();
            threads
                .into_iter()
                .flat_map(|thread| thread.join().expect("SUMs import thread"))
                .collect()
        });
        outcomes.sort_by_key(|(index, _)| *index);
        let outcomes = outcomes.into_iter().map(|(_, outcome)| outcome);
        for (input, imported) in outcomes {
            match imported {
                Ok(source) => include_source(source, input, decisions, sources, issues),
                Err(error) if error.is::<ScanCancelled>() => return Err(error),
                Err(error) => issues.push(Issue {
                    path: format!(
                        "{} [{}]",
                        self.relative,
                        input.sheet.as_deref().unwrap_or_default()
                    ),
                    detail: format!("{error:#}"),
                    input: None,
                    clock_unset: false,
                }),
            }
        }
        // Each mission skipped the per-source check; check the zip once.
        self.fingerprint
            .check_imported(self.absolute, self.cancellation)?;
        Ok(())
    }
}
