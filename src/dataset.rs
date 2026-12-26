//! Dataset-level operations over imported sources and their on-disk records.

use crate::model::*;
use crate::query::{self, Selection};
use crate::{ingest::ScanCancellation, project, records};
use anyhow::{ensure, Context, Result};
use polars::prelude::{AnyValue, Column, DataFrame, ParquetWriter};
use rusqlite::params;
use serde::Serialize;
use std::{
    cmp::Ordering,
    collections::BTreeSet,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub struct Dataset {
    pub(crate) document: Document,
    pub(crate) revision: Revision,
    // Keeps the Parquet files alive for portable and derived datasets.
    _workspace: Option<project::ProjectWorkspace>,
}

/// An edit to the source catalog. Imported measurements stay in their Parquet shards.
#[derive(Serialize)]
pub enum SourceEdit<'a> {
    /// Add an empty text metadata column.
    AddTag {
        name: &'a str,
    },
    /// Add an empty metadata column of the given kind.
    AddTypedTag {
        name: &'a str,
        kind: Kind,
    },
    SetTag {
        source: &'a str,
        name: &'a str,
        value: &'a str,
    },
    SetTags {
        sources: &'a [&'a str],
        name: &'a str,
        value: &'a str,
    },
    MapTag {
        name: &'a str,
        assignments: &'a [(&'a str, &'a str)],
    },
    RenameTag {
        name: &'a str,
        replacement: &'a str,
    },
    RemoveTag {
        name: &'a str,
    },
    /// Add empty metadata columns, then set values as (source key, column, value).
    SetMetadata {
        new_columns: &'a [&'a str],
        assignments: &'a [(&'a str, &'a str, &'a str)],
    },
    /// Store each schema's calculated columns with its sources, add any new
    /// ones as number columns, then set values as (source key, column, value).
    Calculate {
        definitions: &'a [crate::calculated::Definitions],
        assignments: &'a [(&'a str, &'a str, &'a str)],
    },
    DeleteSource {
        source: &'a str,
    },
    DeleteSources {
        sources: &'a [&'a str],
    },
}

