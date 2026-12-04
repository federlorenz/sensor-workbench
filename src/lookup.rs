//! Tables joined into a view by a key column, such as a table of
//! households with their stove type, or of devices with their calibration.
//! A table is read from a CSV file, each column's type is worked out from
//! its values, and the whole table is kept in the view's step, so the view
//! keeps working without the file.
use crate::table_view::{ColumnKind, JoinColumn, JoinTable};
use anyhow::{bail, ensure, Context, Result};
use std::collections::BTreeSet;
use std::path::Path;

/// The most rows a joined table may have, and the largest file: the table
/// is kept in the view, in the dataset file and in exported steps.
pub const MAX_ROWS: usize = 100_000;
pub const MAX_BYTES: u64 = 10 * 1024 * 1024;

/// A CSV file read for joining, before its key and columns are chosen.
#[derive(Clone, Debug)]
pub struct LookupFile {
    /// The file's name, without its folder.
    pub name: String,
    pub headers: Vec<String>,
    rows: Vec<Vec<String>>,
}

impl LookupFile {
    pub fn read(path: &Path) -> Result<Self> {
        let size = std::fs::metadata(path)
            .with_context(|| format!("Open {}", path.display()))?
            .len();
        ensure!(
            size <= MAX_BYTES,
            "The file is {} MB; a joined table can be up to {} MB",
            size / (1024 * 1024),
            MAX_BYTES / (1024 * 1024)
        );
        let mut reader = csv::ReaderBuilder::new()
            .flexible(true)
            .from_path(path)
            .with_context(|| format!("Open {}", path.display()))?;
        let headers: Vec<String> = reader
            .headers()
            .context("Read the header row")?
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
        ensure!(!headers.is_empty(), "The file has no columns");
        if let Some(blank) = headers.iter().position(String::is_empty) {
            bail!("Column {} of the header has no name", blank + 1);
        }
        let mut seen = BTreeSet::new();
        for name in &headers {
            ensure!(seen.insert(name), "The header repeats the column {name:?}");
        }
        let mut rows = Vec::new();
        for (index, record) in reader.records().enumerate() {
            let record = record.with_context(|| format!("Read row {}", index + 2))?;
            ensure!(
                rows.len() < MAX_ROWS,
                "The file has more than {MAX_ROWS} rows, the most a joined table can have"
            );
            let mut row: Vec<String> = record.iter().map(|cell| cell.trim().to_owned()).collect();
            if row.iter().all(String::is_empty) {
                continue;
            }
            row.resize(headers.len(), String::new());
            rows.push(row);
        }
        Ok(Self {
            name: path.file_name().map_or_else(
                || path.display().to_string(),
                |name| name.to_string_lossy().into(),
            ),
            headers,
            rows,
        })
    }

    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// The values of column `name`, row by row.
    pub fn column(&self, name: &str) -> Option<impl Iterator<Item = &str>> {
        let index = self.headers.iter().position(|header| header == name)?;
        Some(self.rows.iter().map(move |row| row[index].as_str()))
    }

    /// The table to keep in a join step: rows matched by `key`, bringing in
    /// `columns`, each with the type its values have.
    pub fn table(&self, key: &str, columns: &[String]) -> Result<JoinTable> {
        ensure!(
            !columns.is_empty(),
            "Choose at least one column to bring in"
        );
        self.build(key, columns)
    }

    /// The table's keys alone, to see how they match a view.
    pub fn keys(&self, key: &str) -> Result<JoinTable> {
        self.build(key, &[])
    }

