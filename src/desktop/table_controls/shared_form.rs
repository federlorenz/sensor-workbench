//! The Filters section's form while the project's links are on: a filter on
//! any of its datasets, which then filters all those linked.
use super::*;
use crate::{
    desktop::link_rule::Task,
    linked::{
        self,
        shared::{range_of, values_of},
        Linkable,
    },
    projects::{Project, ProjectStep},
};
use std::path::PathBuf;

#[derive(Default)]
pub(in crate::desktop) struct SharedForm {
    /// The other dataset chosen to filter; none for the one shown.
    other: Option<Other>,
    /// Whether a filter on the dataset shown is of this view alone.
    pub(super) only_here: bool,
    /// The columns of the dataset shown itself, for its revision.
    own: Option<(String, BTreeSet<String>)>,
}

struct Other {
    dataset: String,
    file: PathBuf,
    columns: Task<(), Linkable>,
    field: String,
    draft: FilterDraft,
    /// The values of the column chosen, once loaded.
    values: Option<Task<String, Vec<Value>>>,
    error: Option<String>,
}

impl Other {
    fn new(dataset: &str, file: PathBuf) -> Self {
        let read = file.clone();
        Self {
            dataset: dataset.to_owned(),
            file,
            columns: Task::start((), move || linked::linkable(&read, None)),
            field: String::new(),
            draft: FilterDraft::default(),
            values: None,
            error: None,
        }
    }

    /// The filter's form. Returns the step it makes.
    fn show(&mut self, ui: &mut egui::Ui) -> Option<ProjectStep> {
        let columns = match self.columns.show(ui, "Reading its columns…")? {
            Ok(linkable) => &linkable.columns,
            Err(error) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
                return None;
            }
        };
        let names: Vec<String> = columns.iter().map(|(name, _)| name.clone()).collect();
        if column_picker(ui, "shared_filter_column", &mut self.field, &names) {
            self.draft = FilterDraft::default();
            self.error = None;
        }
        let (_, kind) = columns.iter().find(|(name, _)| *name == self.field)?;
        let kind = match self.field.as_str() {
            "start" | "end" => FieldKind::Timestamp,
            _ => *kind,
        };
        let field = &self.field;
        self.values = self.values.take().filter(|read| read.made_for == *field);
        let values = match self.values.as_mut().and_then(Task::poll) {
            Some(Ok(values)) => Some(values.as_slice()),
            Some(Err(error)) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
                return None;
            }
            None => None,
        };
        let (can_apply, wanted) = condition_inputs(
            ui,
            ("shared_categories", field),
            kind,
            &mut self.draft,
            values,
        );
        let mut apply = false;
        if can_apply {
            apply = ui.button("Filter all datasets").clicked();
        }
        let made = apply.then(|| {
            let file = self.file.clone();
            condition_of(&self.draft, kind, values, |draft| {
                range_of(
                    &file,
                    field,
                    [&draft.from, &draft.to],
                    draft.include_missing,
                    draft.time_only,
                )
            })
        });
        if wanted {
            if self.values.is_none() {
                let (file, column) = (self.file.clone(), field.clone());
                self.values = Some(Task::start(field.clone(), move || {
                    values_of(&file, &column)
                }));
            }
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
        }
        let mut step = None;
        match made {
            None => {}
            Some(Ok(condition)) => {
                self.error = None;
                step = Some(ProjectStep::AddSharedFilter {
                    dataset: self.dataset.clone(),
                    filter: OwnedFilter {
                        field: self.field.clone(),
                        condition,
                    },
                });
            }
            Some(Err(error)) => self.error = Some(format!("{error:#}")),
        }
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        step
    }
}

impl SharedForm {
    /// The choice of dataset, and the form of a filter on another than the
    /// one shown, `own`. Returns whether that is what shows, and its step.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        project: &Project,
        own: &str,
    ) -> (bool, Option<ProjectStep>) {
        let exists = |other: &Other| project.path_of(&other.dataset).as_ref() == Some(&other.file);
        self.other = self
            .other
            .take()
            .filter(|other| exists(other) && other.dataset != own);
        let mut chosen = self
            .other
            .as_ref()
            .map_or(own, |other| &other.dataset)
            .to_owned();
        ui.horizontal(|ui| {
            ui.label("Dataset");
            egui::ComboBox::from_id_salt("shared_filter_dataset")
                .selected_text(chosen.as_str())
                .show_ui(ui, |ui| {
                    for dataset in project.datasets() {
                        let name = &dataset.name;
                        ui.selectable_value(&mut chosen, name.clone(), name);
                    }
                });
        });
        let now = self.other.as_ref().map_or(own, |other| &other.dataset);
        if chosen != now {
            self.other = project
                .path_of(&chosen)
                .filter(|_| chosen != own)
                .map(|file| Other::new(&chosen, file));
        }
        match &mut self.other {
            None => (false, None),
            Some(other) => (true, other.show(ui)),
        }
    }

    /// Whether a column is of the dataset itself, and not one that the
    /// view's steps make or change, which other views don't have.
    pub(super) fn is_own(
        &mut self,
        revision: &Revision,
        history: &TableHistory,
        field: &str,
    ) -> bool {
        if self.own.as_ref().is_none_or(|(of, _)| *of != revision.id) {
            let whole = whole_table();
            let columns = view_columns(revision, &whole).available;
            self.own = Some((revision.id.clone(), columns.into_iter().collect()));
        }
        let made = history.edits()[..history.cursor()].iter().any(|edit| {
            matches!(edit, TableEdit::ColumnValues { edit }
                if edit.target() == field || edit.added_columns().contains(&field))
        });
        let own = self
            .own
            .as_ref()
            .is_some_and(|(_, own)| own.contains(field));
        own && !made
    }
}