pub fn edit_sources(
    workspace: &Path,
    current: &Revision,
    edit: SourceEdit<'_>,
) -> Result<Revision> {
    ensure!(!current.sources.is_empty(), "No imported sources");
    let mut revision = current.clone();
    let mut columns = DatasetColumns::new(current);
    let tag = match &edit {
        SourceEdit::SetTag { name, .. }
        | SourceEdit::SetTags { name, .. }
        | SourceEdit::MapTag { name, .. }
        | SourceEdit::RenameTag { name, .. }
        | SourceEdit::RemoveTag { name } => Some(*name),
        SourceEdit::AddTag { .. }
        | SourceEdit::AddTypedTag { .. }
        | SourceEdit::SetMetadata { .. }
        | SourceEdit::Calculate { .. }
        | SourceEdit::DeleteSource { .. }
        | SourceEdit::DeleteSources { .. } => None,
    };
    if let Some(name) = tag {
        ensure!(
            !matches!(name, IDENTIFIER | SENSOR)
                && current
                    .sources
                    .iter()
                    .any(|source| source.tags.contains_key(name)),
            "Only source metadata columns can be edited"
        );
    }
    match &edit {
        SourceEdit::AddTag { name } | SourceEdit::AddTypedTag { name, .. } => {
            let kind = match &edit {
                SourceEdit::AddTypedTag { kind, .. } => kind.clone(),
                _ => Kind::Text,
            };
            validate_tag_name(&columns, name, None)?;
            for source in &mut revision.sources {
                source.tags.insert((*name).into(), String::new());
                if kind != Kind::Text {
                    source.tag_types.insert(
                        (*name).into(),
                        MetadataType {
                            kind: kind.clone(),
                            unit: None,
                        },
                    );
                }
            }
            columns.schema.fields.push(Field {
                name: (*name).into(),
                source: (*name).into(),
                kind,
                optional: true,
                simplified_view: true,
                unit: String::new(),
                sampling_seconds: None,
            });
        }
        SourceEdit::SetTag {
            source,
            name,
            value,
        } => set_tags(&mut revision, &[*source], name, value)?,
        SourceEdit::SetTags {
            sources,
            name,
            value,
        } => {
            set_tags(&mut revision, sources, name, value)?;
        }
        SourceEdit::SetMetadata {
            new_columns,
            assignments,
        } => {
            ensure!(
                !new_columns.is_empty() || !assignments.is_empty(),
                "No metadata changes to apply"
            );
            for name in *new_columns {
                validate_tag_name(&columns, name, None)?;
                for source in &mut revision.sources {
                    source.tags.insert((*name).into(), String::new());
                }
                columns.schema.fields.push(Field {
                    name: (*name).into(),
                    source: (*name).into(),
                    kind: Kind::Text,
                    optional: true,
                    simplified_view: true,
                    unit: String::new(),
                    sampling_seconds: None,
                });
            }
            let positions: std::collections::BTreeMap<_, _> = revision
                .sources
                .iter()
                .enumerate()
                .map(|(index, source)| (source.key.clone(), index))
                .collect();
            for (key, name, value) in *assignments {
                ensure!(
                    !matches!(*name, IDENTIFIER | SENSOR)
                        && revision
                            .sources
                            .iter()
                            .any(|source| source.tags.contains_key(*name)),
                    "Only source metadata columns can be edited"
                );
                let index = positions
                    .get(*key)
                    .context("A selected source is no longer present")?;
                let declaration = metadata_declarations(&revision.sources).remove(*name);
                check_metadata(
                    declaration.as_ref(),
                    &mut revision.sources[*index],
                    name,
                    value,
                )?;
                revision.sources[*index]
                    .tags
                    .insert((*name).into(), (*value).into());
            }
        }
        SourceEdit::Calculate {
            definitions,
            assignments,
        } => {
            // Per-source calculations are metadata columns. Per-reading ones
            // become measurement columns when the dataset columns are built.
            let mut registered = std::collections::BTreeSet::new();
            for source in &mut revision.sources {
                let Some(definition) = definitions.iter().find(|definition| {
                    definition.schema == source.schema.id
                        && definition.version == source.schema.version
                }) else {
                    continue;
                };
                source.schema.calculated_columns = definition.columns.clone();
                for column in crate::calculated::per_source(&source.schema) {
                    if registered.insert(column.name.clone()) {
                        match columns
                            .schema
                            .fields
                            .iter_mut()
                            .find(|field| field.name == column.name)
                        {
                            Some(field) => {
                                field.kind = Kind::Number;
                                field.unit = column.unit.clone();
                            }
                            None => {
                                validate_tag_name(&columns, &column.name, None)?;
                                columns.schema.fields.push(Field {
                                    name: column.name.clone(),
                                    source: column.name.clone(),
                                    kind: Kind::Number,
                                    optional: true,
                                    simplified_view: false,
                                    unit: column.unit.clone(),
                                    sampling_seconds: None,
                                });
                            }
                        }
                    }
                    source.tags.entry(column.name.clone()).or_default();
                    source.tag_types.insert(
                        column.name.clone(),
                        MetadataType {
                            kind: Kind::Number,
                            unit: (!column.unit.is_empty()).then(|| column.unit.clone()),
                        },
                    );
                    if column.unit.is_empty() {
                        source.tag_info.remove(&column.name);
                    } else {
                        source
                            .tag_info
                            .insert(column.name.clone(), column.unit.clone());
                    }
                }
            }
            let positions: std::collections::BTreeMap<_, _> = revision
                .sources
                .iter()
                .enumerate()
                .map(|(index, source)| (source.key.clone(), index))
                .collect();
            for (key, name, value) in *assignments {
                let index = positions
                    .get(*key)
                    .context("A selected source is no longer present")?;
                let source = &mut revision.sources[*index];
                ensure!(
                    source
                        .schema
                        .calculated_columns
                        .iter()
                        .any(|column| column.name == *name),
                    "Column {name:?} is not calculated for this source"
                );
                source.tags.insert((*name).into(), (*value).into());
            }
            validate_tag_types(&revision.sources)?;
        }
        SourceEdit::MapTag { name, assignments } => {
            let mut values: std::collections::BTreeMap<_, _> =
                assignments.iter().copied().collect();
            ensure!(
                values.len() == assignments.len(),
                "A source has more than one assignment"
            );
            let declaration = metadata_declarations(&revision.sources).remove(*name);
            for source in &mut revision.sources {
                if let Some(value) = values.remove(source.key.as_str()) {
                    check_metadata(declaration.as_ref(), source, name, value)?;
                    source.tags.insert((*name).into(), value.into());
                }
            }
            ensure!(values.is_empty(), "A selected source is no longer present");
        }
        SourceEdit::RenameTag { name, replacement } => {
            if name == replacement {
                return Ok(revision);
            }
            validate_tag_name(&columns, replacement, Some(name))?;
            for source in &mut revision.sources {
                if let Some(value) = source.tags.remove(*name) {
                    source.tags.insert((*replacement).into(), value);
                }
                if let Some(info) = source.tag_info.remove(*name) {
                    source.tag_info.insert((*replacement).into(), info);
                }
                if let Some(declaration) = source.tag_types.remove(*name) {
                    source.tag_types.insert((*replacement).into(), declaration);
                }
                for listed in source.header_tags.iter_mut().chain(&mut source.scan_tags) {
                    if listed == name {
                        *listed = (*replacement).into();
                    }
                }
                for column in &mut source.schema.metadata_columns {
                    if column.name() == *name {
                        column.rename(replacement);
                    }
                }
                for column in &mut source.schema.calculated_columns {
                    if column.name == *name {
                        column.name = (*replacement).into();
                    }
                }
            }
            if let Some(field) = columns
                .schema
                .fields
                .iter_mut()
                .find(|field| field.name == *name)
            {
                field.name = (*replacement).into();
                field.source = (*replacement).into();
            }
        }
        SourceEdit::RemoveTag { name } => {
            for source in &mut revision.sources {
                source.tags.remove(*name);
                source.tag_info.remove(*name);
                source.tag_types.remove(*name);
                source.header_tags.retain(|listed| listed != name);
                source.scan_tags.retain(|listed| listed != name);
                source
                    .schema
                    .metadata_columns
                    .retain(|column| column.name() != *name);
                source
                    .schema
                    .calculated_columns
                    .retain(|column| column.name != *name);
            }
            columns.schema.fields.retain(|field| field.name != *name);
        }
        SourceEdit::DeleteSource { source } => {
            delete_sources(&mut revision, &mut columns, &[*source])?;
        }
        SourceEdit::DeleteSources { sources } => {
            delete_sources(&mut revision, &mut columns, sources)?;
        }
    }
    revision.columns = Some(columns);
    revision.id = digest(&("source_edit", &current.id, &edit))?;
    catalog(workspace)?.execute(
        "INSERT OR IGNORE INTO revisions (id, payload) VALUES (?1, ?2)",
        params![revision.id, serde_json::to_string(&revision)?],
    )?;
    Ok(revision)
}

fn validate_tag_name(columns: &DatasetColumns, name: &str, previous: Option<&str>) -> Result<()> {
    ensure!(
        !name.is_empty() && name.trim() == name,
        "Enter a non-empty column name without leading or trailing spaces"
    );
    let conflicts = [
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
        ELAPSED,
        "group",
        "statistics",
        "weekday",
        "interval_start_utc",
        "Monitor/sensor name",
        "Rows",
        "Start datetime (UTC)",
        "End datetime (UTC)",
        "Length",
    ];
    ensure!(
        !conflicts
            .iter()
            .any(|reserved| reserved.eq_ignore_ascii_case(name))
            && !columns
                .schema
                .fields
                .iter()
                .any(|field| Some(field.name.as_str()) != previous
                    && field.name.eq_ignore_ascii_case(name)),
        "Column {name:?} already exists or is reserved"
    );
    Ok(())
}

fn delete_sources(
    revision: &mut Revision,
    columns: &mut DatasetColumns,
    sources: &[&str],
) -> Result<()> {
    let mut keys: BTreeSet<_> = sources.iter().copied().collect();
    ensure!(!keys.is_empty(), "Select at least one source");
    revision
        .sources
        .retain(|source| !keys.remove(source.key.as_str()));
    ensure!(keys.is_empty(), "A selected source is no longer present");
    columns.retain_sources(&revision.sources);
    Ok(())
}

fn set_tags(revision: &mut Revision, sources: &[&str], name: &str, value: &str) -> Result<()> {
    let mut keys: BTreeSet<_> = sources.iter().copied().collect();
    ensure!(!keys.is_empty(), "No matching sources to edit");
    let declaration = metadata_declarations(&revision.sources).remove(name);
    for source in &mut revision.sources {
        if keys.remove(source.key.as_str()) {
            check_metadata(declaration.as_ref(), source, name, value)?;
            source.tags.insert(name.into(), value.into());
        }
    }
    ensure!(keys.is_empty(), "A selected source is no longer present");
    Ok(())
}

