//! Columns computed from others, declared in a schema's
//! `[[calculated_columns]]`. A calculation that uses only source metadata
//! gives one value per source: a metadata column, evaluated when a source is
//! scanned and again on request, after metadata such as filter weights has
//! been filled in. Statistics such as `mean(col('PM2_5MC'))` summarise the
//! source's readings and also give one value per source. A calculation that
//! uses a measurement outside such statistics gives one value per reading: a
//! measurement column computed whenever the data is read, so it follows
//! metadata edits without rescanning.
use crate::{
    dataset::{FieldKind, Value},
    model::{CalculatedColumn, Config, Kind, MetadataType, Revision, Schema, Source},
    query::RowCalculation,
};
use anyhow::{bail, ensure, Context, Result};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

/// The names a schema's calculations can use, with their kinds.
struct Names {
    /// Metadata the schema declares: header rows and metadata columns.
    metadata: BTreeMap<String, FieldKind>,
    /// Measurements not shadowed by declared metadata of the same name.
    measurements: BTreeMap<String, FieldKind>,
}

impl Names {
    fn new(schema: &Schema) -> Self {
        let mut metadata = BTreeMap::new();
        let header = schema.csv.header_metadata.as_ref();
        if let Some(header) = header {
            for name in &header.include {
                metadata.insert(format!("{}{name}", header.prefix), FieldKind::Text);
            }
        }
        for (name, column) in header
            .into_iter()
            .flat_map(|header| {
                header
                    .columns
                    .iter()
                    .map(move |column| (format!("{}{}", header.prefix, column.name()), column))
            })
            .chain(
                schema
                    .metadata_columns
                    .iter()
                    .map(|column| (column.name().to_owned(), column)),
            )
        {
            let kind = column.kind().map_or(FieldKind::Text, Kind::field_kind);
            metadata.insert(name, kind);
        }
        for (name, number) in schema.sums_metadata() {
            let kind = if number {
                FieldKind::Number
            } else {
                FieldKind::Text
            };
            metadata.insert(name, kind);
        }
        // A header row or metadata column may share its name with a
        // measurement (UPAS logs repeat SampledVolumeOffset in both); the
        // metadata value is the one a calculation reads.
        let measurements = schema
            .fields
            .iter()
            .filter(|field| !metadata.contains_key(&field.name))
            .map(|field| (field.name.clone(), field.kind.field_kind()))
            .collect();
        Self {
            metadata,
            measurements,
        }
    }
}

/// For each of a schema's calculated columns, whether it gives a value per
/// reading: it uses a measurement, or a per-reading calculated column,
/// outside statistics such as `mean()`.
pub fn per_reading(schema: &Schema) -> Vec<bool> {
    let names = Names::new(schema);
    let mut result: Vec<bool> = Vec::with_capacity(schema.calculated_columns.len());
    for column in &schema.calculated_columns {
        let reading = RowCalculation::parse(&column.expression, |_| Ok(FieldKind::Number))
            .is_ok_and(|calculation| {
                calculation.outer_inputs().into_iter().any(|name| {
                    names.measurements.contains_key(name)
                        || schema
                            .calculated_columns
                            .iter()
                            .zip(&result)
                            .any(|(other, &per)| per && other.name == name)
                })
            });
        result.push(reading);
    }
    result
}

/// Check a schema's calculations against the columns it declares. Columns
/// that only exist once scanned (folder and scan tags, or columns added
/// later) are taken to hold numbers here and checked again when evaluated.
pub fn check_schema(schema: &Schema) -> Result<()> {
    let names = Names::new(schema);
    let readings = per_reading(schema);
    let calculated: Vec<_> = schema
        .calculated_columns
        .iter()
        .map(|column| column.name.as_str())
        .collect();
    for (position, column) in schema.calculated_columns.iter().enumerate() {
        let parsed = (|| {
            ensure!(
                !readings[position] || !schema.fields.iter().any(|field| field.name == column.name),
                "It gives a value per reading, so it cannot share its name with a measurement"
            );
            let parsed = RowCalculation::parse(&column.expression, |name| {
                match calculated.iter().position(|other| *other == name) {
                    Some(other) if other >= position => bail!(
                        "{name:?} is calculated {}; a calculation can only use columns \
                         calculated before it",
                        if other == position { "here" } else { "later" }
                    ),
                    Some(_) => return Ok(FieldKind::Number),
                    None => {}
                }
                Ok(names
                    .metadata
                    .get(name)
                    .or_else(|| names.measurements.get(name))
                    .copied()
                    .unwrap_or(FieldKind::Number))
            })?;
            ensure!(
                matches!(parsed.kind()?, FieldKind::Number | FieldKind::Record),
                "A calculated column must give numbers"
            );
            ensure!(
                !readings[position] || !parsed.has_summaries(),
                "It gives a value per reading, so it cannot use statistics such as mean(). \
                 Calculate the statistic in a column of its own, which gives one value per \
                 source, and use that column here"
            );
            Ok(parsed)
        })();
        parsed.with_context(|| {
            format!(
                "Calculated column {:?} in schema {}",
                column.name, schema.id
            )
        })?;
    }
    Ok(())
}

