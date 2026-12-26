//! **Link dataset**: bring columns into the view from another dataset, by a
//! rule over any columns of the two.
use super::column_edits::TableContext;
use super::TableVersion;
use crate::{
    dataset::FieldKind,
    desktop::link_rule::{counted, kind_of, show_counts, LinkOffers, RuleForm, Sides, Task},
    linked::{
        self, brought_kind, link_matches, DatasetLink, LinkColumn, LinkCounts, LinkSummary,
        Linkable, Several,
    },
    table_view::ColumnEdit,
};
use anyhow::{Context, Result};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct LinkForm {
    path: String,
    #[serde(flatten)]
    rule: RuleForm,
    columns: Vec<ColumnForm>,
    #[serde(skip)]
    search: String,
    /// What the dataset offers, read in the background.
    #[serde(skip)]
    other: Option<Task<(String, String), Linkable>>,
    #[serde(skip)]
    check: Option<Task<(DatasetLink, TableVersion), LinkCounts>>,
}

/// A column ticked to bring in.
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
struct ColumnForm {
    column: String,
    name: String,
    summary: Option<LinkSummary>,
}

impl LinkForm {
    pub(super) fn reset(&mut self) {
        // The dataset stays chosen, to link more of it.
        *self = Self {
            path: std::mem::take(&mut self.path),
            rule: self.rule.cleared(),
            other: self.other.take(),
            ..Self::default()
        };
    }