/// A value entered in a number or datetime metadata column must read as
/// that type. The column's type is dataset-wide, so the source takes it.
fn check_metadata(
    declaration: Option<&MetadataType>,
    source: &mut Source,
    name: &str,
    value: &str,
) -> Result<()> {
    let Some(declaration) = declaration else {
        return Ok(());
    };
    source
        .read_metadata(&declaration.kind, value)
        .with_context(|| {
            format!(
                "Column {name:?} of {}",
                crate::records::source_label(source)
            )
        })?;
    source
        .tag_types
        .entry(name.into())
        .or_insert_with(|| declaration.clone());
    Ok(())
}

/// Read true/false written as `true`, `yes`, `y`, `t`, `on` or `1`, or
/// `false`, `no`, `n`, `f`, `off` or `0`, ignoring case and surrounding space.
pub fn parse_bool(text: &str) -> Option<bool> {
    match text.trim().to_ascii_lowercase().as_str() {
        "true" | "yes" | "y" | "t" | "on" | "1" => Some(true),
        "false" | "no" | "n" | "f" | "off" | "0" => Some(false),
        _ => None,
    }
}

/// What a source was read from, whatever the file is called: its contents,
/// and the worksheet or SUMs mission within them.
fn read_from(source: &Source) -> Option<(&str, Option<&str>)> {
    Some((source.content_hash.as_deref()?, source.sheet.as_deref()))
}

/// Put the dataset's columns named in `order` in that order, from where the
/// first of them is now; the other columns keep their places around them.
/// Names that are not columns are passed over. The order is the one the
/// Full View and column lists show; the readings are not changed.
pub fn order_columns(workspace: &Path, current: &Revision, order: &[String]) -> Result<Revision> {
    // A name listed twice keeps its first place.
    let rank: std::collections::BTreeMap<&str, usize> = order
        .iter()
        .enumerate()
        .rev()
        .map(|(rank, name)| (name.as_str(), rank))
        .collect();
    let mut columns = DatasetColumns::new(current);
    let fields = std::mem::take(&mut columns.schema.fields);
    let first = fields
        .iter()
        .position(|field| rank.contains_key(field.name.as_str()));
    let (mut listed, others): (Vec<_>, Vec<_>) = fields
        .into_iter()
        .enumerate()
        .partition(|(_, field)| rank.contains_key(field.name.as_str()));
    listed.sort_by_key(|(_, field)| rank[field.name.as_str()]);
    let first = first.unwrap_or(usize::MAX);
    let (before, after): (Vec<_>, Vec<_>) =
        others.into_iter().partition(|(index, _)| *index < first);
    columns.schema.fields = before
        .into_iter()
        .chain(listed)
        .chain(after)
        .map(|(_, field)| field)
        .collect();
    columns_revision(workspace, current, columns, &("order_columns", order))
}

/// Leave the columns named in `hidden` out of views until chosen, in place
/// of the ones left out before: for built-in columns, such as a source's
/// `start` and `end`, that mean nothing for a dataset's kind of data. They
/// stay in the dataset, and views that name them still show them.
pub fn hide_columns(workspace: &Path, current: &Revision, hidden: &[String]) -> Result<Revision> {
    let mut columns = DatasetColumns::new(current);
    columns.hidden = hidden.iter().cloned().collect();
    columns_revision(workspace, current, columns, &("hide_columns", hidden))
}

/// `current` with `columns` as its column list, kept in the catalog under
/// an ID from `edit`.
fn columns_revision(
    workspace: &Path,
    current: &Revision,
    columns: DatasetColumns,
    edit: &impl Serialize,
) -> Result<Revision> {
    let mut revision = current.clone();
    revision.columns = Some(columns);
    revision.id = digest(&(edit, &current.id))?;
    catalog(workspace)?.execute(
        "INSERT OR IGNORE INTO revisions (id, payload) VALUES (?1, ?2)",
        params![revision.id, serde_json::to_string(&revision)?],
    )?;
    Ok(revision)
}

