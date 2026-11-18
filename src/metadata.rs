//! Export and import of source metadata columns as CSV.

use crate::model::*;
use anyhow::{ensure, Context, Result};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

/// Editable metadata columns: every tag on any source except the generated ones.
pub fn column_names(revision: &Revision) -> Vec<String> {
    revision
        .ordered_tags()
        .into_iter()
        .filter(|name| {
            !["start", "end"]
                .iter()
                .any(|reserved| reserved.eq_ignore_ascii_case(name))
        })
        .collect()
}

/// Write one row per source: identifier, start, end (UTC), then every metadata column.
pub fn export(revision: &Revision, path: &Path) -> Result<usize> {
    let columns = column_names(revision);
    atomic_write_with(path, |file| {
        let mut csv = csv::Writer::from_writer(file);
        csv.write_record(
            [IDENTIFIER, "start", "end"]
                .into_iter()
                .chain(columns.iter().map(String::as_str)),
        )?;
        for source in &revision.sources {
            let identifier = source
                .tags
                .get(IDENTIFIER)
                .context("A source has no identifier")?;
            let (start, end) = source
                .bounds()
                .map_or((String::new(), String::new()), |(start, end)| {
                    (time_label(start), time_label(end))
                });
            let mut row = vec![identifier.clone(), start, end];
            row.extend(
                columns
                    .iter()
                    .map(|name| source.tags.get(name).cloned().unwrap_or_default()),
            );
            csv.write_record(&row)?;
        }
        csv.flush()?;
        Ok(())
    })?;
    Ok(revision.sources.len())
}

/// The changes an imported CSV would make.
#[derive(Debug, Default)]
pub struct ImportPlan {
    /// (source key, column, new value) for each value that differs from the dataset.
    pub assignments: Vec<(String, String, String)>,
    /// Number of distinct sources with at least one changed value.
    pub sources: usize,
    /// CSV rows whose identifier matches no source.
    pub unmatched_rows: usize,
    /// CSV columns that are not yet metadata columns of the dataset and will be created.
    pub new_columns: Vec<String>,
    /// CSV columns that cannot be metadata columns (blank or reserved names). `start` and
    /// `end` are read-only and skipped without being reported.
    pub ignored_columns: Vec<String>,
}

/// Read a CSV and compare it with the dataset, matching rows to sources by `identifier`.
pub fn plan_import(revision: &Revision, path: &Path) -> Result<ImportPlan> {
    let mut reader = csv::Reader::from_path(path)
        .with_context(|| format!("Open metadata CSV {}", path.display()))?;
    let headers: Vec<String> = reader
        .headers()
        .context("Read the CSV header")?
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let name = if index == 0 {
                name.trim_start_matches('\u{feff}')
            } else {
                name
            };
            name.trim().to_owned()
        })
        .collect();
    let id_column = headers
        .iter()
        .position(|name| name.eq_ignore_ascii_case(IDENTIFIER))
        .context("The CSV needs an \"identifier\" column")?;
    ensure!(
        headers.iter().collect::<BTreeSet<_>>().len() == headers.len(),
        "The CSV header repeats a column name"
    );
    let editable: BTreeSet<_> = column_names(revision).into_iter().collect();
    let mut targets = Vec::new();
    let mut new_columns = Vec::new();
    let mut ignored_columns = Vec::new();
    for (index, name) in headers.iter().enumerate() {
        if index == id_column
            || ["start", "end"]
                .iter()
                .any(|r| r.eq_ignore_ascii_case(name))
        {
            continue;
        }
        if editable.contains(name) {
            targets.push((index, name.as_str()));
        } else if name.is_empty() || is_reserved_metadata_name(name) {
            ignored_columns.push(if name.is_empty() {
                "(unnamed)".into()
            } else {
                name.clone()
            });
        } else {
            targets.push((index, name.as_str()));
            new_columns.push(name.clone());
        }
    }
    let sources: BTreeMap<&str, &Source> = revision
        .sources
        .iter()
        .filter_map(|source| source.tags.get(IDENTIFIER).map(|id| (id.as_str(), source)))
        .collect();
    let mut seen = BTreeSet::new();
    let mut plan = ImportPlan {
        new_columns,
        ignored_columns,
        ..ImportPlan::default()
    };
    let mut changed = BTreeSet::new();
    for (row, record) in reader.records().enumerate() {
        let record = record.with_context(|| format!("Read CSV row {}", row + 2))?;
        let identifier = record.get(id_column).unwrap_or("").trim();
        ensure!(
            !identifier.is_empty(),
            "CSV row {} has no identifier",
            row + 2
        );
        ensure!(
            seen.insert(identifier.to_owned()),
            "Identifier {identifier} appears more than once in the CSV"
        );
        let Some(source) = sources.get(identifier) else {
            plan.unmatched_rows += 1;
            continue;
        };
        for (index, name) in &targets {
            let value = record.get(*index).unwrap_or("");
            let current = source.tags.get(*name).map_or("", String::as_str);
            if value != current {
                plan.assignments
                    .push((source.key.clone(), (*name).to_owned(), value.to_owned()));
                changed.insert(source.key.as_str());
            }
        }
    }
    plan.sources = changed.len();
    Ok(plan)
}
