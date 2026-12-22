//! A Central entity list, such as households or samplers that several forms
//! share, as a dataset: one table with a row for each entity.
//!
//! Central keeps every property as text. The forms that fill the list say
//! what kind of answer each takes, so numbers and dates are read as such
//! where the forms ask for them and every value is one; anything else, IDs
//! among them, stays text. Locations become latitude, longitude, altitude
//! and accuracy columns.
use crate::{
    export::{unreserved, Options, Prepared, PreparedColumn, PreparedTable, GEO_PARTS},
    form::{FieldKind, Form},
};
use anyhow::{ensure, Context, Result};
use sensor_workbench::ingest::table_import::ColumnType;
use std::collections::{BTreeMap, BTreeSet};

/// The property Central shows entities on a map by.
const GEOMETRY: &str = "geometry";

/// An entity list, as downloaded.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EntityList {
    pub name: String,
    /// What the forms that fill the list ask for each property, where they
    /// agree.
    pub kinds: BTreeMap<String, FieldKind>,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

impl EntityList {
    /// The list `name` from Central's CSV of it.
    pub fn from_csv(name: &str, csv: &[u8]) -> Result<Self> {
        let csv = csv.strip_prefix("\u{feff}".as_bytes()).unwrap_or(csv);
        let mut reader = csv::ReaderBuilder::new().flexible(true).from_reader(csv);
        let text = |record: &csv::StringRecord| record.iter().map(str::to_owned).collect();
        let headers: Vec<String> = text(reader.headers().context("Reading the entity list")?);
        ensure!(
            headers.iter().any(|header| header == "__id"),
            "This is not an entity list: it has no __id column"
        );
        let rows = reader
            .records()
            .map(|record| Ok(text(&record?)))
            .collect::<Result<_>>()
            .context("Reading the entity list")?;
        Ok(Self {
            name: name.to_owned(),
            kinds: BTreeMap::new(),
            headers,
            rows,
        })
    }

    /// Take each property's kind from the forms that save to the list. One
    /// they don't agree on has none.
    pub fn take_kinds(&mut self, forms: &[Form]) {
        let mut kinds: BTreeMap<String, Option<FieldKind>> = BTreeMap::new();
        for field in forms.iter().flat_map(|form| &form.fields) {
            let Some(property) = &field.saves_to else {
                continue;
            };
            kinds
                .entry(property.clone())
                .and_modify(|kind| {
                    if *kind != Some(field.kind) {
                        *kind = None;
                    }
                })
                .or_insert(Some(field.kind));
        }
        self.kinds = kinds
            .into_iter()
            .filter_map(|(property, kind)| Some((property, kind?)))
            .collect();
    }