/// Add an imported batch to the current workspace while keeping the existing
/// revision and source identifiers available to saved views.
///
/// A file already in the dataset (the same contents, and worksheet or
/// mission) is skipped and listed under Needs attention, unless
/// `import_again`. A file imported before from the same place whose contents
/// changed is imported and listed. Sources from datasets that predate
/// content hashes count as present when their source key matches.
pub fn append_scan(
    workspace: &Path,
    current: &Revision,
    scan_workspace: &Path,
    scan: &Revision,
    import_again: bool,
    cancellation: &ScanCancellation,
) -> Result<Revision> {
    cancellation.check()?;
    ensure!(!scan.sources.is_empty(), "The scan has no imported sources");
    validate_tag_types(current.sources.iter().chain(&scan.sources))?;
    let present: std::collections::BTreeMap<_, &Source> = current
        .sources
        .iter()
        .filter_map(|source| Some((read_from(source)?, source)))
        .collect();
    // Older sources have no hash. A file's key covers its path and contents;
    // a concatenated folder's covers only the folder, so it can't be used.
    let legacy: std::collections::BTreeMap<&str, &Source> = current
        .sources
        .iter()
        .filter(|source| {
            source.content_hash.is_none() && source.shards.iter().all(|s| s.origin.is_none())
        })
        .map(|source| (source.key.as_str(), source))
        .collect();
    let places: std::collections::BTreeMap<_, &Source> = current
        .sources
        .iter()
        .filter_map(|source| {
            Some((
                (source.imported_from.as_deref()?, source.sheet.as_deref()),
                source,
            ))
        })
        .collect();
    let mut attention = Vec::new();
    let mut sources = current.sources.clone();
    let mut keys: BTreeSet<_> = sources.iter().map(|source| source.key.clone()).collect();
    let mut identifiers: BTreeSet<_> = sources
        .iter()
        .filter_map(|source| source.tags.get(IDENTIFIER).cloned())
        .collect();
    let same_workspace = workspace == scan_workspace;
    for (index, original) in scan.sources.iter().enumerate() {
        cancellation.check()?;
        let label = records::source_label(original);
        let earlier = read_from(original)
            .and_then(|read| present.get(&read))
            .or_else(|| legacy.get(original.key.as_str()));
        if let (Some(earlier), false) = (earlier, import_again) {
            attention.push(Issue {
                path: label,
                detail: format!(
                    "Already in the dataset as {}, so it was skipped. To import it again, check \
                     Import files already in the dataset again when scanning.",
                    records::source_label(earlier)
                ),
                input: None,
                clock_unset: false,
            });
            continue;
        }
        let place = original
            .imported_from
            .as_deref()
            .map(|path| (path, original.sheet.as_deref()));
        if let (None, Some(before)) = (earlier, place.and_then(|place| places.get(&place))) {
            if before.content_hash.is_some() {
                attention.push(Issue {
                    path: label,
                    detail: format!(
                        "This file changed since it was imported; the earlier version is still \
                         in the dataset as {}.",
                        records::source_label(before)
                    ),
                    input: None,
                    clock_unset: false,
                });
            }
        }
        let mut source = original.clone();
        let key = digest(&("append_scan", &current.id, &scan.id, index, &source.key))?;
        if !keys.insert(source.key.clone()) {
            ensure!(keys.insert(key.clone()), "Duplicate appended source key");
            source.key = key.clone();
        }
        if let Some(original_id) = original.tags.get(IDENTIFIER) {
            if !identifiers.insert(original_id.clone()) {
                let hash = blake3::hash(key.as_bytes());
                let mut bytes = [0; 16];
                bytes.copy_from_slice(&hash.as_bytes()[..16]);
                let id = uuid::Builder::from_custom_bytes(bytes)
                    .into_uuid()
                    .to_string();
                ensure!(
                    identifiers.insert(id.clone()),
                    "Duplicate appended identifier"
                );
                source
                    .original_identifier
                    .get_or_insert_with(|| original_id.clone());
                source.tags.insert(IDENTIFIER.into(), id);
            }
        }
        if !same_workspace {
            let parquet = workspace.join("parquet");
            fs::create_dir_all(&parquet)?;
            for (n, shard) in source.shards.iter_mut().enumerate() {
                cancellation.check()?;
                let from = scan_workspace.join("parquet").join(&shard.file);
                let filename = format!("scan-{key}-{n}.parquet");
                let to = parquet.join(&filename);
                if !to.is_file() && fs::hard_link(&from, &to).is_err() {
                    let mut input = File::open(&from)?;
                    let mut staging = tempfile::NamedTempFile::new_in(&parquet)?;
                    let mut buffer = vec![0; 1024 * 1024];
                    loop {
                        cancellation.check()?;
                        let count = input.read(&mut buffer)?;
                        if count == 0 {
                            break;
                        }
                        staging.write_all(&buffer[..count])?;
                    }
                    staging.persist(&to)?;
                }
                shard.file = filename;
            }
        }
        sources.push(source);
    }

    // Column types are dataset-wide: appended sources take the dataset's
    // types (and the dataset theirs). The scan already listed values it
    // couldn't read; values in newly typed columns are checked here.
    let unreadable = crate::model::adopt_metadata_types(&mut sources, usize::MAX)?;
    let mut revision = derived_revision(sources);
    revision.issues.clone_from(&current.issues);
    revision.issues.extend(scan.issues.iter().cloned());
    revision.issues.extend(attention);
    revision.issues.extend(unreadable);
    let mut columns = DatasetColumns::new(&revision);
    for field in DatasetColumns::new(current).schema.fields {
        if !columns
            .schema
            .fields
            .iter()
            .any(|present| present.name == field.name)
        {
            columns.schema.fields.push(field);
        }
    }
    revision.columns = Some(columns);
    revision.id = digest(&(
        "append_scan",
        &current.id,
        &scan.id,
        same_workspace,
        import_again,
    ))?;
    cancellation.check()?;
    catalog(workspace)?.execute(
        "INSERT OR IGNORE INTO revisions (id, payload) VALUES (?1, ?2)",
        params![revision.id, serde_json::to_string(&revision)?],
    )?;
    Ok(revision)
}

/// A value in a table, written with its type, such as `{"Text": "site-a"}`
/// or `{"Number": 15.0}`.
#[derive(Clone, Debug, Serialize, serde::Deserialize, schemars::JsonSchema)]
pub enum Value {
    /// A blank.
    Missing,
    Number(f64),
    Bool(bool),
    Text(String),
    /// A date and time, in milliseconds since 1970-01-01 00:00, on the
    /// table's clock: with each source's local time, the local date and time
    /// counted as if it were UTC.
    Timestamp(i64),
    /// A whole number, such as a count.
    Record(i64),
    /// A length of time in milliseconds, such as the time since a source's
    /// first reading. It can be negative.
    Duration(i64),
}

impl Value {
    /// Roughly how much memory the value takes, with any text it owns.
    pub fn memory_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + match self {
                Self::Text(text) => text.capacity(),
                _ => 0,
            }
    }

    fn compare(&self, other: &Self) -> Option<Ordering> {
        match (self, other) {
            (Self::Missing, Self::Missing) => Some(Ordering::Equal),
            (Self::Number(a), Self::Number(b)) => a.partial_cmp(b),
            (Self::Bool(a), Self::Bool(b)) => Some(a.cmp(b)),
            (Self::Text(a), Self::Text(b)) => Some(a.cmp(b)),
            (Self::Timestamp(a), Self::Timestamp(b))
            | (Self::Record(a), Self::Record(b))
            | (Self::Duration(a), Self::Duration(b)) => Some(a.cmp(b)),
            _ => None,
        }
    }

    fn type_order(&self) -> u8 {
        match self {
            Self::Missing => 0,
            Self::Number(_) => 1,
            Self::Text(_) => 2,
            Self::Timestamp(_) => 3,
            Self::Record(_) => 4,
            Self::Bool(_) => 5,
            Self::Duration(_) => 6,
        }
    }
}

impl Ord for Value {
    fn cmp(&self, other: &Self) -> Ordering {
        self.compare(other).unwrap_or_else(|| match (self, other) {
            (Self::Number(a), Self::Number(b)) => a.is_nan().cmp(&b.is_nan()),
            _ => self.type_order().cmp(&other.type_order()),
        })
    }
}