/// A dataset's whole table, as shared filters are worked out on.
pub(super) fn whole_table() -> TableSettings {
    TableSettings {
        layout: TableLayout::Full,
        ..TableSettings::default()
    }
}

/// The inputs of a filter on a column of this kind. Returns whether they
/// make a condition, and whether the column's values are to be loaded.
pub(super) fn condition_inputs(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash,
    kind: FieldKind,
    draft: &mut FilterDraft,
    values: Option<&[Value]>,
) -> (bool, bool) {
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(&mut draft.negative, false, "Positive");
        ui.selectable_value(&mut draft.negative, true, "Negative");
    });
    if matches!(kind, FieldKind::Text | FieldKind::Boolean) {
        if kind == FieldKind::Text {
            ui.checkbox(&mut draft.regex_mode, "Match regex");
        }
        if draft.regex_mode {
            ui.add(egui::TextEdit::singleline(&mut draft.pattern).hint_text("Regular expression"));
            return (!draft.pattern.is_empty(), false);
        }
        let Some(values) = values else {
            ui.weak("Loading categories…");
            return (false, true);
        };
        ui.horizontal_wrapped(|ui| {
            if ui.button("Select all").clicked() {
                draft.hidden.clear();
            }
            if ui.button("Select none").clicked() {
                draft.hidden = values.iter().cloned().collect();
            }
        });
        let row_height = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical()
            .id_salt(salt)
            .max_height(210.0)
            .min_scrolled_height(210.0)
            .auto_shrink([false, true])
            .show_rows(ui, row_height, values.len(), |ui, range| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                for value in &values[range] {
                    let mut shown = !draft.hidden.contains(value);
                    let label = match value {
                        Value::Text(value) => value.as_str(),
                        Value::Bool(true) => "true",
                        Value::Bool(false) => "false",
                        _ => "(Missing)",
                    };
                    if ui.checkbox(&mut shown, label).changed() {
                        if shown {
                            draft.hidden.remove(value);
                        } else {
                            draft.hidden.insert(value.clone());
                        }
                    }
                }
            });
        return (true, false);
    }
    if kind == FieldKind::Timestamp
        && ui
            .checkbox(&mut draft.time_only, "Filter by time of day")
            .changed()
    {
        draft.from.clear();
        draft.to.clear();
    }
    let hint = match kind {
        FieldKind::Timestamp if draft.time_only => "HH:MM or HH:MM:SS",
        FieldKind::Timestamp => "YYYY-MM-DD or date and time",
        FieldKind::Duration => "2:30:00, 1d 02:00:00, 2.5h or 90m",
        FieldKind::Record => "Whole number",
        _ => "Number",
    };
    for (label, value) in [
        ("From (inclusive)", &mut draft.from),
        ("To (inclusive)", &mut draft.to),
    ] {
        ui.label(label);
        ui.add(egui::TextEdit::singleline(value).hint_text(hint));
    }
    ui.checkbox(&mut draft.include_missing, "Include missing values");
    let limited = !draft.from.trim().is_empty() || !draft.to.trim().is_empty();
    (limited || !draft.include_missing, false)
}

/// The condition the inputs make, with `range` for one from a value to
/// another.
pub(super) fn condition_of(
    draft: &FilterDraft,
    kind: FieldKind,
    values: Option<&[Value]>,
    range: impl FnOnce(&FilterDraft) -> Result<Condition>,
) -> Result<Condition> {
    let condition = match kind {
        FieldKind::Text | FieldKind::Boolean if draft.regex_mode => {
            Condition::Regex(draft.pattern.clone())
        }
        FieldKind::Text | FieldKind::Boolean => Condition::SelectedCategories(
            values
                .into_iter()
                .flatten()
                .filter(|value| !draft.hidden.contains(*value))
                .cloned()
                .collect(),
        ),
        _ => range(draft)?,
    };
    Ok(if draft.negative {
        Condition::Negated(Box::new(condition))
    } else {
        condition
    })
}