/// A schema's calculated columns that give one value per source.
pub fn per_source(schema: &Schema) -> Vec<CalculatedColumn> {
    schema
        .calculated_columns
        .iter()
        .zip(per_reading(schema))
        .filter(|(_, reading)| !reading)
        .map(|(column, _)| column.clone())
        .collect()
}

/// A schema's calculated columns that give one value per reading.
pub fn per_reading_columns(schema: &Schema) -> Vec<CalculatedColumn> {
    schema
        .calculated_columns
        .iter()
        .zip(per_reading(schema))
        .filter(|(_, reading)| *reading)
        .map(|(column, _)| column.clone())
        .collect()
}

/// The first measurement a per-reading calculated column of `source` is
/// calculated from, directly or through earlier calculated columns.
pub fn measured_input(source: &Source, name: &str) -> Option<String> {
    let schema = &source.schema;
    let position = schema
        .calculated_columns
        .iter()
        .position(|column| column.name == name)?;
    let calculation =
        RowCalculation::parse(&schema.calculated_columns[position].expression, |_| {
            Ok(FieldKind::Number)
        })
        .ok()?;
    calculation.inputs().iter().find_map(|input| {
        if source.tags.contains_key(input) {
            None
        } else if schema.fields.iter().any(|field| &field.name == input) {
            Some(input.clone())
        } else if schema.calculated_columns[..position]
            .iter()
            .any(|column| &column.name == input)
        {
            measured_input(source, input)
        } else {
            None
        }
    })
}

/// A datetime metadata value as an instant, read in its source's time zone;
/// missing when it is not a datetime.
pub(crate) fn metadata_time(source: &Source, text: &str) -> Value {
    crate::model::parse_metadata_time(text)
        .ok()
        .and_then(|time| time.utc(source.time_zone()).ok())
        .map_or(Value::Missing, Value::Timestamp)
}

/// How each metadata column reads in calculations: as the source or its
/// schema declares it; otherwise as numbers when every filled-in value is a
/// number (such as a column added by metadata CSV import), and as text if not.
pub fn input_kinds<'a>(
    sources: impl IntoIterator<Item = &'a Source>,
) -> BTreeMap<String, FieldKind> {
    let mut kinds = BTreeMap::new();
    // The kinds each schema declares for its metadata, so a blank text column
    // still reads as text (and can be compared with quoted text).
    let mut schemas: BTreeMap<(&str, u32), BTreeMap<String, FieldKind>> = BTreeMap::new();
    for source in sources {
        let schema = &source.schema;
        let metadata = schemas
            .entry((schema.id.as_str(), schema.version))
            .or_insert_with(|| Names::new(schema).metadata);
        for (name, value) in &source.tags {
            let declared = source
                .tag_types
                .get(name)
                .map(|declaration| declaration.kind.field_kind())
                .or_else(|| metadata.get(name).copied());
            if declared == Some(FieldKind::Timestamp) {
                kinds.insert(name.clone(), FieldKind::Timestamp);
                continue;
            }
            let number = declared.map_or_else(
                || {
                    let value = value.trim();
                    value.is_empty() || value.parse::<f64>().is_ok()
                },
                |kind| kind == FieldKind::Number,
            );
            let kind = kinds.entry(name.clone()).or_insert(FieldKind::Number);
            if !number && *kind != FieldKind::Timestamp {
                *kind = FieldKind::Text;
            }
        }
    }
    kinds
}

/// One calculated value for one source.
#[derive(Clone, Debug, PartialEq)]
pub struct Calculated {
    pub column: String,
    /// The number as text, or empty when it could not be calculated.
    pub value: String,
    /// Inputs that were blank or absent for this source.
    pub missing: Vec<String>,
}

