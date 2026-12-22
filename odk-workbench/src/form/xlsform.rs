//! Reading an XLSForm: the `survey` sheet's rows give the fields, `choices`
//! the choice lists and `settings` the form's ID, title and version.
use super::{Choice, FieldKind, Form, FormField, MediaKind};
use anyhow::{bail, Context, Result};
use calamine::{Data, Reader};
use std::{collections::BTreeMap, path::Path};

/// A sheet's rows as text, with its header row's columns by lower-case
/// name.
struct Sheet {
    columns: BTreeMap<String, usize>,
    /// The header row as written, for the languages' names.
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
}

impl Sheet {
    fn cell<'a>(&self, row: &'a [String], column: &str) -> &'a str {
        self.columns
            .get(column)
            .and_then(|&index| row.get(index))
            .map_or("", |cell| cell.trim())
    }

    /// Each language's label column: `label::English (en)` under its
    /// language, `label` under `""`.
    fn label_columns(&self, base: &str) -> Vec<(String, usize)> {
        let mut columns: Vec<(String, usize)> = self
            .columns
            .iter()
            .filter_map(|(name, &index)| {
                if name == base {
                    return Some((String::new(), index));
                }
                name.strip_prefix(&format!("{base}:"))?;
                let written = self.headers[index].trim();
                let language = written[base.len()..].trim_start_matches(':');
                Some((language.trim().to_owned(), index))
            })
            .collect();
        columns.sort_by_key(|&(_, index)| index);
        columns
    }

    fn labels(&self, row: &[String], columns: &[(String, usize)]) -> BTreeMap<String, String> {
        columns
            .iter()
            .filter_map(|(language, index)| {
                let label = row.get(*index)?.trim();
                (!label.is_empty()).then(|| (language.clone(), label.to_owned()))
            })
            .collect()
    }
}

pub(crate) fn text(cell: &Data) -> String {
    match cell {
        Data::Empty => String::new(),
        Data::String(text) => text.clone(),
        Data::Float(number) if number.fract() == 0.0 && number.abs() < 1e15 => {
            format!("{}", *number as i64)
        }
        other => other.to_string(),
    }
}

fn sheet(
    workbook: &mut calamine::Sheets<std::io::BufReader<std::fs::File>>,
    name: &str,
) -> Result<Option<Sheet>> {
    let Some(found) = workbook
        .sheet_names()
        .into_iter()
        .find(|sheet| sheet.trim().eq_ignore_ascii_case(name))
    else {
        return Ok(None);
    };
    let range = workbook
        .worksheet_range(&found)
        .with_context(|| format!("Reading the {name} sheet"))?;
    let mut rows = range
        .rows()
        .map(|row| row.iter().map(text).collect::<Vec<_>>())
        .filter(|row| row.iter().any(|cell| !cell.trim().is_empty()));
    let Some(header) = rows.next() else {
        return Ok(Some(Sheet {
            columns: BTreeMap::new(),
            headers: Vec::new(),
            rows: Vec::new(),
        }));
    };
    let mut columns = BTreeMap::new();
    for (index, name) in header.iter().enumerate() {
        let name = name.trim().to_lowercase();
        if !name.is_empty() {
            columns.entry(name).or_insert(index);
        }
    }
    Ok(Some(Sheet {
        columns,
        headers: header,
        rows: rows.collect(),
    }))
}

/// A survey row's type: what it records, and its choice list.
fn kind_of(written: &str) -> Option<(FieldKind, Option<String>)> {
    let words: Vec<&str> = written.split_whitespace().collect();
    let first = words.first().copied().unwrap_or_default().to_lowercase();
    let list = || {
        words
            .get(1)
            .filter(|list| !list.eq_ignore_ascii_case("or_other"))
            .map(|list| (*list).to_owned())
    };
    let kind = match first.as_str() {
        "select_one" => return Some((FieldKind::SelectOne, list())),
        "select_multiple" | "rank" => return Some((FieldKind::SelectMultiple, list())),
        // Choices from an attached file: their names, without labels here.
        "select_one_from_file" => FieldKind::SelectOne,
        "select_multiple_from_file" => FieldKind::SelectMultiple,
        "integer" | "int" => FieldKind::Integer,
        "decimal" | "range" => FieldKind::Decimal,
        "date" | "today" => FieldKind::Date,
        "time" => FieldKind::Time,
        "datetime" | "start" | "end" => FieldKind::DateTime,
        "geopoint" | "start-geopoint" => FieldKind::Geopoint,
        "geotrace" => FieldKind::Geotrace,
        "geoshape" => FieldKind::Geoshape,
        "barcode" => FieldKind::Barcode,
        "image" | "audio" | "video" | "file" | "background-audio" | "audit" => FieldKind::Media,
        "note" => FieldKind::Note,
        // Files for lookups, not answers.
        "xml-external" | "csv-external" => return None,
        _ => FieldKind::Text,
    };
    Some((kind, None))
}

