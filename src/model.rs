use anyhow::{ensure, Context, Result};
use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, Offset, TimeZone, Utc};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub const TIME: &str = "_timestamp_utc_ms";
pub const ROW: &str = "_source_record";
/// The built-in column of hours since each source's first reading.
pub const ELAPSED: &str = "elapsed";
pub const SENSOR: &str = "sensor";
pub const IDENTIFIER: &str = "identifier";
pub const VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Number,
    Text,
    /// A date and time, for metadata only, such as when a monitor was
    /// installed. Kept as written; read in the source's time zone unless it
    /// has its own offset.
    Datetime,
}

impl Kind {
    /// The kind's name in messages, such as "number".
    pub fn label(&self) -> &'static str {
        match self {
            Self::Number => "number",
            Self::Text => "text",
            Self::Datetime => "datetime",
        }
    }

    /// How a column of this kind reads in tables and calculations.
    pub fn field_kind(&self) -> crate::dataset::FieldKind {
        use crate::dataset::FieldKind;
        match self {
            Self::Number => FieldKind::Number,
            Self::Text => FieldKind::Text,
            Self::Datetime => FieldKind::Timestamp,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampling_seconds: Option<u32>,
    pub name: String,
    pub source: String,
    pub kind: Kind,
    #[serde(default)]
    pub optional: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub simplified_view: bool,
    #[serde(default)]
    pub unit: String,
}

/// Schema declaration for source metadata. A bare name retains the text default.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum MetadataColumn {
    Name(String),
    Typed((String, Kind)),
    WithUnit((String, Kind, String)),
}

impl MetadataColumn {
    pub fn name(&self) -> &str {
        match self {
            Self::Name(name) | Self::Typed((name, _)) | Self::WithUnit((name, _, _)) => name,
        }
    }

    pub fn kind(&self) -> Option<&Kind> {
        match self {
            Self::Name(_) => None,
            Self::Typed((_, kind)) | Self::WithUnit((_, kind, _)) => Some(kind),
        }
    }

    pub fn unit(&self) -> Option<&str> {
        match self {
            Self::WithUnit((_, _, unit)) => Some(unit),
            _ => None,
        }
    }

    pub(crate) fn declaration(&self) -> Option<MetadataType> {
        Some(MetadataType {
            kind: self.kind()?.clone(),
            unit: self.unit().map(str::to_owned),
        })
    }

    pub(crate) fn rename(&mut self, replacement: &str) {
        match self {
            Self::Name(name) | Self::Typed((name, _)) | Self::WithUnit((name, _, _)) => {
                *name = replacement.to_owned();
            }
        }
    }
}

/// A metadata column computed from a source's other metadata, such as a
/// concentration from filter weights and sampled volume.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CalculatedColumn {
    pub name: String,
    /// A column expression, as in **Calculate column values**, over the
    /// source's metadata columns, such as `col('a') / col('b') * 1000`.
    pub expression: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub unit: String,
    /// Show a per-reading calculated column in Simplified tables, like a
    /// measurement field with `simplified_view`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub simplified_view: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MetadataType {
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schema {
    pub id: String,
    pub version: u32,
    pub timestamp: String,
    #[serde(default)]
    pub timestamp_format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampling_seconds: Option<u32>,
    /// Metadata columns that every scanned source of this monitor has, empty until filled in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub metadata_columns: Vec<MetadataColumn>,
    /// Number metadata columns computed from other metadata when a source is
    /// scanned, and again on **Dataset → Evaluate columns**.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calculated_columns: Vec<CalculatedColumn>,
    #[serde(default)]
    pub utc_offset_minutes: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_zone: Option<chrono_tz::Tz>,
    #[serde(default = "comma")]
    pub delimiter: char,
    #[serde(default)]
    pub sheet: Option<String>,
    #[serde(default)]
    pub missing: Vec<String>,
    pub fields: Vec<Field>,
    #[serde(default, skip_serializing_if = "CsvLayout::is_default")]
    pub csv: CsvLayout,
    /// Read stove use monitor (SUMs) export zips instead of CSV files: one
    /// source per mission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sums_export: Option<SumsExport>,
    /// Name its columns in a dataset by field alone, as `flow`, rather than
    /// after the schema too, as `upas_flow`: for datasets of one kind of
    /// source, such as one form's submissions.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unprefixed: bool,
}

/// How a SUMs export zip (a `metrics/` folder of missions with
/// `missions.csv`, `tags.csv`, `sensors.csv` and `events.csv`) is read.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SumsExport {
    /// Metadata columns filled from each mission's tags.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tag_columns: Vec<TagColumn>,
    /// A reading column marking the readings inside events, such as cooking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<SumsEvents>,
}

/// A metadata column holding the mission tags that are one of `values`
/// (ignoring case) or match `pattern` (a regular expression), joined with
/// ", " when several do.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TagColumn {
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
}

impl TagColumn {
    /// The compiled `pattern`, if any.
    pub fn compile(&self) -> Result<Option<regex::Regex>> {
        self.pattern
            .as_deref()
            .map(|pattern| {
                regex::Regex::new(pattern)
                    .with_context(|| format!("Tag column {:?} has an invalid pattern", self.name))
            })
            .transpose()
    }

    /// Whether `tag` belongs in this column, given the compiled pattern.
    pub fn matches(&self, pattern: Option<&regex::Regex>, tag: &str) -> bool {
        self.values
            .iter()
            .any(|value| value.eq_ignore_ascii_case(tag))
            || pattern.is_some_and(|pattern| pattern.is_match(tag))
    }
}

/// The reading column for events: 1 inside an event of the chosen
/// processors (from its start up to, not including, its stop), 0 outside,
/// and blank when the export has no events at all.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SumsEvents {
    pub column: String,
}

/// The metadata a SUMs export gives each mission, with whether it is a number.
pub const SUMS_METADATA: [(&str, bool); 11] = [
    ("mission_id", false),
    ("mission_name", false),
    ("meter_name", false),
    ("device_id", false),
    ("sample_interval", true),
    ("mission_start", false),
    ("campaign", false),
    ("organization_name", false),
    ("creator_username", false),
    ("notes", false),
    ("last_data_transfer_at", false),
];
/// The metadata column listing all of a mission's tags.
pub const SUMS_TAGS: &str = "tags";
/// The metadata column naming the processors whose events were marked.
pub const SUMS_EVENT_PROCESSORS: &str = "event_processors";

impl Schema {
    /// Every metadata column a SUMs export schema gives its sources, in
    /// order, with whether each is a number.
    pub fn sums_metadata(&self) -> Vec<(String, bool)> {
        let Some(export) = &self.sums_export else {
            return Vec::new();
        };
        let mut names: Vec<_> = SUMS_METADATA
            .iter()
            .map(|&(name, number)| (name.to_owned(), number))
            .collect();
        names.push((SUMS_TAGS.to_owned(), false));
        names.extend(
            export
                .tag_columns
                .iter()
                .map(|column| (column.name.clone(), false)),
        );
        if export.events.is_some() {
            names.push((SUMS_EVENT_PROCESSORS.to_owned(), false));
        }
        names
    }
}

/// A source timestamp read in the schema's time zone. Around a clock change
/// a local time can happen twice, when the clock goes back, or not at all,
/// when it goes forward.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SourceTime {
    At(i64),
    /// A local time the clock passed twice: the first and the second time.
    Repeated(i64, i64),
    /// A local time the clock skipped.
    Skipped,
}

impl Schema {
    pub(crate) fn parse_timestamp(&self, value: &str) -> Result<i64> {
        match self.parse_source_time(value)? {
            SourceTime::At(time) | SourceTime::Repeated(time, _) => Ok(time),
            SourceTime::Skipped => anyhow::bail!(
                "Local timestamp does not exist in {}: the clock moved forward past it",
                self.time_zone
                    .map_or_else(String::new, |zone| zone.to_string())
            ),
        }
    }

    pub(crate) fn parse_source_time(&self, value: &str) -> Result<SourceTime> {
        parse_source_time(
            value,
            self.timestamp_format.as_deref(),
            self.utc_offset_minutes,
            self.time_zone,
        )
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CsvLayout {
    #[serde(default)]
    pub header_row: Option<u32>,
    #[serde(default)]
    pub data_row: Option<u32>,
    #[serde(default)]
    pub concatenate_by_folder: bool,
    #[serde(default)]
    pub blank_header_from_sibling: bool,
    #[serde(default)]
    pub trim_substitute: bool,
    #[serde(default)]
    pub allow_short_rows: bool,
    /// Capture `name,value,unit/info` rows above the CSV header row as source metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_metadata: Option<HeaderMetadata>,
}

/// Which rows of a CSV preamble become source metadata tags.
///
/// Each row is `name,value[,unit/info]`, split with the schema's delimiter. Blank rows and
/// rows with fewer than two fields (such as section headings) are skipped.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HeaderMetadata {
    /// First one-based row to read. Defaults to 1.
    #[serde(default)]
    pub first_row: Option<u32>,
    /// Last one-based row to read. Defaults to the row before `header_row`.
    #[serde(default)]
    pub last_row: Option<u32>,
    /// Text added to the start of every tag name.
    #[serde(default)]
    pub prefix: String,
    /// Capture only these names (before the prefix is added). Empty captures every row.
    #[serde(default)]
    pub include: Vec<String>,
    /// Skip these names (before the prefix is added).
    #[serde(default)]
    pub exclude: Vec<String>,
    /// Type and unit declarations keyed by the preamble name before adding the prefix.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<MetadataColumn>,
}

impl CsvLayout {
    pub fn header_row(&self) -> u32 {
        self.header_row.unwrap_or(1)
    }
    pub fn data_row(&self) -> u32 {
        self.data_row
            .unwrap_or_else(|| self.header_row().saturating_add(1))
    }
    fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

fn comma() -> char {
    ','
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub tag_levels: Vec<String>,
    pub schemas: Vec<Schema>,
}

/// The files of `schemas/`, built into the app. Add a monitor's schema by
/// adding its file there and here.
const BUNDLED_SCHEMAS: [(&str, &str); 8] = [
    ("scan-tags.toml", include_str!("../schemas/scan-tags.toml")),
    ("lascar.toml", include_str!("../schemas/lascar.toml")),
    ("lcm.toml", include_str!("../schemas/lcm.toml")),
    ("lcm-v2.toml", include_str!("../schemas/lcm-v2.toml")),
    ("purpleair.toml", include_str!("../schemas/purpleair.toml")),
    ("sums.toml", include_str!("../schemas/sums.toml")),
    ("upas.toml", include_str!("../schemas/upas.toml")),
    ("upas-v2.toml", include_str!("../schemas/upas-v2.toml")),
];

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let cfg = if path.is_dir() {
            Self::load_folder(path)?
        } else {
            let text = fs::read_to_string(path)?;
            // One monitor's schema, with a top-level `id`, as in a schema
            // folder or a saved copy of a bundled schema.
            let single = toml::from_str::<toml::Table>(&text)
                .is_ok_and(|table| table.contains_key("id") && !table.contains_key("schemas"));
            if single {
                Self::from_files(vec![(path.to_path_buf(), text)])?
            } else {
                toml::from_str(&text)
                    .with_context(|| format!("Read schema configuration {}", path.display()))?
            }
        };
        cfg.validate()
            .with_context(|| format!("Validate schema configuration {}", path.display()))?;
        Ok(cfg)
    }