impl PartialOrd for Value {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Value {}

/// A test of one value, such as `{"Gt": {"Number": 15.0}}`. The value
/// compared must have the column's type. Apart from IsMissing, Range and
/// Negated, a blank never meets a condition.
#[derive(Clone, Debug, Serialize, serde::Deserialize, PartialEq, schemars::JsonSchema)]
pub enum Condition {
    /// Equal to.
    Eq(Value),
    /// Not equal to.
    Ne(Value),
    /// Less than.
    Lt(Value),
    /// Less than or equal to.
    Le(Value),
    /// Greater than.
    Gt(Value),
    /// Greater than or equal to.
    Ge(Value),
    /// Equal to one of these.
    In(Vec<Value>),
    /// Any value but these.
    Categories { hidden: BTreeSet<Value> },
    /// From `min` to `max`, both included; a null bound is open.
    Range {
        min: Option<Value>,
        max: Option<Value>,
        /// Whether blanks meet the condition.
        include_missing: bool,
        /// Compare datetimes by time of day only: the bounds are then
        /// timestamps from 0 (midnight) to 86 400 000 (the next midnight).
        time_only: bool,
    },
    /// Text matching a regular expression, case-sensitively.
    Regex(String),
    /// One of these values.
    SelectedCategories(BTreeSet<Value>),
    /// The opposite of a condition.
    Negated(Box<Condition>),
    /// A blank.
    IsMissing,
    /// Not a blank.
    IsPresent,
}

#[derive(Clone, Debug)]
pub struct Filter<'a> {
    pub field: &'a str,
    pub condition: Condition,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldKind {
    Text,
    Boolean,
    Number,
    Timestamp,
    Record,
    /// Milliseconds, shown as `1d 02:15:00`.
    Duration,
}

impl FieldKind {
    pub const ALL: [Self; 6] = [
        Self::Text,
        Self::Boolean,
        Self::Number,
        Self::Timestamp,
        Self::Record,
        Self::Duration,
    ];

    pub(crate) fn accepts(self, value: &Value) -> bool {
        match (self, value) {
            (Self::Number, Value::Number(number)) => number.is_finite(),
            (Self::Boolean, Value::Bool(_))
            | (Self::Text, Value::Text(_))
            | (Self::Timestamp, Value::Timestamp(_))
            | (Self::Record, Value::Record(_))
            | (Self::Duration, Value::Duration(_)) => true,
            _ => false,
        }
    }
}

impl Condition {
    /// Bring a filter saved before `elapsed` and `length` were durations up
    /// to date: `elapsed` held hours, and `length` whole milliseconds.
    pub(crate) fn upgrade_saved(&mut self, field: &str) {
        let upgrade = |value: &mut Value| match (field, &*value) {
            (ELAPSED, Value::Number(hours)) => {
                *value = crate::duration::from_units(*hours, crate::duration::HOUR_MS)
                    .map_or(Value::Missing, Value::Duration);
            }
            ("length", Value::Record(millis)) => *value = Value::Duration(*millis),
            _ => {}
        };
        if !matches!(field, ELAPSED | "length") {
            return;
        }
        let upgrade_set = |values: &mut BTreeSet<Value>| {
            *values = std::mem::take(values)
                .into_iter()
                .map(|mut value| {
                    upgrade(&mut value);
                    value
                })
                .collect();
        };
        match self {
            Self::Eq(value)
            | Self::Ne(value)
            | Self::Lt(value)
            | Self::Le(value)
            | Self::Gt(value)
            | Self::Ge(value) => upgrade(value),
            Self::In(values) => values.iter_mut().for_each(upgrade),
            Self::Categories { hidden } | Self::SelectedCategories(hidden) => upgrade_set(hidden),
            Self::Range { min, max, .. } => min.iter_mut().chain(max).for_each(upgrade),
            Self::Negated(condition) => condition.upgrade_saved(field),
            Self::Regex(_) | Self::IsMissing | Self::IsPresent => {}
        }
    }

    pub(crate) fn base(&self) -> &Self {
        match self {
            Self::Negated(condition) => condition.base(),
            _ => self,
        }
    }

    pub(crate) fn validate(&self, field: &str, kind: FieldKind) -> Result<()> {
        let values = match self {
            Self::IsMissing | Self::IsPresent => &[],
            Self::In(values) => values.as_slice(),
            Self::Negated(condition) => return condition.validate(field, kind),
            Self::Categories { hidden } | Self::SelectedCategories(hidden) => {
                ensure!(
                    matches!(kind, FieldKind::Text | FieldKind::Boolean),
                    "Categories require a text or boolean column"
                );
                ensure!(
                    hidden
                        .iter()
                        .all(|value| *value == Value::Missing || kind.accepts(value)),
                    "Invalid category for field {field:?}"
                );
                return Ok(());
            }
            Self::Range {
                min,
                max,
                time_only,
                ..
            } => {
                ensure!(
                    kind != FieldKind::Text && (!time_only || kind == FieldKind::Timestamp),
                    "Invalid range type for field {field:?}"
                );
                ensure!(
                    min.iter().chain(max).all(|value| kind.accepts(value)),
                    "Invalid range bound for field {field:?}"
                );
                ensure!(
                    !matches!((min, max), (Some(min), Some(max)) if min > max),
                    "The lower bound must be at or below the upper bound"
                );
                return Ok(());
            }
            Self::Regex(pattern) => {
                ensure!(
                    kind == FieldKind::Text,
                    "Regex is only available for text columns"
                );
                regex::Regex::new(pattern).context("Invalid regular expression")?;
                return Ok(());
            }
            Self::Eq(value)
            | Self::Ne(value)
            | Self::Lt(value)
            | Self::Le(value)
            | Self::Gt(value)
            | Self::Ge(value) => std::slice::from_ref(value),
        };
        ensure!(
            values.iter().all(|value| kind.accepts(value)),
            "Invalid value type for field {field:?}; use IsMissing to match missing values"
        );
        Ok(())
    }