/// Evaluate a source's per-source calculated columns, in order, from its
/// metadata and, for statistics such as `mean()`, its readings in
/// `workspace`. `schema` holds the calculations: the source's own, or ones
/// loaded from schema files. Each column can use the ones before it. A blank
/// or absent input, a statistic with no readings, or a result that is not a
/// finite number (such as a division by zero), leaves the value empty.
pub fn evaluate(
    workspace: &Path,
    source: &Source,
    schema: &Schema,
    kinds: &BTreeMap<String, FieldKind>,
) -> Result<Vec<Calculated>> {
    let readings = per_reading(schema);
    let mut results: Vec<Calculated> = Vec::new();
    // Statistics read metadata from the source, including values calculated
    // earlier in this evaluation.
    let mut current = source.clone();
    for (position, column) in schema.calculated_columns.iter().enumerate() {
        if readings[position] {
            continue;
        }
        let earlier = |name: &str| results.iter().find(|result| result.column == name);
        let calculation = RowCalculation::parse(&column.expression, |name| {
            if earlier(name).is_some() {
                return Ok(FieldKind::Number);
            }
            if let Some(field) = schema.fields.iter().find(|field| field.name == name) {
                if !source.tags.contains_key(name) {
                    return Ok(field.kind.field_kind());
                }
            }
            // A column not in the dataset (yet) reads as blank, and is
            // reported among the missing inputs.
            Ok(kinds.get(name).copied().unwrap_or(FieldKind::Number))
        })
        .and_then(|calculation| {
            ensure!(
                matches!(calculation.kind()?, FieldKind::Number | FieldKind::Record),
                "A calculated column must give numbers"
            );
            Ok(calculation)
        })
        .with_context(|| format!("Calculated column {:?}", column.name))?;
        let outer = calculation.outer_inputs();
        let mut missing = Vec::new();
        let values: Vec<_> = calculation
            .inputs()
            .iter()
            .map(|name| {
                let text = earlier(name)
                    .map(|result| result.value.as_str())
                    .or_else(|| source.tags.get(name).map(String::as_str))
                    .unwrap_or("")
                    .trim();
                let value = match kinds.get(name) {
                    _ if text.is_empty() => Value::Missing,
                    Some(FieldKind::Text) if earlier(name).is_none() => Value::Text(text.into()),
                    Some(FieldKind::Timestamp) if earlier(name).is_none() => {
                        metadata_time(source, text)
                    }
                    _ => crate::model::parse_metadata_number(text)
                        .map_or(Value::Missing, Value::Number),
                };
                if value == Value::Missing && outer.contains(&name.as_str()) {
                    missing.push(name.clone());
                }
                value
            })
            .collect();
        let summaries = if calculation.has_summaries() {
            let summaries =
                crate::query::source_summaries(workspace, &current, schema, position, &calculation)
                    .with_context(|| format!("Calculated column {:?}", column.name))?;
            if summaries.contains(&Value::Missing) {
                // A statistic of nothing: report what it reads.
                missing.extend(
                    calculation
                        .inputs()
                        .iter()
                        .filter(|name| !outer.contains(&name.as_str()))
                        .cloned(),
                );
            }
            summaries
        } else {
            Vec::new()
        };
        let value = match calculation.eval_with(&values, &summaries) {
            Value::Number(number) if number.is_finite() => tidy(number),
            Value::Record(number) => number.to_string(),
            _ => String::new(),
        };
        current.tags.insert(column.name.clone(), value.clone());
        results.push(Calculated {
            column: column.name.clone(),
            value,
            missing,
        });
    }
    Ok(results)
}