    fn load_folder(path: &Path) -> Result<Self> {
        let mut files = Vec::new();
        for entry in
            fs::read_dir(path).with_context(|| format!("Read schema folder {}", path.display()))?
        {
            let file = entry?.path();
            if file
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
                && file.is_file()
            {
                files.push(file);
            }
        }
        files.sort();
        let files = files
            .into_iter()
            .map(|file| {
                let text = fs::read_to_string(&file)
                    .with_context(|| format!("Read schema file {}", file.display()))?;
                Ok((file, text))
            })
            .collect::<Result<Vec<_>>>()?;
        Self::from_files(files).map_err(|error| {
            if error.to_string().starts_with("No monitor schemas found") {
                anyhow::anyhow!("No monitor schemas found in {}", path.display())
            } else {
                error
            }
        })
    }

    /// The schemas of a folder's files, each named and read: one schema per
    /// file, or `[[schemas]]` and `tag_levels` as in a combined file.
    fn from_files(files: Vec<(PathBuf, String)>) -> Result<Self> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct SchemaFile {
            tag_levels: Option<Vec<String>>,
            #[serde(default)]
            schemas: Vec<Schema>,
        }

        let mut schemas = Vec::new();
        let mut ids = std::collections::BTreeMap::new();
        let mut tag_levels = None;
        for (file, text) in files {
            let (file_schemas, file_tags) = (|| -> Result<_> {
                let value: toml::Table = toml::from_str(&text)?;
                if value.contains_key("schemas")
                    || value.contains_key("tag_levels") && !value.contains_key("id")
                {
                    let config: SchemaFile = toml::Value::Table(value).try_into()?;
                    ensure!(
                        !config.schemas.is_empty() || config.tag_levels.is_some(),
                        "Define a schema or tag_levels"
                    );
                    Ok((config.schemas, config.tag_levels))
                } else {
                    let schema: Schema = toml::Value::Table(value).try_into()?;
                    Ok((vec![schema], None))
                }
            })()
            .with_context(|| format!("Read schema file {}", file.display()))?;
            if let Some(levels) = file_tags {
                if let Some((previous, previous_file)) = &tag_levels {
                    ensure!(
                        previous == &levels,
                        "Conflicting tag_levels in {} and {}",
                        file.display(),
                        previous_file
                    );
                } else {
                    tag_levels = Some((levels, file.display().to_string()));
                }
            }
            for schema in file_schemas {
                if let Some(previous) =
                    ids.insert((schema.id.clone(), schema.version), file.clone())
                {
                    anyhow::bail!(
                        "Duplicate schema {} v{} in {} and {}",
                        schema.id,
                        schema.version,
                        previous.display(),
                        file.display()
                    );
                }
                Self {
                    tag_levels: Vec::new(),
                    schemas: vec![schema.clone()],
                }
                .validate()
                .with_context(|| {
                    format!(
                        "Validate schema {} v{} in {}",
                        schema.id,
                        schema.version,
                        file.display()
                    )
                })?;
                schemas.push(schema);
            }
        }
        ensure!(!schemas.is_empty(), "No monitor schemas found");
        Ok(Self {
            tag_levels: tag_levels.map_or_else(Vec::new, |(levels, _)| levels),
            schemas,
        })
    }

    /// The schemas built into the app: the files in `schemas/`, one per
    /// monitor and version, with the folder tag levels in `scan-tags.toml`.
    pub fn bundled() -> Result<Self> {
        Self::from_files(
            BUNDLED_SCHEMAS
                .iter()
                .map(|(name, text)| (PathBuf::from(name), (*text).to_owned()))
                .collect(),
        )
        .context("Read bundled monitor schemas")
    }

    /// Each bundled schema with the file it is written in and that file's
    /// text, comments and all, in the order of the files.
    pub fn bundled_files() -> Result<Vec<(Schema, &'static str, &'static str)>> {
        let mut found = Vec::new();
        for (name, text) in BUNDLED_SCHEMAS {
            // scan-tags.toml holds only the folder tag levels.
            let Ok(config) = Self::from_files(vec![(PathBuf::from(name), text.to_owned())]) else {
                continue;
            };
            found.extend(
                config
                    .schemas
                    .into_iter()
                    .map(|schema| (schema, name, text)),
            );
        }
        Ok(found)
    }

    /// A custom file or folder, when supplied, defines the default folder tag levels.
    pub fn for_scan(custom: Option<&Path>, include_bundled: bool) -> Result<Self> {
        let mut config = custom.map(Self::load).transpose()?;
        if include_bundled {
            let bundled = Self::bundled()?;
            if let Some(config) = &mut config {
                for schema in bundled.schemas {
                    if let Some(custom) = config
                        .schemas
                        .iter()
                        .find(|custom| custom.id == schema.id && custom.version == schema.version)
                    {
                        // A copy of a bundled schema, such as the demo SUMs schema, is used once.
                        ensure!(
                            serde_json::to_value(custom)? == serde_json::to_value(&schema)?,
                            "Custom schema {} v{} duplicates a bundled schema. Use custom schemas only, or give the custom schema a different ID or version.",
                            schema.id, schema.version
                        );
                        continue;
                    }
                    config.schemas.push(schema);
                }
            } else {
                config = Some(bundled);
            }
        }
        let config = config
            .context("Select bundled monitor schemas or provide a custom schema folder or file")?;
        config.validate()?;
        Ok(config)
    }

    pub fn with_folder_tag_levels(mut self, input: &str) -> Result<Self> {
        if !input.trim().is_empty() {
            self.tag_levels = input.split(',').map(str::trim).map(str::to_owned).collect();
            self.validate()?;
        }
        Ok(self)
    }

    fn validate(&self) -> Result<()> {
        let mut tags = std::collections::BTreeSet::new();
        ensure!(
            self.tag_levels
                .iter()
                .all(|tag| !tag.trim().is_empty() && tags.insert(tag.to_lowercase())),
            "Folder tag names must be non-empty and unique"
        );
        ensure!(
            !self.tag_levels.iter().any(|tag| [
                IDENTIFIER,
                SENSOR,
                "timestamp",
                "start",
                "end",
                ELAPSED,
                "source",
                "source_record"
            ]
            .iter()
            .any(|name| tag.eq_ignore_ascii_case(name))),
            "A folder tag uses a reserved dataset column name"
        );
        let mut schemas = std::collections::BTreeSet::new();
        ensure!(!self.schemas.is_empty(), "Define at least one schema");
        for schema in &self.schemas {
            ensure!(
                !schema.id.trim().is_empty() && schemas.insert((&schema.id, schema.version)),
                "Schema ID and version must uniquely identify a schema"
            );
            ensure!(
                !schema.timestamp.trim().is_empty(),
                "Timestamp column cannot be empty"
            );
            ensure!(
                schema.sampling_seconds.is_none_or(|seconds| seconds > 0),
                "Schema sampling interval must be at least one second"
            );
            let mut metadata = std::collections::BTreeSet::new();
            for column in &schema.metadata_columns {
                let name = column.name();
                ensure!(
                    !name.is_empty() && name.trim() == name,
                    "Metadata column names must be non-empty, without leading or trailing spaces"
                );
                ensure!(
                    !is_reserved_metadata_name(name),
                    "Metadata column {name:?} uses a reserved name"
                );
                ensure!(
                    metadata.insert(name.to_lowercase()),
                    "Duplicate metadata column {name:?} in schema {}",
                    schema.id
                );
                ensure!(
                    !self
                        .tag_levels
                        .iter()
                        .any(|tag| tag.eq_ignore_ascii_case(name)),
                    "Metadata column {name:?} duplicates a folder tag"
                );
            }
            for column in &schema.calculated_columns {
                let name = column.name.as_str();
                ensure!(
                    !name.is_empty() && name.trim() == name,
                    "Calculated column names must be non-empty, without leading or trailing spaces"
                );
                ensure!(
                    !is_reserved_metadata_name(name),
                    "Calculated column {name:?} uses a reserved name"
                );
                ensure!(
                    metadata.insert(name.to_lowercase()),
                    "Calculated column {name:?} in schema {} repeats a metadata column name",
                    schema.id
                );
                ensure!(
                    !self
                        .tag_levels
                        .iter()
                        .any(|tag| tag.eq_ignore_ascii_case(name)),
                    "Calculated column {name:?} duplicates a folder tag"
                );
            }
            if let Some(export) = &schema.sums_export {
                ensure!(
                    schema.sheet.is_none() && schema.csv == CsvLayout::default(),
                    "Schema {} reads SUMs export zips, so it cannot set a worksheet or CSV layout",
                    schema.id
                );
                for column in &export.tag_columns {
                    ensure!(
                        column.values.is_empty() != column.pattern.is_none(),
                        "Tag column {:?} needs either values or a pattern",
                        column.name
                    );
                    column.compile()?;
                }
                for (name, _) in schema.sums_metadata() {
                    ensure!(
                        !name.is_empty() && name.trim() == name,
                        "Tag column names must be non-empty, without leading or trailing spaces"
                    );
                    // A clash with a folder tag is reported when an export is
                    // imported, so this schema can sit beside any folder levels.
                    ensure!(
                        !is_reserved_metadata_name(&name) && metadata.insert(name.to_lowercase()),
                        "Metadata column {name:?} from the SUMs export is reserved or \
                         duplicates another metadata column in schema {}",
                        schema.id
                    );
                }
                if let Some(events) = &export.events {
                    ensure!(
                        !events.column.trim().is_empty()
                            && events.column != schema.timestamp
                            && !events.column.starts_with("ch"),
                        "The events column must be named, and not like the timestamp or a \
                         channel column (ch0_temperature)"
                    );
                }
            }
            crate::calculated::check_schema(schema)?;
            ensure!(
                schema.delimiter.is_ascii()
                    && !matches!(schema.delimiter, '\r' | '\n' | '\0' | '"'),
                "Unsupported CSV delimiter"
            );
            ensure!(
                !schema.fields.is_empty(),
                "Schema {} has no measurement fields",
                schema.id
            );
            ensure!(
                schema.csv.header_row() > 0 && schema.csv.data_row() > schema.csv.header_row(),
                "CSV data row must follow its one-based header row"
            );
            ensure!(
                !schema.csv.blank_header_from_sibling || schema.csv.concatenate_by_folder,
                "A sibling header requires folder concatenation"
            );
            if let Some(spec) = &schema.csv.header_metadata {
                ensure!(
                    schema.sheet.is_none(),
                    "Header metadata applies to CSV files, not worksheets"
                );
                ensure!(
                    !schema.csv.concatenate_by_folder,
                    "Header metadata cannot be combined with folder concatenation"
                );
                let first = spec.first_row.unwrap_or(1);
                let last = spec
                    .last_row
                    .unwrap_or_else(|| schema.csv.header_row().saturating_sub(1));
                ensure!(
                    first >= 1 && first <= last && last < schema.csv.header_row(),
                    "Header metadata rows must run from row 1 or later to a row before the CSV header row"
                );
                ensure!(
                    spec.include
                        .iter()
                        .chain(&spec.exclude)
                        .all(|name| !name.trim().is_empty() && name.trim() == name),
                    "Header metadata names must be non-empty, without leading or trailing spaces"
                );
                let mut names = BTreeSet::new();
                for column in &spec.columns {
                    let raw = column.name();
                    let name = format!("{}{raw}", spec.prefix);
                    ensure!(
                        !raw.is_empty() && raw.trim() == raw,
                        "Header metadata column names must be non-empty, without leading or trailing spaces"
                    );
                    ensure!(
                        names.insert(name.to_lowercase()),
                        "Duplicate header metadata column {raw:?}"
                    );
                    ensure!(
                        !is_reserved_metadata_name(&name)
                            && !metadata.contains(&name.to_lowercase())
                            && !self.tag_levels.iter().any(|tag| tag.eq_ignore_ascii_case(&name)),
                        "Header metadata column {name:?} is reserved or duplicates another metadata column"
                    );
                }
            }
            let mut names = std::collections::BTreeSet::new();
            let mut sources = std::collections::BTreeSet::from([schema.timestamp.as_str()]);
            for field in &schema.fields {
                ensure!(
                    field.kind != Kind::Datetime,
                    "Field {} cannot be a datetime: datetime is a metadata type. The schema's \
                     timestamp column gives each reading's time",
                    field.name
                );
                ensure!(
                    field.sampling_seconds.is_none_or(|seconds| seconds > 0),
                    "Field {} sampling interval must be at least one second",
                    field.name
                );
                ensure!(
                    !field.name.trim().is_empty()
                        && !matches!(field.name.as_str(), TIME | ROW)
                        && !field.name.eq_ignore_ascii_case(IDENTIFIER)
                        && names.insert(field.name.as_str()),
                    "Duplicate, empty or reserved field {}",
                    field.name
                );
                ensure!(
                    !field.source.trim().is_empty() && sources.insert(field.source.as_str()),
                    "Duplicate or empty source column {}",
                    field.source
                );
            }
            ensure!(
                (-1439..=1439).contains(&schema.utc_offset_minutes),
                "Invalid UTC offset"
            );
        }
        Ok(())
    }
}