    pub(crate) fn matches(&self, actual: &Value, regex: Option<&regex::Regex>) -> bool {
        match self {
            Self::IsMissing => *actual == Value::Missing,
            Self::IsPresent => *actual != Value::Missing,
            Self::Categories { hidden } => !hidden.contains(actual),
            Self::SelectedCategories(selected) => selected.contains(actual),
            Self::Negated(condition) => !condition.matches(actual, regex),
            Self::Range {
                min,
                max,
                include_missing,
                time_only,
            } => {
                let value = match actual {
                    Value::Missing => return *include_missing,
                    Value::Timestamp(ms) if *time_only => {
                        Value::Timestamp(ms.rem_euclid(86_400_000))
                    }
                    _ => actual.clone(),
                };
                min.as_ref()
                    .is_none_or(|bound| value.compare(bound).is_some_and(|order| !order.is_lt()))
                    && max.as_ref().is_none_or(|bound| {
                        value.compare(bound).is_some_and(|order| !order.is_gt())
                    })
            }
            Self::Regex(_) => {
                matches!(actual, Value::Text(text) if regex.is_some_and(|re| re.is_match(text)))
            }
            _ if *actual == Value::Missing => false,
            Self::Eq(value) => actual == value,
            Self::Ne(value) => actual != value,
            Self::Lt(value) => actual < value,
            Self::Le(value) => actual <= value,
            Self::Gt(value) => actual > value,
            Self::Ge(value) => actual >= value,
            Self::In(values) => values.contains(actual),
        }
    }
}

// The same public field name can resolve to a tag, an imported column, or
// a missing value depending on the current source and shard.
pub(crate) enum ShardField<'a> {
    Constant(Value),
    Column(&'a str),
    LocalTimestamp(SourceTimeZone),
    /// The time since the source's first reading, at this UTC time in
    /// milliseconds, from each reading's time.
    Elapsed(i64),
    /// A per-reading calculated column, computed from other fields of the
    /// same source and shard.
    Calculated(Box<CalculatedField<'a>>),
}

pub(crate) struct CalculatedField<'a> {
    pub calculation: crate::query::RowCalculation,
    /// One field per input of the calculation, in its order.
    pub inputs: Vec<ShardField<'a>>,
}

pub(crate) enum BoundShardField<'a> {
    Constant(&'a Value),
    Column(&'a str, &'a Column),
    LocalTimestamp(SourceTimeZone, &'a Column),
    /// A calculated column, one value per row of the frame.
    Computed(Column),
    /// Durations in milliseconds, one per row of the frame.
    Durations(Column),
    Missing,
}

impl ShardField<'_> {
    pub(crate) fn bind<'a>(&'a self, frame: &'a DataFrame) -> BoundShardField<'a> {
        match self {
            Self::Constant(value) => BoundShardField::Constant(value),
            Self::LocalTimestamp(zone) => frame
                .column(TIME)
                .map_or(BoundShardField::Missing, |column| {
                    BoundShardField::LocalTimestamp(*zone, column)
                }),
            Self::Column(name) => frame
                .column(name)
                .map_or(BoundShardField::Missing, |column| {
                    BoundShardField::Column(name, column)
                }),
            Self::Elapsed(first) => frame
                .column(TIME)
                .ok()
                .and_then(|column| elapsed(column, *first).ok())
                .map_or(BoundShardField::Missing, BoundShardField::Durations),
            Self::Calculated(field) => crate::query::compute_calculated(field, frame)
                .map_or(BoundShardField::Missing, BoundShardField::Computed),
        }
    }

    pub(crate) fn value(&self, frame: &DataFrame, row: usize) -> Result<Value> {
        self.bind(frame).value(row)
    }
}

/// Milliseconds from `first` (UTC milliseconds) to each reading's time.
fn elapsed(times: &Column, first: i64) -> Result<Column> {
    let millis: polars::prelude::Int64Chunked = times
        .i64()?
        .into_iter()
        .map(|time| Some(time?.saturating_sub(first)))
        .collect();
    Ok(polars::prelude::IntoColumn::into_column(millis))
}

impl BoundShardField<'_> {
    pub(crate) fn value(&self, row: usize) -> Result<Value> {
        let (name, column) = match *self {
            Self::Constant(value) => return Ok(value.clone()),
            Self::Column(name, column) => (name, column),
            Self::Computed(ref column) => ("", column),
            Self::Durations(ref column) => {
                return Ok(match column.get(row)? {
                    AnyValue::Int64(value) => Value::Duration(value),
                    _ => Value::Missing,
                });
            }
            Self::LocalTimestamp(zone, column) => {
                return Ok(match column.get(row)? {
                    AnyValue::Int64(value) => Value::Timestamp(zone.wall_time(value)),
                    _ => Value::Missing,
                });
            }
            Self::Missing => return Ok(Value::Missing),
        };
        Ok(match column.get(row)? {
            AnyValue::Null => Value::Missing,
            AnyValue::Float64(value) => Value::Number(value),
            AnyValue::String(value) => Value::Text(value.into()),
            AnyValue::StringOwned(value) => Value::Text(value.to_string()),
            AnyValue::Int64(value) if name == TIME => Value::Timestamp(value),
            AnyValue::Int64(value) if name == ROW => Value::Record(value),
            value => Value::Text(value.to_string()),
        })
    }
}

/// Before a field name, the same field in UTC: table calculations in
/// source-local time read the instants of datetimes from these.
pub(crate) const UTC_COMPANION: &str = "\u{1}utc:";

pub(crate) fn field_kind(columns: &DatasetColumns, field: &str) -> Result<FieldKind> {
    if let Some(field) = field.strip_prefix(UTC_COMPANION) {
        return field_kind(columns, field);
    }
    match field {
        "timestamp" | "timestamp_utc" => Ok(FieldKind::Timestamp),
        "source_record" => Ok(FieldKind::Record),
        "length" | ELAPSED => Ok(FieldKind::Duration),
        "source" | IDENTIFIER => Ok(FieldKind::Text),
        _ => columns
            .schema
            .fields
            .iter()
            .find(|column| column.name == field)
            .map(|column| column.kind.field_kind())
            .with_context(|| format!("Unknown dataset field {field:?}")),
    }
}

/// Decode a source tag through the effective table schema. The original spelling
/// stays in the source catalog for metadata editing and CSV round trips.
pub(crate) fn metadata_value(
    columns: &DatasetColumns,
    source: &Source,
    name: &str,
    value: &str,
) -> Value {
    if value.is_empty() {
        return Value::Missing;
    }
    match field_kind(columns, name) {
        Ok(FieldKind::Number) => parse_metadata_number(value).map_or(Value::Missing, Value::Number),
        // An instant; tables in source-local time show it on the source's clock.
        Ok(FieldKind::Timestamp) => crate::calculated::metadata_time(source, value),
        _ => Value::Text(value.to_owned()),
    }
}

