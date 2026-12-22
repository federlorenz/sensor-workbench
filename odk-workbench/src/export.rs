//! An ODK Central export (the CSV ZIP of a form's submissions) as a Sensor
//! Workbench dataset.
//!
//! The export has one file for the submissions and one for each repeat
//! group, linked by `KEY` and `PARENT_KEY`. Each becomes a source of the
//! dataset, named `submissions` or after its repeat, with sensor type
//! `odk`, so columns are `odk_` and the field's name and the same field
//! has the same column in every table. The form gives each column's type,
//! so IDs and barcodes stay text whatever they look like. Notes, which hold
//! no answers, are left out; choices show their labels; geopoints become
//! latitude, longitude, altitude and accuracy columns; and each repeat row
//! carries its parent's columns, its submission's time among them, so it can
//! be plotted and grouped like a submission.
use crate::form::{label_in, FieldKind, Form, FormField, MediaKind};
use anyhow::{bail, ensure, Context, Result};
use sensor_workbench::{
    dataset::{Condition, Value},
    ingest::{
        table_import::{self, ColumnType, ImportFile, Role},
        ScanCancellation,
    },
    model::{Revision, IDENTIFIER},
    plot_view::{
        BarStatistic, PlotAxes, PlotComponents, PlotEdit, PlotGeneral, PlotLegend, PlotType,
    },
    table_view::{
        Aggregation, ColumnCast, ColumnEdit, ColumnKind, OwnedFilter, Sort, Statistic, TableEdit,
        TableHistory, TableLayout, TimeBasis, TimeBin, TimeUnit, WINDOW_START,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    path::Path,
};

/// The sensor type of every table, and so the start of its columns' names.
pub const SENSOR_TYPE: &str = "odk";
/// The identifier of the submissions' table.
pub const SUBMISSIONS: &str = "submissions";
/// The `Status` Central gives encrypted submissions it didn't decrypt.
const NOT_DECRYPTED: &str = "not decrypted";
/// The fieldwork views' column of ones, summed to count submissions,
/// unless a question has that name.
const FIELDWORK_COUNT: &str = "submissions";
/// Built-in dataset columns views leave out unless chosen: each table is a
/// source, so a source's times and the sensor type say nothing.
const HIDDEN: [&str; 5] = ["elapsed", "start", "end", "length", "sensor"];

/// One file of an export: its header and rows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExportTable {
    /// The repeat it holds, by name; empty for the submissions.
    pub repeat: String,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

/// An export's files.
#[derive(Clone, Debug, PartialEq)]
pub struct Export {
    /// The form ID the files are named after.
    pub form_id: String,
    /// The submissions first, then each repeat's file.
    pub tables: Vec<ExportTable>,
}

impl Export {
    /// Read an export ZIP, as Central's **Download** gives it.
    pub fn read_zip(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path).with_context(|| format!("Reading {}", path.display()))?;
        Self::from_zip(&bytes).with_context(|| format!("Reading {}", path.display()))
    }

    /// Read an export ZIP's bytes.
    pub fn from_zip(bytes: &[u8]) -> Result<Self> {
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
            .context("The export is not a ZIP file")?;
        let mut files = Vec::new();
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index)?;
            let name = entry.name()?.into_owned();
            if !entry.is_file() || !name.to_lowercase().ends_with(".csv") {
                continue;
            }
            // Media files sit in a folder of their own; tables at the top.
            if name.contains('/') && !name.starts_with("./") {
                continue;
            }
            let mut text = String::new();
            entry
                .read_to_string(&mut text)
                .with_context(|| format!("Reading {name} in the export"))?;
            files.push((name, text));
        }
        Self::from_files(files)
    }

    /// The export from its files' names and contents.
    pub fn from_files(files: Vec<(String, String)>) -> Result<Self> {
        let mut stems: Vec<(String, String)> = files
            .into_iter()
            .map(|(name, text)| {
                let name = name.trim_start_matches("./");
                let stem = name
                    .strip_suffix(".csv")
                    .or_else(|| name.strip_suffix(".CSV"));
                (stem.unwrap_or(name).to_owned(), text)
            })
            .collect();
        ensure!(!stems.is_empty(), "The export has no CSV files");
        // The submissions' file is named after the form, and each repeat's
        // after the form and the repeat.
        stems.sort_by_key(|(stem, _)| stem.len());
        let form_id = stems[0].0.clone();
        let mut tables = Vec::new();
        for (stem, text) in stems {
            let repeat = if stem == form_id {
                String::new()
            } else if let Some(repeat) = stem.strip_prefix(&format!("{form_id}-")) {
                repeat.to_owned()
            } else {
                bail!("{stem}.csv is not a file of the export of {form_id}");
            };
            let mut reader = csv::ReaderBuilder::new()
                .flexible(true)
                .from_reader(text.trim_start_matches('\u{feff}').as_bytes());
            let headers = reader
                .headers()
                .with_context(|| format!("Reading {stem}.csv"))?
                .iter()
                .map(str::to_owned)
                .collect();
            let mut rows = Vec::new();
            for record in reader.records() {
                let record = record.with_context(|| format!("Reading {stem}.csv"))?;
                rows.push(record.iter().map(str::to_owned).collect());
            }
            tables.push(ExportTable {
                repeat,
                headers,
                rows,
            });
        }
        Ok(Self { form_id, tables })
    }

    fn table(&self, repeat: &str) -> Option<&ExportTable> {
        self.tables.iter().find(|table| table.repeat == repeat)
    }
}