pub(super) fn read(path: &Path) -> Result<Form> {
    let mut workbook = calamine::open_workbook_auto(path)
        .with_context(|| format!("Opening {}", path.display()))?;
    let Some(survey) = sheet(&mut workbook, "survey")? else {
        bail!("The workbook has no survey sheet, so it is not an XLSForm");
    };
    for column in ["type", "name"] {
        if !survey.columns.contains_key(column) {
            bail!("The survey sheet has no {column} column");
        }
    }
    let label_columns = survey.label_columns("label");
    let mut form = Form {
        id: path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default()
            .to_owned(),
        ..Form::default()
    };
    if let Some(settings) = sheet(&mut workbook, "settings")? {
        if let Some(row) = settings.rows.first() {
            let id = settings.cell(row, "form_id");
            let id = if id.is_empty() {
                settings.cell(row, "id_string")
            } else {
                id
            };
            if !id.is_empty() {
                form.id = id.to_owned();
            }
            form.title = settings.cell(row, "form_title").to_owned();
            form.version = settings.cell(row, "version").to_owned();
            let default = settings.cell(row, "default_language");
            if !default.is_empty() {
                form.default_language = Some(default.to_owned());
            }
        }
    }
    if form.title.is_empty() {
        form.title.clone_from(&form.id);
    }
    form.languages = label_columns
        .iter()
        .map(|(language, _)| language.clone())
        .filter(|language| !language.is_empty())
        .collect();

    let mut path: Vec<String> = Vec::new();
    for row in &survey.rows {
        let written = survey.cell(row, "type");
        let name = survey.cell(row, "name");
        let lower = written.to_lowercase().replace(' ', "_");
        match lower.as_str() {
            "begin_group" | "begin_repeat" => {
                if name.is_empty() {
                    bail!("A {written} row has no name");
                }
                path.push(name.to_owned());
                form.fields.push(FormField {
                    path: path.clone(),
                    kind: if lower == "begin_repeat" {
                        FieldKind::Repeat
                    } else {
                        FieldKind::Group
                    },
                    labels: survey.labels(row, &label_columns),
                    choice_list: None,
                    media: None,
                    removed: None,
                    saves_to: None,
                });
                continue;
            }
            "end_group" | "end_repeat" => {
                if path.pop().is_none() {
                    bail!("The survey ends a group or repeat that it didn't begin");
                }
                continue;
            }
            _ => {}
        }
        if written.is_empty() || name.is_empty() {
            continue;
        }
        let Some((kind, choice_list)) = kind_of(written) else {
            continue;
        };
        let mut field_path = path.clone();
        field_path.push(name.to_owned());
        let media = (kind == FieldKind::Media).then_some(match lower.as_str() {
            "image" => MediaKind::Image,
            "audio" | "background-audio" | "background_audio" => MediaKind::Audio,
            "video" => MediaKind::Video,
            _ => MediaKind::File,
        });
        form.fields.push(FormField {
            path: field_path,
            kind,
            labels: survey.labels(row, &label_columns),
            choice_list,
            media,
            removed: None,
            saves_to: None,
        });
    }
    if let Some(choices) = sheet(&mut workbook, "choices")? {
        let list_column = if choices.columns.contains_key("list_name") {
            "list_name"
        } else {
            "list name"
        };
        let label_columns = choices.label_columns("label");
        for row in &choices.rows {
            let list = choices.cell(row, list_column);
            let name = choices.cell(row, "name");
            if list.is_empty() || name.is_empty() {
                continue;
            }
            form.choices
                .entry(list.to_owned())
                .or_default()
                .push(Choice {
                    name: name.to_owned(),
                    labels: choices.labels(row, &label_columns),
                });
        }
    }
    Ok(form)
}