pub(crate) fn resolve_field<'a>(
    columns: &'a DatasetColumns,
    source: &'a Source,
    shard: &'a Shard,
    field: &str,
) -> ShardField<'a> {
    match field {
        "timestamp" | "timestamp_utc" => return ShardField::Column(TIME),
        "source_record" => return ShardField::Column(ROW),
        ELAPSED => {
            return source
                .bounds()
                .map_or(ShardField::Constant(Value::Missing), |(first, _)| {
                    ShardField::Elapsed(first)
                })
        }
        "length" => {
            return ShardField::Constant(source.length().map_or(Value::Missing, Value::Duration))
        }
        "source" => {
            return ShardField::Constant(Value::Text(shard.origin.as_ref().map_or_else(
                || records::source_label(source),
                |origin| origin.path.clone(),
            )))
        }
        _ => {}
    }
    if let Some(value) = source.tags.get(field) {
        return ShardField::Constant(metadata_value(columns, source, field, value));
    }
    if let Some(name) = columns.calculated_field(source, field) {
        return source
            .schema
            .calculated_columns
            .iter()
            .position(|column| column.name == name)
            .and_then(|position| calculation_binding(source, &source.schema, shard, position))
            .unwrap_or(ShardField::Constant(Value::Missing));
    }
    if let Some(name) = columns.original_field(source, field) {
        if shard
            .columns
            .as_ref()
            .is_none_or(|names| names.iter().any(|column| column == name))
        {
            return ShardField::Column(name);
        }
    }
    if let Some((start, end)) = source.bounds() {
        match field {
            "start" => return ShardField::Constant(Value::Text(time_label(start))),
            "end" => return ShardField::Constant(Value::Text(time_label(end))),
            _ => {}
        }
    }
    ShardField::Constant(Value::Missing)
}

/// Bind the per-reading calculated column `schema.calculated_columns[position]`
/// of `source` to its inputs in `shard`. `schema` is the source's own, or one
/// with calculations loaded from schema files.
pub(crate) fn calculation_binding<'a>(
    source: &'a Source,
    schema: &'a crate::model::Schema,
    shard: &'a Shard,
    position: usize,
) -> Option<ShardField<'a>> {
    let metadata = crate::calculated::input_kinds([source]);
    let calculation = crate::query::RowCalculation::parse(
        &schema.calculated_columns.get(position)?.expression,
        |input| {
            Ok(metadata
                .get(input)
                .copied()
                .or_else(|| {
                    schema
                        .fields
                        .iter()
                        .find(|field| field.name == input)
                        .map(|field| field.kind.field_kind())
                })
                .unwrap_or(FieldKind::Number))
        },
    )
    .ok()?;
    let inputs = calculation
        .inputs()
        .iter()
        .map(|input| calculation_input(source, schema, shard, input, position))
        .collect();
    Some(ShardField::Calculated(Box::new(CalculatedField {
        calculation,
        inputs,
    })))
}

/// One input of a calculation in `shard`: a metadata value, which takes
/// precedence over a measurement of the same name; a measurement column; or
/// a per-reading calculated column defined before `position`. Anything else
/// reads as blank.
pub(crate) fn calculation_input<'a>(
    source: &'a Source,
    schema: &'a crate::model::Schema,
    shard: &'a Shard,
    input: &str,
    position: usize,
) -> ShardField<'a> {
    if let Some(value) = source.tags.get(input) {
        let value = value.trim();
        let kind = crate::calculated::input_kinds([source]).get(input).copied();
        return ShardField::Constant(match kind {
            _ if value.is_empty() => Value::Missing,
            Some(FieldKind::Number) => {
                parse_metadata_number(value).map_or(Value::Missing, Value::Number)
            }
            Some(FieldKind::Timestamp) => crate::calculated::metadata_time(source, value),
            _ => Value::Text(value.into()),
        });
    }
    if let Some(field) = schema.fields.iter().find(|field| field.name == input) {
        let present = shard
            .columns
            .as_ref()
            .is_none_or(|names| names.contains(&field.name));
        return if present {
            ShardField::Column(&field.name)
        } else {
            ShardField::Constant(Value::Missing)
        };
    }
    let earlier = schema.calculated_columns[..position.min(schema.calculated_columns.len())]
        .iter()
        .position(|column| column.name == input);
    match earlier {
        Some(index) if crate::calculated::per_reading(schema)[index] => {
            calculation_binding(source, schema, shard, index)
                .unwrap_or(ShardField::Constant(Value::Missing))
        }
        _ => ShardField::Constant(Value::Missing),
    }
}

impl Dataset {
    pub fn open(path: &Path) -> Result<Self> {
        let (document, revision, workspace) = project::open_document(path)?;
        Ok(Self {
            document,
            revision,
            _workspace: workspace,
        })
    }

    /// Append portable datasets in the specified order.
    pub fn append_files(paths: &[PathBuf]) -> Result<Self> {
        ensure!(paths.len() >= 2, "Select at least two .swb datasets");
        ensure!(
            paths.iter().all(|path| project::is_project_path(path)),
            "Select .swb dataset files"
        );
        let open = |path: &Path| {
            Self::open(path).with_context(|| format!("Open dataset {}", path.display()))
        };
        let mut merged = open(&paths[0])?;
        for path in &paths[1..] {
            let input = open(path)?;
            merged = merged
                .append(&input)
                .with_context(|| format!("Append dataset {}", path.display()))?;
        }
        Ok(merged)
    }

    /// Transfer the document, revision, and ownership of their temporary workspace.
    pub fn into_parts(self) -> (Document, Revision, Option<project::ProjectWorkspace>) {
        (self.document, self.revision, self._workspace)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        project::save(path, &self.document, &self.revision)
    }

    pub fn revision(&self) -> &Revision {
        &self.revision
    }

    /// Names accepted by both subset and set_variable.
    pub fn field_names(&self) -> Vec<String> {
        let columns = DatasetColumns::new(&self.revision);
        let mut names = vec![
            "timestamp_utc".into(),
            "source".into(),
            "source_record".into(),
            IDENTIFIER.into(),
        ];
        for field in columns.schema.fields {
            if !names.contains(&field.name) {
                names.push(field.name);
            }
        }
        names
    }

    pub fn export_csv(&self, path: &Path) -> Result<()> {
        records::export_csv(&self.document, &self.revision, path)
    }

