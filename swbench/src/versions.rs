//! Questions and choices of a form's earlier versions.
//!
//! A new version of a form can take questions out, and choices out of a
//! question. Submissions made before keep their answers, which Central
//! exports when asked. Here the earlier versions' definitions
//! ([`Form::older`]) say what those answers are, so they get their types,
//! labels and choices as others do. Only what holds answers comes back.
use crate::{
    export::{expected_headers, Export, Source},
    form::{Choice, FieldKind, Form, FormField},
};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The form with every question and choice its earlier versions had. The
/// current version's come first; of the earlier ones, the latest's.
struct Merged {
    form: Form,
    /// By question, how many of its choices were there before any earlier
    /// version's were added.
    own_choices: BTreeMap<Vec<String>, usize>,
}

fn merge(form: &Form) -> Merged {
    let mut merged = form.clone();
    merged.older = Vec::new();
    let mut choices: BTreeMap<Vec<String>, Vec<Choice>> = BTreeMap::new();
    let mut own_choices = BTreeMap::new();
    let list = |form: &Form, field: &FormField| -> Option<Vec<Choice>> {
        form.choices.get(field.choice_list.as_deref()?).cloned()
    };
    for field in &form.fields {
        if let Some(list) = list(form, field) {
            own_choices.insert(field.path.clone(), list.len());
            choices.insert(field.path.clone(), list);
        }
    }
    for older in &form.older {
        // Each question goes after the one it followed, or first in its
        // group.
        let mut after: Option<usize> = None;
        for field in &older.fields {
            let known = merged
                .fields
                .iter()
                .position(|known| known.path == field.path);
            let known = known.unwrap_or_else(|| {
                let at = after.map_or(0, |after| after + 1);
                merged.fields.insert(
                    at,
                    FormField {
                        removed: Some(older.version.clone()),
                        ..field.clone()
                    },
                );
                if let Some(list) = list(older, field) {
                    own_choices.insert(field.path.clone(), list.len());
                    choices.insert(field.path.clone(), list);
                }
                at
            });
            after = Some(known);
            if let (Some(have), Some(theirs)) = (choices.get_mut(&field.path), list(older, field)) {
                for choice in theirs {
                    if !have.iter().any(|known| known.name == choice.name) {
                        have.push(choice);
                    }
                }
            }
        }
    }
    for field in &mut merged.fields {
        let Some(list) = choices.remove(&field.path) else {
            continue;
        };
        // A list of the question's own: others may share the form's.
        if field.removed.is_some() || own_choices[&field.path] < list.len() {
            let name = format!("/{}", field.path.join("/"));
            merged.choices.insert(name.clone(), list);
            field.choice_list = Some(name);
        }
    }
    Merged {
        form: merged,
        own_choices,
    }
}

/// Whether an export with removed questions can be told apart: each of its
/// files is of one repeat, and of the form's or an earlier version's.
/// Central names two repeats' files otherwise when they share a name, as
/// when one was moved to another group.
pub fn fits(form: &Form, export: &Export) -> bool {
    let merged = merge(form).form;
    let mut names = BTreeSet::new();
    merged.repeats().all(|repeat| names.insert(repeat.name()))
        && export
            .tables
            .iter()
            .all(|table| table.repeat.is_empty() || names.contains(table.repeat.as_str()))
}