/// How to turn an export into a dataset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Options {
    /// The submissions' column that gives each row its time: `SubmissionDate`,
    /// or a date or datetime question such as `start`.
    pub time: String,
    /// Whether choices show their labels, rather than the values recorded.
    pub labels: bool,
    /// The labels' language; `None` for the form's default.
    pub language: Option<String>,
    /// The zone of times written without an offset (dates), and of the
    /// tables; `None` for UTC.
    pub time_zone: Option<chrono_tz::Tz>,
    /// Whether answers to questions since taken out of the form are
    /// included, and choices since taken out show their labels. Datasets
    /// made before there was a choice have neither.
    #[serde(default)]
    pub removed_questions: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            time: "SubmissionDate".into(),
            labels: true,
            language: None,
            time_zone: None,
            removed_questions: true,
        }
    }
}

/// A column the submissions' table can take its time from.
#[derive(Clone, Debug, PartialEq)]
pub struct TimeColumn {
    /// Its header in the export, as [`Options::time`] takes it.
    pub header: String,
    /// What it is, for a list to choose from.
    pub label: String,
}

/// The submissions' columns that can give rows their time: the submission
/// date, then the form's date and datetime questions outside repeats.
pub fn time_columns(form: &Form, export: &Export) -> Vec<TimeColumn> {
    let Some(table) = export.table("") else {
        return Vec::new();
    };
    let language = form.language(None);
    let expected = expected_headers(form, None);
    table
        .headers
        .iter()
        .filter_map(|header| {
            if header == "SubmissionDate" {
                return Some(TimeColumn {
                    header: header.clone(),
                    label: "SubmissionDate: when the server received it".into(),
                });
            }
            let Some(Source::Field(field)) = expected.get(header.as_str()) else {
                return None;
            };
            matches!(field.kind, FieldKind::DateTime | FieldKind::Date).then(|| TimeColumn {
                header: header.clone(),
                label: match label_in(&field.labels, language) {
                    Some(label) => format!("{header}: {label}"),
                    None => match field.name() {
                        "start" => format!("{header}: when the form was started"),
                        "end" => format!("{header}: when the form was finished"),
                        "today" => format!("{header}: the day the form was filled"),
                        _ => header.clone(),
                    },
                },
            })
        })
        .collect()
}

/// Where an export column's values come from.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Source<'a> {
    Field(&'a FormField),
    /// A geopoint's latitude, longitude, altitude or accuracy column.
    GeoPart(&'a FormField, usize),
}

pub(crate) const GEO_PARTS: [&str; 4] = ["Latitude", "Longitude", "Altitude", "Accuracy"];

/// The export headers of the fields of a table: the submissions' (`repeat`
/// `None`) or a repeat's, as Central writes them with group paths (joined
/// by `-`) and without.
pub(crate) fn expected_headers<'a>(
    form: &'a Form,
    repeat: Option<&'a FormField>,
) -> BTreeMap<String, Source<'a>> {
    let mut headers = BTreeMap::new();
    let prefix = repeat.map_or(0, |repeat| repeat.path.len());
    let fields: Vec<&FormField> = form
        .fields
        .iter()
        .filter(|field| field.kind.holds_answers() || field.kind == FieldKind::Note)
        .filter(|field| {
            let inside = form.repeat_of(&field.path);
            inside.map(|inside| &inside.path) == repeat.map(|repeat| &repeat.path)
        })
        .collect();
    // Full paths first: a question outside groups, `q`, isn't the bare name
    // of another in one, `g-q`. Of bare names, the current form's first.
    let full = fields
        .iter()
        .map(|field| (field.path[prefix..].join("-"), *field));
    let bare = [false, true].into_iter().flat_map(|removed| {
        fields
            .iter()
            .filter(move |field| field.removed.is_some() == removed)
            .map(|field| (field.name().to_owned(), *field))
    });
    for (header, field) in full.chain(bare) {
        if field.kind == FieldKind::Geopoint {
            for (part, name) in GEO_PARTS.iter().enumerate() {
                headers
                    .entry(format!("{header}-{name}"))
                    .or_insert(Source::GeoPart(field, part));
            }
        }
        headers.entry(header).or_insert(Source::Field(field));
    }
    headers
}

/// A dataset column of a prepared table.
#[derive(Clone, Debug, PartialEq)]
pub struct PreparedColumn {
    /// Its name in the table, as the field's; the dataset's column is
    /// `odk_` and this.
    pub name: String,
    pub kind: ColumnType,
    /// Whether it gives the rows their time.
    pub time: bool,
    /// The question it answers, with its choices, for the dataset's info.
    pub label: Option<String>,
    /// The question alone, as asked, to show under the column's name.
    pub question: Option<String>,
    /// Whether it is copied from the parent table.
    pub from_parent: bool,
    /// Its question's place among the form's fields (a repeat's count
    /// takes its repeat's); none for the server's columns (`KEY`,
    /// `SubmitterName`) and the form's meta group (`instanceID`).
    pub place: Option<usize>,
    /// What a media question's file is; its value is the file's name.
    pub media: Option<MediaKind>,
}

/// An export file ready to import: its columns and rows as stored.
#[derive(Clone, Debug, PartialEq)]
pub struct PreparedTable {
    /// The source's identifier: `submissions`, or the repeat's name.
    pub name: String,
    /// The repeat's label, or "Submissions".
    pub title: String,
    pub columns: Vec<PreparedColumn>,
    pub rows: Vec<Vec<String>>,
    /// Rows whose parent is not in the export.
    pub orphans: usize,
}

/// An export ready to import, and what was left out.
#[derive(Clone, Debug, PartialEq)]
pub struct Prepared {
    pub form: Form,
    pub options: Options,
    pub tables: Vec<PreparedTable>,
    /// Note questions, left out, by name.
    pub notes: Vec<String>,
    /// Export columns the form doesn't define, kept as text.
    pub unknown: Vec<String>,
    /// Encrypted submissions Central didn't decrypt, so with no answers: it
    /// had no passphrase for them, or they use a key of the form's own.
    pub not_decrypted: usize,
    /// Whether it is an entity list, one table of entities, rather than a
    /// form's submissions.
    pub entities: bool,
}