    /// Stack datasets in left-to-right order, preserving source boundaries and provenance.
    pub fn append(&self, other: &Self) -> Result<Self> {
        validate_tag_types(self.revision.sources.iter().chain(&other.revision.sources))?;
        let workspace = new_workspace()?;
        let mut sources = Vec::new();
        let mut summaries = std::collections::BTreeMap::new();
        for (side, input) in [self, other].into_iter().enumerate() {
            let filters = input.document.upas_filters()?;
            for (index, original) in input.revision.sources.iter().enumerate() {
                let mut source = original.clone();
                source.key = digest(&("append", side, &input.revision.id, index, &original.key))?;
                if let Some(id) = original.tags.get(IDENTIFIER) {
                    let hash = blake3::hash(source.key.as_bytes());
                    let mut bytes = [0; 16];
                    bytes.copy_from_slice(&hash.as_bytes()[..16]);
                    let derived = uuid::Builder::from_custom_bytes(bytes)
                        .into_uuid()
                        .to_string();
                    source.original_identifier.get_or_insert_with(|| id.clone());
                    if let Some(summary) = filters.get(id) {
                        summaries.insert(derived.clone(), summary.clone());
                    }
                    source.tags.insert(IDENTIFIER.into(), derived);
                }
                for (n, shard) in source.shards.iter_mut().enumerate() {
                    records::check_cancelled()?;
                    let mut copy = shard.clone();
                    copy.file = format!("{}-{n}.parquet", source.key);
                    copy_shard(&input.document.workspace, shard, workspace.path(), &copy)?;
                    *shard = copy;
                }
                sources.push(source);
            }
        }
        // Column types are dataset-wide, as when a scan is added: sources
        // take the type the other dataset declares, and values in newly
        // typed columns that can't be read are listed.
        let unreadable = crate::model::adopt_metadata_types(&mut sources, usize::MAX)?;
        let mut revision = derived_revision(sources);
        revision.issues = unreadable;
        // Keep names from empty inputs and fields absent from their retained sources.
        let mut columns = if revision.sources.is_empty() {
            DatasetColumns::new(&self.revision)
        } else {
            DatasetColumns::new(&revision)
        };
        for input in [self, other] {
            for field in DatasetColumns::new(&input.revision).schema.fields {
                if !columns
                    .schema
                    .fields
                    .iter()
                    .any(|current| current.name == field.name)
                {
                    columns.schema.fields.push(field);
                }
            }
        }
        revision.columns = Some(columns);
        let mut dataset = finish(workspace, revision)?;
        if !summaries.is_empty() {
            dataset.document.set_upas_filters(summaries)?;
        }
        Ok(dataset)
    }

    /// Keep rows satisfying all filters. Whole matching shards are reused.
    pub fn subset(&self, filters: &[Filter<'_>]) -> Result<Self> {
        let columns = DatasetColumns::new(&self.revision);
        query::validate_filters(&columns, filters)?;
        let workspace = new_workspace()?;
        let mut sources = Vec::new();
        for original in &self.revision.sources {
            let mut source = original.clone();
            source.imported_bounds = original.bounds();
            source.shards.clear();
            for (number, shard) in original.shards.iter().enumerate() {
                records::check_cancelled()?;
                let mut selected = shard.clone();
                match query::select(&self.document.workspace, &columns, original, shard, filters)? {
                    Selection::None => continue,
                    Selection::All => {
                        copy_shard(&self.document.workspace, shard, workspace.path(), &selected)?;
                    }
                    Selection::Repeated { .. } => unreachable!("only links repeat rows"),
                    Selection::Rows(offsets) => {
                        let frame =
                            records::read_shard(&self.document.workspace, shard, None, None)?;
                        let mut kept = query::take_rows(&frame, offsets)?;
                        let mut hash = blake3::Hasher::new();
                        hash.update(shard.file.as_bytes());
                        for record in kept.column(ROW)?.i64()?.into_no_null_iter() {
                            hash.update(&record.to_le_bytes());
                        }
                        selected.file = format!(
                            "{}-{number}-{}.parquet",
                            source.key,
                            hash.finalize().to_hex()
                        );
                        let time = kept.column(TIME)?.i64()?;
                        selected.rows = kept.height();
                        // Rows without a time leave the bounds of the timed ones.
                        selected.min = time.into_iter().flatten().min();
                        selected.max = time.into_iter().flatten().max();
                        ParquetWriter::new(File::create(
                            workspace.path().join("parquet").join(&selected.file),
                        )?)
                        .finish(&mut kept)?;
                    }
                }
                source.shards.push(selected);
            }
            if !source.shards.is_empty() {
                sources.push(source);
            }
        }
        let mut revision = derived_revision(sources);
        revision.columns = Some(columns);
        let mut summaries = self.document.upas_filters()?;
        summaries.retain(|id, _| {
            revision
                .sources
                .iter()
                .any(|source| source.tags.get(IDENTIFIER) == Some(id))
        });
        let mut dataset = finish(workspace, revision)?;
        if !summaries.is_empty() {
            dataset.document.set_upas_filters(summaries)?;
        }
        Ok(dataset)
    }

    /// Return sorted distinct values, with Missing included if any retained row lacks a value.
    pub fn set_variable(&self, field: &str) -> Result<std::collections::BTreeSet<Value>> {
        self.query(&[])?.set_variable(field)
    }
}

fn new_workspace() -> Result<tempfile::TempDir> {
    let workspace = tempfile::Builder::new()
        .prefix("sensor-workbench-derived-")
        .tempdir()?;
    fs::create_dir(workspace.path().join("parquet"))?;
    Ok(workspace)
}

fn derived_revision(sources: Vec<Source>) -> Revision {
    Revision {
        id: String::new(),
        sources,
        issues: Vec::new(),
        scan_settings: None,
        import_decisions: Vec::new(),
        columns: None,
    }
}

fn finish(workspace: tempfile::TempDir, mut revision: Revision) -> Result<Dataset> {
    revision.id = digest(&("derived_dataset", &revision.sources, &revision.columns))?;
    let path = workspace.path().canonicalize()?;
    crate::model::temporary_catalog(&path)?.execute(
        "INSERT INTO revisions (id, payload) VALUES (?1, ?2)",
        params![revision.id, serde_json::to_string(&revision)?],
    )?;
    let document = Document::new(path, revision.id.clone());
    Ok(Dataset {
        document,
        revision,
        _workspace: Some(project::ProjectWorkspace::local(workspace)?),
    })
}

fn copy_shard(from: &Path, shard: &Shard, into: &Path, selected: &Shard) -> Result<()> {
    let source = from.join("parquet").join(&shard.file);
    let destination = into.join("parquet").join(&selected.file);
    if destination.exists() {
        return Ok(());
    }
    if fs::hard_link(&source, &destination).is_err() {
        let mut input = project::open_shard(from, &shard.file)?;
        let mut staging = tempfile::NamedTempFile::new_in(into.join("parquet"))?;
        std::io::copy(&mut input, staging.as_file_mut())?;
        staging.persist(&destination)?;
    }
    Ok(())
}