/// Names that metadata columns cannot use: generated tags, internal columns, and the
/// headings of the Sources table.
pub fn is_reserved_metadata_name(name: &str) -> bool {
    [
        IDENTIFIER,
        SENSOR,
        TIME,
        ROW,
        "timestamp",
        "timestamp_utc",
        "source",
        "source_record",
        "start",
        "end",
        "length",
        ELAPSED,
        "rows",
        "group",
        "statistics",
        "weekday",
        "interval_start_utc",
        "Monitor/sensor name",
        "Start datetime (UTC)",
        "End datetime (UTC)",
    ]
    .iter()
    .any(|reserved| reserved.eq_ignore_ascii_case(name))
}

/// A datetime as metadata holds it: a wall-clock time, read in its source's
/// time zone, or an instant when written with `Z` or an offset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetadataTime {
    /// Milliseconds of the wall-clock time, counted as if it were UTC.
    Wall(i64),
    Utc(i64),
}

static METADATA_TIME: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(
        // ASCII digits only: `\d` would also take digits of other scripts.
        r"^([0-9]{4})-([0-9]{1,2})-([0-9]{1,2})(?:[ T]([0-9]{1,2}):([0-9]{2})(?::([0-9]{2})(?:\.([0-9]{1,9}))?)?)?\s*(Z|z|[+-][0-9]{2}(?::?[0-9]{2})?)?$",
    )
    .unwrap()
});

/// Read a number metadata value, written with a dot for decimals, such as
/// `12.5`, `-3` or `1.2e3`. Commas, units and words are refused.
pub fn parse_metadata_number(text: &str) -> Result<f64> {
    let trimmed = text.trim();
    match trimmed.parse::<f64>() {
        Ok(number) if number.is_finite() => Ok(number),
        _ if trimmed.contains(',') => anyhow::bail!(
            "{text:?} isn't a number. Use a dot for decimals, such as 12.5, and no thousands separators"
        ),
        _ => anyhow::bail!("{text:?} isn't a number. Enter digits, such as 12 or 12.5"),
    }
}

/// A typed metadata value read from its text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MetadataReading {
    Number(f64),
    /// An instant, in milliseconds since 1970 UTC.
    Instant(i64),
}

/// A metadata value that can't be read as its column's type. It is kept as
/// written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnreadableMetadata {
    pub source: String,
    pub column: String,
    pub value: String,
    pub reason: String,
}

/// What a datetime metadata value accepts, for messages.
pub const METADATA_TIME_SPELLING: &str =
    "year-month-day, with a time if wanted, such as 2026-05-12 or 2026-5-12 12:00:12";

/// Read a datetime metadata value: year-month-day, padded or not, then
/// optionally a time after a space or `T` (seconds and fractions optional),
/// then optionally `Z` or an offset such as `+02:00`. Day-first and
/// month-first dates are refused, since they cannot be told apart.
pub fn parse_metadata_time(text: &str) -> Result<MetadataTime> {
    let invalid = || format!("{text:?} is not a datetime. Enter {METADATA_TIME_SPELLING}");
    let parts = METADATA_TIME.captures(text.trim()).with_context(invalid)?;
    let number = |index: usize| -> u32 {
        parts
            .get(index)
            .map_or(0, |part| part.as_str().parse().unwrap_or(u32::MAX))
    };
    let date =
        NaiveDate::from_ymd_opt(number(1) as i32, number(2), number(3)).with_context(invalid)?;
    let nanos = parts.get(7).map_or(0, |digits| {
        format!("{:0<9}", digits.as_str())[..9].parse().unwrap_or(0)
    });
    let time = date
        .and_hms_nano_opt(number(4), number(5), number(6), nanos)
        .with_context(invalid)?;
    let wall = time.and_utc().timestamp_millis();
    Ok(match parts.get(8).map(|offset| offset.as_str()) {
        None => MetadataTime::Wall(wall),
        Some("Z" | "z") => MetadataTime::Utc(wall),
        Some(offset) => {
            let digits: String = offset.chars().filter(char::is_ascii_digit).collect();
            let hours = digits
                .get(..2)
                .and_then(|hours| hours.parse::<i64>().ok())
                .with_context(invalid)?;
            let minutes = match digits.get(2..) {
                None | Some("") => 0,
                Some(minutes) => minutes.parse::<i64>().ok().with_context(invalid)?,
            };
            // Hours and minutes each in range: +02:75 is not +03:15.
            ensure!(
                hours < 24 && minutes < 60,
                "{text:?} has an invalid offset {offset:?}: hours must be 00 to 23 and minutes \
                 00 to 59"
            );
            let sign = if offset.starts_with('-') { -1 } else { 1 };
            MetadataTime::Utc(wall - sign * (hours * 60 + minutes) * 60_000)
        }
    })
}

impl MetadataTime {
    /// The instant, reading a wall-clock time in `zone`. A time the clock
    /// skipped, or passed twice, is refused: an offset says which is meant.
    pub(crate) fn utc(self, zone: SourceTimeZone) -> Result<i64> {
        match self {
            Self::Utc(utc) => Ok(utc),
            Self::Wall(wall) => zone.exact_utc_from_wall(wall),
        }
    }
}

pub fn parse_time(value: &str, format: Option<&str>, offset: i32) -> Result<i64> {
    match parse_source_time(value, format, offset, None)? {
        SourceTime::At(time) | SourceTime::Repeated(time, _) => Ok(time),
        SourceTime::Skipped => anyhow::bail!("Invalid local timestamp"),
    }
}

pub fn parse_utc_range_bound(input: &str, upper: bool, time_only: bool) -> Result<i64> {
    if time_only {
        use chrono::{NaiveTime, Timelike};
        let time = input
            .parse::<NaiveTime>()
            .or_else(|_| NaiveTime::parse_from_str(input, "%H:%M"))
            .context("Enter a UTC time as HH:MM or HH:MM:SS")?;
        return Ok(i64::from(time.num_seconds_from_midnight()) * 1000
            + i64::from(time.nanosecond() / 1_000_000));
    }
    let date_only = input.parse::<NaiveDate>().is_ok();
    let time =
        parse_time(input, None, 0).context("Enter a UTC date (YYYY-MM-DD) or a date and time")?;
    Ok(time + if upper && date_only { 86_399_999 } else { 0 })
}