/// The names that a column can't take, in any case, and what they become.
pub(crate) fn unreserved(name: &str) -> String {
    if sensor_workbench::model::is_reserved_metadata_name(name) {
        format!("form_{name}")
    } else {
        name.to_owned()
    }
}

/// How one export column becomes dataset columns.
enum Plan<'a> {
    /// Copied as it is, read as `kind`.
    Copy,
    /// A choice's value, shown as its label.
    Choice(&'a FormField),
    /// Several choices, shown as labels; with a true/false column for each.
    Choices(&'a FormField),
    /// A geopoint written in one column: four numbers.
    Geopoint,
    Note,
}

/// Turn the export's files into tables to import, as the form says.
pub fn prepare(form: &Form, export: &Export, options: &Options) -> Result<Prepared> {
    let applied;
    let (form, export) = if form.older.is_empty() {
        (form, export)
    } else {
        applied = crate::versions::apply(form, export, options.removed_questions);
        (&applied.0, &applied.1)
    };
    ensure!(
        form.id.is_empty() || export.form_id == form.id,
        "The export is of the form {:?}, and the form definition is of {:?}: choose the \
         definition of the form that was exported",
        export.form_id,
        form.id
    );
    let language = form.language(options.language.as_deref());
    let mut prepared = Prepared {
        form: form.clone(),
        options: options.clone(),
        tables: Vec::new(),
        notes: Vec::new(),
        unknown: Vec::new(),
        not_decrypted: 0,
        entities: false,
    };
    let main = export
        .table("")
        .context("The export has no file of submissions")?;
    if let Some(status) = main.headers.iter().position(|header| header == "Status") {
        prepared.not_decrypted = main
            .rows
            .iter()
            .filter(|row| row.get(status).is_some_and(|value| value == NOT_DECRYPTED))
            .count();
    }
    ensure!(
        main.headers.contains(&options.time),
        "The submissions have no column {:?} to take times from",
        options.time
    );
    let repeat_counts: BTreeSet<String> = form
        .repeats()
        .map(|repeat| format!("{}_count", repeat.name()))
        .collect();
    let mut table = prepare_table(
        form,
        main,
        None,
        options,
        language,
        &repeat_counts,
        &mut prepared,
    );
    table.name = SUBMISSIONS.into();
    table.title = "Submissions".into();
    prepared.tables.push(table);

    for repeat in form.repeats() {
        let Some(file) = export.table(repeat.name()) else {
            continue;
        };
        let mut table = prepare_table(
            form,
            file,
            Some(repeat),
            options,
            language,
            &repeat_counts,
            &mut prepared,
        );
        // The parent: the repeat this one sits in, or the submissions.
        let parent_name = form
            .repeat_of(&repeat.path)
            .map_or(SUBMISSIONS, FormField::name);
        let parent = prepared
            .tables
            .iter()
            .find(|table| table.name == parent_name)
            .with_context(|| format!("The export has no file for {parent_name}"))?;
        copy_parent(&mut table, parent);
        prepared.tables.push(table);
    }
    for repeat in export
        .tables
        .iter()
        .filter(|table| !table.repeat.is_empty())
    {
        ensure!(
            form.repeats().any(|known| known.name() == repeat.repeat),
            "The export has a file for {:?}, which the form has no repeat of: is the form \
             definition the exported version?",
            repeat.repeat
        );
    }
    prepared.notes.sort();
    prepared.notes.dedup();
    Ok(prepared)
}

/// The labels of `field`'s choices, as `1 = Yes, 0 = No`.
fn choices_text(form: &Form, field: &FormField, language: Option<&str>) -> Option<String> {
    let list = form.choices.get(field.choice_list.as_deref()?)?;
    let choices: Vec<String> = list
        .iter()
        .map(|choice| match label_in(&choice.labels, language) {
            Some(label) => format!("{} = {label}", choice.name),
            None => choice.name.clone(),
        })
        .collect();
    (!choices.is_empty()).then(|| choices.join(", "))
}

#[allow(clippy::too_many_arguments)]
fn prepare_table(
    form: &Form,
    file: &ExportTable,
    repeat: Option<&FormField>,
    options: &Options,
    language: Option<&str>,
    repeat_counts: &BTreeSet<String>,
    prepared: &mut Prepared,
) -> PreparedTable {
    let expected = expected_headers(form, repeat);
    // A removed question with a current one's name, such as one since moved
    // to another group, gives way to it.
    let name_of = |field: &FormField| -> String {
        let shared = field.removed.is_some()
            && form.fields.iter().any(|other| {
                other.removed.is_none()
                    && other.kind.holds_answers()
                    && other.name().eq_ignore_ascii_case(field.name())
            });
        if shared {
            format!("{}_before", field.name())
        } else {
            field.name().to_owned()
        }
    };
    let mut columns = Vec::new();
    let mut plans = Vec::new();
    let mut names = BTreeSet::new();
    let mut add = |columns: &mut Vec<PreparedColumn>, mut column: PreparedColumn| {
        let base = column.name.clone();
        let mut suffix = 2;
        while !names.insert(column.name.to_lowercase()) {
            column.name = format!("{base}_{suffix}");
            suffix += 1;
        }
        columns.push(column);
    };
    for header in &file.headers {
        let source = expected.get(header.as_str()).copied();
        let label = |field: &FormField| {
            let label = label_in(&field.labels, language).map(str::to_owned);
            let label = match choices_text(form, field, language) {
                Some(choices) => Some(format!(
                    "{} ({choices})",
                    label.unwrap_or_else(|| field.name().to_owned())
                )),
                None => label,
            };
            match &field.removed {
                Some(version) => {
                    let label = label.unwrap_or_else(|| field.name().to_owned());
                    Some(format!(
                        "{label} [no longer asked; last in version {version}]"
                    ))
                }
                None => label,
            }
        };
        let time = repeat.is_none() && *header == options.time;
        // The form's meta group, as instanceID, goes with the server's IDs.
        let place = match source {
            _ if header.starts_with("meta-") => None,
            Some(Source::Field(field) | Source::GeoPart(field, _)) => form
                .fields
                .iter()
                .position(|listed| listed.path == field.path),
            None => {
                let last = header.rsplit('-').next().unwrap_or(header);
                repeat_counts
                    .contains(last)
                    .then(|| {
                        form.fields.iter().position(|listed| {
                            listed.kind == FieldKind::Repeat
                                && format!("{}_count", listed.name()) == last
                        })
                    })
                    .flatten()
            }
        };
        let media = match source {
            Some(Source::Field(field)) => field.media,
            _ => None,
        };
        // As asked: a choice's column adds the choice, a location's the part.
        let asked = |of: Option<&str>| {
            let field = match source? {
                Source::Field(field) | Source::GeoPart(field, _) => field,
            };
            let label = label_in(&field.labels, language)?;
            let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
            Some(match of {
                Some(of) => format!("{label}: {of}"),
                None => label,
            })
        };
        let column = |name: String, kind, label| PreparedColumn {
            name,
            kind,
            time,
            label,
            question: asked(None),
            from_parent: false,
            place,
            media,
        };
        let plan = match source {
            Some(Source::Field(field)) => match field.kind {
                FieldKind::Note => {
                    prepared.notes.push(field.name().to_owned());
                    Plan::Note
                }
                FieldKind::SelectOne => {
                    add(
                        &mut columns,
                        column(unreserved(&name_of(field)), ColumnType::Text, label(field)),
                    );
                    if options.labels {
                        Plan::Choice(field)
                    } else {
                        Plan::Copy
                    }
                }
                FieldKind::SelectMultiple => {
                    add(
                        &mut columns,
                        column(unreserved(&name_of(field)), ColumnType::Text, label(field)),
                    );
                    let choices = field
                        .choice_list
                        .as_deref()
                        .and_then(|list| form.choices.get(list))
                        .map(Vec::as_slice)
                        .unwrap_or_default();
                    for choice in choices {
                        let text = label_in(&choice.labels, language).unwrap_or(&choice.name);
                        add(
                            &mut columns,
                            PreparedColumn {
                                question: asked(Some(text)),
                                ..column(
                                    format!("{}_{}", name_of(field), choice.name),
                                    ColumnType::Boolean,
                                    Some(format!("{}: {text}", field.name())),
                                )
                            },
                        );
                    }
                    Plan::Choices(field)
                }
                FieldKind::Geopoint => {
                    for part in GEO_PARTS {
                        add(
                            &mut columns,
                            PreparedColumn {
                                question: asked(Some(&part.to_lowercase())),
                                ..column(
                                    format!("{}_{}", name_of(field), part.to_lowercase()),
                                    ColumnType::Number,
                                    Some(format!("{}: {}", field.name(), part.to_lowercase())),
                                )
                            },
                        );
                    }
                    Plan::Geopoint
                }
                kind => {
                    let kind = match kind {
                        FieldKind::Integer | FieldKind::Decimal => ColumnType::Number,
                        FieldKind::Date | FieldKind::DateTime => ColumnType::Datetime,
                        FieldKind::Boolean => ColumnType::Boolean,
                        _ => ColumnType::Text,
                    };
                    add(
                        &mut columns,
                        column(unreserved(&name_of(field)), kind, label(field)),
                    );
                    Plan::Copy
                }
            },
            Some(Source::GeoPart(field, part)) => {
                add(
                    &mut columns,
                    PreparedColumn {
                        question: asked(Some(&GEO_PARTS[part].to_lowercase())),
                        ..column(
                            format!("{}_{}", name_of(field), GEO_PARTS[part].to_lowercase()),
                            ColumnType::Number,
                            Some(format!(
                                "{}: {}",
                                field.name(),
                                GEO_PARTS[part].to_lowercase()
                            )),
                        )
                    },
                );
                Plan::Copy
            }
            None => {
                let last = header.rsplit('-').next().unwrap_or(header);
                let kind = match header.as_str() {
                    "SubmissionDate" | "UpdatedAt" => ColumnType::Datetime,
                    "AttachmentsPresent" | "AttachmentsExpected" | "Edits" => ColumnType::Number,
                    "KEY" | "PARENT_KEY" | "SubmitterID" | "SubmitterName" | "Status"
                    | "ReviewState" | "DeviceID" | "FormVersion" => ColumnType::Text,
                    _ if header.starts_with("meta-") || header.starts_with("meta/") => {
                        ColumnType::Text
                    }
                    // A repeat's count, from older forms' repeat_count.
                    _ if repeat_counts.contains(last) => ColumnType::Number,
                    _ => {
                        prepared.unknown.push(header.clone());
                        ColumnType::Text
                    }
                };
                let name = if header.starts_with("meta-") || repeat_counts.contains(last) {
                    last.to_owned()
                } else {
                    header.replace(['-', '/'], "_")
                };
                // The server's columns give way to the form's questions, as
                // Central's DeviceID to a deviceid question.
                let name = unreserved(&name);
                let taken = file.headers.iter().any(|other| {
                    other != header
                        && expected.contains_key(other.as_str())
                        && expected
                            .get(other.as_str())
                            .is_some_and(|source| match source {
                                Source::Field(field) => field.name().eq_ignore_ascii_case(&name),
                                Source::GeoPart(..) => false,
                            })
                });
                let name = if taken {
                    format!("server_{name}")
                } else {
                    name
                };
                add(&mut columns, column(name, kind, None));
                Plan::Copy
            }
        };
        plans.push(plan);
    }
    let rows = file
        .rows
        .iter()
        .map(|row| {
            let mut values = Vec::with_capacity(columns.len());
            for (index, plan) in plans.iter().enumerate() {
                let cell = row.get(index).map_or("", |cell| cell.as_str());
                match plan {
                    Plan::Note => {}
                    Plan::Copy => values.push(cell.to_owned()),
                    Plan::Choice(field) => values.push(choice_label(form, field, cell, language)),
                    Plan::Choices(field) => {
                        let chosen: Vec<&str> = cell.split_whitespace().collect();
                        values.push(
                            chosen
                                .iter()
                                .map(|choice| {
                                    if options.labels {
                                        choice_label(form, field, choice, language)
                                    } else {
                                        (*choice).to_owned()
                                    }
                                })
                                .collect::<Vec<_>>()
                                .join("; "),
                        );
                        let list = field
                            .choice_list
                            .as_deref()
                            .and_then(|list| form.choices.get(list))
                            .map(Vec::as_slice)
                            .unwrap_or_default();
                        for choice in list {
                            // Blank when unanswered, as when its group was skipped.
                            values.push(if cell.trim().is_empty() {
                                String::new()
                            } else {
                                chosen.contains(&choice.name.as_str()).to_string()
                            });
                        }
                    }
                    Plan::Geopoint => {
                        let parts: Vec<&str> = cell.split_whitespace().collect();
                        for part in 0..GEO_PARTS.len() {
                            values.push(parts.get(part).copied().unwrap_or_default().to_owned());
                        }
                    }
                }
            }
            values
        })
        .collect();
    let title = repeat.map_or_else(
        || "Submissions".to_owned(),
        |repeat| {
            label_in(&repeat.labels, language)
                .map_or_else(|| repeat.name().to_owned(), str::to_owned)
        },
    );
    PreparedTable {
        name: repeat.map_or(SUBMISSIONS, FormField::name).to_owned(),
        title,
        columns,
        rows,
        orphans: 0,
    }
}

fn choice_label(form: &Form, field: &FormField, value: &str, language: Option<&str>) -> String {
    field
        .choice_list
        .as_deref()
        .and_then(|list| form.choice_label(list, value.trim(), language))
        .map_or_else(|| value.to_owned(), str::to_owned)
}

/// Give each row of `table` its parent row's columns, but for its keys: the
/// submission's time and answers, and a nested repeat's parent's.
fn copy_parent(table: &mut PreparedTable, parent: &PreparedTable) {
    let index = |table: &PreparedTable, name: &str| {
        table.columns.iter().position(|column| column.name == name)
    };
    let (Some(parent_key), Some(key)) = (index(table, "PARENT_KEY"), index(parent, "KEY")) else {
        return;
    };
    let copied: Vec<usize> = (0..parent.columns.len())
        .filter(|&column| !["KEY", "PARENT_KEY"].contains(&parent.columns[column].name.as_str()))
        .filter(|&column| index(table, &parent.columns[column].name).is_none())
        .collect();
    let rows: BTreeMap<&str, &Vec<String>> = parent
        .rows
        .iter()
        .map(|row| (row[key].as_str(), row))
        .collect();
    for &column in &copied {
        table.columns.push(PreparedColumn {
            from_parent: true,
            ..parent.columns[column].clone()
        });
    }
    let mut orphans = 0;
    for row in &mut table.rows {
        let parent_row = rows.get(row[parent_key].as_str());
        if parent_row.is_none() {
            orphans += 1;
        }
        for &column in &copied {
            row.push(parent_row.map_or_else(String::new, |parent| parent[column].clone()));
        }
    }
    table.orphans = orphans;
}

/// A plot of one column against another.
fn plot(plot_type: PlotType, x: &str, y: &str) -> TableEdit {
    TableEdit::Plot {
        edit: PlotEdit::General {
            settings: PlotGeneral {
                plot_type,
                x: vec![x.into()],
                y: vec![y.into()],
                ..PlotGeneral::default()
            },
        },
    }
}

/// Views from their steps; one whose steps don't fit is left out.
fn histories(views: Vec<(String, Vec<TableEdit>)>) -> Vec<(String, TableHistory)> {
    views
        .into_iter()
        .filter_map(|(name, steps)| {
            let mut history = TableHistory::new(TableLayout::Full);
            for step in steps {
                history.push(step).ok()?;
            }
            Some((name, history))
        })
        .collect()
}

/// What an import made.
#[derive(Clone, Debug)]
pub struct Imported {
    pub revision: Revision,
    /// The dataset's info text: the form, its tables and their columns.
    pub info: String,
    /// A view of each table, by name.
    pub views: Vec<(String, TableHistory)>,
}

impl Prepared {
    /// What the submissions Central didn't decrypt mean, in a sentence.
    pub fn not_decrypted_note(&self) -> String {
        format!(
            "{} encrypted submission{} came without answers: Central decrypts them only with \
             the passphrase of the project's managed encryption, and never those encrypted \
             with a key of the form's own.",
            self.not_decrypted,
            if self.not_decrypted == 1 { "" } else { "s" }
        )
    }

    /// Import the tables into `workspace` (an empty folder for the
    /// dataset's readings), with a view of each table and the dataset's
    /// info.
    pub fn import(&self, workspace: &Path, cancellation: &ScanCancellation) -> Result<Imported> {
        std::fs::create_dir_all(workspace)?;
        let files = tempfile::tempdir()?;
        let mut revision: Option<Revision> = None;
        for table in &self.tables {
            ensure!(!cancellation.requested(), "The import was cancelled");
            if table.rows.is_empty() {
                continue;
            }
            let path = files.path().join(format!("{}.csv", table.name));
            let mut writer = csv::Writer::from_path(&path)?;
            writer.write_record(table.columns.iter().map(|column| column.name.as_str()))?;
            for row in &table.rows {
                writer.write_record(row)?;
            }
            writer.flush()?;
            drop(writer);
            let file = ImportFile { path, sheet: None };
            let (_, mut plan) = table_import::read(&file, None, cancellation)?;
            for column in &mut plan.columns {
                let prepared = table
                    .columns
                    .iter()
                    .find(|prepared| prepared.name == column.header)
                    .with_context(|| format!("No column {:?} was prepared", column.header))?;
                column.name.clone_from(&prepared.name);
                column.kind = prepared.kind;
                column.unit.clear();
                column.format = None;
                column.role = if prepared.time {
                    Role::Timestamp
                } else {
                    Role::Measurement
                };
            }
            plan.sensor_type = SENSOR_TYPE.into();
            // One form's dataset: its columns are its questions' names.
            plan.unprefixed = true;
            plan.time_zone = self.options.time_zone;
            plan.source_time_zone = self.options.time_zone;
            plan.check()
                .with_context(|| format!("Importing the {} table", table.title))?;
            let imported = table_import::import(&plan, workspace, cancellation)
                .with_context(|| format!("Importing the {} table", table.title))?;
            revision = Some(match revision {
                None => imported,
                Some(current) => sensor_workbench::dataset::append_scan(
                    workspace,
                    &current,
                    workspace,
                    &imported,
                    false,
                    cancellation,
                )?,
            });
        }
        let revision = revision.context("The export has no submissions")?;
        // As the form has them, rather than as the tables came in.
        let revision =
            sensor_workbench::dataset::order_columns(workspace, &revision, &self.column_order())?;
        // Each table is a source, so a source's first and last times and the
        // sensor type mean nothing here: views show them only when chosen.
        let revision = sensor_workbench::dataset::hide_columns(
            workspace,
            &revision,
            &HIDDEN.map(str::to_owned),
        )?;
        Ok(Imported {
            info: self.info(&revision),
            views: self.views(&revision),
            revision,
        })
    }

    /// What each column's question asks, by the column's name. Two tables'
    /// questions of one name share a column, and both are given.
    pub fn questions(&self) -> BTreeMap<String, String> {
        let mut questions: BTreeMap<String, String> = BTreeMap::new();
        let own = self
            .tables
            .iter()
            .flat_map(|table| &table.columns)
            .filter(|column| !column.from_parent);
        for column in own {
            let Some(question) = &column.question else {
                continue;
            };
            // The time's column is the table's timestamp.
            let name = if column.time {
                "timestamp"
            } else {
                &column.name
            };
            questions
                .entry(name.to_owned())
                .and_modify(|known| {
                    if !known.split(" / ").any(|known| known == question) {
                        known.push_str(&format!(" / {question}"));
                    }
                })
                .or_insert_with(|| question.clone());
        }
        questions
    }

    /// The columns that hold media files' names, with what the files are.
    pub fn media_columns(&self) -> BTreeMap<String, MediaKind> {
        self.tables
            .iter()
            .flat_map(|table| &table.columns)
            .filter_map(|column| Some((column.name.clone(), column.media?)))
            .collect()
    }

    /// The dataset's columns in the form's order: each question's where
    /// the form has it, a repeat's questions after the questions before the
    /// repeat, then the server's columns as the export has them. A
    /// repeat's copies of its parents' columns come once, in their place.
    pub fn column_order(&self) -> Vec<String> {
        let own = || {
            self.tables.iter().flat_map(|table| {
                table
                    .columns
                    .iter()
                    .filter(|column| !column.from_parent && !column.time)
            })
        };
        // A question's columns keep their export order: a select-multiple's
        // choices after it, a location's parts in turn.
        let mut questions: Vec<(usize, &PreparedColumn)> = own()
            .filter_map(|column| Some((column.place?, column)))
            .collect();
        questions.sort_by_key(|(place, _)| *place);
        let mut seen = BTreeSet::new();
        questions
            .into_iter()
            .map(|(_, column)| column)
            .chain(own().filter(|column| column.place.is_none()))
            .map(|column| column.name.clone())
            .filter(|name| seen.insert(name.clone()))
            .collect()
    }

    /// A view of each table, then the fieldwork views.
    fn views(&self, revision: &Revision) -> Vec<(String, TableHistory)> {
        let mut views = self.table_views(revision);
        views.extend(self.fieldwork_views(revision));
        views
    }

    /// A view of each table: its rows, its own columns then its parent's,
    /// with dates, datetimes and true/false columns as such.
    fn table_views(&self, revision: &Revision) -> Vec<(String, TableHistory)> {
        let column = |name: &str| name.to_owned();
        // Columns blank throughout are not in the dataset.
        let present: BTreeSet<String> = sensor_workbench::model::DatasetColumns::new(revision)
            .schema
            .fields
            .into_iter()
            .map(|field| field.name)
            .collect();
        let present = |prepared: &&PreparedColumn| present.contains(&column(&prepared.name));
        self.tables
            .iter()
            .filter(|table| !table.rows.is_empty())
            .filter_map(|table| {
                let mut history = TableHistory::new(TableLayout::Full);
                let mut fields = vec![IDENTIFIER.to_owned(), "timestamp".to_owned()];
                fields.extend(
                    table
                        .columns
                        .iter()
                        .filter(|prepared| !prepared.time)
                        .filter(present)
                        .map(|prepared| column(&prepared.name)),
                );
                let steps = [
                    TableEdit::AddFilter {
                        filter: OwnedFilter {
                            field: IDENTIFIER.into(),
                            condition: Condition::Eq(Value::Text(table.name.clone())),
                        },
                    },
                    TableEdit::Columns {
                        fields: Some(fields),
                    },
                ]
                .into_iter()
                .chain(
                    table
                        .columns
                        .iter()
                        .filter(|prepared| !prepared.time)
                        .filter(present)
                        .filter_map(|prepared| {
                            let to = match prepared.kind {
                                ColumnType::Datetime => ColumnCast::Datetime,
                                ColumnType::Boolean => ColumnCast::Boolean,
                                _ => return None,
                            };
                            Some(TableEdit::ColumnValues {
                                edit: ColumnEdit::Cast {
                                    target: column(&prepared.name),
                                    to,
                                },
                            })
                        }),
                );
                for step in steps {
                    history.push(step).ok()?;
                }
                let name = if table.name == SUBMISSIONS || self.entities {
                    table.title.clone()
                } else {
                    format!("{} ({})", table.title, table.name)
                };
                Some((name, history))
            })
            .collect()
    }

    /// Views for following fieldwork: how many submissions came in each
    /// day, from each submitter and in each review state, and a map of each
    /// table with a location question. Each needs its columns, so a form without
    /// submitter names or locations gets fewer.
    fn fieldwork_views(&self, revision: &Revision) -> Vec<(String, TableHistory)> {
        if self.entities {
            return histories(self.map_views(revision));
        }
        if !self
            .tables
            .iter()
            .any(|table| table.name == SUBMISSIONS && !table.rows.is_empty())
        {
            return Vec::new();
        }
        let present: BTreeSet<String> = sensor_workbench::model::DatasetColumns::new(revision)
            .schema
            .fields
            .into_iter()
            .map(|field| field.name)
            .collect();
        // A server column takes `server_` when a question has its name.
        let server_column = |name: &str| {
            [name.to_owned(), format!("server_{name}")]
                .into_iter()
                .find(|column| present.contains(column))
        };
        // The column of ones takes a name no question has.
        let ones = std::iter::successors(Some(FIELDWORK_COUNT.to_owned()), |name| {
            Some(format!("{name}_"))
        })
        .find(|name| !present.contains(name) && !present.contains(&format!("{name}_sum")))
        .unwrap_or_default();
        let count = format!("{ones}_sum");
        // Each submission counts one, so sums are counts.
        let rows = || {
            vec![
                TableEdit::AddFilter {
                    filter: OwnedFilter {
                        field: IDENTIFIER.into(),
                        condition: Condition::Eq(Value::Text(SUBMISSIONS.into())),
                    },
                },
                TableEdit::ColumnValues {
                    edit: ColumnEdit::Calculate {
                        target: ones.clone(),
                        expression: "1".into(),
                        kind: ColumnKind::Number,
                    },
                },
            ]
        };
        let counted = |group_by: Vec<String>, daily: bool| TableEdit::Aggregate {
            specification: Aggregation {
                group_by,
                values: vec![ones.clone()],
                statistics: vec![Statistic::Sum],
                time: daily.then(|| TimeBin {
                    field: "timestamp".into(),
                    amount: 1,
                    unit: TimeUnit::Day,
                }),
                calendar: None,
                completeness: None,
                events: None,
                threshold: None,
                time_basis: TimeBasis::SourceLocal,
                confidence: Aggregation::DEFAULT_CONFIDENCE,
                empty_windows: daily,
            },
        };
        // Plain axis titles, counts from zero.
        let titled = |x: &str| TableEdit::Plot {
            edit: PlotEdit::Axes {
                settings: PlotAxes {
                    x_title: x.into(),
                    y_title: "Submissions".into(),
                    y_min: "0".into(),
                    ..PlotAxes::default()
                },
            },
        };
        // One series needs no legend.
        let no_legend = || TableEdit::Plot {
            edit: PlotEdit::Legend {
                settings: PlotLegend {
                    show: false,
                    ..PlotLegend::default()
                },
            },
        };
        let bars_of_sums = || TableEdit::Plot {
            edit: PlotEdit::Components {
                settings: Box::new(PlotComponents {
                    statistic: BarStatistic::Sum,
                    ..PlotComponents::default()
                }),
            },
        };
        let largest_first = || TableEdit::Sort {
            by: Some(Sort {
                field: count.clone(),
                descending: true,
            }),
        };
        let info = |text: &str| TableEdit::Info { text: text.into() };
        let mut views: Vec<(String, Vec<TableEdit>)> = Vec::new();
        views.push((
            "Submissions per day".into(),
            [
                rows(),
                vec![
                    counted(Vec::new(), true),
                    // Bars need text categories, so days are a line.
                    plot(PlotType::Line, WINDOW_START, &count),
                    titled("Day"),
                    no_legend(),
                    info("How many submissions each day, by the rows' time."),
                ],
            ]
            .concat(),
        ));
        if let Some(submitter) = server_column("SubmitterName") {
            views.push((
                "Submissions per day by submitter".into(),
                [
                    rows(),
                    vec![
                        counted(vec![submitter.clone()], true),
                        plot(PlotType::Line, WINDOW_START, &count),
                        titled("Day"),
                        TableEdit::Plot {
                            edit: PlotEdit::Grouping {
                                columns: [submitter.clone()].into(),
                            },
                        },
                        info("How many submissions each submitter made each day."),
                    ],
                ]
                .concat(),
            ));
            views.push((
                "Submissions by submitter".into(),
                [
                    rows(),
                    vec![
                        counted(vec![submitter.clone()], false),
                        largest_first(),
                        plot(PlotType::Bar, &submitter, &count),
                        titled("Submitter"),
                        no_legend(),
                        bars_of_sums(),
                        info("How many submissions each submitter made in all."),
                    ],
                ]
                .concat(),
            ));
        }
        if let Some(review) = server_column("ReviewState") {
            views.push((
                "Submissions by review state".into(),
                [
                    rows(),
                    vec![
                        counted(vec![review.clone()], false),
                        largest_first(),
                        plot(PlotType::Bar, &review, &count),
                        titled("Review state"),
                        no_legend(),
                        bars_of_sums(),
                        info(
                            "How many submissions are in each review state. Those not \
                             reviewed yet have none.",
                        ),
                    ],
                ]
                .concat(),
            ));
        }
        views.extend(self.map_views(revision));
        histories(views)
    }

    /// A map of each table with a location question answered, by its first
    /// such question.
    fn map_views(&self, revision: &Revision) -> Vec<(String, Vec<TableEdit>)> {
        let present: BTreeSet<String> = sensor_workbench::model::DatasetColumns::new(revision)
            .schema
            .fields
            .into_iter()
            .map(|field| field.name)
            .collect();
        let mut views = Vec::new();
        for table in self.tables.iter().filter(|table| !table.rows.is_empty()) {
            let location = table.columns.iter().find_map(|column| {
                let field = column.name.strip_suffix("_latitude")?;
                let latitude = column.name.clone();
                let longitude = format!("{field}_longitude");
                (!column.from_parent && present.contains(&latitude) && present.contains(&longitude))
                    .then_some((latitude, longitude))
            });
            let Some((latitude, longitude)) = location else {
                continue;
            };
            let (name, what) = if self.entities {
                (
                    format!("{} locations", table.title),
                    "each entity".to_owned(),
                )
            } else if table.name == SUBMISSIONS {
                (
                    "Submission locations".to_owned(),
                    "each submission".to_owned(),
                )
            } else {
                (
                    format!("{} locations ({})", table.title, table.name),
                    format!("each {} row", table.title),
                )
            };
            views.push((
                name,
                vec![
                    TableEdit::AddFilter {
                        filter: OwnedFilter {
                            field: IDENTIFIER.into(),
                            condition: Condition::Eq(Value::Text(table.name.clone())),
                        },
                    },
                    plot(PlotType::Map, &longitude, &latitude),
                    TableEdit::Info {
                        text: if self.entities {
                            format!("Where {what} is.")
                        } else {
                            format!("Where {what} was recorded.")
                        },
                    },
                ],
            ));
        }
        views
    }

    /// The dataset's info: the form, its tables, their columns' questions
    /// and choices, and what was left out.
    fn info(&self, revision: &Revision) -> String {
        let form = &self.form;
        let present: BTreeSet<String> = sensor_workbench::model::DatasetColumns::new(revision)
            .schema
            .fields
            .into_iter()
            .map(|field| field.name)
            .collect();
        let mut text = if self.entities {
            format!("ODK entity list {:?}.\n", form.title)
        } else {
            format!(
                "ODK form {:?} ({}), version {}.\n",
                form.title, form.id, form.version
            )
        };
        let time = self
            .tables
            .first()
            .and_then(|table| table.columns.iter().find(|column| column.time));
        if self.entities {
            text.push_str(
                "Each row is an entity, and its time is when it was created. Properties are \
                 text, except those the forms that fill the list ask for as numbers, dates or \
                 locations.\n",
            );
        } else if let Some(time) = time {
            text.push_str(&format!(
                "Each row's time is the submission's {}{}; repeat rows take their \
                 submission's.\n",
                time.name,
                time.label
                    .as_ref()
                    .map(|label| format!(" ({label})"))
                    .unwrap_or_default()
            ));
        }
        if !self.entities {
            text.push_str(
                "Each table is a source, named in the identifier column: submissions, and each \
                 repeat group's rows, which carry their parent's columns.\n",
            );
        }
        if self.not_decrypted > 0 {
            text.push_str(&format!("{}\n", self.not_decrypted_note()));
        }
        for table in &self.tables {
            let rows = revision
                .sources
                .iter()
                .find(|source| source.tags.get(IDENTIFIER) == Some(&table.name))
                .map(|source| source.shards.iter().map(|shard| shard.rows).sum::<usize>())
                .unwrap_or(0);
            text.push_str(&format!(
                "\n{} ({}): {rows} rows.\n",
                table.title, table.name
            ));
            if table.orphans > 0 {
                text.push_str(&format!(
                    "{} rows have no parent in the export, so no time, and were left out.\n",
                    table.orphans
                ));
            }
            for column in table.columns.iter().filter(|column| !column.from_parent) {
                text.push_str(&format!("- {}", column.name));
                if let Some(label) = &column.label {
                    text.push_str(&format!(": {label}"));
                }
                if column.time {
                    text.push_str(" [the rows' time]");
                } else if !present.contains(&column.name) {
                    text.push_str(" [blank throughout, so not a column]");
                }
                text.push('\n');
            }
        }
        if !self.notes.is_empty() {
            text.push_str(&format!(
                "\nNotes, which hold no answers, were left out: {}.\n",
                self.notes.join(", ")
            ));
        }
        if !self.unknown.is_empty() {
            text.push_str(&format!(
                "\nColumns the form doesn't define, kept as text: {}.\n",
                self.unknown.join(", ")
            ));
        }
        text
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn questions_named_as_built_in_columns_are_renamed() {
        for (name, column) in [
            ("start", "form_start"),
            ("Length", "form_Length"),
            ("group", "form_group"),
            ("sensor", "form_sensor"),
            ("identifier", "form_identifier"),
            ("visit_type", "visit_type"),
            ("_b5", "_b5"),
        ] {
            assert_eq!(super::unreserved(name), column);
        }
    }
}