    /// The list as a table to import.
    pub fn prepare(&self, options: &Options) -> Result<Prepared> {
        ensure!(
            !self.rows.is_empty(),
            "The list {} has no entities yet",
            self.name
        );
        let created = self
            .headers
            .iter()
            .position(|header| header == "__createdAt")
            .context("The entity list doesn't say when entities were created")?;
        let mut names = BTreeSet::new();
        let mut unique = |base: String| {
            let mut name = base.clone();
            let mut suffix = 2;
            while !names.insert(name.to_lowercase()) {
                name = format!("{base}_{suffix}");
                suffix += 1;
            }
            name
        };
        // Properties take their names first; the server's columns give way.
        let is_server = |header: &str| header.starts_with("__");
        let mut named: BTreeMap<usize, Vec<String>> = BTreeMap::new();
        let mut plans: Vec<bool> = vec![false; self.headers.len()];
        for (index, header) in self.headers.iter().enumerate() {
            if is_server(header) {
                continue;
            }
            let name = header.replace(['-', '/', '.'], "_");
            plans[index] = self.is_location(index, header);
            let columns = if plans[index] {
                GEO_PARTS
                    .iter()
                    .map(|part| unique(format!("{name}_{}", part.to_lowercase())))
                    .collect()
            } else {
                vec![unique(unreserved(&name))]
            };
            named.insert(index, columns);
        }
        for (index, header) in self.headers.iter().enumerate() {
            if !is_server(header) {
                continue;
            }
            let name = match header.as_str() {
                "__id" => "entity_id".to_owned(),
                "__createdAt" => "created_at".to_owned(),
                "__creatorId" => "creator_id".to_owned(),
                "__creatorName" => "creator_name".to_owned(),
                "__updatedAt" => "updated_at".to_owned(),
                other => other.trim_start_matches('_').to_owned(),
            };
            let taken = named
                .values()
                .flatten()
                .any(|known| known.eq_ignore_ascii_case(&name));
            let name = if taken {
                format!("entity_{name}")
            } else {
                name
            };
            named.insert(index, vec![unique(unreserved(&name))]);
        }
        let mut columns = Vec::new();
        for (index, header) in self.headers.iter().enumerate() {
            let kind = match header.as_str() {
                _ if plans[index] => ColumnType::Number,
                "__createdAt" | "__updatedAt" => ColumnType::Datetime,
                "__updates" | "__version" => ColumnType::Number,
                _ if is_server(header) => ColumnType::Text,
                _ => self.column_type(index, header),
            };
            for name in &named[&index] {
                columns.push(PreparedColumn {
                    name: name.clone(),
                    kind,
                    time: index == created,
                    label: None,
                    question: None,
                    from_parent: false,
                    // The server's columns come last, but for the ID.
                    place: (!is_server(header) || header == "__id").then_some(index),
                    media: None,
                });
            }
        }
        let rows = self
            .rows
            .iter()
            .map(|row| {
                let mut values = Vec::with_capacity(columns.len());
                for (index, location) in plans.iter().enumerate() {
                    let cell = row.get(index).map_or("", String::as_str);
                    if *location {
                        let parts: Vec<&str> = cell.split_whitespace().collect();
                        for part in 0..GEO_PARTS.len() {
                            values.push(parts.get(part).copied().unwrap_or_default().to_owned());
                        }
                    } else {
                        values.push(cell.to_owned());
                    }
                }
                values
            })
            .collect();
        Ok(Prepared {
            form: Form {
                id: self.name.clone(),
                title: self.name.clone(),
                ..Form::default()
            },
            options: options.clone(),
            tables: vec![PreparedTable {
                name: self.name.clone(),
                title: self.name.clone(),
                columns,
                rows,
                orphans: 0,
            }],
            notes: Vec::new(),
            unknown: Vec::new(),
            not_decrypted: 0,
            entities: true,
        })
    }

    /// A column's values that aren't blank.
    fn values(&self, index: usize) -> impl Iterator<Item = &str> {
        self.rows
            .iter()
            .filter_map(move |row| row.get(index))
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
    }

    /// Whether a property holds points: the forms ask it for one, or it is
    /// the list's geometry, and every value is one.
    fn is_location(&self, index: usize, header: &str) -> bool {
        (header == GEOMETRY || self.kinds.get(header) == Some(&FieldKind::Geopoint))
            && self.values(index).next().is_some()
            && self.values(index).all(is_point)
    }

    fn column_type(&self, index: usize, header: &str) -> ColumnType {
        let (kind, reads): (_, fn(&str) -> bool) = match self.kinds.get(header) {
            Some(FieldKind::Integer | FieldKind::Decimal) => (ColumnType::Number, is_number),
            Some(FieldKind::Date | FieldKind::DateTime) => (ColumnType::Datetime, is_time),
            _ => return ColumnType::Text,
        };
        // Someone may have written anything on the server: a value that
        // isn't one would be lost.
        if self.values(index).all(reads) {
            kind
        } else {
            ColumnType::Text
        }
    }
}

fn is_number(value: &str) -> bool {
    value.parse::<f64>().is_ok_and(f64::is_finite)
}

fn is_time(value: &str) -> bool {
    chrono::DateTime::parse_from_rfc3339(value).is_ok()
        || chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").is_ok()
}

fn is_point(value: &str) -> bool {
    let parts: Vec<&str> = value.split_whitespace().collect();
    (2..=4).contains(&parts.len()) && parts.iter().all(|part| is_number(part))
}
