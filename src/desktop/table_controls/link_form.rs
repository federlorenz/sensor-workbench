//! **Link dataset**: bring columns into the view from another dataset, by a
//! rule over any columns of the two.
use super::column_edits::TableContext;
use super::column_picker;
use super::TableVersion;
use crate::{
    dataset::FieldKind,
    linked::{
        self, brought_kind, link_matches, DatasetLink, LinkColumn, LinkCounts, LinkPair, LinkRule,
        LinkSummary, Linkable, Several,
    },
    records::ReadCancellation,
    table_view::{ColumnEdit, TimeUnit},
};
use anyhow::{Context, Result};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{mpsc, Arc};

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct LinkForm {
    path: String,
    /// The view saved in the dataset; empty for its whole table.
    view: String,
    pairs: Vec<PairForm>,
    columns: Vec<ColumnForm>,
    several: SeveralForm,
    /// The column that decides which match is first or last.
    by: String,
    #[serde(skip)]
    search: String,
    /// What the dataset offers, read in the background.
    #[serde(skip)]
    other: Option<Task<(String, String), Linkable>>,
    #[serde(skip)]
    check: Option<Task<(DatasetLink, TableVersion), LinkCounts>>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
struct PairForm {
    other: String,
    rule: LinkRule,
    column: String,
    /// How far apart the two may be; empty for any distance.
    within: String,
    unit: TimeUnit,
}

impl Default for PairForm {
    fn default() -> Self {
        Self {
            other: String::new(),
            rule: LinkRule::Equal,
            column: String::new(),
            within: String::new(),
            unit: TimeUnit::Day,
        }
    }
}

/// A column ticked to bring in.
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
struct ColumnForm {
    column: String,
    name: String,
    summary: Option<LinkSummary>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum SeveralForm {
    #[default]
    Stop,
    First,
    Last,
    Summarise,
}

impl SeveralForm {
    const ALL: [Self; 4] = [Self::Stop, Self::First, Self::Last, Self::Summarise];

    fn label(self) -> &'static str {
        match self {
            Self::Stop => "Don't link; tell me",
            Self::First => "Take the first by",
            Self::Last => "Take the last by",
            Self::Summarise => "Summarise them",
        }
    }
}

/// Work done in the background for `made_for`, until something else is
/// wanted.
struct Task<K, T> {
    made_for: K,
    cancel: Arc<ReadCancellation>,
    state: TaskState<T>,
}

enum TaskState<T> {
    Pending(mpsc::Receiver<Result<T>>),
    Done(Result<T, String>),
}

impl<K, T> Drop for Task<K, T> {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl<K, T: Send + 'static> Task<K, T> {
    fn start(made_for: K, work: impl FnOnce() -> Result<T> + Send + 'static) -> Self {
        let cancel = Arc::new(ReadCancellation::default());
        let (send, receive) = mpsc::channel();
        let token = Arc::clone(&cancel);
        std::thread::spawn(move || {
            let _ = send.send(token.run(work));
        });
        Self {
            made_for,
            cancel,
            state: TaskState::Pending(receive),
        }
    }

    /// The result, or a spinner saying `doing` until there is one.
    fn show(&mut self, ui: &mut egui::Ui, doing: &str) -> Option<&Result<T, String>> {
        if let TaskState::Pending(receive) = &self.state {
            let result = match receive.try_recv() {
                Ok(result) => result.map_err(|error| format!("{error:#}")),
                Err(mpsc::TryRecvError::Disconnected) => Err("It stopped.".into()),
                Err(mpsc::TryRecvError::Empty) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(doing);
                    });
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(100));
                    return None;
                }
            };
            self.state = TaskState::Done(result);
        }
        match &self.state {
            TaskState::Done(result) => Some(result),
            TaskState::Pending(_) => None,
        }
    }
}

impl LinkForm {
    pub(super) fn reset(&mut self) {
        // The dataset stays chosen, to link more of it.
        *self = Self {
            path: std::mem::take(&mut self.path),
            view: std::mem::take(&mut self.view),
            other: self.other.take(),
            ..Self::default()
        };
    }