    /// The form, for a table whose columns and types are `columns`; `links`
    /// says how the links it already has matched, and `offers` are the other
    /// datasets open and the project's links.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        idle: bool,
        table: &TableContext<'_>,
        columns: &[(String, FieldKind)],
        links: &[LinkCounts],
        offers: &LinkOffers,
    ) -> Option<Result<ColumnEdit>> {
        for link in links {
            ui.label(format!("Linked: {}", counted(link, None)));
        }
        if !links.is_empty() {
            ui.separator();
        }
        if !offers.links.is_empty() {
            egui::ComboBox::from_id_salt("link_project")
                .selected_text("Project's links")
                .show_ui(ui, |ui| {
                    for (name, path, rule) in &offers.links {
                        if ui
                            .selectable_label(false, name)
                            .on_hover_text(rule.rule())
                            .clicked()
                        {
                            self.path = path.display().to_string();
                            self.rule = RuleForm::of(rule, columns);
                            self.columns.clear();
                            self.load();
                        }
                    }
                })
                .response
                .on_hover_text("Fill in the form from a link of the project");
        }
        ui.label("Dataset file (.swb)");
        ui.add(
            egui::TextEdit::singleline(&mut self.path)
                .desired_width(f32::INFINITY)
                .hint_text("survey.swb"),
        );
        ui.horizontal(|ui| {
            if ui.button("Browse…").clicked() {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Dataset", &["swb"])
                    .set_title("Link dataset")
                    .pick_file()
                {
                    self.path = path.display().to_string();
                    self.rule.view.clear();
                    self.load();
                }
            }
            if ui
                .add_enabled(!self.path.trim().is_empty(), egui::Button::new("Load"))
                .clicked()
            {
                self.load();
            }
        });
        if !offers.open.is_empty() {
            egui::ComboBox::from_id_salt("link_open")
                .selected_text("Open datasets")
                .show_ui(ui, |ui| {
                    for (name, path) in &offers.open {
                        if ui
                            .selectable_label(false, name)
                            .on_hover_text(path.display().to_string())
                            .clicked()
                        {
                            self.path = path.display().to_string();
                            self.rule.view.clear();
                            self.load();
                        }
                    }
                })
                .response
                .on_hover_text("Link another dataset that is open, as it was last saved");
        }
        let Some(mut task) = self.other.take() else {
            ui.weak(
                "Brings in columns from another saved dataset, matching rows by the columns you \
                 choose, such as household and date.",
            );
            return None;
        };
        let edit = match task.show(ui, "Reading the dataset…") {
            None => None,
            Some(Err(error)) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
                None
            }
            Some(Ok(other)) => self.link(ui, idle, table, columns, other),
        };
        // Unless another view of the dataset was just chosen.
        if self.other.is_none() {
            self.other = Some(task);
        }
        edit
    }

    fn load(&mut self) {
        let made_for = (self.path.trim().to_owned(), self.rule.view.clone());
        let (path, view) = (PathBuf::from(&made_for.0), made_for.1.clone());
        self.check = None;
        self.other = Some(Task::start(made_for, move || {
            linked::linkable(&path, (!view.is_empty()).then_some(&view))
        }));
    }

    /// The rest of the form, once the dataset is read.
    fn link(
        &mut self,
        ui: &mut egui::Ui,
        idle: bool,
        table: &TableContext<'_>,
        columns: &[(String, FieldKind)],
        other: &Linkable,
    ) -> Option<Result<ColumnEdit>> {
        if self.rule.choose_view(ui, "Its table", other) {
            self.load();
            return None;
        }
        let sides = Sides {
            here: "this view's column",
            there: "its column",
            wide: false,
        };
        self.rule.show(ui, &sides, columns, other);
        self.columns
            .retain(|column| kind_of(&other.columns, &column.column).is_some());

        ui.separator();
        ui.strong("Bring in");
        self.choose_columns(ui, columns, other);

        ui.separator();
        let ready = self.rule.is_ready() && !self.columns.is_empty();
        let mut link = None;
        ui.horizontal(|ui| {
            if ui
                .add_enabled(ready, egui::Button::new("Check matches"))
                .on_hover_text("Count the rows that match, without linking")
                .clicked()
            {
                self.start_check(table, columns, other);
            }
            if ui
                .add_enabled(idle && ready, egui::Button::new("Link"))
                .clicked()
            {
                link = Some(
                    self.described(table, columns, other)
                        .map(|link| ColumnEdit::Link {
                            link: Box::new(link),
                        }),
                );
            }
        });
        // A check stands while the form and table do.
        let current = self.check.as_ref().is_some_and(|check| {
            check.made_for.1 == table.version
                && self
                    .described(table, columns, other)
                    .is_ok_and(|rule| rule == check.made_for.0)
        });
        if !current
            && self
                .check
                .as_ref()
                .is_some_and(|check| !check.failed_early())
        {
            self.check = None;
        }
        if let Some(check) = &mut self.check {
            match check.show(ui, "Checking…") {
                None => {}
                Some(Err(error)) => {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                Some(Ok(counts)) => show_counts(ui, counts, None),
            }
        }
        ui.weak(
            "Only this rule is kept, not a copy of the data: the dataset is read again each time, \
             as it was last saved. Rows without a match get blanks.",
        );
        link
    }

    fn choose_columns(
        &mut self,
        ui: &mut egui::Ui,
        columns: &[(String, FieldKind)],
        other: &Linkable,
    ) {
        ui.add(
            egui::TextEdit::singleline(&mut self.search)
                .hint_text("Search columns")
                .desired_width(ui.available_width() - 8.0),
        );
        let search = self.search.trim().to_lowercase();
        let suffix = file_name(&self.path);
        egui::ScrollArea::vertical()
            .id_salt("link_columns")
            .auto_shrink([false, true])
            .min_scrolled_height(200.0)
            .max_height(200.0)
            .show(ui, |ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                for (name, _) in &other.columns {
                    let label = super::heading(name);
                    if !super::super::column_matches(&search, name, label) {
                        continue;
                    }
                    let at = self
                        .columns
                        .iter()
                        .position(|column| column.column == *name);
                    let mut chosen = at.is_some();
                    if !ui.checkbox(&mut chosen, label).changed() {
                        continue;
                    }
                    match at {
                        Some(at) => {
                            self.columns.remove(at);
                        }
                        None => {
                            // A name the view has gets the dataset's added.
                            let taken = kind_of(columns, name).is_some()
                                || crate::model::is_reserved_metadata_name(name);
                            self.columns.push(ColumnForm {
                                column: name.clone(),
                                name: if taken {
                                    format!("{name}_{suffix}")
                                } else {
                                    name.clone()
                                },
                                summary: None,
                            });
                        }
                    }
                }
            });
        if self.columns.is_empty() {
            ui.weak("Tick the columns to bring in.");
            return;
        }
        ui.label("As columns named");
        let summarises = self.rule.summarises();
        for (index, column) in self.columns.iter_mut().enumerate() {
            ui.push_id(("link_column", index), |ui| {
                ui.add(egui::TextEdit::singleline(&mut column.name).desired_width(f32::INFINITY))
                    .on_hover_text(format!("{} of the dataset", super::heading(&column.column)));
                let kind = kind_of(&other.columns, &column.column);
                if let Some(kind) = kind.filter(|_| summarises) {
                    let summary = column.summary.get_or_insert_with(|| default_summary(kind));
                    if brought_kind(kind, Some(*summary)).is_err() {
                        *summary = default_summary(kind);
                    }
                    egui::ComboBox::from_id_salt("summary")
                        .selected_text(summary.label())
                        .show_ui(ui, |ui| {
                            for choice in LinkSummary::for_kind(kind) {
                                ui.selectable_value(summary, choice, choice.label());
                            }
                        });
                }
            });
        }
    }

    /// The link the form describes.
    fn described(
        &self,
        table: &TableContext<'_>,
        columns: &[(String, FieldKind)],
        other: &Linkable,
    ) -> Result<DatasetLink> {
        let brought = self
            .columns
            .iter()
            .map(|column| {
                let kind = kind_of(&other.columns, &column.column)
                    .with_context(|| format!("The dataset has no column {:?}", column.column))?;
                let summary = self
                    .rule
                    .summarises()
                    .then(|| column.summary.unwrap_or_else(|| default_summary(kind)));
                Ok(LinkColumn {
                    column: column.column.clone(),
                    name: column.name.trim().to_owned(),
                    kind: brought_kind(kind, summary)?,
                    summary,
                })
            })
            .collect::<Result<_>>()?;
        Ok(DatasetLink {
            dataset: linked::reference(table.workspace, &PathBuf::from(self.path.trim()))?,
            view: self.rule.view(),
            pairs: self.rule.pairs(columns)?,
            condition: self.rule.condition(),
            columns: brought,
            several: self.rule.several(),
            once: self.rule.once,
            through: Vec::new(),
            joined: false,
        })
    }

    fn start_check(
        &mut self,
        table: &TableContext<'_>,
        columns: &[(String, FieldKind)],
        other: &Linkable,
    ) {
        let link = match self.described(table, columns, other) {
            Ok(link) => link,
            Err(error) => {
                self.check = Some(Task::failed(&error, table.version));
                return;
            }
        };
        let revision = Arc::clone(table.revision);
        let settings = table.settings.clone();
        let workspace = table.workspace.to_path_buf();
        let keep_alive = table.keep_alive.clone();
        self.check = Some(Task::start((link.clone(), table.version), move || {
            let _keep_alive = keep_alive;
            link_matches(&workspace, &revision, &settings, &link)
        }));
    }
}

impl Task<(DatasetLink, TableVersion), LinkCounts> {
    /// A check that could not start, as the form's rule could not be read.
    fn failed(error: &anyhow::Error, version: TableVersion) -> Self {
        Self::failed_with(
            (
                DatasetLink {
                    dataset: String::new(),
                    view: None,
                    pairs: Vec::new(),
                    condition: None,
                    columns: Vec::new(),
                    several: Several::Stop,
                    once: false,
                    through: Vec::new(),
                    joined: false,
                },
                version,
            ),
            format!("{error:#}"),
        )
    }

    fn failed_early(&self) -> bool {
        self.made_for.0.dataset.is_empty()
    }
}

fn default_summary(kind: FieldKind) -> LinkSummary {
    match kind {
        FieldKind::Number | FieldKind::Duration => LinkSummary::Mean,
        _ => LinkSummary::List,
    }
}

/// The file's name, without its folder or extension.
fn file_name(path: &str) -> String {
    std::path::Path::new(path.trim())
        .file_stem()
        .map_or_else(|| "linked".into(), |name| name.to_string_lossy().into())
}