/// The form and export with the removed questions and choices that hold
/// answers (`include`), or without any removed question.
pub fn apply(form: &Form, export: &Export, include: bool) -> (Form, Export) {
    let Merged {
        form: mut merged,
        own_choices,
    } = merge(form);
    // What each file's columns hold.
    let mut answered: BTreeSet<Vec<String>> = BTreeSet::new();
    let mut chosen: HashMap<Vec<String>, BTreeSet<String>> = HashMap::new();
    let mut column_fields: Vec<Vec<Option<Vec<String>>>> = Vec::new();
    for table in &export.tables {
        let repeat = merged
            .repeats()
            .find(|repeat| repeat.name() == table.repeat);
        if let Some(repeat) = repeat {
            if !table.rows.is_empty() {
                answered.insert(repeat.path.clone());
            }
        }
        let expected = expected_headers(&merged, repeat);
        let mut fields = Vec::with_capacity(table.headers.len());
        for (index, header) in table.headers.iter().enumerate() {
            let cells = || {
                table
                    .rows
                    .iter()
                    .filter_map(move |row| row.get(index))
                    .filter(|cell| !cell.trim().is_empty())
            };
            let field = match expected.get(header.as_str()) {
                Some(Source::Field(field) | Source::GeoPart(field, _)) => Some(*field),
                // A removed repeat's count goes with it.
                None => merged.repeats().find(|repeat| {
                    repeat.removed.is_some()
                        && header.rsplit('-').next() == Some(&format!("{}_count", repeat.name()))
                }),
            };
            if let Some(field) = field {
                if field.kind != FieldKind::Repeat && cells().next().is_some() {
                    answered.insert(field.path.clone());
                }
                if own_choices
                    .get(&field.path)
                    .is_some_and(|&own| choices_of(&merged, field).len() > own)
                {
                    let chosen = chosen.entry(field.path.clone()).or_default();
                    for cell in cells() {
                        chosen.extend(cell.split_whitespace().map(str::to_owned));
                    }
                }
            }
            fields.push(field.map(|field| field.path.clone()));
        }
        column_fields.push(fields);
    }

    if !include {
        let kept: BTreeSet<Vec<String>> = form.fields.iter().map(|f| f.path.clone()).collect();
        let export = without(export, &column_fields, |path| kept.contains(path), form);
        let mut form = form.clone();
        form.older = Vec::new();
        return (form, export);
    }

    // Earlier versions' choices that no answer has are left out.
    for field in &merged.fields {
        let Some(own) = own_choices.get(&field.path) else {
            continue;
        };
        let Some(list) = field
            .choice_list
            .as_ref()
            .and_then(|list| merged.choices.get_mut(list))
        else {
            continue;
        };
        if list.len() > *own {
            let chosen = chosen.get(&field.path);
            let mut index = 0;
            list.retain(|choice| {
                index += 1;
                index <= *own || chosen.is_some_and(|chosen| chosen.contains(&choice.name))
            });
        }
    }
    let kept: BTreeSet<Vec<String>> = merged
        .fields
        .iter()
        .filter(|field| {
            field.removed.is_none()
                || answered
                    .iter()
                    .any(|path| path.starts_with(&field.path) && field.kind != FieldKind::Note)
        })
        .map(|field| field.path.clone())
        .collect();
    merged.fields.retain(|field| kept.contains(&field.path));
    let export = without(export, &column_fields, |path| kept.contains(path), &merged);
    (merged, export)
}

fn choices_of<'a>(form: &'a Form, field: &FormField) -> &'a [Choice] {
    field
        .choice_list
        .as_ref()
        .and_then(|list| form.choices.get(list))
        .map_or(&[], Vec::as_slice)
}

/// The export with only the columns whose question is kept, or that are of
/// none, and only `form`'s repeats' files.
fn without(
    export: &Export,
    fields: &[Vec<Option<Vec<String>>>],
    keep: impl Fn(&Vec<String>) -> bool,
    form: &Form,
) -> Export {
    let tables = export
        .tables
        .iter()
        .zip(fields)
        .filter(|(table, _)| {
            table.repeat.is_empty() || form.repeats().any(|repeat| repeat.name() == table.repeat)
        })
        .map(|(table, fields)| {
            let kept: Vec<bool> = fields
                .iter()
                .map(|field| field.as_ref().is_none_or(&keep))
                .collect();
            if kept.iter().all(|&kept| kept) {
                return table.clone();
            }
            let pick = |cells: &Vec<String>| {
                cells
                    .iter()
                    .zip(&kept)
                    .filter(|(_, kept)| **kept)
                    .map(|(cell, _)| cell.clone())
                    .collect()
            };
            let mut table = table.clone();
            table.headers = pick(&table.headers);
            table.rows = table.rows.iter().map(pick).collect();
            table
        })
        .collect();
    Export {
        form_id: export.form_id.clone(),
        tables,
    }
}

/// The removed questions that hold answers in the export, by name.
pub fn removed_questions(form: &Form, export: &Export) -> Vec<String> {
    if form.older.is_empty() {
        return Vec::new();
    }
    apply(form, export, true)
        .0
        .fields
        .iter()
        .filter(|field| field.removed.is_some() && field.kind.holds_answers())
        .map(|field| field.name().to_owned())
        .collect()
}