    /// The form, for a table whose columns and types are `columns`; `links`
    /// says how the links it already has matched, and `open` names the other
    /// datasets open and their files.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        idle: bool,
        table: &TableContext<'_>,
        columns: &[(String, FieldKind)],
        links: &[LinkCounts],
        open: &[(String, PathBuf)],
    ) -> Option<Result<ColumnEdit>> {
        for link in links {
            ui.label(format!("Linked: {}", counted(link)));
        }
        if !links.is_empty() {
            ui.separator();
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
                    self.view.clear();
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
        if !open.is_empty() {
            egui::ComboBox::from_id_salt("link_open")
                .selected_text("Open datasets")
                .show_ui(ui, |ui| {
                    for (name, path) in open {
                        if ui
                            .selectable_label(false, name)
                            .on_hover_text(path.display().to_string())
                            .clicked()
                        {
                            self.path = path.display().to_string();
                            self.view.clear();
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
        let made_for = (self.path.trim().to_owned(), self.view.clone());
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
        ui.label("Its table");
        let whole = "(all its data)";
        let chosen = self.view.clone();
        egui::ComboBox::from_id_salt("link_view")
            .selected_text(if chosen.is_empty() { whole } else { &chosen })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.view, String::new(), whole);
                for view in &other.views {
                    ui.selectable_value(&mut self.view, view.clone(), view);
                }
            })
            .response
            .on_hover_text("All its data, or the table of a view saved in it");
        if self.view != chosen {
            self.load();
            return None;
        }
        let kind_there = |name: &str| kind_of(&other.columns, name);
        let kind_here = |name: &str| kind_of(columns, name);
        // Columns another view or dataset had are not offered any more.
        for pair in &mut self.pairs {
            if kind_there(&pair.other).is_none() {
                pair.other.clear();
            }
            if kind_here(&pair.column).is_none() {
                pair.column.clear();
            }
        }
        self.columns
            .retain(|column| kind_there(&column.column).is_some());
        if self.pairs.is_empty() {
            self.pairs.push(PairForm::default());
        }

        ui.separator();
        ui.strong("Match rows where");
        let mut removed = None;
        let several_pairs = self.pairs.len() > 1;
        for (index, pair) in self.pairs.iter_mut().enumerate() {
            ui.push_id(("link_pair", index), |ui| {
                if index > 0 {
                    ui.weak("and");
                }
                ui.label("its column");
                let names = other.columns.iter().map(|(name, _)| name);
                if column_picker(ui, "other", &mut pair.other, names)
                    && pair.column.is_empty()
                    && kind_here(&pair.other).is_some()
                {
                    // A column of the same name is the likely match.
                    pair.column.clone_from(&pair.other);
                }
                egui::ComboBox::from_id_salt("rule")
                    .selected_text(pair.rule.label())
                    .show_ui(ui, |ui| {
                        for rule in LinkRule::ALL {
                            ui.selectable_value(&mut pair.rule, rule, rule.label());
                        }
                    });
                ui.label("this view's column");
                column_picker(
                    ui,
                    "here",
                    &mut pair.column,
                    columns.iter().map(|(name, _)| name),
                );
                if pair.rule != LinkRule::Equal {
                    ui.horizontal(|ui| {
                        ui.label("within");
                        ui.add(
                            egui::TextEdit::singleline(&mut pair.within)
                                .desired_width(50.0)
                                .hint_text("any"),
                        )
                        .on_hover_text("How far apart they may be; empty for any distance");
                        if kind_here(&pair.column).is_some_and(is_time) {
                            egui::ComboBox::from_id_salt("unit")
                                .selected_text(pair.unit.label().to_lowercase())
                                .width(80.0)
                                .show_ui(ui, |ui| {
                                    for unit in TimeUnit::ALL {
                                        let label = unit.label().to_lowercase();
                                        ui.selectable_value(&mut pair.unit, unit, label);
                                    }
                                });
                        }
                    });
                }
                if several_pairs && ui.small_button("Remove").clicked() {
                    removed = Some(index);
                }
            });
        }
        if let Some(index) = removed {
            self.pairs.remove(index);
        }
        if ui.button("Add columns to match").clicked() {
            self.pairs.push(PairForm::default());
        }

        ui.separator();
        ui.strong("If a row matches several");
        egui::ComboBox::from_id_salt("link_several")
            .selected_text(self.several.label())
            .show_ui(ui, |ui| {
                for several in SeveralForm::ALL {
                    ui.selectable_value(&mut self.several, several, several.label());
                }
            });
        if matches!(self.several, SeveralForm::First | SeveralForm::Last) {
            if kind_there(&self.by).is_none() {
                self.by.clear();
            }
            let names = other.columns.iter().map(|(name, _)| name);
            column_picker(ui, "link_by", &mut self.by, names);
        }

        ui.separator();
        ui.strong("Bring in");
        self.choose_columns(ui, columns, other);

        ui.separator();
        let ready = self
            .pairs
            .iter()
            .all(|pair| !pair.other.is_empty() && !pair.column.is_empty())
            && !self.columns.is_empty()
            && (!matches!(self.several, SeveralForm::First | SeveralForm::Last)
                || !self.by.is_empty());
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
                    self.rule(table, columns, other)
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
                    .rule(table, columns, other)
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
                Some(Ok(counts)) => show_counts(ui, counts),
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
        for (index, column) in self.columns.iter_mut().enumerate() {
            ui.push_id(("link_column", index), |ui| {
                ui.add(egui::TextEdit::singleline(&mut column.name).desired_width(f32::INFINITY))
                    .on_hover_text(format!("{} of the dataset", super::heading(&column.column)));
                let kind = kind_of(&other.columns, &column.column);
                if let (SeveralForm::Summarise, Some(kind)) = (self.several, kind) {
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
    fn rule(
        &self,
        table: &TableContext<'_>,
        columns: &[(String, FieldKind)],
        other: &Linkable,
    ) -> Result<DatasetLink> {
        let pairs = self
            .pairs
            .iter()
            .map(|pair| {
                let typed = pair.within.trim();
                let within = if pair.rule == LinkRule::Equal || typed.is_empty() {
                    None
                } else {
                    let amount: f64 = typed
                        .parse()
                        .with_context(|| format!("Read {typed:?} as a number"))?;
                    let time = kind_of(columns, &pair.column).is_some_and(is_time);
                    let unit = if time {
                        pair.unit.milliseconds() as f64
                    } else {
                        1.0
                    };
                    Some(amount * unit)
                };
                Ok(LinkPair {
                    column: pair.column.clone(),
                    other: pair.other.clone(),
                    rule: pair.rule,
                    within,
                })
            })
            .collect::<Result<_>>()?;
        let brought = self
            .columns
            .iter()
            .map(|column| {
                let kind = kind_of(&other.columns, &column.column)
                    .with_context(|| format!("The dataset has no column {:?}", column.column))?;
                let summary = (self.several == SeveralForm::Summarise)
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
            view: (!self.view.is_empty()).then(|| self.view.clone()),
            pairs,
            columns: brought,
            several: match self.several {
                SeveralForm::Stop => Several::Stop,
                SeveralForm::First => Several::First {
                    by: self.by.clone(),
                },
                SeveralForm::Last => Several::Last {
                    by: self.by.clone(),
                },
                SeveralForm::Summarise => Several::Summarise,
            },
        })
    }

    fn start_check(
        &mut self,
        table: &TableContext<'_>,
        columns: &[(String, FieldKind)],
        other: &Linkable,
    ) {
        let link = match self.rule(table, columns, other) {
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
        Self {
            made_for: (
                DatasetLink {
                    dataset: String::new(),
                    view: None,
                    pairs: Vec::new(),
                    columns: Vec::new(),
                    several: Several::Stop,
                },
                version,
            ),
            cancel: Arc::new(ReadCancellation::default()),
            state: TaskState::Done(Err(format!("{error:#}"))),
        }
    }

    fn failed_early(&self) -> bool {
        self.made_for.0.dataset.is_empty()
    }
}

fn kind_of(columns: &[(String, FieldKind)], name: &str) -> Option<FieldKind> {
    columns
        .iter()
        .find(|(column, _)| column == name)
        .map(|&(_, kind)| kind)
}

fn is_time(kind: FieldKind) -> bool {
    matches!(kind, FieldKind::Timestamp | FieldKind::Duration)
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

/// `survey: 120 of 130 rows match`.
fn counted(counts: &LinkCounts) -> String {
    let mut text = format!(
        "{}: {} of {} rows match",
        counts.source, counts.matched, counts.rows
    );
    if counts.unmatched > 0 {
        text += &format!(", {} without a match", counts.unmatched);
    }
    text
}

fn show_counts(ui: &mut egui::Ui, counts: &LinkCounts) {
    ui.label(format!("{}.", counted(counts)));
    if !counts.unmatched_examples.is_empty() {
        ui.weak(format!(
            "Without a match: {}",
            counts.unmatched_examples.join("; ")
        ));
    }
    if counts.several > 0 {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            format!(
                "Rows that match several: {}, such as {}. Match by another column too, or choose what \
                 to do if a row matches several.",
                counts.several,
                counts.several_examples.join("; ")
            ),
        );
    }
}