/// A number as text, rounded to 12 significant digits so floating-point
/// noise does not show: 721.07 / 1000 gives 0.7210700000000001, and
/// 12.050 - 12.000 gives 0.0500000000000007. Very large and very small
/// numbers use exponent notation.
fn tidy(number: f64) -> String {
    let rounded: f64 = format!("{number:.11e}").parse().unwrap_or(number);
    if rounded == 0.0 || (1e-6..1e15).contains(&rounded.abs()) {
        rounded.to_string()
    } else {
        format!("{rounded:e}")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn calculated_numbers_drop_floating_point_noise() {
        assert_eq!(super::tidy(721.07 / 1000.0), "0.72107");
        assert_eq!(super::tidy(720.91 / 1000.0), "0.72091");
        assert_eq!(super::tidy(0.05 / 0.7211 * 1000.0), "69.3385106088");
        assert_eq!(super::tidy((12.05 - 12.0) / 0.72 * 1000.0), "69.4444444444");
        assert_eq!(super::tidy(1440.0), "1440");
        assert_eq!(super::tidy(-2.5e-7), "-2.5e-7");
        assert_eq!(super::tidy(0.000123), "0.000123");
        assert_eq!(super::tidy(1.0e300), "1e300");
        assert_eq!(super::tidy(0.0), "0");
    }
}

fn declaration(column: &CalculatedColumn) -> MetadataType {
    MetadataType {
        kind: Kind::Number,
        unit: (!column.unit.is_empty()).then(|| column.unit.clone()),
    }
}

/// Give a newly scanned source its calculated columns, from the metadata it
/// has so far and its readings in `workspace`.
pub(crate) fn add_to_source(workspace: &Path, source: &mut Source) -> Result<()> {
    // Per-reading columns are computed as the data is read.
    let columns = per_source(&source.schema);
    if columns.is_empty() {
        return Ok(());
    }
    for column in &columns {
        source.tags.entry(column.name.clone()).or_default();
        source
            .tag_types
            .insert(column.name.clone(), declaration(column));
        if !column.unit.is_empty() {
            source
                .tag_info
                .insert(column.name.clone(), column.unit.clone());
        }
    }
    let kinds = input_kinds([&*source]);
    let schema = source.schema.clone();
    for result in evaluate(workspace, source, &schema, &kinds)? {
        source.tags.insert(result.column, result.value);
    }
    Ok(())
}

/// The calculations for one schema, as they will be stored with its sources.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Definitions {
    pub schema: String,
    pub version: u32,
    pub columns: Vec<CalculatedColumn>,
}

/// What evaluating calculated columns would change.
#[derive(Debug, Default)]
pub struct Evaluation {
    /// Calculations to store with each schema's sources.
    pub definitions: Vec<Definitions>,
    /// Values that differ from the current ones, as (source key, column, value).
    pub assignments: Vec<(String, String, String)>,
    /// Calculated columns not yet in the dataset, with their units.
    pub new_columns: Vec<(String, String)>,
    /// Calculated column names, in order.
    pub columns: Vec<String>,
    pub sources: usize,
    pub values: usize,
    pub blank: usize,
    /// For each input, how many sources had it blank or absent.
    pub missing: BTreeMap<String, usize>,
    /// Whether some calculations came from `schemas` rather than the dataset.
    pub from_schemas: bool,
    /// Calculated columns that give a value per reading, computed as the
    /// data is read rather than here.
    pub reading_columns: Vec<String>,
}

impl Evaluation {
    pub fn changes(&self) -> bool {
        !self.assignments.is_empty() || !self.new_columns.is_empty()
    }

    /// A status line describing the outcome.
    pub fn summary(&self) -> String {
        let readings = (!self.reading_columns.is_empty()).then(|| {
            format!(
                " {} {} computed per reading as the data is read.",
                self.reading_columns.join(", "),
                if self.reading_columns.len() == 1 {
                    "is"
                } else {
                    "are"
                }
            )
        });
        if self.columns.is_empty() {
            return match readings {
                Some(readings) => format!(
                    "No per-source calculated columns to evaluate.{readings}{}",
                    if self.changes() {
                        " Save dataset to keep the calculations."
                    } else {
                        ""
                    }
                ),
                None => "No calculated columns are defined. Add [[calculated_columns]] to a \
                         schema, then scan or evaluate again."
                    .into(),
            };
        }
        let mut summary = format!(
            "Evaluated {} for {} sources: {} values, {} blank.",
            self.columns.join(", "),
            self.sources,
            self.values,
            self.blank
        );
        if !self.missing.is_empty() {
            let missing: Vec<_> = self
                .missing
                .iter()
                .map(|(name, count)| format!("{name} in {count}"))
                .collect();
            summary.push_str(&format!(" Missing inputs: {}.", missing.join(", ")));
        }
        summary.push_str(if self.changes() {
            " Save dataset to keep the changes."
        } else {
            " No values changed."
        });
        if let Some(readings) = readings {
            summary.push_str(&readings);
        }
        summary
    }
}