    fn build(&self, key: &str, columns: &[String]) -> Result<JoinTable> {
        let key_index = self
            .headers
            .iter()
            .position(|header| header == key)
            .with_context(|| format!("The file has no column {key:?}"))?;
        let indices = columns
            .iter()
            .map(|name| {
                ensure!(
                    name != key,
                    "The key column {key:?} is matched, not brought in"
                );
                self.headers
                    .iter()
                    .position(|header| header == name)
                    .with_context(|| format!("The file has no column {name:?}"))
            })
            .collect::<Result<Vec<_>>>()?;
        let mut keys = BTreeSet::new();
        for (row, values) in self.rows.iter().enumerate() {
            let value = &values[key_index];
            ensure!(!value.is_empty(), "Row {} has no {key}", row + 2);
            ensure!(
                keys.insert(value.as_str()),
                "{value:?} appears more than once in {key}; each key can have only one row"
            );
        }
        Ok(JoinTable {
            file: self.name.clone(),
            key: key.to_owned(),
            columns: columns
                .iter()
                .zip(&indices)
                .map(|(name, &index)| JoinColumn {
                    name: name.clone(),
                    kind: column_kind(self.rows.iter().map(|row| row[index].as_str())),
                })
                .collect(),
            rows: self
                .rows
                .iter()
                .map(|row| {
                    std::iter::once(row[key_index].clone())
                        .chain(indices.iter().map(|&index| row[index].clone()))
                        .collect()
                })
                .collect(),
        })
    }
}

/// The type of a column's values: numbers if every value that is set is a
/// number, datetimes if every one is a datetime, else text.
fn column_kind<'a>(values: impl Iterator<Item = &'a str> + Clone) -> ColumnKind {
    let set = values.filter(|value| !value.is_empty());
    if set.clone().next().is_none() {
        return ColumnKind::Text;
    }
    if set.clone().all(|value| parse_number(value).is_some()) {
        ColumnKind::Number
    } else if set
        .clone()
        .all(|value| crate::model::parse_metadata_time(value).is_ok())
    {
        ColumnKind::Datetime
    } else {
        ColumnKind::Text
    }
}

fn parse_number(value: &str) -> Option<f64> {
    value
        .parse::<f64>()
        .ok()
        .filter(|number| number.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> (tempfile::TempDir, LookupFile) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("households.csv");
        std::fs::write(&path, text).unwrap();
        let file = LookupFile::read(&path).unwrap();
        (dir, file)
    }

    #[test]
    fn columns_get_the_type_of_their_values() {
        let (_dir, file) = read(
            "\u{feff}household, stove ,members,visited,notes\n\
             H1,LPG,4,2026-01-05,\n\
             H2,wood,5.5,2026-01-06 12:00,dog\n\
             ,,,,\n\
             H3,charcoal,,2026-01-07,3\n",
        );
        assert_eq!(
            file.headers,
            ["household", "stove", "members", "visited", "notes"]
        );
        assert_eq!(file.row_count(), 3);
        let table = file
            .table(
                "household",
                &[
                    "stove".into(),
                    "members".into(),
                    "visited".into(),
                    "notes".into(),
                ],
            )
            .unwrap();
        let kinds: Vec<_> = table.columns.iter().map(|column| column.kind).collect();
        assert_eq!(
            kinds,
            [
                ColumnKind::Text,
                ColumnKind::Number,
                ColumnKind::Datetime,
                ColumnKind::Text
            ]
        );
        assert_eq!(table.file, "households.csv");
        assert_eq!(table.rows[2], ["H3", "charcoal", "", "2026-01-07", "3"]);
    }

    #[test]
    fn keys_must_be_set_and_unique() {
        let (_dir, file) = read("household,stove\nH1,LPG\nH1,wood\n");
        let error = file.table("household", &["stove".into()]).unwrap_err();
        assert!(error.to_string().contains("more than once"), "{error}");
        let (_dir, file) = read("household,stove\n,LPG\n");
        let error = file.table("household", &["stove".into()]).unwrap_err();
        assert!(error.to_string().contains("has no household"), "{error}");
        let (_dir, file) = read("household,stove\nH1,LPG\n");
        assert!(file.table("household", &["household".into()]).is_err());
        assert!(file.table("household", &[]).is_err());
        assert!(file.table("site", &["stove".into()]).is_err());
    }

    #[test]
    fn headers_must_name_each_column_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.csv");
        std::fs::write(&path, "a,a\n1,2\n").unwrap();
        assert!(LookupFile::read(&path).is_err());
        std::fs::write(&path, "a,,c\n1,2,3\n").unwrap();
        assert!(LookupFile::read(&path).is_err());
    }
}