pub(crate) fn parse_source_time(
    value: &str,
    format: Option<&str>,
    offset: i32,
    time_zone: Option<chrono_tz::Tz>,
) -> Result<SourceTime> {
    if let Ok(time) = DateTime::parse_from_rfc3339(value) {
        return Ok(SourceTime::At(time.timestamp_millis()));
    }
    let zone = FixedOffset::east_opt(offset * 60).context("Invalid UTC offset")?;
    if let Some(format) = format {
        if let Ok(time) = DateTime::parse_from_str(value, format) {
            return Ok(SourceTime::At(time.timestamp_millis()));
        }
    }
    let time = match format {
        Some(format) => NaiveDateTime::parse_from_str(value, format).or_else(|_| {
            NaiveDate::parse_from_str(value, format).map(|date| date.and_hms_opt(0, 0, 0).unwrap())
        })?,
        None => value
            .parse::<NaiveDateTime>()
            .or_else(|_| NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S%.f"))
            .or_else(|_| {
                value
                    .parse::<NaiveDate>()
                    .map(|date| date.and_hms_opt(0, 0, 0).unwrap())
            })?,
    };
    if let Some(zone) = time_zone {
        return Ok(match zone.from_local_datetime(&time) {
            chrono::LocalResult::Single(timestamp) => SourceTime::At(timestamp.timestamp_millis()),
            chrono::LocalResult::Ambiguous(first, second) => {
                SourceTime::Repeated(first.timestamp_millis(), second.timestamp_millis())
            }
            chrono::LocalResult::None => SourceTime::Skipped,
        });
    }
    Ok(SourceTime::At(
        zone.from_local_datetime(&time)
            .single()
            .context("Invalid local timestamp")?
            .timestamp_millis(),
    ))
}

pub fn time_label(value: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(value)
        .map(|time| time.format("%Y-%m-%d %H:%M:%S%.3f").to_string())
        .unwrap_or_else(|| value.to_string())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Shard {
    pub file: String,
    pub rows: usize,
    /// The earliest and latest reading times, in UTC milliseconds: `None`
    /// when no row of the shard has a time, as in a table imported without
    /// a timestamp column. Datasets holding such shards are saved as
    /// [`crate::project::UNTIMED_FORMAT_VERSION`].
    pub min: Option<i64>,
    pub max: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<ShardOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub columns: Option<Vec<String>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShardOrigin {
    pub key: String,
    pub path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Source {
    pub key: String,
    pub path: String,
    pub sheet: Option<String>,
    pub schema: Schema,
    pub tags: BTreeMap<String, String>,
    /// Optional analysis zone assigned to this source when it was scanned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_time_zone: Option<chrono_tz::Tz>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upas_volume_m3: Option<f64>,
    pub shards: Vec<Shard>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_identifier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported_bounds: Option<(i64, i64)>,
    /// Physical field names and inferred intervals, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_cadence_ms: Option<BTreeMap<String, i64>>,
    /// Tags captured from the file header, in file order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub header_tags: Vec<String>,
    /// Unit or note text shown for source tags, by tag name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tag_info: BTreeMap<String, String>,
    /// Explicit schema datatypes for metadata cells. Older sources use text.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tag_types: BTreeMap<String, MetadataType>,
    /// Tags from the scanned folder levels, then the scan's own metadata tags, in scan order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scan_tags: Vec<String>,
    /// Length in milliseconds, calculated when the source was scanned. Older datasets omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length_ms: Option<i64>,
    /// Median positive interval between distinct timestamps, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub median_gap_ms: Option<i64>,
    /// Readings left out at import because their local time does not exist
    /// in the schema's time zone (the clock moved forward past it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped_times: Option<SkippedTimes>,
    /// Hash of the imported file's contents; for a folder of concatenated
    /// files, of their hashes. Appending skips files already in the dataset
    /// by it. Older datasets omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
    /// Where the file (or concatenated folder) was imported from, as an
    /// absolute path at the time. Older datasets omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported_from: Option<PathBuf>,
}

/// Readings a source's import left out for local times its clock skipped.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedTimes {
    pub rows: usize,
    pub first_record: u32,
    pub first_value: String,
}

impl Source {
    /// Read a metadata cell as `kind`. Blank cells, and cells of text
    /// columns, read as `None`. Datetimes without an offset are in the
    /// source's time zone.
    pub fn read_metadata(&self, kind: &Kind, text: &str) -> Result<Option<MetadataReading>> {
        if text.trim().is_empty() {
            return Ok(None);
        }
        Ok(match kind {
            Kind::Number => Some(MetadataReading::Number(parse_metadata_number(text)?)),
            Kind::Datetime => Some(MetadataReading::Instant(
                parse_metadata_time(text)?.utc(self.time_zone())?,
            )),
            Kind::Text => None,
        })
    }

    /// This source's metadata values that can't be read as their column's
    /// type, by column name.
    pub(crate) fn unreadable_metadata(
        &self,
        declarations: &BTreeMap<String, MetadataType>,
    ) -> Vec<UnreadableMetadata> {
        declarations
            .iter()
            .filter_map(|(name, declaration)| {
                let value = self.tags.get(name)?;
                let error = self.read_metadata(&declaration.kind, value).err()?;
                Some(UnreadableMetadata {
                    source: self.key.clone(),
                    column: name.clone(),
                    value: value.clone(),
                    reason: format!("{error:#}"),
                })
            })
            .collect()
    }

    pub(crate) fn time_zone(&self) -> SourceTimeZone {
        if let Some(zone) = self.source_time_zone.or(self.schema.time_zone) {
            SourceTimeZone::Named(zone)
        } else {
            SourceTimeZone::Fixed(self.fixed_time_offset().unwrap_or_else(|| Utc.fix()))
        }
    }

    pub fn time_zone_label(&self) -> String {
        if let Some(zone) = self.source_time_zone.or(self.schema.time_zone) {
            return zone.to_string();
        }
        match self.fixed_time_offset() {
            Some(offset) if offset.local_minus_utc() != 0 => format!("UTC{offset}"),
            _ => "UTC".into(),
        }
    }

    pub fn local_time_label(&self, timestamp: i64) -> String {
        let Some(time) = DateTime::<Utc>::from_timestamp_millis(timestamp) else {
            return timestamp.to_string();
        };
        const FORMAT: &str = "%Y-%m-%d %H:%M:%S%.3f %:z";
        if let Some(zone) = self.source_time_zone.or(self.schema.time_zone) {
            time.with_timezone(&zone).format(FORMAT).to_string()
        } else if let Some(offset) = self.fixed_time_offset() {
            time.with_timezone(&offset).format(FORMAT).to_string()
        } else {
            time.format(FORMAT).to_string()
        }
    }

    fn fixed_time_offset(&self) -> Option<FixedOffset> {
        FixedOffset::east_opt(self.schema.utc_offset_minutes.checked_mul(60)?)
    }

    /// The saved length, or the first-to-last span for datasets saved without one.
    pub fn length(&self) -> Option<i64> {
        self.length_ms.or_else(|| {
            self.bounds()
                .map(|(start, end)| end.saturating_sub(start).max(0))
        })
    }

    pub fn bounds(&self) -> Option<(i64, i64)> {
        self.imported_bounds.or_else(|| {
            Some((
                self.shards.iter().filter_map(|shard| shard.min).min()?,
                self.shards.iter().filter_map(|shard| shard.max).max()?,
            ))
        })
    }

    pub fn shard_key<'a>(&'a self, shard: &'a Shard) -> &'a str {
        shard
            .origin
            .as_ref()
            .map_or(&self.key, |origin| &origin.key)
    }

    pub fn contains_file(&self, key: &str) -> bool {
        self.key == key || self.shards.iter().any(|shard| self.shard_key(shard) == key)
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum SourceTimeZone {
    Named(chrono_tz::Tz),
    Fixed(FixedOffset),
}

impl SourceTimeZone {
    pub(crate) fn is_utc(self) -> bool {
        match self {
            Self::Named(zone) => zone == chrono_tz::UTC,
            Self::Fixed(offset) => offset.local_minus_utc() == 0,
        }
    }

    pub(crate) fn wall_time(self, utc_ms: i64) -> i64 {
        let offset = match self {
            Self::Fixed(offset) => offset,
            Self::Named(zone) => {
                let Some(time) = DateTime::from_timestamp_millis(utc_ms) else {
                    return utc_ms;
                };
                zone.offset_from_utc_datetime(&time.naive_utc()).fix()
            }
        };
        utc_ms.saturating_add(i64::from(offset.local_minus_utc()) * 1000)
    }

    /// When the clock passes the whole wall-clock span `[start, start +
    /// width)` twice, as in the hour a clock goes back, the UTC time it starts
    /// the second time.
    /// The instant of a wall-clock time here (milliseconds counted as if
    /// UTC): the first, when the clock passes it twice, and the time it
    /// would have been, when the clock skips it.
    pub(crate) fn utc_from_wall(self, wall_ms: i64) -> Option<i64> {
        let offset = match self {
            Self::Fixed(offset) => offset,
            Self::Named(zone) => {
                let wall = DateTime::from_timestamp_millis(wall_ms)?.naive_utc();
                match zone.from_local_datetime(&wall).earliest() {
                    Some(time) => return Some(time.timestamp_millis()),
                    None => zone.offset_from_utc_datetime(&wall).fix(),
                }
            }
        };
        wall_ms.checked_sub(i64::from(offset.local_minus_utc()) * 1000)
    }

    /// The one instant of a wall-clock time here, refusing a time the clock
    /// skipped or passed twice, with what to write instead.
    pub(crate) fn exact_utc_from_wall(self, wall_ms: i64) -> Result<i64> {
        let Self::Named(zone) = self else {
            return self
                .utc_from_wall(wall_ms)
                .context("The datetime is out of range");
        };
        let wall = DateTime::from_timestamp_millis(wall_ms)
            .context("The datetime is out of range")?
            .naive_utc();
        let shown = wall.format("%Y-%m-%d %H:%M");
        let offset = |time: DateTime<chrono_tz::Tz>| {
            let seconds = time.offset().fix().local_minus_utc();
            let sign = if seconds < 0 { '-' } else { '+' };
            let minutes = seconds.unsigned_abs() / 60;
            format!("{sign}{:02}:{:02}", minutes / 60, minutes % 60)
        };
        match zone.from_local_datetime(&wall) {
            chrono::LocalResult::Single(time) => Ok(time.timestamp_millis()),
            chrono::LocalResult::Ambiguous(first, second) => anyhow::bail!(
                "{shown} happens twice in {} (the clocks went back). Add the offset: {} for \
                 the first, {} for the second",
                zone.name(),
                offset(first),
                offset(second)
            ),
            chrono::LocalResult::None => {
                // The offset in force before the clocks changed.
                let before = offset(zone.from_utc_datetime(&(wall - chrono::Duration::days(1))));
                anyhow::bail!(
                    "{shown} didn't happen in {} (the clocks went forward). Check the time, or \
                     add an offset such as {before}",
                    zone.name()
                )
            }
        }
    }

    pub(crate) fn second_pass_start(self, start: i64, width: i64) -> Option<i64> {
        let Self::Named(zone) = self else {
            return None;
        };
        let resolve = |wall_ms: i64| {
            let wall = DateTime::from_timestamp_millis(wall_ms)?.naive_utc();
            Some(zone.from_local_datetime(&wall))
        };
        match (resolve(start)?, resolve(start.checked_add(width - 1)?)?) {
            (chrono::LocalResult::Ambiguous(_, second), chrono::LocalResult::Ambiguous(..)) => {
                Some(second.timestamp_millis())
            }
            _ => None,
        }
    }

    pub(crate) fn wall_interval_width(self, start: i64, width: i64) -> Option<i64> {
        let Self::Named(zone) = self else {
            return Some(width);
        };
        let before = |wall_ms| -> Option<i64> {
            let wall = DateTime::from_timestamp_millis(wall_ms)?.naive_utc();
            use chrono::LocalResult::*;
            match zone.from_local_datetime(&wall) {
                Single(time) => Some(time.timestamp_millis()),
                None => chrono_tz::GapInfo::new(&wall, &zone)?
                    .end
                    .map(|time| time.timestamp_millis()),
                Ambiguous(first, second) => {
                    // The clock repeats this boundary. In addition to everything
                    // before its first occurrence, count the portion of the fold
                    // between the offset transition and its second occurrence.
                    let first_ms = first.timestamp_millis();
                    let second_ms = second.timestamp_millis();
                    let (mut low, mut high) = (first_ms, second_ms);
                    while high - low > 1 {
                        let mid = low.midpoint(high);
                        let time = DateTime::from_timestamp_millis(mid)?;
                        if zone.offset_from_utc_datetime(&time.naive_utc()) == *first.offset() {
                            low = mid;
                        } else {
                            high = mid;
                        }
                    }
                    Some(first_ms + (second_ms - high))
                }
            }
        };
        Some(before(start.checked_add(width)?)? - before(start)?)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Issue {
    pub path: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<ScanInput>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub clock_unset: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanInput {
    pub file: PathBuf,
    pub sheet: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScanSettings {
    pub root: PathBuf,
    pub config: Config,
    pub metadata: Vec<(String, String)>,
    pub all_variables: bool,
    /// Optional analysis zone for the sources added by this scan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_time_zone: Option<chrono_tz::Tz>,
    /// Calculate source length from the median gap instead of summing non-gap intervals.
    #[serde(default, skip_serializing_if = "is_false")]
    pub median_gap_length: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ImportDecision {
    SetAside,
    UseSettings {
        schema: Option<(String, u32)>,
        utc_offset_minutes: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        time_zone: Option<chrono_tz::Tz>,
        #[serde(default, skip_serializing_if = "is_false")]
        accept_unset_clock: bool,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ImportRepair {
    pub input: ScanInput,
    // None restores automatic handling.
    pub decision: Option<ImportDecision>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Revision {
    pub id: String,
    pub sources: Vec<Source>,
    pub issues: Vec<Issue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scan_settings: Option<ScanSettings>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub import_decisions: Vec<ImportRepair>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) columns: Option<DatasetColumns>,
}

impl Revision {
    pub fn has_local_time(&self) -> bool {
        self.sources
            .iter()
            .any(|source| !source.time_zone().is_utc())
    }

    pub(crate) fn schema_metadata_names(&self) -> BTreeSet<&str> {
        self.sources
            .iter()
            .flat_map(|source| {
                source
                    .header_tags
                    .iter()
                    .map(String::as_str)
                    .chain(
                        source
                            .schema
                            .metadata_columns
                            .iter()
                            .map(MetadataColumn::name),
                    )
                    .chain(
                        source
                            .schema
                            .calculated_columns
                            .iter()
                            .map(|column| column.name.as_str()),
                    )
            })
            .collect()
    }

    /// Metadata tag names (without the generated identifier and sensor) in display order:
    /// scanned folder and scan tags, header tags, schema metadata columns, then any other
    /// tags alphabetically.
    /// The type of each typed metadata column (number or datetime). Other
    /// columns are text.
    pub fn metadata_kinds(&self) -> BTreeMap<String, Kind> {
        metadata_declarations(&self.sources)
            .into_iter()
            .map(|(name, declaration)| (name, declaration.kind))
            .collect()
    }

    /// Metadata values that can't be read as their column's type, in source
    /// order. They are kept as written.
    pub fn unreadable_metadata(&self) -> Vec<UnreadableMetadata> {
        let declarations = metadata_declarations(&self.sources);
        self.sources
            .iter()
            .flat_map(|source| source.unreadable_metadata(&declarations))
            .collect()
    }

    pub fn ordered_tags(&self) -> Vec<String> {
        let present: std::collections::BTreeSet<&str> = self
            .sources
            .iter()
            .flat_map(|source| source.tags.keys())
            .map(String::as_str)
            .filter(|name| !matches!(*name, IDENTIFIER | SENSOR))
            .collect();
        let mut seen = std::collections::BTreeSet::new();
        let mut ordered = Vec::new();
        let mut push = |name: &str| {
            if present.contains(name) && seen.insert(name.to_owned()) {
                ordered.push(name.to_owned());
            }
        };
        for source in &self.sources {
            source.scan_tags.iter().for_each(|name| push(name));
        }
        for source in &self.sources {
            source.header_tags.iter().for_each(|name| push(name));
        }
        for source in &self.sources {
            source
                .schema
                .metadata_columns
                .iter()
                .for_each(|column| push(column.name()));
        }
        for source in &self.sources {
            source
                .schema
                .calculated_columns
                .iter()
                .for_each(|column| push(&column.name));
        }
        present.iter().for_each(|name| push(name));
        ordered
    }

    pub(crate) fn add_identifiers(&mut self) -> Result<()> {
        for source in &mut self.sources {
            source.tags.insert(SENSOR.into(), source.schema.id.clone());
            if source.tags.contains_key(IDENTIFIER) {
                continue;
            }
            let folder = source.schema.csv.concatenate_by_folder && source.sheet.is_none();
            let mission = source
                .schema
                .sums_export
                .as_ref()
                .and(source.tags.get("mission_id"))
                .map(|id| id.to_uppercase());
            // A SUMs mission is identified by its mission ID, the same in any
            // export; the missions of one zip share its path.
            let identity = match mission {
                Some(mission) => {
                    serde_json::to_vec(&("sensor-workbench/identifier/sums-mission/v1", mission))?
                }
                None => {
                    serde_json::to_vec(&("sensor-workbench/identifier/v1", folder, &source.path))?
                }
            };
            let hash = blake3::hash(&identity);
            let mut bytes = [0; 16];
            bytes.copy_from_slice(&hash.as_bytes()[..16]);
            let identifier = uuid::Builder::from_custom_bytes(bytes).into_uuid();
            source
                .tags
                .insert(IDENTIFIER.into(), identifier.to_string());
        }
        Ok(())
    }
}

/// The declared type of each typed metadata column. A column's type applies
/// to every source that has it.
pub(crate) fn metadata_declarations<'a>(
    sources: impl IntoIterator<Item = &'a Source>,
) -> BTreeMap<String, MetadataType> {
    let mut declarations = BTreeMap::new();
    for source in sources {
        for (name, declaration) in &source.tag_types {
            if declaration.kind != Kind::Text {
                declarations
                    .entry(name.clone())
                    .or_insert_with(|| declaration.clone());
            }
        }
    }
    declarations
}

/// Give every source the dataset's type for each typed metadata column it
/// has, then list the values that can't be read as that type. Sources from
/// `check_from` on are checked in full; earlier ones only in the columns
/// whose type they took here.
pub(crate) fn adopt_metadata_types(
    sources: &mut [Source],
    check_from: usize,
) -> Result<Vec<Issue>> {
    validate_tag_types(sources.iter())?;
    let declarations = metadata_declarations(sources.iter());
    let mut issues = Vec::new();
    for (index, source) in sources.iter_mut().enumerate() {
        let mut checked = BTreeMap::new();
        for (name, declaration) in &declarations {
            if !source.tags.contains_key(name) {
                continue;
            }
            if !source.tag_types.contains_key(name) {
                source.tag_types.insert(name.clone(), declaration.clone());
                if let Some(unit) = &declaration.unit {
                    source
                        .tag_info
                        .entry(name.clone())
                        .or_insert_with(|| unit.clone());
                }
            } else if index < check_from {
                continue;
            }
            checked.insert(name.clone(), declaration.clone());
        }
        for unreadable in source.unreadable_metadata(&checked) {
            issues.push(Issue {
                path: source.path.clone(),
                detail: format!(
                    "Metadata column {:?} ({}): {}. The value is kept as written; correct it on the Sources tab.",
                    unreadable.column,
                    checked[&unreadable.column].kind.label(),
                    unreadable.reason
                ),
                input: None,
                clock_unset: false,
            });
        }
    }
    Ok(issues)
}

pub(crate) fn validate_tag_types<'a>(sources: impl IntoIterator<Item = &'a Source>) -> Result<()> {
    let mut declarations = BTreeMap::new();
    for source in sources {
        for (name, declaration) in &source.tag_types {
            let unit = declaration.unit.as_deref();
            let (kind, declared_unit) = declarations
                .entry(name)
                .or_insert((&declaration.kind, unit));
            ensure!(
                *kind == &declaration.kind,
                "Metadata column {name:?} has conflicting schema datatypes"
            );
            if let Some(unit) = unit {
                ensure!(
                    declared_unit.is_none_or(|previous| previous == unit),
                    "Metadata column {name:?} has conflicting schema units"
                );
                *declared_unit = Some(unit);
            }
        }
    }
    Ok(())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DatasetColumns {
    pub schema: Schema,
    physical_fields: BTreeMap<String, BTreeMap<String, String>>,
    /// Per-reading calculated columns: for each source key, the dataset
    /// column name and the schema's calculated column name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    calculated: BTreeMap<String, BTreeMap<String, String>>,
    /// Columns views leave out until chosen, as built-in columns that mean
    /// nothing for a dataset's kind of data.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub hidden: BTreeSet<String>,
}

impl DatasetColumns {
    pub(crate) fn retain_sources(&mut self, sources: &[Source]) {
        let keys: std::collections::BTreeSet<_> =
            sources.iter().map(|source| source.key.as_str()).collect();
        self.physical_fields
            .retain(|key, _| keys.contains(key.as_str()));
    }

    pub fn original_field(&self, source: &Source, name: &str) -> Option<&str> {
        self.physical_fields
            .get(&source.key)?
            .get(name)
            .map(String::as_str)
    }

    /// The schema's per-reading calculated column behind a dataset column.
    pub(crate) fn calculated_field(&self, source: &Source, name: &str) -> Option<&str> {
        self.calculated
            .get(&source.key)?
            .get(name)
            .map(String::as_str)
    }

    /// Add each source's per-reading calculated columns as number columns
    /// named like its measurements (`upas_PM2_5_corrected`), and drop ones
    /// whose calculation was removed. Columns already added keep their names.
    fn add_calculated(&mut self, sources: &[Source]) {
        use std::collections::BTreeSet;
        let previous: BTreeSet<String> = self
            .calculated
            .values()
            .flat_map(|mapping| mapping.keys().cloned())
            .collect();
        let mut assigned = BTreeMap::<(String, String), String>::new();
        for source in sources {
            for (dataset, original) in self.calculated.get(&source.key).into_iter().flatten() {
                assigned.insert(
                    (source.schema.id.clone(), original.clone()),
                    dataset.clone(),
                );
            }
        }
        let mut taken: BTreeSet<String> = self
            .schema
            .fields
            .iter()
            .map(|field| field.name.clone())
            .chain(
                [
                    TIME,
                    ROW,
                    IDENTIFIER,
                    "timestamp",
                    "timestamp_utc",
                    "source",
                    "source_record",
                    ELAPSED,
                    "group",
                    "statistics",
                    "weekday",
                    "interval_start_utc",
                ]
                .map(str::to_owned),
            )
            .collect();
        let mut calculated = BTreeMap::new();
        let mut current = BTreeSet::new();
        let mut sorted: Vec<_> = sources.iter().collect();
        sorted.sort_by_key(|source| (&source.schema.id, source.schema.version, &source.key));
        for source in sorted {
            let mut mapping = BTreeMap::new();
            for column in crate::calculated::per_reading_columns(&source.schema) {
                let id = &source.schema.id;
                let name = assigned
                    .entry((id.clone(), column.name.clone()))
                    .or_insert_with(|| {
                        let base = if source.schema.unprefixed {
                            column.name.clone()
                        } else {
                            format!("{id}_{}", column.name)
                        };
                        let mut name = base.clone();
                        let mut suffix = 2;
                        while !taken.insert(name.clone()) {
                            name = format!("{base}_{suffix}");
                            suffix += 1;
                        }
                        name
                    })
                    .clone();
                match self
                    .schema
                    .fields
                    .iter_mut()
                    .find(|field| field.name == name)
                {
                    Some(field) => {
                        field.unit.clone_from(&column.unit);
                        field.simplified_view |= column.simplified_view;
                    }
                    None => self.schema.fields.push(Field {
                        name: name.clone(),
                        source: name.clone(),
                        kind: Kind::Number,
                        optional: true,
                        simplified_view: column.simplified_view,
                        unit: column.unit.clone(),
                        sampling_seconds: None,
                    }),
                }
                current.insert(name.clone());
                mapping.insert(name, column.name);
            }
            if !mapping.is_empty() {
                calculated.insert(source.key.clone(), mapping);
            }
        }
        self.schema
            .fields
            .retain(|field| !previous.contains(&field.name) || current.contains(&field.name));
        self.calculated = calculated;
    }

    pub fn new(revision: &Revision) -> Self {
        if let Some(columns) = &revision.columns {
            let mut columns = columns.clone();
            columns.add_calculated(&revision.sources);
            return columns;
        }
        use std::collections::BTreeSet;
        let mut schema = revision.sources[0].schema.clone();
        schema.fields.clear();
        schema.sampling_seconds = None;
        let metadata: BTreeSet<_> = revision
            .sources
            .iter()
            .flat_map(|source| source.tags.keys().cloned())
            .filter(|key| ![IDENTIFIER, "timestamp", "start", "end"].contains(&key.as_str()))
            .collect();
        let schema_metadata = revision.schema_metadata_names();
        for name in std::iter::once("start".to_owned())
            .chain(std::iter::once("end".to_owned()))
            .chain(metadata)
        {
            let definitions = revision
                .sources
                .iter()
                .filter_map(|source| source.tag_types.get(&name));
            let unit = definitions
                .clone()
                .find_map(|definition| definition.unit.as_ref())
                .or_else(|| {
                    revision
                        .sources
                        .iter()
                        .find_map(|source| source.tag_info.get(&name))
                })
                .cloned()
                .unwrap_or_default();
            let kind = definitions
                .map(|definition| definition.kind.clone())
                .next()
                .unwrap_or(Kind::Text);
            schema.fields.push(Field {
                name: name.clone(),
                simplified_view: !schema_metadata.contains(name.as_str()),
                source: name,
                kind,
                optional: true,
                unit,
                sampling_seconds: None,
            });
        }
        let mut taken: BTreeSet<_> = schema
            .fields
            .iter()
            .map(|field| field.name.clone())
            .collect();
        taken.extend(
            [
                TIME,
                ROW,
                IDENTIFIER,
                "timestamp",
                "timestamp_utc",
                "source",
                "source_record",
                ELAPSED,
                "group",
                "statistics",
                "weekday",
                "interval_start_utc",
            ]
            .map(str::to_owned),
        );
        let mut physical_fields = BTreeMap::new();
        let mut assigned = BTreeMap::<(String, String, u8, String), String>::new();
        let mut simplified = BTreeSet::new();
        let mut sources: Vec<_> = revision.sources.iter().collect();
        sources.sort_by_key(|source| (&source.schema.id, source.schema.version, &source.key));
        for source in sources {
            let base = &source.schema;
            let id = &base.id;
            let mut mapping = BTreeMap::new();
            for field in &base.fields {
                if field.name == "timestamp" {
                    continue;
                }
                if ["start", "end"].contains(&field.name.as_str()) {
                    mapping.insert(field.name.clone(), field.name.clone());
                    continue;
                }
                let kind = u8::from(field.kind == Kind::Text);
                let identity = (id.to_owned(), field.name.clone(), kind, field.unit.clone());
                let name = assigned.entry(identity).or_insert_with(|| {
                    let base = if base.unprefixed {
                        field.name.clone()
                    } else {
                        format!("{id}_{}", field.name)
                    };
                    let mut name = base.clone();
                    let mut suffix = 2;
                    while !taken.insert(name.clone()) {
                        name = format!("{base}_{suffix}");
                        suffix += 1;
                    }
                    schema.fields.push(Field {
                        name: name.clone(),
                        ..field.clone()
                    });
                    name
                });
                if field.simplified_view {
                    simplified.insert(name.clone());
                }
                mapping.insert(name.clone(), field.name.clone());
            }
            physical_fields.insert(source.key.clone(), mapping);
        }
        for field in &mut schema.fields {
            field.simplified_view |= simplified.contains(&field.name);
        }
        let mut columns = Self {
            schema,
            physical_fields,
            calculated: BTreeMap::new(),
            hidden: BTreeSet::new(),
        };
        columns.add_calculated(&revision.sources);
        columns
    }
}

pub fn digest(value: &impl Serialize) -> Result<String> {
    Ok(blake3::hash(&serde_json::to_vec(value)?)
        .to_hex()
        .to_string())
}

const CATALOG_TABLES: &str = "CREATE TABLE IF NOT EXISTS revisions (id TEXT PRIMARY KEY, payload TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS imported_sources (id TEXT PRIMARY KEY, payload TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS import_decisions (root TEXT PRIMARY KEY, payload TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS scan_fingerprints (path BLOB PRIMARY KEY, stamp TEXT NOT NULL, digest TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS scan_timings (id TEXT PRIMARY KEY, length_ms INTEGER, median_gap_ms INTEGER);
        CREATE TABLE IF NOT EXISTS field_cadence (source TEXT NOT NULL, field TEXT NOT NULL, interval_ms INTEGER, PRIMARY KEY (source, field));";

pub fn catalog(workspace: &Path) -> Result<Connection> {
    fs::create_dir_all(workspace)?;
    let db = Connection::open(workspace.join("catalog.sqlite"))?;
    db.busy_timeout(std::time::Duration::from_secs(10))?;
    make_catalog(&db)?;
    Ok(db)
}

/// The catalog of a new workspace that is deleted with the dataset open in
/// it. Nothing is lost if it doesn't reach the disk, which on Windows takes
/// most of the time of opening a dataset.
pub(crate) fn temporary_catalog(workspace: &Path) -> Result<Connection> {
    let db = Connection::open(workspace.join("catalog.sqlite"))?;
    db.pragma_update(None, "synchronous", "OFF")?;
    db.pragma_update(None, "journal_mode", "MEMORY")?;
    make_catalog(&db)?;
    Ok(db)
}

/// Make the catalog's tables that it doesn't have, all at once: each change
/// of its own is written through to the disk.
fn make_catalog(db: &Connection) -> Result<()> {
    let expected = CATALOG_TABLES.matches("CREATE TABLE").count();
    let names = "'revisions', 'imported_sources', 'import_decisions', 'scan_fingerprints', \
                 'scan_timings', 'field_cadence'";
    let there: usize = db.query_row(
        &format!("SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name IN ({names})"),
        [],
        |row| row.get(0),
    )?;
    if there == expected {
        return Ok(());
    }
    // Another connection may be making them: wait for it from the start.
    let transaction =
        rusqlite::Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Immediate)?;
    transaction.execute_batch(CATALOG_TABLES)?;
    transaction.commit()?;
    Ok(())
}

pub fn load_revision(workspace: &Path, id: &str) -> Result<Revision> {
    let db = catalog(workspace)?;
    let payload: String = db
        .query_row(
            "SELECT payload FROM revisions WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )
        .with_context(|| {
            format!(
                "Dataset revision {id} is unavailable in {}",
                workspace.display()
            )
        })?;
    let mut revision: Revision = serde_json::from_str(&payload)?;
    revision.add_identifiers()?;
    Ok(revision)
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ViewPane {
    Table,
    Figure,
    Coverage,
    /// Several plots combined into one figure.
    Combined,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Command {
    command: String,
    payload: Box<serde_json::value::RawValue>,
}

#[derive(Deserialize)]
struct NamedView {
    id: u64,
    name: String,
    pane: ViewPane,
}

#[derive(Deserialize)]
struct ViewTarget {
    id: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Document {
    pub version: u32,
    pub workspace: PathBuf,
    pub revision: String,
    // Retain older view settings for compatibility. The dataset browser always reads imported rows.
    initial: Option<Box<serde_json::value::RawValue>>,
    history: Vec<Command>,
    cursor: usize,
    #[serde(default)]
    active_view: u64,
    #[serde(default, skip_serializing)]
    table_histories: BTreeMap<u64, crate::table_view::TableHistory>,
    #[serde(default)]
    saved_tables: BTreeMap<String, crate::table_view::TableHistory>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    saved_coverages: BTreeSet<String>,
    /// Each open coverage view's settings, and each saved one's by name;
    /// a coverage without any has the default settings.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    coverage_settings: BTreeMap<u64, crate::coverage::CoverageSettings>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    saved_coverage_settings: BTreeMap<String, crate::coverage::CoverageSettings>,
    #[serde(default, skip_serializing)]
    figure_histories: BTreeMap<u64, crate::combined::FigureHistory>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    saved_figures: BTreeMap<String, crate::combined::FigureHistory>,
    /// The dataset's info text: notes on what it holds and where it came
    /// from, shown in the Info tab.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    info: String,
    /// What apps built on the library keep with the dataset, by app slug,
    /// such as where SWBench downloaded it from.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    apps: BTreeMap<String, serde_json::Value>,
}

impl Document {
    pub fn new(workspace: PathBuf, revision: String) -> Self {
        Self {
            version: VERSION,
            workspace,
            revision,
            initial: None,
            history: Vec::new(),
            cursor: 0,
            active_view: 0,
            table_histories: BTreeMap::new(),
            saved_tables: BTreeMap::new(),
            saved_coverages: BTreeSet::new(),
            coverage_settings: BTreeMap::new(),
            saved_coverage_settings: BTreeMap::new(),
            figure_histories: BTreeMap::new(),
            saved_figures: BTreeMap::new(),
            info: String::new(),
            apps: BTreeMap::new(),
        }
    }

    /// The dataset's info text; empty when none was saved.
    pub fn info(&self) -> &str {
        &self.info
    }

    /// Keep `text` as the dataset's info text, without the blank lines and
    /// spaces around it. Returns whether it changed.
    pub fn set_info(&mut self, text: &str) -> bool {
        let text = text.trim();
        if self.info == text {
            return false;
        }
        self.info = text.to_owned();
        true
    }

    /// What the app with slug `app` keeps with the dataset, if anything.
    pub fn app_data(&self, app: &str) -> Option<&serde_json::Value> {
        self.apps.get(app)
    }

    /// Keep `data` with the dataset for the app with slug `app`, replacing
    /// what it kept before; null removes it. Other apps' data is kept as it
    /// is.
    pub fn set_app_data(&mut self, app: &str, data: serde_json::Value) {
        if data.is_null() {
            self.apps.remove(app);
        } else {
            self.apps.insert(app.to_owned(), data);
        }
    }

    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            self.version == VERSION && self.cursor <= self.history.len(),
            "Invalid or unsupported document version or history position"
        );
        for history in self
            .table_histories
            .values()
            .chain(self.saved_tables.values())
        {
            history.validate()?;
        }
        for history in self
            .figure_histories
            .values()
            .chain(self.saved_figures.values())
        {
            history.validate()?;
        }
        for settings in self
            .coverage_settings
            .values()
            .chain(self.saved_coverage_settings.values())
        {
            settings.validate()?;
        }
        Ok(())
    }

    /// A coverage view's settings: the default until set.
    pub fn coverage_settings(&self, view: u64) -> crate::coverage::CoverageSettings {
        self.coverage_settings
            .get(&view)
            .cloned()
            .unwrap_or_default()
    }

    pub fn set_coverage_settings(
        &mut self,
        view: u64,
        settings: crate::coverage::CoverageSettings,
    ) -> Result<()> {
        settings.validate()?;
        ensure!(
            self.views()
                .iter()
                .any(|(id, _, pane)| *id == view && *pane == ViewPane::Coverage),
            "Unknown coverage view"
        );
        if settings == crate::coverage::CoverageSettings::default() {
            self.coverage_settings.remove(&view);
        } else {
            self.coverage_settings.insert(view, settings);
        }
        Ok(())
    }

    pub fn views(&self) -> Vec<(u64, String, ViewPane)> {
        #[derive(Deserialize)]
        struct Rename {
            id: u64,
            name: String,
        }

        let mut views = BTreeMap::from([(0, ("Main view".into(), ViewPane::Table))]);
        for entry in &self.history[..self.cursor] {
            match entry.command.as_str() {
                "add_named_view" => {
                    if let Ok(view) = serde_json::from_str::<NamedView>(entry.payload.get()) {
                        if view.id != 0 {
                            views.insert(view.id, (view.name, view.pane));
                        }
                    }
                }
                "rename_view" => {
                    if let Ok(rename) = serde_json::from_str::<Rename>(entry.payload.get()) {
                        if let Some((name, _)) = views.get_mut(&rename.id) {
                            *name = rename.name;
                        }
                    }
                }
                "remove_view" => {
                    if let Ok(remove) = serde_json::from_str::<ViewTarget>(entry.payload.get()) {
                        views.remove(&remove.id);
                    }
                }
                _ => {}
            }
        }
        views
            .into_iter()
            .map(|(id, (name, pane))| (id, name, pane))
            .collect()
    }

    pub fn table_history(&self, view: u64) -> Option<&crate::table_view::TableHistory> {
        self.table_histories.get(&view)
    }

    pub fn table_history_mut(&mut self, view: u64) -> Result<&mut crate::table_view::TableHistory> {
        ensure!(
            self.views()
                .iter()
                .any(|(id, _, pane)| *id == view && *pane == ViewPane::Table),
            "Unknown table view"
        );
        Ok(self.table_histories.entry(view).or_default())
    }

    pub fn figure_history(&self, view: u64) -> Option<&crate::combined::FigureHistory> {
        self.figure_histories.get(&view)
    }

    pub fn figure_history_mut(&mut self, view: u64) -> Result<&mut crate::combined::FigureHistory> {
        self.figure_histories
            .get_mut(&view)
            .context("Unknown combined figure")
    }

    /// Open a combined figure with these steps, and select it.
    pub fn add_figure(&mut self, history: crate::combined::FigureHistory) -> Result<u64> {
        history.validate()?;
        let id = self.add_numbered_view(ViewPane::Combined, "Combined figure")?;
        self.figure_histories.insert(id, history);
        Ok(id)
    }

    /// Whether a saved view is a combined figure.
    pub fn is_saved_figure(&self, name: &str) -> bool {
        self.saved_figures.contains_key(name)
    }

    /// A saved table view's steps and plot, by name.
    pub fn saved_table(&self, name: &str) -> Option<&crate::table_view::TableHistory> {
        self.saved_tables.get(name)
    }

    /// A saved combined figure's steps, by name.
    pub fn saved_figure(&self, name: &str) -> Option<&crate::combined::FigureHistory> {
        self.saved_figures.get(name)
    }

    pub fn saved_table_names(&self) -> impl Iterator<Item = &str> {
        self.saved_tables.keys().map(String::as_str)
    }

    pub fn saved_view_names(&self) -> impl Iterator<Item = &str> {
        self.saved_table_names()
            .chain(self.saved_coverages.iter().map(String::as_str))
            .chain(self.saved_figures.keys().map(String::as_str))
    }

    pub fn saved_table_layout(&self, name: &str) -> Option<crate::table_view::TableLayout> {
        self.saved_tables.get(name).map(|history| history.layout())
    }

    pub fn save_view(&mut self, view: u64, name: &str, replace: bool) -> Result<()> {
        let pane = self
            .views()
            .into_iter()
            .find(|(id, _, _)| *id == view)
            .context("Unknown view")?
            .2;
        match pane {
            ViewPane::Table => self.save_table(view, name, replace),
            ViewPane::Coverage => {
                let name = name.trim();
                ensure!(!name.is_empty(), "Enter a view name");
                ensure!(
                    replace || !self.saved_view_names().any(|saved| saved == name),
                    "A saved view with that name already exists"
                );
                self.saved_tables.remove(name);
                self.saved_figures.remove(name);
                self.saved_coverages.insert(name.to_owned());
                let settings = self.coverage_settings(view);
                self.saved_coverage_settings
                    .insert(name.to_owned(), settings);
                Ok(())
            }
            ViewPane::Combined => {
                let name = name.trim();
                ensure!(!name.is_empty(), "Enter a view name");
                ensure!(
                    replace || !self.saved_view_names().any(|saved| saved == name),
                    "A saved view with that name already exists"
                );
                let history = self
                    .figure_histories
                    .get(&view)
                    .context("Unknown combined figure")?
                    .clone();
                self.saved_tables.remove(name);
                self.saved_coverages.remove(name);
                self.saved_coverage_settings.remove(name);
                self.saved_figures.insert(name.to_owned(), history);
                Ok(())
            }
            ViewPane::Figure => anyhow::bail!("This view cannot be saved"),
        }
    }

    pub fn load_view(&mut self, name: &str) -> Result<u64> {
        if self.saved_coverages.contains(name) {
            let settings = self
                .saved_coverage_settings
                .get(name)
                .cloned()
                .unwrap_or_default();
            let id = self.add_named_view(ViewPane::Coverage, name)?;
            self.set_coverage_settings(id, settings)?;
            Ok(id)
        } else if let Some(history) = self.saved_figures.get(name).cloned() {
            let id = self.add_named_view(ViewPane::Combined, name)?;
            self.figure_histories.insert(id, history);
            Ok(id)
        } else {
            self.load_table(name)
        }
    }

    pub fn delete_saved_view(&mut self, name: &str) -> Result<()> {
        if self.saved_coverages.remove(name) || self.saved_figures.remove(name).is_some() {
            self.saved_coverage_settings.remove(name);
            Ok(())
        } else {
            self.delete_table(name)
        }
    }

    pub fn save_table(&mut self, view: u64, name: &str, replace: bool) -> Result<()> {
        let name = name.trim();
        ensure!(!name.is_empty(), "Enter a table name");
        ensure!(
            self.views()
                .iter()
                .any(|(id, _, pane)| *id == view && *pane == ViewPane::Table),
            "Unknown table view"
        );
        ensure!(
            replace || !self.saved_view_names().any(|saved| saved == name),
            "A saved table with that name already exists"
        );
        let history = self.table_history(view).cloned().unwrap_or_default();
        self.saved_coverages.remove(name);
        self.saved_coverage_settings.remove(name);
        self.saved_figures.remove(name);
        self.saved_tables.insert(name.to_owned(), history);
        Ok(())
    }

    /// Keep `history` as a saved table view named `name`, replacing any
    /// saved view of that name.
    pub fn add_saved_table(
        &mut self,
        name: &str,
        history: crate::table_view::TableHistory,
    ) -> Result<()> {
        let name = name.trim();
        ensure!(!name.is_empty(), "Enter a table name");
        self.saved_coverages.remove(name);
        self.saved_coverage_settings.remove(name);
        self.saved_figures.remove(name);
        self.saved_tables.insert(name.to_owned(), history);
        Ok(())
    }

    /// Keep `history` as a saved combined figure named `name`, replacing
    /// any saved view of that name.
    pub fn add_saved_figure(
        &mut self,
        name: &str,
        history: crate::combined::FigureHistory,
    ) -> Result<()> {
        let name = name.trim();
        ensure!(!name.is_empty(), "Enter a figure name");
        history.validate()?;
        self.saved_tables.remove(name);
        self.saved_coverages.remove(name);
        self.saved_coverage_settings.remove(name);
        self.saved_figures.insert(name.to_owned(), history);
        Ok(())
    }

    pub fn delete_table(&mut self, name: &str) -> Result<()> {
        self.saved_tables
            .remove(name)
            .context("Unknown saved table")?;
        Ok(())
    }

    pub fn load_table(&mut self, name: &str) -> Result<u64> {
        let history = self
            .saved_tables
            .get(name)
            .context("Unknown saved table")?
            .clone();
        let id = self.add_named_view(ViewPane::Table, name)?;
        self.table_histories.insert(id, history);
        Ok(id)
    }

    // Older documents stored open Table tabs. Retain them as saved tables on import.
    pub(crate) fn restore_saved_tables(&mut self) {
        for (id, name, pane) in self.views() {
            if id != 0 && pane == ViewPane::Table {
                let history = self.table_histories.remove(&id).unwrap_or_default();
                let unique_name = std::iter::once(name.clone())
                    .chain((2..).map(|n| format!("{name} ({n})")))
                    .find(|name| !self.saved_view_names().any(|saved| saved == name))
                    .expect("there are finitely many saved tables");
                self.saved_tables.insert(unique_name, history);
            }
        }
        self.remove_table_tabs();
    }

    /// The files of the datasets its open views and figures link to, as
    /// their links name them.
    pub(crate) fn linked_datasets(&self) -> BTreeSet<&str> {
        let tables = self
            .table_histories
            .values()
            .flat_map(|history| history.links());
        let figures = self
            .figure_histories
            .values()
            .flat_map(|history| history.links());
        tables
            .chain(figures)
            .flat_map(|link| link.datasets())
            .collect()
    }

    /// Whether any of those links is to a view saved in the other dataset.
    pub fn links_to_views(&self) -> bool {
        let tables = self.table_histories.values();
        let figures = self.figure_histories.values();
        tables
            .flat_map(|history| history.links())
            .chain(figures.flat_map(|history| history.links()))
            .any(|link| link.view.is_some())
    }

    /// Start all its views and figures, open and saved, from these rows.
    /// Returns whether any did not already.
    pub fn keep_rows(&mut self, kept: &crate::linked::shared::Kept) -> bool {
        let mut changed = false;
        let tables = self.table_histories.values_mut();
        for history in tables.chain(self.saved_tables.values_mut()) {
            if history.kept() != kept {
                history.keep_rows(kept.clone());
                changed = true;
            }
        }
        let figures = self.figure_histories.values_mut();
        for part in figures
            .chain(self.saved_figures.values_mut())
            .flat_map(|figure| figure.parts_mut())
        {
            if part.kept != *kept {
                part.kept = kept.clone();
                changed = true;
            }
        }
        changed
    }

    /// Every link to another dataset in its views and figures, open and
    /// saved, undone steps' included.
    pub(crate) fn links_mut(&mut self) -> impl Iterator<Item = &mut crate::linked::DatasetLink> {
        let tables = self
            .table_histories
            .values_mut()
            .chain(self.saved_tables.values_mut())
            .flat_map(|history| history.links_mut());
        let figures = self
            .figure_histories
            .values_mut()
            .chain(self.saved_figures.values_mut())
            .flat_map(|history| history.links_mut());
        tables.chain(figures)
    }

    pub(crate) fn dataset_snapshot(&self) -> Self {
        let mut snapshot = self.clone();
        snapshot.remove_table_tabs();
        snapshot
    }

    fn remove_table_tabs(&mut self) {
        let table_ids: BTreeSet<_> = self
            .history
            .iter()
            .filter(|entry| entry.command == "add_named_view")
            .filter_map(|entry| serde_json::from_str::<NamedView>(entry.payload.get()).ok())
            .filter(|view| {
                matches!(view.pane, ViewPane::Table | ViewPane::Combined) && view.id != 0
            })
            .map(|view| view.id)
            .collect();
        let mut before_cursor = 0;
        let mut index = 0;
        self.history.retain(|entry| {
            let keep = !(matches!(
                entry.command.as_str(),
                "add_named_view" | "rename_view" | "remove_view"
            ) && serde_json::from_str::<ViewTarget>(entry.payload.get())
                .is_ok_and(|view| table_ids.contains(&view.id)));
            if keep && index < self.cursor {
                before_cursor += 1;
            }
            index += 1;
            keep
        });
        self.cursor = before_cursor;
        if table_ids.contains(&self.active_view) {
            self.active_view = self.views().first().map_or(0, |view| view.0);
        }
        self.table_histories.clear();
        self.figure_histories.clear();
    }

    pub fn active_view(&self) -> u64 {
        self.active_view
    }

    pub fn select_view(&mut self, id: u64) {
        self.active_view = id;
    }

    pub fn add_view(&mut self, pane: ViewPane) -> Result<u64> {
        let label = match pane {
            ViewPane::Table => "Table",
            ViewPane::Figure => "Plot",
            ViewPane::Coverage => "Coverage",
            ViewPane::Combined => "Combined figure",
        };
        self.add_numbered_view(pane, label)
    }

    /// A table view's applied steps, by name: an open view's, or else a
    /// saved view's.
    pub fn table_view_named(&self, name: &str) -> Option<crate::table_view::TableHistory> {
        self.views()
            .into_iter()
            .filter(|(_, view, pane)| view == name && *pane == ViewPane::Table)
            .find_map(|(id, _, _)| self.table_histories.get(&id))
            .or_else(|| self.saved_tables.get(name))
            .cloned()
    }

    /// Open a table view with these steps, named `name`, or "name (2)"… when
    /// an open view has that name; select it.
    pub fn add_named_table(
        &mut self,
        name: &str,
        history: crate::table_view::TableHistory,
    ) -> Result<u64> {
        let views = self.views();
        let name = crate::view_bundle::unique_name(name.trim(), |name| {
            views.iter().any(|view| view.1 == name)
        });
        let id = self.add_named_view(ViewPane::Table, &name)?;
        self.table_histories.insert(id, history);
        Ok(id)
    }

    /// Keep these steps as a saved table view named `name`, or "name (2)"…
    /// when a saved view has that name. Returns the name used.
    pub fn add_new_saved_table(
        &mut self,
        name: &str,
        history: crate::table_view::TableHistory,
    ) -> Result<String> {
        let name = name.trim();
        ensure!(!name.is_empty(), "Enter a view name");
        let name = crate::view_bundle::unique_name(name, |name| {
            self.saved_view_names().any(|saved| saved == name)
        });
        self.saved_tables.insert(name.clone(), history);
        Ok(name)
    }

    pub fn add_table(&mut self, layout: crate::table_view::TableLayout) -> Result<u64> {
        use crate::table_view::{TableHistory, TableLayout};
        let label = match layout {
            TableLayout::Legacy => "Table",
            TableLayout::Full => "Full Table",
            TableLayout::Simplified => "Simplified Table",
        };
        let id = self.add_numbered_view(ViewPane::Table, label)?;
        self.table_histories.insert(id, TableHistory::new(layout));
        Ok(id)
    }

    fn add_numbered_view(&mut self, pane: ViewPane, label: &str) -> Result<u64> {
        let views = self.views();
        let name = (1..)
            .map(|n| format!("{label} {n}"))
            .find(|name| !views.iter().any(|view| &view.1 == name))
            .expect("there are finitely many views");
        self.add_named_view(pane, &name)
    }

    fn add_named_view(&mut self, pane: ViewPane, name: &str) -> Result<u64> {
        let id = self
            .history
            .iter()
            .filter(|entry| entry.command == "add_named_view")
            .filter_map(|entry| serde_json::from_str::<serde_json::Value>(entry.payload.get()).ok())
            .filter_map(|value| value["id"].as_u64())
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .context("No more view IDs")?;
        self.record_view_change(
            "add_named_view",
            serde_json::json!({"id": id, "name": name, "pane": pane}),
        )?;
        self.select_view(id);
        Ok(id)
    }

    /// Rename an open view. The name is trimmed, and must not be empty or
    /// another open view's. The main view keeps its name.
    pub fn rename_view(&mut self, id: u64, name: &str) -> Result<()> {
        let name = name.trim();
        ensure!(id != 0, "The main view cannot be renamed");
        ensure!(!name.is_empty(), "Enter a view name");
        let views = self.views();
        let (_, current, _) = views
            .iter()
            .find(|(view, _, _)| *view == id)
            .context("Unknown view")?;
        if current == name {
            return Ok(());
        }
        ensure!(
            !views.iter().any(|(_, open, _)| open == name),
            "Another open view is called “{name}”"
        );
        self.record_view_change("rename_view", serde_json::json!({"id": id, "name": name}))
    }

    /// Open a copy of a view as a new view, named after it with "(copy)",
    /// and select it. A table view's copy has the applied steps only, up to
    /// and including its current one, so that step is the copy's last.
    pub fn duplicate_view(&mut self, id: u64) -> Result<u64> {
        let views = self.views();
        let (_, name, pane) = views
            .iter()
            .find(|(view, _, _)| *view == id)
            .context("Unknown view")?
            .clone();
        let copy_name = std::iter::once(format!("{name} (copy)"))
            .chain((2..).map(|n| format!("{name} (copy {n})")))
            .find(|candidate| !views.iter().any(|(_, open, _)| open == candidate))
            .expect("there are finitely many views");
        let history = self.table_history(id).cloned().map(|mut history| {
            history.break_history();
            history
        });
        let figure = self.figure_history(id).cloned().map(|mut history| {
            history.break_history();
            history
        });
        let copy = self.add_named_view(pane, &copy_name)?;
        if let Some(history) = history {
            self.table_histories.insert(copy, history);
        }
        if let Some(history) = figure {
            self.figure_histories.insert(copy, history);
        }
        Ok(copy)
    }

    pub fn close_view(&mut self, id: u64) -> Result<()> {
        let views = self.views();
        let Some(position) = views.iter().position(|view| view.0 == id) else {
            return Ok(());
        };
        self.record_view_change("remove_view", serde_json::json!({"id": id}))?;
        self.table_histories.remove(&id);
        self.figure_histories.remove(&id);
        if self.active_view == id {
            self.active_view = views
                .get(position + 1)
                .or_else(|| position.checked_sub(1).and_then(|i| views.get(i)))
                .map_or(0, |view| view.0);
        }
        Ok(())
    }

    fn record_view_change(&mut self, command: &str, value: serde_json::Value) -> Result<()> {
        let payload = serde_json::value::to_raw_value(&value)?;
        self.history.insert(
            self.cursor,
            Command {
                command: command.into(),
                payload,
            },
        );
        self.cursor += 1;
        Ok(())
    }

    pub fn set_upas_filters(
        &mut self,
        updates: BTreeMap<String, crate::upas::FilterSummary>,
    ) -> Result<()> {
        let payload = serde_json::value::to_raw_value(&updates)?;
        // Add metadata at the current cursor while retaining any older redo history.
        self.history.insert(
            self.cursor,
            Command {
                command: "set_upas_filters".into(),
                payload,
            },
        );
        self.cursor += 1;
        Ok(())
    }

    pub(crate) fn upas_filters(&self) -> Result<BTreeMap<String, crate::upas::FilterSummary>> {
        let mut filters = BTreeMap::new();
        for entry in &self.history[..self.cursor] {
            if entry.command == "set_upas_filters" {
                filters.extend(serde_json::from_str::<BTreeMap<_, _>>(entry.payload.get())?);
            }
        }
        Ok(filters)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        atomic_write(path, &serde_json::to_vec_pretty(&self.dataset_snapshot())?)
    }

    pub fn open(path: &Path) -> Result<Self> {
        let mut doc: Self = serde_json::from_reader(fs::File::open(path)?)?;
        doc.validate()?;
        doc.restore_saved_tables();
        load_revision(&doc.workspace, &doc.revision)?;
        Ok(doc)
    }
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    atomic_write_with(path, |file| {
        file.write_all(bytes)?;
        Ok(())
    })
}

pub fn atomic_write_with(
    path: &Path,
    write: impl FnOnce(&mut fs::File) -> Result<()>,
) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    write(file.as_file_mut())?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_catalog_gets_the_tables_it_lacks() -> Result<()> {
        let folder = tempfile::tempdir()?;
        // As one made before there were others.
        let old = Connection::open(folder.path().join("catalog.sqlite"))?;
        old.execute_batch(
            "CREATE TABLE revisions (id TEXT PRIMARY KEY, payload TEXT NOT NULL);
             INSERT INTO revisions VALUES ('kept', 'x');",
        )?;
        drop(old);
        for _ in 0..2 {
            let db = catalog(folder.path())?;
            let kept: String = db.query_row("SELECT id FROM revisions", [], |row| row.get(0))?;
            assert_eq!(kept, "kept");
            db.execute("DELETE FROM field_cadence", [])?;
        }

        // Several may make it at the same time.
        let new = folder.path().join("new");
        std::thread::scope(|scope| {
            let made: Vec<_> = (0..8)
                .map(|id| {
                    let new = &new;
                    scope.spawn(move || {
                        catalog(new)?
                            .execute("INSERT INTO revisions VALUES (?1, 'x')", params![id])?;
                        anyhow::Ok(())
                    })
                })
                .collect();
            made.into_iter().try_for_each(|made| made.join().unwrap())
        })?;
        let count: i64 =
            catalog(&new)?.query_row("SELECT count(*) FROM revisions", [], |row| row.get(0))?;
        assert_eq!(count, 8);
        Ok(())
    }
}