/// Evaluate every source's calculated columns from its current metadata.
/// Calculations in `schemas` replace or add to the ones saved with sources
/// of the same schema ID and version, so a calculation added to a schema
/// file after scanning applies without a rescan.
pub fn plan(workspace: &Path, revision: &Revision, schemas: Option<&Config>) -> Result<Evaluation> {
    let mut definitions: BTreeMap<(String, u32), Vec<CalculatedColumn>> = BTreeMap::new();
    let mut evaluation = Evaluation::default();
    for source in &revision.sources {
        let key = (source.schema.id.clone(), source.schema.version);
        if definitions.contains_key(&key) {
            continue;
        }
        let mut columns = source.schema.calculated_columns.clone();
        if let Some(schema) = schemas
            .into_iter()
            .flat_map(|config| &config.schemas)
            .find(|schema| schema.id == source.schema.id && schema.version == source.schema.version)
        {
            for column in &schema.calculated_columns {
                evaluation.from_schemas = true;
                match columns.iter_mut().find(|stored| stored.name == column.name) {
                    Some(stored) => *stored = column.clone(),
                    None => columns.push(column.clone()),
                }
            }
        }
        definitions.insert(key, columns);
    }
    // Only per-source columns are evaluated and stored as metadata.
    let mut evaluated = BTreeMap::new();
    let mut merged = BTreeMap::new();
    let mut readings = BTreeSet::new();
    for source in &revision.sources {
        let key = (source.schema.id.clone(), source.schema.version);
        if evaluated.contains_key(&key) {
            continue;
        }
        let schema = Schema {
            calculated_columns: definitions[&key].clone(),
            ..source.schema.clone()
        };
        check_schema(&schema)?;
        for column in per_reading_columns(&schema) {
            if readings.insert(column.name.clone()) {
                evaluation.reading_columns.push(column.name);
            }
        }
        evaluated.insert(key.clone(), per_source(&schema));
        merged.insert(key, schema);
    }
    let kinds = input_kinds(&revision.sources);
    let existing: BTreeSet<_> = revision
        .sources
        .iter()
        .flat_map(|source| source.tags.keys().map(String::as_str))
        .collect();
    let mut names = BTreeSet::new();
    for ((schema, version), columns) in &definitions {
        for column in &evaluated[&(schema.clone(), *version)] {
            if names.insert(column.name.clone()) {
                evaluation.columns.push(column.name.clone());
                if !existing.contains(column.name.as_str()) {
                    evaluation
                        .new_columns
                        .push((column.name.clone(), column.unit.clone()));
                }
            }
        }
        evaluation.definitions.push(Definitions {
            schema: schema.clone(),
            version: *version,
            columns: columns.clone(),
        });
    }
    // Sources are evaluated on all cores: statistics read their readings.
    let cancellation = crate::records::active_read_cancellation();
    let mut results: Vec<Result<Vec<Calculated>>> = {
        use rayon::prelude::*;
        revision
            .sources
            .par_iter()
            .map(|source| {
                let key = (source.schema.id.clone(), source.schema.version);
                if evaluated[&key].is_empty() {
                    return Ok(Vec::new());
                }
                let work = || {
                    evaluate(workspace, source, &merged[&key], &kinds)
                        .with_context(|| format!("Schema {}", source.schema.id))
                };
                match &cancellation {
                    Some(token) => token.run(work),
                    None => work(),
                }
            })
            .collect()
    };
    for (index, source) in revision.sources.iter().enumerate() {
        let columns = &evaluated[&(source.schema.id.clone(), source.schema.version)];
        if columns.is_empty() {
            continue;
        }
        // A calculation new to these sources must not overwrite values that
        // were entered in a column of the same name.
        if let Some(column) = columns.iter().find(|column| {
            !source
                .schema
                .calculated_columns
                .iter()
                .any(|stored| stored.name == column.name)
                && !source.tags.get(&column.name).is_none_or(String::is_empty)
        }) {
            bail!(
                "Column {:?} already holds entered values. Rename it, or give the \
                 calculated column another name",
                column.name
            );
        }
        evaluation.sources += 1;
        for result in std::mem::replace(&mut results[index], Ok(Vec::new()))? {
            if result.value.is_empty() {
                evaluation.blank += 1;
            } else {
                evaluation.values += 1;
            }
            for name in &result.missing {
                *evaluation.missing.entry(name.clone()).or_default() += 1;
            }
            if source.tags.get(&result.column) != Some(&result.value) {
                evaluation
                    .assignments
                    .push((source.key.clone(), result.column, result.value));
            }
        }
    }
    Ok(evaluation)
}
