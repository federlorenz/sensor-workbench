use super::{
    linked_columns::{Here, Pick, Place},
    sidebar_sections, Desktop, Finished, RawTable, SidebarTabColor, Tab, TableRows, ViewDisplay,
};
use crate::{
    dataset::{Condition, FieldKind, Value},
    model::{Revision, ViewPane},
    projects::ProjectStep,
    query::{
        table_calculation_kind, table_cast_options, table_field_kind, table_field_kinds,
        table_filter_kind, table_range_condition, validate_view, view_columns, ViewColumns,
        ViewIndex,
    },
    records,
    table_view::{
        ColumnCast, ColumnEdit, ColumnHighlight, OwnedFilter, Sort, StepPlacement, StepSection,
        StepView, TableEdit, TableHistory, TableLayout, TableSettings, TimeBasis,
    },
};
use anyhow::{Context, Result};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, OnceLock},
};

mod aggregate;
mod assistant_form;
mod column_edits;
mod join_form;
mod link_form;
mod match_form;
mod shared_form;
pub(super) use column_edits::column_reference;
use column_edits::TableContext;
pub(super) use shared_form::SharedForm;
use shared_form::{condition_inputs, condition_of, whole_table};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct TableVersion {
    pub(super) view: u64,
    pub(super) generation: u64,
}

pub(super) struct TableState {
    version: TableVersion,
    pub(super) settings: TableSettings,
    columns: OnceLock<ViewColumns>,
    casts: OnceLock<Vec<(String, &'static [ColumnCast])>>,
    /// Every column the table can read, with its type, for window steps.
    window_columns: OnceLock<Vec<(String, FieldKind)>>,
    field_kinds: OnceLock<Result<Vec<FieldKind>, String>>,
}

impl TableState {
    pub(super) fn columns(&self, revision: &Revision) -> &ViewColumns {
        self.columns
            .get_or_init(|| view_columns(revision, &self.settings))
    }

    pub(super) fn selected_columns(
        &self,
        revision: &Revision,
    ) -> Result<(&[String], &[FieldKind]), &str> {
        let fields = &self
            .columns
            .get_or_init(|| view_columns(revision, &self.settings))
            .selected;
        let kinds = self.field_kinds.get_or_init(|| {
            table_field_kinds(revision, &self.settings, fields)
                .map_err(|error| format!("{error:#}"))
        });
        match kinds {
            Ok(kinds) => Ok((fields, kinds)),
            Err(error) => Err(error),
        }
    }
}

pub(super) struct PreparedTable {
    pub(super) version: TableVersion,
    /// What the table was prepared from, so that it can be kept for its view
    /// in the background and used again while those settings stand.
    pub(super) prepared: Option<super::background::Prepared>,
    pub(super) result: Result<RawTable, String>,
}

pub(super) enum ViewDialog {
    New,
    Save { view: u64, name: String },
    Load { selected: Option<String> },
    Delete { selected: Option<String> },
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum Section {
    Columns,
    AddColumn,
    MapValues,
    CalculateValues,
    CastValues,
    WindowValues,
    JoinTable,
    LinkDataset,
    MatchReadings,
    Aggregate,
    Filters,
    Sort,
    Highlights,
    Info,
    Assistant,
    History,
}

impl Section {
    /// The sidebar section that makes this kind of table step; None for the
    /// table time, set above the sections, and for plot steps.
    fn of(section: StepSection) -> Option<Self> {
        Some(match section {
            StepSection::Columns => Self::Columns,
            StepSection::AddColumn => Self::AddColumn,
            StepSection::MapValues => Self::MapValues,
            StepSection::CastValues => Self::CastValues,
            StepSection::CalculateValues => Self::CalculateValues,
            StepSection::WindowValues => Self::WindowValues,
            StepSection::JoinTable => Self::JoinTable,
            StepSection::LinkDataset => Self::LinkDataset,
            StepSection::MatchReadings => Self::MatchReadings,
            StepSection::Filters => Self::Filters,
            StepSection::Aggregate => Self::Aggregate,
            StepSection::Sort => Self::Sort,
            StepSection::Highlights => Self::Highlights,
            StepSection::Info => Self::Info,
            _ => return None,
        })
    }

    /// The sections in order, each coloured by its group (see [`Self::group`]).
    const TABS: [(Self, &'static str, SidebarTabColor); 16] = {
        use SidebarTabColor::*;
        [
            (Self::Columns, "Columns", Teal),
            (Self::AddColumn, "Add column", Teal),
            (Self::MapValues, "Map column values", Teal),
            (Self::CalculateValues, "Calculate column values", Teal),
            (Self::CastValues, "Cast column values", Teal),
            (Self::WindowValues, "Values over time", Purple),
            (Self::JoinTable, "Join table", Purple),
            (Self::LinkDataset, "Link dataset", Purple),
            (Self::MatchReadings, "Match readings", Purple),
            (Self::Aggregate, "Aggregate", Amber),
            (Self::Filters, "Filters", Amber),
            (Self::Sort, "Sort", Amber),
            (Self::Highlights, "Highlights", Green),
            (Self::Info, "Info", Green),
            (Self::Assistant, "Assistant", Blue),
            (Self::History, "History", Blue),
        ]
    };

    /// The group the section is listed under.
    fn group(self) -> &'static str {
        match self {
            Self::Columns
            | Self::AddColumn
            | Self::MapValues
            | Self::CalculateValues
            | Self::CastValues => "Columns",
            Self::WindowValues | Self::JoinTable | Self::LinkDataset | Self::MatchReadings => {
                "Over time and other tables"
            }
            Self::Aggregate | Self::Filters | Self::Sort => "Rows",
            Self::Highlights | Self::Info => "Look",
            Self::Assistant | Self::History => "Steps",
        }
    }
}

impl Controls {
    /// Open **Link dataset**, where a new view of a project starts.
    pub(super) fn show_link_section(&mut self) {
        self.section = Some(Section::LinkDataset);
    }
}

/// The table sections' names, in order.
#[cfg(test)]
pub(super) fn section_labels() -> [&'static str; 16] {
    Section::TABS.map(|tab| tab.1)
}

#[derive(Default)]
pub(super) struct Controls {
    pub(super) dialog: Option<ViewDialog>,
    section: Option<Section>,
    version: Option<TableVersion>,
    drafts: Drafts,
    inactive_drafts: BTreeMap<u64, Drafts>,
    highlight: HighlightForm,
    info: InfoForm,
    assistant: assistant_form::AssistantForm,
}

/// The Info section's text, as typed: it starts from the view's info text
/// and starts again from it when that changes, by Set, undo or another view.
#[derive(Default)]
struct InfoForm {
    view: u64,
    shown: String,
    text: String,
}

impl InfoForm {
    fn follow(&mut self, view: u64, info: &str) {
        if self.view != view || self.shown != info {
            self.view = view;
            info.clone_into(&mut self.shown);
            info.clone_into(&mut self.text);
        }
    }
}

/// Which cells of a column a new highlight colours.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum HighlightRule {
    #[default]
    WholeColumn,
    /// Numbers, durations and datetimes from one value to another.
    Between,
    /// Text or a true/false value equal to one value.
    Equals,
    /// Text matching a regular expression.
    Matches,
    Missing,
}

impl HighlightRule {
    fn label(self) -> &'static str {
        match self {
            Self::WholeColumn => "Whole column",
            Self::Between => "Values between",
            Self::Equals => "Values equal to",
            Self::Matches => "Text matching",
            Self::Missing => "Missing values",
        }
    }

    /// The rules a column of `kind` can use.
    fn for_kind(kind: FieldKind) -> &'static [Self] {
        match kind {
            FieldKind::Text => &[
                Self::WholeColumn,
                Self::Equals,
                Self::Matches,
                Self::Missing,
            ],
            FieldKind::Boolean => &[Self::WholeColumn, Self::Equals, Self::Missing],
            _ => &[Self::WholeColumn, Self::Between, Self::Missing],
        }
    }
}

/// Colours offered for new highlights in turn: amber, red, green, blue and
/// purple, each readable as a soft tint behind text.
const HIGHLIGHT_COLORS: [[u8; 3]; 5] = [
    [255, 193, 7],
    [229, 57, 53],
    [67, 160, 71],
    [30, 136, 229],
    [142, 36, 170],
];

/// The Highlights section's inputs.
#[derive(Default)]
struct HighlightForm {
    field: String,
    kind: Option<FieldKind>,
    rule: HighlightRule,
    color: Option<[u8; 3]>,
    from: String,
    to: String,
    text: String,
    truth: bool,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Drafts {
    column_order: Vec<String>,
    columns: BTreeSet<String>,
    /// The Columns section's search: only matching columns are listed.
    #[serde(skip)]
    column_search: String,
    filter_field: String,
    #[serde(skip)]
    filter_kind: Option<FieldKind>,
    filter_draft: FilterDraft,
    #[serde(skip)]
    categories: Option<Vec<Value>>,
    sort_field: String,
    descending: bool,
    column_edits: column_edits::ColumnControls,
    aggregate: aggregate::AggregateControls,
}

#[derive(Deserialize, Serialize)]
#[serde(default)]
struct FilterDraft {
    negative: bool,
    hidden: BTreeSet<Value>,
    regex_mode: bool,
    pattern: String,
    from: String,
    to: String,
    include_missing: bool,
    time_only: bool,
}

impl Default for FilterDraft {
    fn default() -> Self {
        Self {
            negative: false,
            hidden: BTreeSet::new(),
            regex_mode: false,
            pattern: String::new(),
            from: String::new(),
            to: String::new(),
            include_missing: true,
            time_only: false,
        }
    }
}

impl Drafts {
    /// The left sidebar's forms at the history's position. Just before a
    /// step (after going back to it), that step's section holds the inputs
    /// it was applied with; after the last applied step, its section is as
    /// right after Apply. Every other section, and every section beside a
    /// plot step, is at its default.
    fn from_history(history: &TableHistory) -> Self {
        let cursor = history.cursor();
        let table_step = |index: usize| {
            history
                .edits()
                .get(index)
                .filter(|edit| !matches!(edit, TableEdit::Plot { .. }))
        };
        if history.restoring_draft_before_edit() {
            return table_step(cursor)
                .map_or_else(Self::default, |edit| Self::saved(history, cursor, edit));
        }
        match cursor
            .checked_sub(1)
            .and_then(|index| table_step(index).map(|edit| (index, edit)))
        {
            Some((index, edit)) => {
                let mut drafts = Self::saved(history, index, edit);
                drafts.reset_after(edit);
                drafts
            }
            None => Self::default(),
        }
    }

    /// The inputs saved with a table step, in its own section only. Steps
    /// saved before only their own section was kept carry every section's
    /// inputs; those without any rebuild an aggregation's from the step.
    fn saved(history: &TableHistory, index: usize, edit: &TableEdit) -> Self {
        let mut drafts = history
            .draft(index)
            .and_then(|snapshot| serde_json::from_str(snapshot.get()).ok())
            .unwrap_or_else(|| {
                let mut drafts = Self::default();
                if let TableEdit::Aggregate { specification } = edit {
                    drafts.aggregate =
                        aggregate::AggregateControls::from_specification(specification);
                }
                drafts
            });
        drafts.keep_only(StepSection::of(edit));
        drafts
    }

    /// A copy holding only one section's inputs, to save with a step.
    fn snapshot(&self, section: StepSection) -> Result<Box<serde_json::value::RawValue>> {
        let mut copy: Self = serde_json::from_value(serde_json::to_value(self)?)?;
        copy.keep_only(section);
        Ok(serde_json::value::to_raw_value(&copy)?)
    }

    /// Clear every section's inputs but this one's.
    fn keep_only(&mut self, section: StepSection) {
        if section != StepSection::Columns {
            self.column_order.clear();
            self.columns.clear();
        }
        if section != StepSection::Filters {
            self.filter_field.clear();
            self.filter_kind = None;
            self.filter_draft = FilterDraft::default();
            self.categories = None;
        }
        if section != StepSection::Sort {
            self.sort_field.clear();
            self.descending = false;
        }
        if section != StepSection::Aggregate {
            self.aggregate = aggregate::AggregateControls::default();
        }
        self.column_edits.keep_only(section);
    }

    fn reset_after(&mut self, edit: &TableEdit) {
        if matches!(edit, TableEdit::Aggregate { .. }) {
            self.aggregate = aggregate::AggregateControls::default();
        }
        match edit {
            TableEdit::Aggregate { .. } | TableEdit::Columns { .. } => {
                self.column_order.clear();
                self.columns.clear();
            }
            TableEdit::AddFilter { .. } => {
                self.filter_field.clear();
                self.filter_draft = FilterDraft::default();
            }
            TableEdit::Sort { .. } => {
                self.sort_field.clear();
                self.descending = false;
            }
            TableEdit::ColumnValues { edit } => self.column_edits.reset_after(edit),
            _ => {}
        }
    }

    fn refresh_columns(&mut self, options: &ViewColumns) {
        if self.column_order.is_empty() {
            self.column_order.clone_from(&options.selected);
            self.columns = options.selected.iter().cloned().collect();
        } else {
            self.column_order
                .retain(|name| options.available.contains(name));
            self.columns.retain(|name| options.available.contains(name));
        }
        let present: BTreeSet<_> = self.column_order.iter().cloned().collect();
        for name in options
            .available
            .iter()
            .filter(|name| !present.contains(*name))
        {
            self.column_order.push(name.clone());
            if options.selected.contains(name) {
                self.columns.insert(name.clone());
            }
        }
    }
}

impl Controls {
    fn select_view(&mut self, version: TableVersion, doc: &crate::model::Document) {
        if self.version == Some(version) {
            return;
        }
        if self
            .version
            .is_none_or(|previous| previous.view != version.view)
        {
            let next = self
                .inactive_drafts
                .remove(&version.view)
                .unwrap_or_else(|| {
                    doc.table_history(version.view)
                        .map_or_else(Drafts::default, Drafts::from_history)
                });
            let previous = std::mem::replace(&mut self.drafts, next);
            if let Some(old) = self
                .version
                .filter(|old| doc.table_history(old.view).is_some())
            {
                self.inactive_drafts.insert(old.view, previous);
            }
            self.inactive_drafts
                .retain(|&view, _| doc.table_history(view).is_some());
        }
        self.drafts.categories = None;
        self.drafts.filter_kind = None;
        self.version = Some(version);
    }
}

// A message made at most once a frame and handled at once: its size does not
// matter, and boxing each step would only add noise at every sidebar control.
#[allow(clippy::large_enum_variant)]
pub(super) enum Action {
    Edit(TableEdit),
    Undo,
    /// Redo the next step, if it still fits.
    Redo,
    /// Redo steps until the last, or one that no longer fits.
    RedoAll,
    /// Remove every step after the current one.
    BreakHistory,
    /// Move to just after this many steps: undo back, or redo forward with
    /// checks.
    JumpTo(usize),
    /// Remove the step at this position.
    Remove(usize),
}

/// The next step to redo, when it no longer fits after the steps before it:
/// its position in the history, and why.
pub(super) type RedoBlock = Option<(usize, String)>;

fn toolbar_icon(
    ui: &mut egui::Ui,
    enabled: bool,
    icon: egui::ImageSource<'static>,
    label: &str,
) -> bool {
    let image = egui::Image::new(icon).fit_to_exact_size(egui::Vec2::splat(20.0));
    let response = ui.add_enabled(
        enabled,
        egui::Button::image(image)
            .image_tint_follows_text_color(true)
            .min_size(egui::Vec2::splat(25.0))
            .frame(false),
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), label)
    });
    response
        .on_hover_text(label)
        .on_disabled_hover_text(label)
        .clicked()
}

pub(super) fn history_buttons(
    ui: &mut egui::Ui,
    idle: bool,
    history: Option<&TableHistory>,
    blocked: &RedoBlock,
) -> Option<Action> {
    let undo = toolbar_icon(
        ui,
        idle && history.is_some_and(|h| h.cursor() > 0),
        egui::include_image!("../../assets/phosphor/arrow-u-up-left.png"),
        &super::shortcuts::with_shortcut(ui.ctx(), "Undo", &super::shortcuts::UNDO),
    );
    let label = match blocked {
        Some((index, reason)) => format!("Redo: step {} cannot be applied. {reason}", index + 1),
        None => super::shortcuts::with_shortcut(ui.ctx(), "Redo", &super::shortcuts::REDO),
    };
    let redo = toolbar_icon(
        ui,
        idle && blocked.is_none() && history.is_some_and(|h| h.cursor() < h.edits().len()),
        egui::include_image!("../../assets/phosphor/arrow-u-up-right.png"),
        &label,
    );
    if undo {
        Some(Action::Undo)
    } else if redo {
        Some(Action::Redo)
    } else {
        None
    }
}

/// The view's steps: applied ones, then undone ones to redo, with the next
/// step marked when it no longer fits, and buttons to redo all or remove the
/// undone steps.
pub(super) fn show_history(
    ui: &mut egui::Ui,
    history: &TableHistory,
    blocked: &RedoBlock,
    idle: bool,
    insert: &mut bool,
) -> Option<Action> {
    let error = ui.visuals().error_fg_color;
    let mut action = None;
    let cursor = history.cursor();
    // Click a step to go to just before it, ready to change or replace it,
    // or End to apply every step.
    for (index, edit) in history.edits().iter().enumerate() {
        let label = format!("{}. {}", index + 1, edit.label());
        let reason = match blocked {
            Some((at, reason)) if *at == index => Some(reason),
            _ => None,
        };
        let text = match reason {
            Some(_) => egui::RichText::new(label).color(error),
            None if index < cursor => egui::RichText::new(label),
            None => egui::RichText::new(label).weak(),
        };
        ui.horizontal_top(|ui| {
            // Long steps wrap rather than run past the sidebar.
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            let remove = ui
                .add_enabled(idle, egui::Button::new("🗑").small().frame(false))
                .on_hover_text(format!("Remove step {}", index + 1));
            if remove.clicked() {
                action = Some(Action::Remove(index));
            }
            let step = ui
                .add_enabled(idle, egui::SelectableLabel::new(index == cursor, text))
                .on_hover_text(format!(
                    "Go to just before step {}, to change or replace it",
                    index + 1
                ));
            if step.clicked() && index != cursor {
                action = Some(Action::JumpTo(index));
            }
        });
        if let Some(reason) = reason {
            ui.indent(index, |ui| {
                ui.colored_label(error, format!("Cannot be applied: {reason}"))
            });
        }
    }
    if !history.edits().is_empty() {
        let end = history.edits().len();
        let response = ui
            .add_enabled(
                idle,
                egui::SelectableLabel::new(cursor == end, egui::RichText::new("End").weak()),
            )
            .on_hover_text("Apply every step, stopping at one that no longer fits");
        if response.clicked() && cursor != end {
            action = Some(Action::JumpTo(end));
        }
    }
    let later = history.edits().len() - history.cursor();
    ui.horizontal_wrapped(|ui| {
        let redo_all = ui
            .add_enabled(
                idle && later > 0 && blocked.is_none(),
                egui::Button::new("Redo all"),
            )
            .on_hover_text("Redo the undone steps in order, stopping at one that no longer fits.");
        if let Some((at, reason)) = blocked {
            redo_all.on_disabled_hover_text(format!("Step {} cannot be applied. {reason}", at + 1));
        } else if redo_all.clicked() {
            action = Some(Action::RedoAll);
        }
        if ui
            .add_enabled(idle && later > 0, egui::Button::new("Break history"))
            .on_hover_text(format!(
                "Remove the {later} step{} after step {}, to start a new history from here.",
                if later == 1 { "" } else { "s" },
                history.cursor()
            ))
            .clicked()
        {
            action = Some(Action::BreakHistory);
        }
    });
    ui.checkbox(insert, "Insert step").on_hover_text(
        "Off: a change applied after undoing replaces the next undone step. On: it is \
         inserted before it instead. Either way, the steps after it stay, to be redone on \
         top of it while they still fit.",
    );
    if later > 0 {
        let step = history.cursor() + 1;
        let hint = if *insert {
            format!("A change is inserted as step {step}.")
        } else {
            format!("A change replaces step {step}.")
        };
        ui.add(egui::Label::new(egui::RichText::new(hint).weak()).wrap());
    }
    action
}

/// What the History section's step buttons asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StepsAction {
    Export,
    Import,
}

/// Buttons to export the view's applied steps, or import steps as a new view.
pub(super) fn steps_buttons(
    ui: &mut egui::Ui,
    history: &TableHistory,
    idle: bool,
) -> Option<StepsAction> {
    ui.separator();
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(history.cursor() > 0, egui::Button::new("Export steps…"))
            .on_hover_text("Save this view's applied table and plot steps as a JSON file.")
            .clicked()
        {
            action = Some(StepsAction::Export);
        }
        if ui
            .add_enabled(idle, egui::Button::new("Import steps…"))
            .on_hover_text("Apply steps from a JSON file to a new view of this dataset.")
            .clicked()
        {
            action = Some(StepsAction::Import);
        }
    });
    action
}

impl Desktop {
    pub(super) fn run_steps_action(&mut self, view: u64, action: StepsAction) {
        let filter = |dialog: rfd::FileDialog| dialog.add_filter("Steps (JSON)", &["json"]);
        let result = match action {
            StepsAction::Export => {
                let picked = filter(rfd::FileDialog::new())
                    .set_title("Export steps")
                    .set_file_name(format!(
                        "{}-steps.json",
                        self.open.view_name.replace(' ', "-")
                    ))
                    .save_file();
                let Some(mut path) = picked else {
                    return;
                };
                if path.extension().is_none() {
                    path.set_extension("json");
                }
                self.export_steps(view, &path)
            }
            StepsAction::Import => {
                let picked = filter(rfd::FileDialog::new())
                    .set_title("Import steps")
                    .pick_file();
                let Some(path) = picked else {
                    return;
                };
                self.import_steps(&path)
            }
        };
        if let Err(error) = result {
            self.show_error(error);
        }
    }

    /// Write the view's applied steps to `path`.
    pub(super) fn export_steps(&mut self, view: u64, path: &std::path::Path) -> Result<()> {
        let history = self
            .open
            .document
            .as_ref()
            .and_then(|doc| doc.table_history(view))
            .context("Open a table view to export its steps")?;
        let steps = crate::steps::Steps::from_history(history);
        std::fs::write(path, steps.to_json()?)
            .with_context(|| format!("Could not write {}", path.display()))?;
        self.error = false;
        self.status = format!(
            "Exported {} steps to {}.",
            steps.steps.len(),
            path.display()
        );
        Ok(())
    }

    /// Apply the steps in `path` to a new view. Steps up to one that cannot
    /// apply to this dataset are kept, and the reason is shown.
    pub(super) fn import_steps(&mut self, path: &std::path::Path) -> Result<()> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("Could not read {}", path.display()))?;
        // Exported figure steps open as a combined figure.
        if self.import_figure_steps(&text, path)? {
            return Ok(());
        }
        // A views file opens each of its views.
        if crate::view_bundle::Views::is_views_file(&text) {
            return self.import_views(path);
        }
        let steps = crate::steps::Steps::from_json(&text)?;
        let revision = self.open.revision.clone().context("Open a dataset first")?;
        let applied = crate::steps::apply(&steps, &revision);
        if applied.applied == 0 && !applied.is_complete() {
            anyhow::bail!("{} No view was created.", applied.summary());
        }
        let doc = self
            .open
            .document
            .as_mut()
            .context("Open a dataset first")?;
        let view = doc.add_table(steps.layout)?;
        *doc.table_history_mut(view)? = applied.history.clone();
        self.activate_view();
        self.table_session = self.table_session.wrapping_add(1);
        let file = path.file_name().map_or_else(
            || path.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
        self.status = format!(
            "Imported {file} as {}. {}",
            self.open.view_name,
            applied.summary()
        );
        self.error = !applied.is_complete() || !applied.plot_issues.is_empty();
        Ok(())
    }

    pub(super) fn finish_table_categories(
        &mut self,
        version: TableVersion,
        field: String,
        result: Result<Vec<Value>>,
    ) {
        if self.table_version() != Some(version)
            || self.open.table_controls.drafts.filter_field != field
        {
            if self.status == "Loading categories…" {
                self.status.clear();
            }
            return;
        }
        self.status = match &result {
            Ok(values) => format!("{} categories found", values.len()),
            Err(error) if error.is::<records::ReadCancelled>() => {
                "Category loading cancelled.".into()
            }
            Err(error) => format!("{error:#}"),
        };
        self.error = result
            .as_ref()
            .is_err_and(|error| !error.is::<records::ReadCancelled>());
        if result.is_err() {
            self.open.table_controls.drafts.filter_field.clear();
            self.open.table_controls.drafts.filter_kind = None;
            self.open.table_controls.drafts.filter_draft = FilterDraft::default();
        }
        self.open.table_controls.drafts.categories = result.ok();
    }

    fn table_version(&self) -> Option<TableVersion> {
        Some(TableVersion {
            view: self.open.document.as_ref()?.active_view(),
            generation: self.table_session,
        })
    }

    pub(super) fn active_table_state(&mut self) -> Option<Arc<TableState>> {
        let version = self.table_version()?;
        if let Some(state) = &self.open.table_state {
            if state.version == version {
                return Some(Arc::clone(state));
            }
        }
        let settings = self
            .open
            .document
            .as_ref()?
            .table_history(version.view)
            .map_or_else(
                || Some(TableSettings::default()),
                |history| history.settings().ok(),
            )?;
        let state = Arc::new(TableState {
            version,
            settings,
            columns: OnceLock::new(),
            casts: OnceLock::new(),
            window_columns: OnceLock::new(),
            field_kinds: OnceLock::new(),
        });
        self.open.table_state = Some(Arc::clone(&state));
        Some(state)
    }

    /// What a table for the current view is prepared from.
    fn prepared_for(&mut self, version: TableVersion) -> Option<super::background::Prepared> {
        let state = self
            .active_table_state()
            .filter(|state| state.version == version)?;
        Some(super::background::Prepared {
            revision: self.open.revision.as_ref()?.id.clone(),
            table: state.settings.clone(),
            plot: None,
        })
    }

    /// Keep the prepared table in the background for its view, if it is
    /// ready.
    pub(super) fn keep_table_in_background(&mut self) {
        let Some(table) = self.open.prepared_table.take() else {
            return;
        };
        if let (Some(prepared), Ok(raw)) = (table.prepared, table.result) {
            let bytes = raw.memory_bytes();
            self.background.keep(
                (self.open.id, table.version.view),
                super::background::Part::Table,
                prepared,
                super::background::Kept::Table(Box::new(raw)),
                bytes,
            );
        }
    }

    /// Show the current view's table from the background, if it was kept
    /// with the view's current settings. Returns whether it was.
    pub(super) fn restore_table_from_background(&mut self) -> bool {
        let Some(version) = self.table_version() else {
            return false;
        };
        let Some(prepared) = self.prepared_for(version) else {
            return false;
        };
        let Some(super::background::Kept::Table(raw)) = self.background.take(
            (self.open.id, version.view),
            super::background::Part::Table,
            &prepared,
        ) else {
            return false;
        };
        self.status = format!("{} matching records", raw.index.row_count());
        self.error = false;
        self.open.prepared_table = Some(PreparedTable {
            version,
            prepared: Some(prepared),
            result: Ok(*raw),
        });
        true
    }

    pub(super) fn prepared_for_current_view(&self) -> Option<&PreparedTable> {
        let version = self.table_version()?;
        self.open
            .prepared_table
            .as_ref()
            .filter(|prepared| prepared.version == version)
    }

    pub(super) fn prepare_table(&mut self, ctx: &egui::Context) {
        if self.job.is_some() || self.table_display() != ViewDisplay::Table {
            return;
        }
        let Some(state) = self.active_table_state() else {
            return;
        };
        if let (Some(doc), Some(revision)) = (&self.open.document, self.open.revision.clone()) {
            let workspace = doc.workspace.clone();
            let keep_workspace = self.open.project_workspace.clone();
            self.preparing_table = true;
            self.run_query(ctx, "Preparing table…", move || {
                let _keep_workspace = keep_workspace;
                let result = ViewIndex::new(&workspace, &revision, &state.settings);
                Ok(Finished::TablePrepared(state.version, result))
            });
        }
    }

    pub(super) fn finish_table(&mut self, version: TableVersion, result: Result<ViewIndex>) {
        if self.table_display() != ViewDisplay::Table || self.table_version() != Some(version) {
            if self.status == "Preparing table…" {
                self.status.clear();
            }
            return;
        }
        self.status = match &result {
            Ok(index) => format!("{} matching records", index.row_count()),
            Err(error) => format!("{error:#}"),
        };
        self.error = result.is_err()
            && !result
                .as_ref()
                .is_err_and(|error| error.is::<records::ReadCancelled>());
        let prepared = self.prepared_for(version);
        self.open.prepared_table = Some(PreparedTable {
            version,
            prepared,
            result: result
                .map(|index| RawTable::with_index(TableRows::View(Box::new(index))))
                .map_err(|error| format!("{error:#}")),
        });
    }

    fn start_calculation(&mut self, ctx: &egui::Context, target: String, expression: String) {
        self.start_table_edit(ctx, "Calculating column…", move |revision, settings| {
            let kind = table_calculation_kind(revision, settings, &expression)?;
            Ok(TableEdit::ColumnValues {
                edit: ColumnEdit::Calculate {
                    target,
                    expression,
                    kind,
                },
            })
        });
    }

    pub(super) fn start_table_edit(
        &mut self,
        ctx: &egui::Context,
        status: &str,
        create_edit: impl FnOnce(&Revision, &TableSettings) -> Result<TableEdit> + Send + 'static,
    ) {
        if self.job.is_some() {
            return;
        }
        let Some(state) = self.active_table_state() else {
            return;
        };
        let (Some(doc), Some(revision)) = (&self.open.document, self.open.revision.clone()) else {
            return;
        };
        let version = state.version;
        let mut history = doc.table_history(version.view).cloned().unwrap_or_default();
        let drafts = serde_json::to_value(&self.open.table_controls.drafts);
        let workspace = doc.workspace.clone();
        let keep_workspace = self.open.project_workspace.clone();
        // Placed as the other steps are: replacing the next undone step
        // unless Insert step is ticked.
        let placement = self.placement();
        self.placed = placed_message(&history, placement);
        let shown = self.step_view();
        self.run_query(ctx, status, move || {
            let _keep_workspace = keep_workspace;
            let edit = create_edit(&revision, &state.settings)?;
            let drafts: Drafts = serde_json::from_value(drafts?)?;
            let draft = drafts.snapshot(StepSection::of(&edit))?;
            history.apply_step_with_draft(edit, draft, placement)?;
            history.set_view(history.cursor() - 1, shown);
            let settings = history.settings()?;
            let index = ViewIndex::new(&workspace, &revision, &settings)?;
            records::check_cancelled()?;
            Ok(Finished::TableEdited(version, history, index))
        });
        ctx.request_repaint();
    }

    pub(super) fn finish_table_edit(
        &mut self,
        version: TableVersion,
        history: TableHistory,
        index: ViewIndex,
    ) {
        if self.table_version() != Some(version) {
            return;
        }
        let applied = history
            .cursor()
            .checked_sub(1)
            .map(|index| history.edits()[index].clone());
        let linked = applied.as_ref().is_some_and(|edit| edit.link().is_some());
        if let Err(error) = self.install_table_history(version.view, history, applied.into()) {
            self.show_error(error);
            return;
        }
        if self.projects.columns.arrived() && linked {
            self.keep_linked_view(version.view);
        }
        if self.table_display() == ViewDisplay::Table {
            self.finish_table(self.table_version().unwrap(), Ok(index));
        } else {
            self.status = format!("{} matching records", index.row_count());
            self.error = false;
        }
        if let Some(placed) = self.placed.take() {
            self.status = format!("{placed} {}", self.status);
        }
    }

    /// Where an applied change goes when undone steps follow it.
    fn placement(&self) -> StepPlacement {
        if self.insert_steps {
            StepPlacement::Insert
        } else {
            StepPlacement::Replace
        }
    }

    pub(super) fn view_toolbar(&mut self, ui: &mut egui::Ui) {
        let doc = self.open.document.as_ref();
        let active = doc.map(|doc| doc.active_view());
        let history = doc
            .filter(|_| self.open.tab == Tab::Table)
            .and_then(|doc| doc.table_history(doc.active_view()));
        let blocked = active
            .filter(|_| history.is_some())
            .and_then(|view| self.redo_block(view));
        let idle = self.job.is_none();
        let mut action = None;
        let selectable = self.selectable_display_view();
        let display = self.table_display();
        let mut cycle = false;
        let mut figure_action = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if toolbar_icon(
                ui,
                idle && (doc.is_some() || self.open.revision.is_some()),
                egui::include_image!("../../assets/toolbar/new.png"),
                "New view",
            ) {
                self.open.table_controls.dialog = Some(ViewDialog::New);
            }
            if toolbar_icon(
                ui,
                idle && doc.is_some(),
                egui::include_image!("../../assets/toolbar/load.png"),
                "Load view",
            ) {
                self.open.table_controls.dialog = Some(ViewDialog::Load { selected: None });
            }
            if toolbar_icon(
                ui,
                idle && doc.is_some()
                    && matches!(self.open.tab, Tab::Table | Tab::Coverage | Tab::Combined),
                egui::include_image!("../../assets/toolbar/save.png"),
                "Save view as…",
            ) {
                self.open.table_controls.dialog = active.map(|view| ViewDialog::Save {
                    view,
                    name: self.open.view_name.clone(),
                });
            }
            if toolbar_icon(
                ui,
                idle && doc.is_some()
                    && self.open.revision.is_some()
                    && self.open.tab == Tab::Table,
                egui::include_image!("../../assets/phosphor/file-csv.png"),
                "Export table as CSV or Parquet…",
            ) {
                self.export_table_requested = true;
            }
            if self.open.tab == Tab::Combined {
                let figure = active.and_then(|view| doc?.figure_history(view));
                if toolbar_icon(
                    ui,
                    idle && figure.is_some_and(|history| history.cursor() > 0),
                    egui::include_image!("../../assets/phosphor/arrow-u-up-left.png"),
                    &super::shortcuts::with_shortcut(ui.ctx(), "Undo", &super::shortcuts::UNDO),
                ) {
                    figure_action = Some(super::combined_view::FigureAction::Undo);
                }
                if toolbar_icon(
                    ui,
                    idle && figure.is_some_and(|history| history.cursor() < history.edits().len()),
                    egui::include_image!("../../assets/phosphor/arrow-u-up-right.png"),
                    &super::shortcuts::with_shortcut(ui.ctx(), "Redo", &super::shortcuts::REDO),
                ) {
                    figure_action = Some(super::combined_view::FigureAction::Redo);
                }
            } else {
                action = history_buttons(ui, idle, history, &blocked);
            }
            if selectable.is_some() {
                cycle = toolbar_icon(
                    ui,
                    idle || self.preparing_table,
                    egui::include_image!("../../assets/toolbar/display.png"),
                    &format!(
                        "Display: {} · Switch to {}",
                        display.label(),
                        display.next().label()
                    ),
                );
            }
        });
        ui.separator();
        if let (Some(view), Some(action)) = (active, action) {
            if let Err(error) = self.apply_table_action(view, action) {
                self.show_error(error);
            }
        }
        if let (Some(view), Some(action)) = (active, figure_action) {
            if let Err(error) = self.apply_figure_action(view, action) {
                self.show_error(error);
            }
        }
        if let Some(view) = selectable.filter(|_| cycle) {
            self.cycle_view_display(view);
        }
    }

    pub(super) fn view_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.open.table_controls.dialog.take() else {
            return;
        };
        let mut activate = false;
        let mut next_dialog = None;
        let deleting = matches!(dialog, ViewDialog::Delete { .. });
        let modal = egui::Modal::new(egui::Id::new("view_dialog")).show(ctx, |ui| {
            ui.set_width(280.0);
            if matches!(dialog, ViewDialog::New) {
                ui.heading("New view");
                /// What an entry of New view opens.
                #[derive(Clone, Copy, PartialEq)]
                enum NewView {
                    Table(TableLayout),
                    Sources,
                    Info,
                    Pane(ViewPane),
                }
                for (label, entry) in [
                    ("Full View", NewView::Table(TableLayout::Full)),
                    ("Simplified View", NewView::Table(TableLayout::Simplified)),
                    ("Sources View", NewView::Sources),
                    ("Info View", NewView::Info),
                    ("Coverages View", NewView::Pane(ViewPane::Coverage)),
                    ("Combined figure…", NewView::Pane(ViewPane::Combined)),
                ] {
                    let enabled = if entry == NewView::Sources {
                        self.open.revision.is_some()
                    } else {
                        self.open.document.is_some()
                    };
                    let button = ui.add_enabled(enabled, egui::Button::new(label));
                    let button = if entry == NewView::Info {
                        button.on_hover_text("The dataset’s info text, to read and change")
                    } else {
                        button
                    };
                    if button.clicked() {
                        let result = match entry {
                            NewView::Pane(ViewPane::Combined) => {
                                self.open_combine_dialog(None);
                                return true;
                            }
                            NewView::Info => {
                                self.open_info();
                                return true;
                            }
                            NewView::Sources => {
                                self.open.sources_open = true;
                                self.open.tab = Tab::Sources;
                                return true;
                            }
                            NewView::Table(layout) => {
                                self.open.document.as_mut().unwrap().add_table(layout)
                            }
                            NewView::Pane(pane) => {
                                self.open.document.as_mut().unwrap().add_view(pane)
                            }
                        };
                        match result {
                            Ok(_) => activate = true,
                            Err(error) => self.show_error(error),
                        }
                        return true;
                    }
                }
                return ui.button("Cancel").clicked();
            }
            let Some(doc) = &mut self.open.document else {
                return true;
            };
            let result = match &mut dialog {
                ViewDialog::New => unreachable!(),
                ViewDialog::Save { view, name } => {
                    ui.heading("Save view as");
                    ui.label("View name");
                    ui.text_edit_singleline(name);
                    let exists = doc.saved_view_names().any(|saved| saved == name.trim());
                    let label = if exists {
                        "Replace saved view"
                    } else {
                        "Save view"
                    };
                    ui.add_enabled(!name.trim().is_empty(), egui::Button::new(label))
                        .clicked()
                        .then(|| {
                            doc.save_view(*view, name, exists)
                                .map(|()| format!("Saved view “{}” in this dataset.", name.trim()))
                        })
                }
                ViewDialog::Load { selected } | ViewDialog::Delete { selected } => {
                    let label = if deleting {
                        "Delete saved view"
                    } else {
                        "Load view"
                    };
                    ui.heading(label);
                    let mut names: Vec<_> = doc.saved_view_names().collect();
                    names.sort_unstable();
                    if names.is_empty() {
                        ui.label("This dataset has no saved views.");
                    } else {
                        egui::ScrollArea::vertical()
                            .max_height(240.0)
                            .show(ui, |ui| {
                                for name in names {
                                    let kind = match doc.saved_table_layout(name) {
                                        Some(TableLayout::Full) => "Full View",
                                        Some(TableLayout::Simplified) => "Simplified View",
                                        Some(TableLayout::Legacy) => "Table",
                                        None if doc.is_saved_figure(name) => "Combined figure",
                                        None => "Coverages View",
                                    };
                                    if ui
                                        .selectable_label(
                                            selected.as_deref() == Some(name),
                                            format!("{name} · {kind}"),
                                        )
                                        .clicked()
                                    {
                                        *selected = Some(name.to_owned());
                                    }
                                }
                            });
                    }
                    let submit = ui.add_enabled(selected.is_some(), egui::Button::new(label));
                    if !deleting
                        && ui
                            .add_enabled(
                                selected.is_some(),
                                egui::Button::new("Delete saved view…"),
                            )
                            .clicked()
                    {
                        next_dialog = Some(ViewDialog::Delete {
                            selected: selected.clone(),
                        });
                        return true;
                    }
                    selected.as_ref().filter(|_| submit.clicked()).map(|name| {
                        if deleting {
                            doc.delete_saved_view(name)
                                .map(|()| format!("Deleted saved view “{name}”."))
                        } else {
                            doc.load_view(name).map(|_| {
                                activate = true;
                                format!("Loaded view “{name}”.")
                            })
                        }
                    })
                }
            };
            match result {
                Some(Ok(status)) => {
                    self.status = status;
                    self.error = false;
                    true
                }
                Some(Err(error)) => {
                    ui.label(format!("{error:#}"));
                    ui.button("Cancel").clicked()
                }
                None => ui.button("Cancel").clicked(),
            }
        });
        if !modal.inner && !modal.should_close() {
            self.open.table_controls.dialog = Some(dialog);
        } else if let Some(next) = next_dialog {
            self.open.table_controls.dialog = Some(next);
            ctx.request_repaint();
        }
        if activate {
            self.activate_view();
        }
    }

    /// The collapsed left sidebar beside a view: a button for each table
    /// section. Returns whether one was chosen, to open the sidebar at.
    pub(super) fn table_rail(&mut self, ui: &mut egui::Ui) -> bool {
        let chosen = super::section_rail(ui, &Section::TABS, |_| false);
        if chosen.is_some() {
            self.open.table_controls.section = chosen;
        }
        chosen.is_some()
    }

    pub(super) fn table_sidebar(&mut self, ui: &mut egui::Ui) {
        let local_status = self.local_status();
        let Some(state) = self.active_table_state() else {
            return;
        };
        let (Some(doc), Some(revision)) = (&self.open.document, &self.open.revision) else {
            return;
        };
        let view = state.version.view;
        let refresh_drafts = self.open.table_controls.version != Some(state.version);
        self.open.table_controls.select_view(state.version, doc);
        if view == 0 {
            if revision.has_local_time() {
                ui.label("Table time: Source local time");
            }
            ui.weak("Use the New icon to open a Full or Simplified View.");
            return;
        }
        let settings = &state.settings;
        let column_options = state
            .columns
            .get_or_init(|| view_columns(revision, settings));
        let fields = &column_options.available;
        let drafts = &mut self.open.table_controls.drafts;
        if refresh_drafts || drafts.column_order.is_empty() {
            drafts.refresh_columns(column_options);
            if !column_options.selected.contains(&drafts.filter_field) {
                drafts.filter_field.clear();
                drafts.filter_draft = FilterDraft::default();
            }
            if !fields.contains(&drafts.sort_field) {
                drafts.sort_field.clear();
                drafts.descending = false;
            }
            drafts.column_edits.retain_fields(&column_options.selected);
        }
        let empty = TableHistory::default();
        let history = doc.table_history(view).unwrap_or(&empty);
        let blocked = self.redo_block(view);
        let mut expanded = self.open.table_controls.section;
        let link_offers = self.link_offers();
        let own = self.project_name_of(&self.open);
        // How the table's links matched, once it is prepared.
        let links = self
            .prepared_for_current_view()
            .and_then(|prepared| prepared.result.as_ref().ok())
            .map_or_else(Vec::new, |table| table.index.links().to_vec());
        let controls = &mut self.open.table_controls.drafts;
        let highlight_form = &mut self.open.table_controls.highlight;
        let info_form = &mut self.open.table_controls.info;
        info_form.follow(view, history.info());
        let assistant_form = &mut self.open.table_controls.assistant;
        if let Some(request) = self.open.planned_requests.remove(&view) {
            assistant_form.set_request(request);
            expanded = Some(Section::Assistant);
        }
        let assistant_settings = &self.app_settings.assistant;
        let mut assistant_access =
            assistant_settings
                .connection
                .is_set()
                .then(|| assistant_form::ModelAccess {
                    connection: &assistant_settings.connection,
                    key: Some(self.assistant_key.trim().to_owned())
                        .filter(|key| !key.is_empty())
                        .or_else(|| assistant_settings.connection.key_from_environment()),
                    style: assistant_settings.style(),
                    local: &local_status,
                });
        let mut assistant_outcome = None;
        let mut action = None;
        let mut steps_action = None;
        let mut column_edit = None;
        let mut linked = None;
        let mut calculation = None;
        let mut aggregation = None;
        let mut load_categories = None;
        // The open project, and the dataset's name in it, while links are on.
        let linked_project = self.projects.project.as_ref().zip(own.as_ref());
        let linked_project = linked_project.filter(|(project, _)| project.links_on());
        let shared_form = &mut self.projects.shared.form;
        let mut shared_step = None;
        let columns_from = &mut self.projects.columns;
        columns_from.follow((self.open.id, view));
        let here = linked_project.map(|(project, own)| Here {
            project,
            map: &self.projects.links.map,
            own,
            workspace: &doc.workspace,
            settings,
            available: fields,
        });
        let mut brought = None;
        let idle = self.job.is_none();
        let mut basis = settings.time_basis;
        ui.horizontal_wrapped(|ui| {
            ui.label("Table time");
            if settings.is_aggregated() {
                ui.label(basis.label())
                    .on_hover_text("Time basis saved by the aggregation. Undo the aggregation to change it.");
            } else {
                // Put the choice under the label when the sidebar is too narrow
                // for both; otherwise the row widens, and clips, the whole sidebar.
                let spacing = ui.spacing();
                let chrome = spacing.icon_width + spacing.icon_spacing + 2.0 * spacing.button_padding.x;
                let combo_width = spacing.combo_width;
                let font = egui::TextStyle::Button.resolve(ui.style());
                let text = ui.fonts(|fonts| {
                    fonts
                        .layout_no_wrap(basis.label().into(), font, egui::Color32::PLACEHOLDER)
                        .size()
                        .x
                });
                if (text + chrome).max(combo_width) > ui.available_size_before_wrap().x {
                    ui.end_row();
                }
                ui.add_enabled_ui(idle, |ui| {
                    egui::ComboBox::from_id_salt("table_time_basis")
                        .selected_text(basis.label())
                        .show_ui(ui, |ui| {
                            for option in [TimeBasis::SourceLocal, TimeBasis::Utc] {
                                ui.selectable_value(&mut basis, option, option.label());
                            }
                        })
                        .response
                        .on_hover_text("Source local time uses each monitor’s zone. Sources with no zone or offset use UTC.");
                });
            }
        });
        if basis != settings.time_basis {
            action = Some(Action::Edit(TableEdit::TimeBasis { basis }));
        }
        if let Some((label, _)) = &self.column_notes {
            let notes = &mut self.app_settings.column_notes;
            if ui.checkbox(notes, label).changed() {
                // Kept for next time; at worst it isn't.
                let _ = self.app_settings.save();
            }
        }
        // What each section holds: how many of the applied steps it made,
        // the columns shown of those there are, and the steps applied.
        let mut steps = std::collections::HashMap::<Section, usize>::new();
        for index in 0..history.cursor() {
            if let Some(section) = history
                .context(index)
                .and_then(|context| Section::of(context.section))
            {
                *steps.entry(section).or_default() += 1;
            }
        }
        let headers = Section::TABS.map(|tab| {
            let section = tab.0;
            let note = match section {
                Section::Columns => Some(format!(
                    "{} of {}",
                    column_options.selected.len(),
                    fields.len()
                )),
                Section::History if history.cursor() < history.edits().len() => {
                    Some(format!("{} of {}", history.cursor(), history.edits().len()))
                }
                Section::History => super::count_note(history.cursor()),
                _ => super::count_note(steps.get(&section).copied().unwrap_or(0)),
            };
            super::SidebarSection::from(tab)
                .note(note)
                .group(section.group())
        });
        sidebar_sections(
            ui,
            ("table_sections", view),
            &mut expanded,
            headers,
            |ui, section| match section {
                Section::Columns => {
                    let mut picks = columns_from.show(ui, Place::Columns, here);
                    let there: Vec<_> = fields.iter().collect();
                    if let Some(name) = picks.arrived("the table", &there) {
                        controls.columns.insert(name);
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut controls.column_search)
                            .hint_text("Search columns")
                            .desired_width(ui.available_width() - 8.0),
                    );
                    let search = controls.column_search.trim().to_lowercase();
                    if picks.elsewhere() {
                        let pick = egui::ScrollArea::vertical()
                            .id_salt("linked_column_choices")
                            .max_height(260.0)
                            .min_scrolled_height(260.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                let shown = |name: &str| controls.columns.contains(name);
                                picks.list(ui, "the table", &search, &FieldKind::ALL, shown)
                            })
                            .inner;
                        match pick {
                            Some(Pick::Add(name)) => {
                                controls.columns.insert(name);
                            }
                            Some(Pick::Remove(name)) => {
                                controls.columns.remove(&name);
                            }
                            None => {}
                        }
                    } else {
                        // The columns listed: all, or those matching the search.
                        let listed: Vec<usize> = (0..controls.column_order.len())
                            .filter(|&index| {
                                let field = &controls.column_order[index];
                                super::column_matches(&search, field, heading(field))
                            })
                            .collect();
                        let (all, none) = if search.is_empty() {
                            ("Select all", "Select none")
                        } else {
                            ("Select matches", "Clear matches")
                        };
                        ui.horizontal_wrapped(|ui| {
                            if ui.button(all).clicked() {
                                for &index in &listed {
                                    controls
                                        .columns
                                        .insert(controls.column_order[index].clone());
                                }
                            }
                            if ui.button(none).clicked() {
                                for &index in &listed {
                                    controls.columns.remove(&controls.column_order[index]);
                                }
                            }
                        });
                        if listed.is_empty() {
                            ui.weak("No column matches.");
                        }
                        let mut moved = None;
                        let row_height = ui.spacing().interact_size.y;
                        egui::ScrollArea::vertical()
                            .id_salt("table_column_choices")
                            .max_height(260.0)
                            .show_rows(ui, row_height, listed.len(), |ui, range| {
                                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                                for &index in &listed[range] {
                                    let field = &controls.column_order[index];
                                    let row = ui
                                        .push_id(field, |ui| {
                                            ui.horizontal(|ui| {
                                                ui.dnd_drag_source(
                                                    ui.id().with("drag"),
                                                    index,
                                                    drag_handle,
                                                )
                                                .response
                                                .on_hover_text("Drag to move the column");
                                                let mut selected = controls.columns.contains(field);
                                                let label = heading(field);
                                                if ui
                                                    .checkbox(&mut selected, label)
                                                    .on_hover_text(label)
                                                    .changed()
                                                {
                                                    if selected {
                                                        controls.columns.insert(field.clone());
                                                    } else {
                                                        controls.columns.remove(field);
                                                    }
                                                }
                                            })
                                            .response
                                        })
                                        .inner;
                                    // Where a dragged column would go: a line at
                                    // this row's top when it moves up, its
                                    // bottom when it moves down.
                                    if let Some(from) = row.dnd_hover_payload::<usize>() {
                                        let y = if *from > index {
                                            row.rect.top()
                                        } else {
                                            row.rect.bottom()
                                        };
                                        ui.painter().hline(
                                            row.rect.x_range(),
                                            y,
                                            egui::Stroke::new(
                                                2.0_f32,
                                                ui.visuals().selection.stroke.color,
                                            ),
                                        );
                                    }
                                    if let Some(from) = row.dnd_release_payload::<usize>() {
                                        moved = Some((*from, index));
                                    }
                                }
                            });
                        if let Some((from, to)) = moved {
                            move_item(&mut controls.column_order, from, to);
                        }
                    }
                    brought = picks.finish(ui);
                    if ui
                        .add_enabled(
                            !controls.columns.is_empty(),
                            egui::Button::new("Apply columns"),
                        )
                        .clicked()
                    {
                        let picked: Vec<_> = controls
                            .column_order
                            .iter()
                            .filter(|field| controls.columns.contains(*field))
                            .cloned()
                            .collect();
                        let choice = (picked != column_options.defaults).then_some(picked);
                        if choice != settings.fields {
                            action = Some(Action::Edit(TableEdit::Columns { fields: choice }));
                        }
                    }
                }
                Section::AddColumn => column_edit = controls.column_edits.add(ui),
                Section::MapValues => {
                    column_edit =
                        controls
                            .column_edits
                            .map(ui, revision, settings, &column_options.selected);
                }
                Section::CalculateValues => {
                    let table = TableContext {
                        revision,
                        settings,
                        version: state.version,
                        columns: &column_options.selected,
                        workspace: &doc.workspace,
                        keep_alive: self.open.project_workspace.clone(),
                    };
                    let mut picks = columns_from.show(ui, Place::Calculate, here);
                    calculation = controls
                        .column_edits
                        .calculate(ui, &mut picks, idle, &table);
                    brought = picks.finish(ui);
                }
                Section::CastValues => {
                    let options = state.casts.get_or_init(|| {
                        table_cast_options(revision, settings, &column_options.selected)
                    });
                    column_edit = controls.column_edits.cast(ui, options).map(Ok);
                }
                Section::MatchReadings => {
                    let columns = state.window_columns.get_or_init(|| {
                        typed_columns(revision, settings, &column_options.available)
                    });
                    column_edit =
                        controls
                            .column_edits
                            .matching
                            .show(ui, columns, settings.is_aggregated());
                }
                Section::JoinTable => {
                    let table = TableContext {
                        revision,
                        settings,
                        version: state.version,
                        columns: &column_options.available,
                        workspace: &doc.workspace,
                        keep_alive: self.open.project_workspace.clone(),
                    };
                    column_edit = controls.column_edits.join.show(ui, idle, &table);
                }
                Section::LinkDataset => {
                    let table = TableContext {
                        revision,
                        settings,
                        version: state.version,
                        columns: &column_options.available,
                        workspace: &doc.workspace,
                        keep_alive: self.open.project_workspace.clone(),
                    };
                    let columns = state.window_columns.get_or_init(|| {
                        typed_columns(revision, settings, &column_options.available)
                    });
                    linked = controls.column_edits.link.show(
                        ui,
                        idle,
                        &table,
                        columns,
                        &links,
                        &link_offers,
                    );
                }
                Section::WindowValues => {
                    let columns = state.window_columns.get_or_init(|| {
                        typed_columns(revision, settings, &column_options.available)
                    });
                    let groups = settings
                        .aggregation()
                        .map(|stage| stage.group_by.as_slice());
                    let mut picks = columns_from.show(ui, Place::Window, here);
                    let options = column_edits::WindowOptions { columns, groups };
                    column_edit = controls.column_edits.window(ui, &mut picks, &options);
                    brought = picks.finish(ui);
                }
                Section::Aggregate => match state.selected_columns(revision) {
                    Ok((fields, kinds)) => {
                        let mut picks = columns_from.show(ui, Place::Aggregate, here);
                        aggregation = controls.aggregate.show(
                            ui,
                            &mut picks,
                            (fields, kinds),
                            idle,
                            !settings.is_aggregated(),
                            settings.time_basis,
                        );
                        brought = picks.finish(ui);
                    }
                    Err(error) => {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                },
                Section::Filters => {
                    // While links are on, a filter may be on another dataset.
                    let mut elsewhere = false;
                    if let Some((project, own)) = linked_project {
                        let (other, step) = shared_form.show(ui, project, own);
                        elsewhere = other;
                        shared_step = step;
                    }
                    if !elsewhere
                        && column_picker(
                            ui,
                            "table_filter_column",
                            &mut controls.filter_field,
                            &column_options.selected,
                        )
                    {
                        controls.filter_draft = FilterDraft::default();
                        controls.categories = None;
                        controls.filter_kind = None;
                    }
                    let field = &controls.filter_field;
                    if !elsewhere && column_options.selected.contains(field) {
                        if controls.filter_kind.is_none() {
                            controls.filter_kind =
                                table_filter_kind(revision, settings, field).ok();
                        }
                        let Some(kind) = controls.filter_kind else {
                            return;
                        };
                        let mut share = false;
                        if linked_project.is_some() {
                            if shared_form.is_own(revision, history, field) {
                                let only_here = &mut shared_form.only_here;
                                if ui
                                    .checkbox(only_here, "Only this view")
                                    .on_hover_text(
                                        "Otherwise it filters every view of this dataset, and \
                                         of those linked to it",
                                    )
                                    .changed()
                                {
                                    // The values to choose from differ.
                                    controls.filter_draft.hidden.clear();
                                    controls.categories = None;
                                }
                                share = !*only_here;
                            } else {
                                ui.weak(
                                    "Only this view: the column is made by the view's steps, so \
                                     others don't have it.",
                                );
                            }
                        }
                        let (can_apply, wanted) = condition_inputs(
                            ui,
                            ("table_categories", field),
                            kind,
                            &mut controls.filter_draft,
                            controls.categories.as_deref(),
                        );
                        if wanted {
                            load_categories = Some((field.clone(), share));
                        }
                        let label = if share {
                            "Filter all datasets"
                        } else {
                            "Apply filter"
                        };
                        if ui
                            .add_enabled(can_apply, egui::Button::new(label))
                            .clicked()
                        {
                            // A shared filter is worked out on the whole
                            // table, on its clock.
                            let whole = whole_table();
                            let on = if share { &whole } else { settings };
                            let result = condition_of(
                                &controls.filter_draft,
                                kind,
                                controls.categories.as_deref(),
                                |draft| {
                                    table_range_condition(
                                        revision,
                                        on,
                                        field,
                                        &draft.from,
                                        &draft.to,
                                        draft.include_missing,
                                        draft.time_only,
                                    )
                                },
                            );
                            match result {
                                Ok(condition) => {
                                    let filter = OwnedFilter {
                                        field: field.clone(),
                                        condition,
                                    };
                                    match linked_project.filter(|_| share) {
                                        Some((_, own)) => {
                                            shared_step = Some(ProjectStep::AddSharedFilter {
                                                dataset: own.clone(),
                                                filter,
                                            });
                                        }
                                        None => {
                                            action =
                                                Some(Action::Edit(TableEdit::AddFilter { filter }));
                                        }
                                    }
                                }
                                Err(error) => {
                                    self.status = format!("{error:#}");
                                    self.error = true;
                                }
                            }
                        }
                    }
                    if let Some((project, _)) = linked_project {
                        if !project.shared_filters().is_empty() {
                            ui.weak("On all linked datasets:");
                            let removed = super::shared_filters::list(ui, project);
                            shared_step = shared_step.take().or(removed);
                        }
                        if !settings.filters.is_empty() {
                            ui.weak("On this view:");
                        }
                    }
                    if !settings.filters.is_empty() {
                        ui.weak("All filters must match.");
                        if settings.filters.iter().any(|filter| filter.field == *field)
                            && ui.button("Show all for this column").clicked()
                        {
                            action = Some(Action::Edit(TableEdit::SetFilter {
                                field: field.clone(),
                                condition: None,
                            }));
                        }
                        for (index, filter) in settings.filters.iter().enumerate() {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(filter_label(filter));
                                if ui
                                    .push_id(index, |ui| ui.small_button("Remove").clicked())
                                    .inner
                                {
                                    action = Some(Action::Edit(TableEdit::RemoveFilter {
                                        index,
                                        filter: None,
                                    }));
                                }
                            });
                        }
                        if ui.button("Clear filters").clicked() {
                            action = Some(Action::Edit(TableEdit::ClearFilters));
                        }
                    }
                }
                Section::Sort => {
                    let mut picks = columns_from.show(ui, Place::Sort, here);
                    let sort_field = &mut controls.sort_field;
                    picks.one(ui, "the sort", &FieldKind::ALL, sort_field, fields);
                    brought = picks.finish(ui);
                    ui.checkbox(&mut controls.descending, "Descending");
                    if ui
                        .add_enabled(
                            !controls.sort_field.is_empty(),
                            egui::Button::new("Apply sort"),
                        )
                        .clicked()
                    {
                        let by = Some(Sort {
                            field: controls.sort_field.clone(),
                            descending: controls.descending,
                        });
                        if by != settings.sort {
                            action = Some(Action::Edit(TableEdit::Sort { by }));
                        }
                    }
                    if ui
                        .add_enabled(settings.sort.is_some(), egui::Button::new("Clear sort"))
                        .clicked()
                    {
                        action = Some(Action::Edit(TableEdit::Sort { by: None }));
                    }
                }
                Section::Highlights => {
                    let form = &mut *highlight_form;
                    let current = history.highlights();
                    let mut picks = columns_from.show(ui, Place::Highlights, here);
                    let changed = picks.one(
                        ui,
                        "the highlight",
                        &FieldKind::ALL,
                        &mut form.field,
                        &column_options.selected,
                    );
                    brought = picks.finish(ui);
                    if changed {
                        form.kind = None;
                        form.rule = HighlightRule::WholeColumn;
                        form.from.clear();
                        form.to.clear();
                        form.text.clear();
                    }
                    let field = form.field.clone();
                    if column_options.selected.contains(&field) {
                        if form.kind.is_none() {
                            form.kind = table_filter_kind(revision, settings, &field).ok();
                        }
                        if let Some(kind) = form.kind {
                            let rules = HighlightRule::for_kind(kind);
                            if !rules.contains(&form.rule) {
                                form.rule = HighlightRule::WholeColumn;
                            }
                            let mut color = form.color.unwrap_or(
                                HIGHLIGHT_COLORS[current.len() % HIGHLIGHT_COLORS.len()],
                            );
                            ui.horizontal_wrapped(|ui| {
                                ui.label("Colour");
                                if ui.color_edit_button_srgb(&mut color).changed() {
                                    form.color = Some(color);
                                }
                            });
                            egui::ComboBox::from_id_salt("table_highlight_rule")
                                .selected_text(form.rule.label())
                                .show_ui(ui, |ui| {
                                    for &rule in rules {
                                        ui.selectable_value(&mut form.rule, rule, rule.label());
                                    }
                                });
                            let ready = match form.rule {
                                HighlightRule::WholeColumn | HighlightRule::Missing => true,
                                HighlightRule::Between => {
                                    let hint = match kind {
                                        FieldKind::Timestamp => "YYYY-MM-DD or date and time",
                                        FieldKind::Duration => "2:30:00, 2.5h or 90m",
                                        _ => "Number",
                                    };
                                    for (label, value) in [
                                        ("From (inclusive)", &mut form.from),
                                        ("To (inclusive)", &mut form.to),
                                    ] {
                                        ui.label(label);
                                        ui.add(egui::TextEdit::singleline(value).hint_text(hint));
                                    }
                                    ui.weak("Leave one empty for no limit on that side.");
                                    !form.from.trim().is_empty() || !form.to.trim().is_empty()
                                }
                                HighlightRule::Equals if kind == FieldKind::Boolean => {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.selectable_value(&mut form.truth, true, "true");
                                        ui.selectable_value(&mut form.truth, false, "false");
                                    });
                                    true
                                }
                                HighlightRule::Equals | HighlightRule::Matches => {
                                    let hint = if form.rule == HighlightRule::Matches {
                                        "Regular expression"
                                    } else {
                                        "Text, exactly as shown"
                                    };
                                    ui.add(
                                        egui::TextEdit::singleline(&mut form.text).hint_text(hint),
                                    );
                                    !form.text.is_empty()
                                }
                            };
                            if ui
                                .add_enabled(ready, egui::Button::new("Add highlight"))
                                .clicked()
                            {
                                let condition = match form.rule {
                                    HighlightRule::WholeColumn => Ok(None),
                                    HighlightRule::Missing => Ok(Some(Condition::IsMissing)),
                                    HighlightRule::Between => table_range_condition(
                                        revision, settings, &field, &form.from, &form.to, false,
                                        false,
                                    )
                                    .map(Some),
                                    HighlightRule::Equals if kind == FieldKind::Boolean => {
                                        Ok(Some(Condition::Eq(Value::Bool(form.truth))))
                                    }
                                    HighlightRule::Equals => {
                                        Ok(Some(Condition::Eq(Value::Text(form.text.clone()))))
                                    }
                                    HighlightRule::Matches => regex::Regex::new(&form.text)
                                        .map(|_| Some(Condition::Regex(form.text.clone())))
                                        .context("Invalid regular expression"),
                                };
                                match condition {
                                    Ok(condition) => {
                                        action = Some(Action::Edit(TableEdit::AddHighlight {
                                            highlight: ColumnHighlight {
                                                field: field.clone(),
                                                color,
                                                condition,
                                            },
                                        }));
                                        form.color = None;
                                    }
                                    Err(error) => {
                                        self.status = format!("{error:#}");
                                        self.error = true;
                                    }
                                }
                            }
                        }
                    }
                    if current.is_empty() {
                        ui.weak(
                            "Colour a column, or only its cells that meet a rule, to find \
                             values at a glance. Highlights change how the table looks, \
                             not its rows, plots or exports, and are saved with the view.",
                        );
                    } else {
                        ui.separator();
                        for (index, highlight) in current.iter().enumerate() {
                            ui.horizontal_wrapped(|ui| {
                                let [r, g, b] = highlight.color;
                                let (rect, _) = ui.allocate_exact_size(
                                    egui::vec2(12.0, 12.0),
                                    egui::Sense::hover(),
                                );
                                ui.painter().rect_filled(
                                    rect,
                                    2.0,
                                    egui::Color32::from_rgb(r, g, b),
                                );
                                // Remove before the label, so that a long
                                // label wraps beside it rather than
                                // squeezing the button.
                                if ui
                                    .push_id(index, |ui| ui.small_button("Remove").clicked())
                                    .inner
                                {
                                    action = Some(Action::Edit(TableEdit::RemoveHighlight {
                                        highlight: highlight.clone(),
                                    }));
                                }
                                let label = highlight_label(highlight);
                                if column_options.selected.contains(&highlight.field) {
                                    ui.label(label);
                                } else {
                                    ui.weak(label).on_hover_text("Not a column of this table");
                                }
                            });
                        }
                        if current.len() > 1 {
                            ui.weak("Where highlights overlap, the later one shows.");
                        }
                        if ui.button("Clear highlights").clicked() {
                            action = Some(Action::Edit(TableEdit::ClearHighlights));
                        }
                    }
                }
                Section::Info => {
                    ui.weak("A note on what this view shows, kept with its steps and shown above its table and plot.");
                    ui.add(
                        egui::TextEdit::multiline(&mut info_form.text)
                            .id_salt("table_info_text")
                            .hint_text("What the view shows, how it was made, what to look for…")
                            .desired_rows(6)
                            .desired_width(f32::INFINITY),
                    );
                    let changed = info_form.text.trim() != info_form.shown;
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .add_enabled(changed, egui::Button::new("Set info"))
                            .on_hover_text("Add a step that sets the view’s info text")
                            .clicked()
                        {
                            action = Some(Action::Edit(TableEdit::Info {
                                text: info_form.text.trim().to_owned(),
                            }));
                        }
                        if ui
                            .add_enabled(changed, egui::Button::new("Revert"))
                            .on_hover_text("Go back to the info text set")
                            .clicked()
                        {
                            info_form.text.clone_from(&info_form.shown);
                        }
                        if ui
                            .add_enabled(
                                !info_form.shown.is_empty(),
                                egui::Button::new("Clear info"),
                            )
                            .on_hover_text("Add a step that removes the view’s info text")
                            .clicked()
                        {
                            action = Some(Action::Edit(TableEdit::Info {
                                text: String::new(),
                            }));
                        }
                    });
                }
                Section::Assistant => {
                    assistant_outcome = assistant_form.show(
                        ui,
                        view,
                        history,
                        revision,
                        assistant_access.take(),
                        (&doc.workspace, &link_offers.links),
                        idle,
                    );
                }
                Section::History => {
                    if let Some(chosen) =
                        show_history(ui, history, &blocked, idle, &mut self.insert_steps)
                    {
                        action = Some(chosen);
                    }
                    steps_action = steps_buttons(ui, history, idle);
                }
            },
        );
        self.open.table_controls.section = expanded;
        if let Some((field, whole)) =
            load_categories.filter(|_| action.is_none() && ui.is_enabled() && self.job.is_none())
        {
            let workspace = doc.workspace.clone();
            let revision = self.open.revision.as_ref().unwrap().clone();
            let keep_alive = self.open.project_workspace.clone();
            let index = self
                .prepared_for_current_view()
                .and_then(|prepared| prepared.result.as_ref().ok())
                .map(|table| table.index.clone());
            self.run_query(ui.ctx(), "Loading categories…", move || {
                let _keep_alive = keep_alive;
                let result = (|| {
                    let values = match index.as_deref() {
                        Some(TableRows::View(index)) if !whole => {
                            index.set_variable(&workspace, &revision, &field)?
                        }
                        // Of the whole dataset for a shared filter, so that it
                        // doesn't depend on this view's own.
                        _ if whole => ViewIndex::new(&workspace, &revision, &whole_table())?
                            .set_variable(&workspace, &revision, &field)?,
                        _ => ViewIndex::new(&workspace, &revision, &state.settings)?
                            .set_variable(&workspace, &revision, &field)?,
                    };
                    Ok(values.into_iter().collect())
                })();
                Ok(Finished::TableCategories(state.version, field, result))
            });
            self.loading_table_categories = true;
            return;
        }
        if let Some(step) = shared_step {
            self.make_project_step(step);
            return;
        }
        if let Some(brought) = brought {
            self.bring_column(ui.ctx(), brought);
            return;
        }
        if let Some(specification) = aggregation {
            self.start_table_edit(ui.ctx(), "Aggregating table…", |_, _| {
                Ok(TableEdit::Aggregate { specification })
            });
            return;
        }
        if let Some((target, expression)) = calculation {
            self.start_calculation(ui.ctx(), target, expression);
            return;
        }
        // A link is worked out before it becomes a step: one that matches
        // several rows does not apply.
        match linked {
            Some(Ok(edit)) => {
                self.start_table_edit(ui.ctx(), "Linking dataset…", move |_, _| {
                    Ok(TableEdit::ColumnValues { edit })
                });
                return;
            }
            Some(Err(error)) => {
                self.show_error(error);
                return;
            }
            None => {}
        }
        if let Some(edit) = column_edit {
            match edit {
                Ok(edit) => action = Some(Action::Edit(TableEdit::ColumnValues { edit })),
                Err(error) => {
                    self.show_error(error);
                    return;
                }
            }
        }
        if let Some(steps) = steps_action {
            self.run_steps_action(view, steps);
            return;
        }
        match assistant_outcome {
            None => {}
            Some(assistant_form::Outcome::Status(message, error)) => {
                self.status = message;
                self.error = error;
            }
            Some(assistant_form::Outcome::Apply(steps)) => {
                if let Err(error) = self.apply_proposal(view, steps) {
                    self.show_error(error);
                }
                return;
            }
            Some(assistant_form::Outcome::StartLocal(model)) => {
                let ctx = ui.ctx().clone();
                self.run_local_action(&ctx, super::local_models_panel::LocalAction::Use(model));
                return;
            }
            Some(assistant_form::Outcome::UndoTo(position)) => {
                if let Err(error) = self.apply_table_action(view, Action::JumpTo(position)) {
                    self.show_error(error);
                }
                // Going back opens the section of the step gone to; the
                // Assistant section stays open instead.
                self.open.table_controls.section = Some(Section::Assistant);
                return;
            }
        }
        if let Some(action) = action {
            if let Err(error) = self.apply_table_action(view, action) {
                self.show_error(error);
            }
        }
    }

    /// Add steps proposed by an assistant after the view's current step,
    /// checked again against the view as it is now.
    pub(super) fn apply_proposal(&mut self, view: u64, steps: Vec<TableEdit>) -> Result<()> {
        let revision = self.open.revision.clone().context("Open a dataset first")?;
        let history = self
            .open
            .document
            .as_ref()
            .and_then(|doc| doc.table_history(view))
            .cloned()
            .context("Open a table view first")?;
        let checked = crate::assistant::check(&history, &revision, &steps);
        let Some(next) = checked.history.clone() else {
            anyhow::bail!("{}", checked.problems().unwrap_or_default());
        };
        let count = steps.len();
        let mut controls = super::plot_controls::Controls::new(next.plot_settings());
        controls.keep_selection(self.open.plot_controls.get(&view));
        self.open.plot_controls.insert(view, controls);
        self.plot_generation = self.plot_generation.wrapping_add(1);
        self.open
            .table_controls
            .assistant
            .applied(view, &next, count);
        self.install_table_history(view, next, DraftsUpdate::Keep)?;
        // Steps that set up a plot show it.
        let plotted = steps
            .iter()
            .any(|step| matches!(step, TableEdit::Plot { .. }));
        if plotted && self.selectable_display_view() == Some(view) {
            self.open.view_displays.insert(view, ViewDisplay::Plot);
            self.hide_table_display();
        }
        self.error = !checked.plot_issues.is_empty();
        self.status = format!(
            "Applied {count} step{} from the assistant's reply.",
            if count == 1 { "" } else { "s" }
        );
        if self.error {
            self.status.push_str(" Plot: ");
            self.status.push_str(&checked.plot_issues.join(" "));
        }
        Ok(())
    }

    /// Whether the view's next step to redo no longer fits, and why.
    pub(super) fn redo_block(&self, view: u64) -> RedoBlock {
        use std::hash::{Hash, Hasher};
        let doc = self.open.document.as_ref()?;
        let history = doc.table_history(view)?;
        let revision = self.open.revision.as_ref()?;
        history.edits().get(history.cursor())?;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (view, &revision.id, serde_json::to_string(history).ok()?).hash(&mut hasher);
        let key = hasher.finish();
        if let Some((checked, block)) = &*self.redo_check.borrow() {
            if *checked == key {
                return block.clone();
            }
        }
        let block = match crate::steps::next_step(history, revision)? {
            Ok(_) => None,
            Err(error) => Some((history.cursor(), format!("{error:#}"))),
        };
        *self.redo_check.borrow_mut() = Some((key, block.clone()));
        block
    }

    /// Move through or change the history: redo one step or all that fit,
    /// jump to a step, remove one, or remove the steps after the current one.
    /// Redone steps are checked first and stop at one that no longer fits.
    fn apply_history_action(&mut self, view: u64, action: Action) -> Result<()> {
        let doc = self.open.document.as_ref().unwrap();
        let mut history = doc.table_history(view).cloned().unwrap_or_default();
        let revision = self.open.revision.as_ref().unwrap();
        let start = history.cursor();
        // Steps whose effect may change: their sidebar sections are restored
        // and, for table steps, the table prepared again.
        let mut affected: Vec<TableEdit> = Vec::new();
        let mut done = String::new();
        let mut redo_limit = 0;
        match action {
            Action::BreakHistory => {
                let removed = history.break_history();
                done = format!(
                    "Removed {removed} step{} after step {start}. ",
                    if removed == 1 { "" } else { "s" }
                );
            }
            Action::Undo if start == 0 => return Ok(()),
            Action::Undo => {
                affected.push(history.edits()[start - 1].clone());
                history.undo();
                done = format!("Moved to before step {start}. ");
            }
            Action::Redo => redo_limit = 1,
            Action::RedoAll => redo_limit = usize::MAX,
            Action::JumpTo(target) if target <= start => {
                affected.extend_from_slice(&history.edits()[target..start]);
                while history.cursor() > target {
                    history.undo();
                }
                done = format!("Moved to before step {}. ", target + 1);
            }
            Action::JumpTo(target) => redo_limit = target - start,
            Action::Remove(index) => {
                let removed = history.edits()[index].clone();
                // The applied steps after it are redone without it.
                affected.extend_from_slice(&history.edits()[index..start.max(index)]);
                redo_limit = history.remove_step(index)?;
                done = format!("Removed step {} ({}). ", index + 1, removed.label());
            }
            Action::Edit(_) => unreachable!(),
        }
        let from = history.cursor();
        let (redone, failure) = crate::steps::redo_steps(&mut history, revision, redo_limit);
        affected.extend_from_slice(&history.edits()[from..from + redone]);
        // Moving through the history shows the step gone to as it was just
        // before it was applied.
        let navigating = matches!(
            action,
            Action::Undo | Action::Redo | Action::RedoAll | Action::JumpTo(_)
        );
        if navigating {
            history.restore_next_draft();
        }
        if !matches!(action, Action::Remove(_) | Action::Undo) {
            done.push_str(&match redone {
                0 => String::new(),
                1 => "Redid 1 step. ".to_owned(),
                count => format!("Redid {count} steps. "),
            });
        }
        if let Action::JumpTo(target) = action {
            if target > start && history.cursor() == target && target < history.edits().len() {
                done.push_str(&format!("Now before step {}. ", target + 1));
            }
        }
        let plot_edits: Vec<_> = affected
            .iter()
            .filter_map(|edit| match edit {
                TableEdit::Plot { edit } => Some(edit.clone()),
                _ => None,
            })
            .collect();
        let table_changed = affected.iter().any(TableEdit::changes_table);
        if !plot_edits.is_empty() {
            let settings = history.plot_settings();
            if plot_edits.iter().all(appearance_only) {
                self.open.plot_display.update_appearance(view, &settings);
            } else {
                self.plot_generation = self.plot_generation.wrapping_add(1);
            }
            if let Some(controls) = self.open.plot_controls.get_mut(&view) {
                for edit in &plot_edits {
                    controls.restore(edit, settings.clone());
                }
            }
        }
        let label = |index: usize| {
            history
                .edits()
                .get(index)
                .map(TableEdit::label)
                .unwrap_or_default()
        };
        let failure = failure.map(|error| {
            let index = from + redone;
            format!(
                "Step {} ({}) cannot be applied: {error:#}",
                index + 1,
                label(index)
            )
        });
        if table_changed {
            self.install_table_history(view, history, DraftsUpdate::Keep)?;
        } else {
            *self
                .open
                .document
                .as_mut()
                .unwrap()
                .table_history_mut(view)? = history;
        }
        if navigating {
            self.show_history_position(view);
        }
        self.error = failure.is_some();
        self.status = match failure {
            Some(failure) => format!("{done}{failure}"),
            None => done.trim_end().to_owned(),
        };
        Ok(())
    }

    pub(super) fn apply_table_action(&mut self, view: u64, action: Action) -> Result<()> {
        if !matches!(action, Action::Edit(_)) {
            return self.apply_history_action(view, action);
        }
        let doc = self.open.document.as_ref().unwrap();
        let mut history = doc.table_history(view).cloned().unwrap_or_default();
        let placement = self.placement();
        let placed =
            placed_message(&history, placement).filter(|_| matches!(action, Action::Edit(_)));
        let Action::Edit(edit) = action else {
            unreachable!()
        };
        let plot = match &edit {
            TableEdit::Plot { edit } => Some(edit.clone()),
            _ => None,
        };
        // Each step keeps what the view showed and only its own section's
        // inputs, to show them again when the history goes back to it.
        let shown = self.step_view();
        if !edit.changes_table() {
            history.apply_step(edit.clone(), placement)?;
        } else {
            let version = self.table_version().unwrap();
            self.open.table_controls.select_view(version, doc);
            let draft = self
                .open
                .table_controls
                .drafts
                .snapshot(StepSection::of(&edit))?;
            history.apply_step_with_draft(edit.clone(), draft, placement)?;
            validate_view(self.open.revision.as_ref().unwrap(), &history.settings()?)?;
        }
        history.set_view(history.cursor() - 1, shown);
        if let Some(edit) = plot {
            let settings = history.plot_settings();
            if appearance_only(&edit) {
                self.open.plot_display.update_appearance(view, &settings);
            } else {
                self.plot_generation = self.plot_generation.wrapping_add(1);
            }
            if let Some(controls) = self.open.plot_controls.get_mut(&view) {
                controls.restore(&edit, settings);
            }
            *self
                .open
                .document
                .as_mut()
                .unwrap()
                .table_history_mut(view)? = history;
            self.status = placed.unwrap_or_else(|| "Plot settings updated.".into());
        } else if !edit.changes_table() {
            // The grid reads the highlights, and the view its info text, from
            // the history; the table's rows stay as they are.
            *self
                .open
                .document
                .as_mut()
                .unwrap()
                .table_history_mut(view)? = history;
            self.status = placed.unwrap_or_else(|| {
                if edit.is_highlight() {
                    "Highlights updated."
                } else {
                    "Info updated."
                }
                .into()
            });
        } else {
            // Only the applied section's form is cleared; others keep their
            // inputs.
            self.install_table_history(view, history, Some(edit).into())?;
            if self.job.is_none() {
                self.status = placed.unwrap_or_else(|| "Table view updated.".into());
            }
        }
        if self.job.is_none() {
            self.error = false;
        }
        Ok(())
    }

    fn install_table_history(
        &mut self,
        view: u64,
        history: TableHistory,
        drafts: DraftsUpdate,
    ) -> Result<()> {
        let version = self.table_version().unwrap();
        self.open
            .table_controls
            .select_view(version, self.open.document.as_ref().unwrap());
        match drafts {
            DraftsUpdate::Keep => {}
            DraftsUpdate::ResetAfter(edit) => self.open.table_controls.drafts.reset_after(&edit),
        }
        *self
            .open
            .document
            .as_mut()
            .unwrap()
            .table_history_mut(view)? = history;
        self.table_session = self.table_session.wrapping_add(1);
        Ok(())
    }

    /// What the central pane shows, as a step records it.
    fn step_view(&self) -> StepView {
        match self.table_display() {
            ViewDisplay::Plot => StepView::Plot,
            ViewDisplay::Table | ViewDisplay::Nothing => StepView::Table,
        }
    }

    /// Show the history's position: the next step as it was just before it
    /// was applied (or, at the end, the last step as right after Apply). Its
    /// section opens with its inputs and the central pane shows what it did
    /// then; every other section is at its default, which for plot sections
    /// is the settings in effect.
    pub(super) fn show_history_position(&mut self, view: u64) {
        let Some(history) = self
            .open
            .document
            .as_ref()
            .and_then(|doc| doc.table_history(view))
            .cloned()
        else {
            return;
        };
        let cursor = history.cursor();
        let before = cursor < history.edits().len();
        let Some(index) = (if before {
            Some(cursor)
        } else {
            cursor.checked_sub(1)
        }) else {
            return;
        };
        let step = history.edits()[index].clone();
        let context = history.context(index).expect("a step at the position");
        if let Some(version) = self.table_version().filter(|version| version.view == view) {
            self.open
                .table_controls
                .select_view(version, self.open.document.as_ref().unwrap());
            self.open.table_controls.drafts = Drafts::from_history(&history);
        }
        let mut controls = super::plot_controls::Controls::new(history.plot_settings());
        controls.keep_selection(self.open.plot_controls.get(&view));
        match &step {
            TableEdit::Plot { edit } => {
                if before {
                    controls.show_step(edit);
                }
                self.open.plot_section = Some(super::plot_controls::Section::of(edit));
            }
            _ => {
                if let Some(section) = Section::of(context.section) {
                    self.open.table_controls.section = Some(section);
                }
            }
        }
        self.open.plot_controls.insert(view, controls);
        if self.selectable_display_view() == Some(view) {
            let display = match context.view {
                StepView::Table => ViewDisplay::Table,
                StepView::Plot => ViewDisplay::Plot,
            };
            self.open.view_displays.insert(view, display);
            if display != ViewDisplay::Table {
                self.hide_table_display();
            }
        }
    }
}

/// How applying or moving through the history changes the left sidebar's
/// forms.
enum DraftsUpdate {
    /// Leave them as they are.
    Keep,
    /// Clear the form of the section that made this step.
    ResetAfter(Box<TableEdit>),
}

impl From<Option<TableEdit>> for DraftsUpdate {
    fn from(edit: Option<TableEdit>) -> Self {
        edit.map_or(Self::Keep, |edit| Self::ResetAfter(Box::new(edit)))
    }
}

/// What applying a change will do when undone steps follow the current one.
fn placed_message(history: &TableHistory, placement: StepPlacement) -> Option<String> {
    (history.cursor() < history.edits().len()).then(|| {
        let step = history.cursor() + 1;
        match placement {
            StepPlacement::Replace => format!("Replaced step {step}."),
            StepPlacement::Insert => format!("Inserted as step {step}."),
        }
    })
}

/// Whether a plot step changes only how the prepared plot is drawn.
fn appearance_only(edit: &crate::plot_view::PlotEdit) -> bool {
    use crate::plot_view::PlotEdit;
    matches!(
        edit,
        PlotEdit::Legend { .. }
            | PlotEdit::Visual { .. }
            | PlotEdit::Canvas { .. }
            | PlotEdit::Panel { .. }
            | PlotEdit::Components { .. }
            | PlotEdit::Axes { .. }
            | PlotEdit::References { .. }
    )
}

pub(super) use crate::table_view::heading;

/// Columns with their types, leaving out any whose type cannot be worked
/// out.
fn typed_columns(
    revision: &Revision,
    settings: &TableSettings,
    available: &[String],
) -> Vec<(String, FieldKind)> {
    table_field_kinds(revision, settings, available)
        .map(|kinds| available.iter().cloned().zip(kinds).collect())
        .unwrap_or_else(|_| {
            available
                .iter()
                .filter_map(|name| {
                    let kind = table_field_kind(revision, settings, name);
                    kind.ok().map(|kind| (name.clone(), kind))
                })
                .collect()
        })
}

pub(super) fn column_picker<'a>(
    ui: &mut egui::Ui,
    id: &str,
    current: &mut String,
    fields: impl IntoIterator<Item = &'a String>,
) -> bool {
    let mut changed = false;
    egui::ComboBox::from_id_salt(id)
        .selected_text(if current.is_empty() {
            "Choose column"
        } else {
            heading(current)
        })
        .show_ui(ui, |ui| {
            let search = super::column_search(ui, id);
            for field in fields {
                if !super::column_matches(&search, field, heading(field)) {
                    continue;
                }
                let selected = current == field;
                if ui.selectable_label(selected, heading(field)).clicked() && !selected {
                    current.clone_from(field);
                    changed = true;
                }
            }
        });
    changed
}

/// The handle a column is dragged by: three short lines.
fn drag_handle(ui: &mut egui::Ui) {
    let size = egui::vec2(12.0, ui.spacing().interact_size.y);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    let color = if response.hovered() {
        ui.visuals().strong_text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    for offset in [-4.0, 0.0, 4.0] {
        let y = rect.center().y + offset;
        ui.painter().hline(
            rect.left() + 1.0..=rect.right() - 1.0,
            y,
            egui::Stroke::new(1.5_f32, color),
        );
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
    }
}

/// Move the item at `from` to `to`, shifting those between.
pub(super) fn move_item<T>(items: &mut Vec<T>, from: usize, to: usize) {
    if from < items.len() && to < items.len() && from != to {
        let item = items.remove(from);
        items.insert(to, item);
    }
}

fn filter_label(filter: &OwnedFilter) -> String {
    condition_label(&filter.field, &filter.condition)
}

/// A highlight as the Highlights section lists it.
fn highlight_label(highlight: &ColumnHighlight) -> String {
    let field = &highlight.field;
    let shown = |value: &Value| crate::query::display_view_cell(field, value.clone());
    match &highlight.condition {
        None => format!("{} · whole column", heading(field)),
        Some(Condition::Range { min, max, .. }) => match (min.as_ref(), max.as_ref()) {
            (Some(min), Some(max)) => {
                format!("{} from {} to {}", heading(field), shown(min), shown(max))
            }
            (Some(min), None) => format!("{} ≥ {}", heading(field), shown(min)),
            (None, Some(max)) => format!("{} ≤ {}", heading(field), shown(max)),
            (None, None) => format!("{} · any value", heading(field)),
        },
        Some(condition) => condition_label(field, condition),
    }
}

fn condition_label(field: &str, condition: &Condition) -> String {
    use Condition::*;
    let (operator, value) = match condition {
        Eq(value) => ("=", value),
        Ne(value) => ("≠", value),
        Lt(value) => ("<", value),
        Le(value) => ("≤", value),
        Gt(value) => (">", value),
        Ge(value) => ("≥", value),
        IsMissing => return format!("{} is missing", heading(field)),
        IsPresent => return format!("{} is present", heading(field)),
        In(_) => return format!("{} is in list", heading(field)),
        SelectedCategories(values) => {
            return format!("{} · {} selected categories", heading(field), values.len())
        }
        Negated(condition) => return format!("Exclude {}", condition_label(field, condition)),
        Categories { hidden } => {
            return format!("{} · {} hidden categories", heading(field), hidden.len())
        }
        Range { time_only, .. } => {
            return format!(
                "{} · {}",
                heading(field),
                if *time_only { "Time of day" } else { "Range" }
            )
        }
        Regex(pattern) => return format!("{} matches {pattern}", heading(field)),
    };
    let value = crate::query::display_view_cell(field, value.clone());
    format!("{} {operator} {value}", heading(field))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::DatasetState;
    use crate::{
        model::{Document, ViewPane},
        table_view::TableLayout,
    };

    #[test]
    fn proposed_steps_apply_after_the_current_step_and_undo_together() -> Result<()> {
        use crate::plot_view::{PlotEdit, PlotGeneral, PlotType};
        let temp = tempfile::tempdir()?;
        let (mut doc, revision) = crate::demo::open(temp.path())?;
        let view = doc.add_table(TableLayout::Full)?;
        let sort = TableEdit::Sort {
            by: Some(Sort {
                field: "site".into(),
                descending: false,
            }),
        };
        doc.table_history_mut(view)?.push(sort.clone())?;
        let mut desktop = Desktop::default();
        desktop.start_document(doc, revision);
        desktop.open.document.as_mut().unwrap().select_view(view);
        desktop.activate_view();
        let plot = TableEdit::Plot {
            edit: PlotEdit::General {
                settings: PlotGeneral {
                    plot_type: PlotType::Line,
                    x: vec!["timestamp".into()],
                    y: vec!["particle-monitor_PM2.5".into()],
                    ..PlotGeneral::default()
                },
            },
        };
        let filter = TableEdit::AddFilter {
            filter: OwnedFilter {
                field: "site".into(),
                condition: Condition::Eq(Value::Text("site-a".into())),
            },
        };
        desktop.apply_proposal(view, vec![filter.clone(), plot.clone()])?;
        let history = desktop
            .open
            .document
            .as_ref()
            .unwrap()
            .table_history(view)
            .unwrap();
        assert_eq!(history.edits(), [sort.clone(), filter.clone(), plot]);
        assert_eq!(
            desktop.status,
            "Applied 2 steps from the assistant's reply."
        );
        assert!(!desktop.error);
        // A plot step shows the plot, and the plot's controls start again
        // from its settings.
        assert_eq!(
            desktop.open.view_displays.get(&view),
            Some(&ViewDisplay::Plot)
        );
        assert!(desktop.open.plot_controls.contains_key(&view));

        // Undoing them goes back to the step before.
        let applied = desktop
            .open
            .table_controls
            .assistant
            .applied_before(view, history);
        assert_eq!(applied, Some(1));
        desktop.apply_table_action(view, Action::JumpTo(1))?;
        let history = desktop
            .open
            .document
            .as_ref()
            .unwrap()
            .table_history(view)
            .unwrap();
        assert_eq!(history.cursor(), 1);
        assert_eq!(
            desktop
                .open
                .table_controls
                .assistant
                .applied_before(view, history),
            None
        );

        // Steps that do not fit are not applied.
        let error = desktop
            .apply_proposal(
                view,
                vec![
                    filter,
                    TableEdit::Sort {
                        by: Some(Sort {
                            field: "wind".into(),
                            descending: false,
                        }),
                    },
                ],
            )
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with("Step 2 (Sort wind (ascending)) does not fit"),
            "{error}"
        );
        let history = desktop
            .open
            .document
            .as_ref()
            .unwrap()
            .table_history(view)
            .unwrap();
        assert_eq!(history.cursor(), 1);
        Ok(())
    }

    #[test]
    fn active_table_state_is_reused_until_the_history_or_view_changes() -> Result<()> {
        let mut doc = Document::new(Default::default(), "test".into());
        let legacy = doc.add_view(ViewPane::Table)?;
        let full = doc.add_table(TableLayout::Full)?;
        let mut desktop = Desktop {
            open: DatasetState {
                document: Some(doc),
                ..Default::default()
            },
            ..Desktop::default()
        };
        let before = desktop.active_table_state().unwrap();
        assert!(Arc::ptr_eq(&before, &desktop.active_table_state().unwrap()));

        let sort = Sort {
            field: "pm25".into(),
            descending: true,
        };
        desktop
            .open
            .document
            .as_mut()
            .unwrap()
            .table_history_mut(full)?
            .push(TableEdit::Sort {
                by: Some(sort.clone()),
            })?;
        desktop.table_session += 1;
        let after = desktop.active_table_state().unwrap();
        assert_eq!(after.settings.sort, Some(sort));
        assert!(!Arc::ptr_eq(&before, &after));

        desktop.open.document.as_mut().unwrap().select_view(legacy);
        let other = desktop.active_table_state().unwrap();
        assert_eq!(other.settings.layout, TableLayout::Legacy);
        assert!(other.settings.sort.is_none());
        Ok(())
    }

    #[test]
    fn a_views_info_text_is_a_step_shown_above_its_table_and_plot() -> Result<()> {
        use crate::{ingest, model::Config};
        use std::path::Path;

        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("cache");
        let config = Config::load(Path::new("demo/schemas.toml"))?;
        let revision = ingest::scan(Path::new("demo/logs"), &workspace, &config)?;
        let mut doc = Document::new(workspace.clone(), revision.id.clone());
        let view = doc.add_table(TableLayout::Full)?;
        let mut desktop = Desktop::default();
        desktop.start_document(doc, revision);
        let info = |desktop: &Desktop| {
            desktop
                .open
                .document
                .as_ref()
                .unwrap()
                .table_history(view)
                .unwrap()
                .info()
                .to_owned()
        };
        let frame = |desktop: &mut Desktop| {
            let ctx = egui::Context::default();
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    desktop.table_sidebar(ui);
                    desktop.view_info(ui);
                });
            });
        };
        frame(&mut desktop);
        assert_eq!(desktop.open.table_controls.info.text, "");
        let session = desktop.table_session;

        desktop.apply_table_action(
            view,
            Action::Edit(TableEdit::Info {
                text: "Readings from the demo logs.".into(),
            }),
        )?;
        assert_eq!(desktop.status, "Info updated.");
        assert_eq!(
            desktop.table_session, session,
            "the table is not prepared again"
        );
        assert_eq!(info(&desktop), "Readings from the demo logs.");
        let history = desktop
            .open
            .document
            .as_ref()
            .unwrap()
            .table_history(view)
            .unwrap();
        assert_eq!(history.context(0).unwrap().section, StepSection::Info);
        // The section's text follows the view's info text, also on undo.
        frame(&mut desktop);
        assert_eq!(
            desktop.open.table_controls.info.text,
            "Readings from the demo logs."
        );
        desktop.open.table_controls.info.text.push_str(" Draft");
        frame(&mut desktop);
        assert_eq!(
            desktop.open.table_controls.info.text,
            "Readings from the demo logs. Draft"
        );
        desktop.apply_table_action(view, Action::Undo)?;
        assert_eq!(info(&desktop), "");
        frame(&mut desktop);
        assert_eq!(desktop.open.table_controls.info.text, "");
        Ok(())
    }

    #[test]
    fn highlights_are_saved_steps_that_colour_cells_without_preparing_the_table() -> Result<()> {
        use crate::{ingest, model::Config, query::ViewIndex};
        use std::path::Path;

        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("cache");
        let config = Config::load(Path::new("demo/schemas.toml"))?;
        let revision = ingest::scan(Path::new("demo/logs"), &workspace, &config)?;
        let mut doc = Document::new(workspace.clone(), revision.id.clone());
        let view = doc.add_table(TableLayout::Full)?;
        let mut desktop = Desktop::default();
        desktop.start_document(doc, revision.clone());
        let history = |desktop: &Desktop| {
            desktop
                .open
                .document
                .as_ref()
                .unwrap()
                .table_history(view)
                .unwrap()
                .clone()
        };
        let pm = "particle-monitor_PM2.5";
        let settings = history(&desktop).settings()?;
        let session = desktop.table_session;

        // The whole column in amber, then readings of 20 µg/m³ or more in
        // red, which shows over the amber.
        let column = ColumnHighlight {
            field: pm.into(),
            color: [255, 193, 7],
            condition: None,
        };
        let high = ColumnHighlight {
            field: pm.into(),
            color: [229, 57, 53],
            condition: Some(crate::query::table_range_condition(
                &revision, &settings, pm, "20", "", false, false,
            )?),
        };
        for highlight in [column.clone(), high.clone()] {
            desktop
                .apply_table_action(view, Action::Edit(TableEdit::AddHighlight { highlight }))?;
            assert_eq!(desktop.status, "Highlights updated.");
            assert!(!desktop.error);
        }
        assert_eq!(
            desktop.table_session, session,
            "the table is not prepared again"
        );
        assert_eq!(
            history(&desktop).highlights(),
            [column.clone(), high.clone()]
        );
        assert_eq!(
            history(&desktop).context(1).unwrap().section,
            StepSection::Highlights
        );

        // Rows read for the grid carry each cell's highlight.
        let index = ViewIndex::new(&workspace, &revision, &settings)?;
        let rows = TableRows::View(Box::new(index));
        let fields: Vec<String> = rows
            .fields()
            .iter()
            .map(|&field| field.to_owned())
            .collect();
        let pm_column = fields.iter().position(|field| field == pm).unwrap();
        let read = rows.read(
            &workspace,
            &revision,
            0..400,
            0..fields.len(),
            &history(&desktop).highlights(),
        )?;
        let (mut amber, mut red) = (0, 0);
        for row in &read {
            for (column, _) in fields.iter().enumerate() {
                let mark = row.highlight(column);
                if column != pm_column {
                    assert_eq!(mark, None);
                    continue;
                }
                match row.cells[column].parse::<f64>() {
                    Ok(value) if value >= 20.0 => {
                        assert_eq!(mark, Some(1));
                        red += 1;
                    }
                    _ => {
                        assert_eq!(mark, Some(0));
                        amber += 1;
                    }
                }
            }
        }
        assert!(amber > 0 && red > 0, "{amber} amber, {red} red");

        // A datetime rule is written as the table shows times (here each
        // source's local time): one reading's time colours that reading.
        let time_column = fields
            .iter()
            .position(|field| field == "timestamp")
            .unwrap();
        let shown = read[5].cells[time_column].clone();
        let at = ColumnHighlight {
            field: "timestamp".into(),
            color: [30, 136, 229],
            condition: Some(crate::query::table_range_condition(
                &revision,
                &settings,
                "timestamp",
                &shown,
                &shown,
                false,
                false,
            )?),
        };
        let marked = rows.read(
            &workspace,
            &revision,
            0..400,
            0..fields.len(),
            std::slice::from_ref(&at),
        )?;
        assert_eq!(marked[5].highlight(time_column), Some(0));
        let matching = marked
            .iter()
            .filter(|row| row.highlight(time_column).is_some())
            .all(|row| row.cells[time_column] == shown);
        assert!(matching);

        // Undone, removed and cleared like any step; kept when saved.
        desktop.apply_table_action(view, Action::Undo)?;
        assert_eq!(
            history(&desktop).highlights(),
            std::slice::from_ref(&column)
        );
        desktop.apply_table_action(view, Action::Redo)?;
        let saved: TableHistory =
            serde_json::from_str(&serde_json::to_string(&history(&desktop))?)?;
        assert_eq!(saved.highlights(), [column.clone(), high.clone()]);
        desktop.apply_table_action(
            view,
            Action::Edit(TableEdit::RemoveHighlight {
                highlight: column.clone(),
            }),
        )?;
        assert_eq!(history(&desktop).highlights(), [high]);
        desktop.apply_table_action(view, Action::Edit(TableEdit::ClearHighlights))?;
        assert!(history(&desktop).highlights().is_empty());
        assert_eq!(desktop.table_session, session);
        Ok(())
    }

    #[test]
    fn calculated_column_only_commits_after_a_successful_uncancelled_job() -> Result<()> {
        use crate::{ingest, model::Config};
        use std::{path::Path, sync::mpsc, time::Duration};

        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("cache");
        let config = Config::load(Path::new("demo/schemas.toml"))?;
        let revision = ingest::scan(Path::new("demo/logs"), &workspace, &config)?;
        let mut doc = Document::new(workspace, revision.id.clone());
        let view = doc.add_table(TableLayout::Full)?;
        let mut desktop = Desktop::default();
        desktop.start_document(doc, revision);
        let version = desktop.table_version().unwrap();
        let ctx = egui::Context::default();
        let deliver = |app: &mut Desktop, cancel: bool| -> Result<()> {
            let result = app
                .job
                .take()
                .unwrap()
                .recv_timeout(Duration::from_secs(5))?;
            if cancel {
                assert!(matches!(&result, Ok(Finished::TableEdited(..))));
                app.query_job.as_ref().unwrap().cancel();
            }
            let (send, receiver) = mpsc::channel();
            send.send(result)?;
            app.job = Some(receiver);
            app.poll();
            Ok(())
        };

        desktop.open.table_controls.drafts = serde_json::from_value(serde_json::json!({
            "column_edits": {"calculation_name": "derived", "expression": " 42 "}
        }))?;
        let draft = serde_json::to_value(&desktop.open.table_controls.drafts)?;
        desktop.start_calculation(&ctx, "derived".into(), "missing_column + 1".into());
        deliver(&mut desktop, false)?;
        assert!(desktop.error);
        assert!(desktop.table_version() == Some(version));

        desktop.start_calculation(&ctx, "derived".into(), "42".into());
        deliver(&mut desktop, true)?;
        assert_eq!(desktop.status, "Operation cancelled.");
        assert!(desktop.table_version() == Some(version));
        assert!(desktop
            .open
            .document
            .as_ref()
            .unwrap()
            .table_history(view)
            .unwrap()
            .edits()
            .is_empty());

        assert_eq!(
            serde_json::to_value(&desktop.open.table_controls.drafts)?,
            draft
        );
        desktop.start_calculation(&ctx, "derived".into(), "42".into());
        deliver(&mut desktop, false)?;
        // A new view shows its table, so the calculated table is shown.
        assert_eq!(desktop.table_display(), ViewDisplay::Table);
        assert!(desktop.prepared_for_current_view().is_some());
        let state = desktop.active_table_state().unwrap();
        assert!(
            view_columns(desktop.open.revision.as_ref().unwrap(), &state.settings)
                .selected
                .iter()
                .any(|field| field == "derived")
        );
        let history = desktop
            .open
            .document
            .as_ref()
            .unwrap()
            .table_history(view)
            .unwrap();
        assert_eq!(history.edits().len(), 1);
        assert_eq!(
            serde_json::to_value(&desktop.open.table_controls.drafts)?,
            serde_json::to_value(Drafts::default())?
        );
        desktop.apply_table_action(view, Action::Undo)?;
        assert_eq!(
            serde_json::to_value(&desktop.open.table_controls.drafts)?,
            draft
        );

        Ok(())
    }

    #[test]
    fn display_switches_per_view_and_cancels_preparation_for_the_plot() -> Result<()> {
        use crate::{ingest, model::Config};
        use std::path::Path;

        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("cache");
        let config = Config::load(Path::new("demo/schemas.toml"))?;
        let revision = ingest::scan(Path::new("demo/logs"), &workspace, &config)?;
        let mut doc = Document::new(workspace, revision.id.clone());
        let full = doc.add_table(TableLayout::Full)?;
        let simplified = doc.add_table(TableLayout::Simplified)?;
        doc.save_view(full, "Detailed", false)?;
        let mut desktop = Desktop::default();
        desktop.start_document(doc, revision);
        let ctx = egui::Context::default();

        // A view starts on its table.
        assert_eq!(desktop.selectable_display_view(), Some(simplified));
        assert_eq!(desktop.table_display(), ViewDisplay::Table);
        desktop.prepare_table(&ctx);
        let token = Arc::clone(desktop.query_job.as_ref().unwrap());
        assert!(desktop.preparing_table);
        // Switching to the plot stops preparing the table.
        desktop.cycle_view_display(simplified);
        assert_eq!(desktop.table_display(), ViewDisplay::Plot);
        assert!(token.requested());
        assert!(desktop.job.is_none() && desktop.open.prepared_table.is_none());
        desktop.prepare_table(&ctx);
        assert!(desktop.job.is_none());
        // The switch toggles between the two.
        desktop.cycle_view_display(simplified);
        assert_eq!(desktop.table_display(), ViewDisplay::Table);
        desktop.cycle_view_display(simplified);
        assert_eq!(desktop.table_display(), ViewDisplay::Plot);

        // Each view keeps its own display; a newly loaded one shows its table.
        desktop.open.document.as_mut().unwrap().select_view(full);
        desktop.activate_view();
        assert_eq!(desktop.table_display(), ViewDisplay::Table);
        let reopened = desktop
            .open
            .document
            .as_mut()
            .unwrap()
            .load_view("Detailed")?;
        desktop.activate_view();
        assert_eq!(desktop.selectable_display_view(), Some(reopened));
        assert_eq!(desktop.table_display(), ViewDisplay::Table);
        desktop
            .open
            .document
            .as_mut()
            .unwrap()
            .select_view(simplified);
        desktop.activate_view();
        assert_eq!(desktop.table_display(), ViewDisplay::Plot);
        desktop.open.document.as_mut().unwrap().select_view(0);
        desktop.activate_view();
        assert_eq!(desktop.selectable_display_view(), None);
        assert_eq!(desktop.table_display(), ViewDisplay::Table);
        Ok(())
    }

    #[test]
    fn evaluate_columns_uses_the_scan_dialog_schemas() -> Result<()> {
        use crate::{ingest, model::Config};
        use std::path::Path;

        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("cache");
        let config = Config::load(Path::new("demo/schemas.toml"))?;
        let revision = ingest::scan(Path::new("demo/logs"), &workspace, &config)?;
        let doc = Document::new(workspace, revision.id.clone());
        let mut desktop = Desktop::default();
        desktop.start_document(doc, revision);

        // The demo schemas have no calculations yet.
        desktop.use_custom_schemas = false;
        desktop.evaluate_columns_now();
        assert!(desktop.error);
        assert!(
            desktop.status.contains("No calculated columns"),
            "{}",
            desktop.status
        );

        // Add one to a copy of the schemas, as the scan dialog points to.
        let text = std::fs::read_to_string("demo/schemas.toml")?;
        let marker = "[[schemas.fields]]";
        let position = text.find(marker).context("demo schema fields")?;
        let calculated = "[[schemas.calculated_columns]]\nname = \"doubled_id_length\"\n\
                          expression = \"2 * 21\"\n\n";
        let edited = format!("{}{calculated}{}", &text[..position], &text[position..]);
        let schemas = temp.path().join("schemas.toml");
        std::fs::write(&schemas, edited)?;
        desktop.use_custom_schemas = true;
        desktop.schemas = schemas.to_string_lossy().into_owned();
        desktop.evaluate_columns_now();
        assert!(!desktop.error, "{}", desktop.status);
        assert!(
            desktop.status.contains("Evaluated doubled_id_length"),
            "{}",
            desktop.status
        );
        let revision = desktop.open.revision.as_ref().unwrap();
        let calculated_sources = revision
            .sources
            .iter()
            .filter(|source| source.tags.get("doubled_id_length").map(String::as_str) == Some("42"))
            .count();
        assert!(calculated_sources > 0);

        // A missing schema folder falls back to the saved calculations.
        desktop.schemas = temp.path().join("missing").to_string_lossy().into_owned();
        desktop.evaluate_columns_now();
        assert!(
            desktop.status.contains("No values changed"),
            "{}",
            desktop.status
        );
        Ok(())
    }

    #[test]
    fn exported_steps_import_as_a_new_view() -> Result<()> {
        use crate::{ingest, model::Config};
        use std::path::Path;

        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("cache");
        let config = Config::load(Path::new("demo/schemas.toml"))?;
        let revision = ingest::scan(Path::new("demo/logs"), &workspace, &config)?;
        let mut doc = Document::new(workspace, revision.id.clone());
        let view = doc.add_table(TableLayout::Simplified)?;
        let mut desktop = Desktop::default();
        desktop.start_document(doc, revision);
        for edit in [
            TableEdit::Sort {
                by: Some(Sort {
                    field: "timestamp".into(),
                    descending: true,
                }),
            },
            TableEdit::Plot {
                edit: crate::plot_view::PlotEdit::Grouping {
                    columns: ["room".into()].into(),
                },
            },
        ] {
            desktop.apply_table_action(view, Action::Edit(edit))?;
        }
        let path = temp.path().join("steps.json");
        desktop.export_steps(view, &path)?;
        assert!(desktop.status.starts_with("Exported 2 steps"));

        desktop.import_steps(&path)?;
        let doc = desktop.open.document.as_ref().unwrap();
        let imported = doc.active_view();
        assert_ne!(imported, view);
        let (original, copy) = (
            doc.table_history(view).unwrap(),
            doc.table_history(imported).unwrap(),
        );
        assert_eq!(copy.layout(), TableLayout::Simplified);
        assert_eq!(copy.edits(), original.edits());
        assert!(!desktop.error, "{}", desktop.status);
        assert!(desktop.status.contains("Applied all 2 steps"));

        // A file that is not a steps file creates nothing.
        std::fs::write(&path, "{}")?;
        let views = desktop.open.document.as_ref().unwrap().views().len();
        assert!(desktop.import_steps(&path).is_err());
        assert_eq!(desktop.open.document.as_ref().unwrap().views().len(), views);
        Ok(())
    }

    #[test]
    fn switching_between_table_and_plot_keeps_the_prepared_table() -> Result<()> {
        use crate::{ingest, model::Config, query::ViewIndex};
        use std::path::Path;

        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("cache");
        let config = Config::load(Path::new("demo/schemas.toml"))?;
        let revision = ingest::scan(Path::new("demo/logs"), &workspace, &config)?;
        let mut doc = Document::new(workspace.clone(), revision.id.clone());
        let view = doc.add_table(TableLayout::Full)?;
        let mut desktop = Desktop::default();
        desktop.start_document(doc, revision);
        assert_eq!(desktop.table_display(), ViewDisplay::Table);
        let version = desktop.table_version().unwrap();
        let state = desktop.active_table_state().unwrap();
        let index = ViewIndex::new(
            &workspace,
            desktop.open.revision.as_ref().unwrap(),
            &state.settings,
        )?;
        desktop.finish_table(version, Ok(index));
        assert!(desktop.prepared_for_current_view().is_some());

        // Plot and back to Table: the table is not prepared again.
        for _ in 0..2 {
            desktop.cycle_view_display(view);
            assert!(desktop.prepared_for_current_view().is_some());
        }
        assert_eq!(desktop.table_display(), ViewDisplay::Table);

        // An edit makes it out of date.
        desktop.apply_table_action(
            view,
            Action::Edit(TableEdit::Sort {
                by: Some(Sort {
                    field: "timestamp".into(),
                    descending: true,
                }),
            }),
        )?;
        assert!(desktop.prepared_for_current_view().is_none());
        Ok(())
    }

    #[test]
    fn redo_reports_a_step_that_no_longer_fits_and_break_history_removes_it() -> Result<()> {
        use crate::{
            ingest,
            model::Config,
            plot_view::{PlotEdit, PlotGeneral, PlotType},
            table_view::{Aggregation, Statistic},
        };
        use std::path::Path;

        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("cache");
        let config = Config::load(Path::new("demo/schemas.toml"))?;
        let revision = ingest::scan(Path::new("demo/logs"), &workspace, &config)?;
        let mut doc = Document::new(workspace, revision.id.clone());
        let view = doc.add_table(TableLayout::Full)?;
        doc.select_view(view);
        let mut desktop = Desktop::default();
        desktop.start_document(doc, revision);
        let pm = "particle-monitor_PM2.5";
        let history = |desktop: &Desktop| {
            desktop
                .open
                .document
                .as_ref()
                .unwrap()
                .table_history(view)
                .unwrap()
                .clone()
        };
        let plot = TableEdit::Plot {
            edit: PlotEdit::General {
                settings: PlotGeneral {
                    plot_type: PlotType::Histogram,
                    x: Vec::new(),
                    y: vec![pm.into()],
                    rows: Vec::new(),
                    marker: Vec::new(),
                    color: Vec::new(),
                },
            },
        };
        let sort = TableEdit::Sort {
            by: Some(Sort {
                field: pm.into(),
                descending: true,
            }),
        };
        for edit in [plot.clone(), sort.clone()] {
            desktop.apply_table_action(view, Action::Edit(edit))?;
        }
        desktop.apply_table_action(view, Action::Undo)?;
        desktop.apply_table_action(view, Action::Undo)?;
        // A plot step and the sort are redone together.
        desktop.apply_table_action(view, Action::RedoAll)?;
        assert_eq!(history(&desktop).cursor(), 2);
        assert_eq!(desktop.status, "Redid 2 steps.");
        assert!(!desktop.error);
        desktop.apply_table_action(view, Action::Undo)?;

        // Replacing is the default: aggregating in place of the undone sort.
        desktop.apply_table_action(view, Action::Edit(plot.clone()))?;
        assert_eq!(desktop.status, "Replaced step 2.");
        assert_eq!(history(&desktop).edits().len(), 2);
        assert!(matches!(
            history(&desktop).edits()[1],
            TableEdit::Plot { .. }
        ));
        desktop.apply_table_action(view, Action::Undo)?;
        desktop.apply_table_action(view, Action::Edit(sort.clone()))?;
        desktop.apply_table_action(view, Action::Undo)?;

        // Inserted, an aggregation leaves the sort's column gone: redo stops
        // there.
        desktop.insert_steps = true;
        desktop.apply_table_action(
            view,
            Action::Edit(TableEdit::Aggregate {
                specification: Aggregation {
                    confidence: 95,
                    time_basis: Default::default(),
                    group_by: vec!["room".into()],
                    values: vec![pm.into()],
                    statistics: vec![Statistic::Mean],
                    time: None,
                    calendar: None,
                    completeness: None,
                    events: None,
                    threshold: None,
                    empty_windows: false,
                },
            }),
        )?;
        assert_eq!(
            (history(&desktop).cursor(), history(&desktop).edits().len()),
            (2, 3)
        );
        let (at, reason) = desktop.redo_block(view).expect("the sort no longer fits");
        assert_eq!(at, 2);
        assert!(reason.contains(pm), "{reason}");
        for action in [Action::Redo, Action::RedoAll] {
            desktop.apply_table_action(view, action)?;
            assert!(desktop.error);
            assert!(
                desktop.status.starts_with("Step 3 (Sort"),
                "{}",
                desktop.status
            );
            assert_eq!(history(&desktop).cursor(), 2);
        }

        // Clicking a step goes to just before it, opening its sidebar
        // section: back by undoing, forward by redoing with checks.
        desktop.apply_table_action(view, Action::JumpTo(0))?;
        assert_eq!(history(&desktop).cursor(), 0);
        assert_eq!(desktop.status, "Moved to before step 1.");
        assert!(desktop.open.plot_section == Some(crate::desktop::plot_controls::Section::General));
        desktop.apply_table_action(view, Action::JumpTo(1))?;
        assert_eq!(desktop.status, "Redid 1 step. Now before step 2.");
        assert!(desktop.open.table_controls.section == Some(Section::Aggregate));
        // The aggregation's saved inputs fill its section, to change it.
        assert!(history(&desktop).restoring_draft_before_edit());
        // End applies every step, stopping at the one that no longer fits.
        desktop.apply_table_action(view, Action::JumpTo(3))?;
        assert_eq!(history(&desktop).cursor(), 2);
        assert!(desktop.error);
        assert!(desktop.status.starts_with("Redid 1 step. Step 3 (Sort"));
        assert!(desktop.open.table_controls.section == Some(Section::Sort));
        desktop.apply_table_action(view, Action::JumpTo(1))?;
        assert_eq!(desktop.status, "Moved to before step 2.");
        assert!(!desktop.error);
        assert_eq!(history(&desktop).cursor(), 1);
        desktop.apply_table_action(view, Action::JumpTo(2))?;

        // Removing the aggregation makes the sort fit again: the history
        // after it is kept, and the sort is ready to redo.
        let mut removing = desktop
            .open
            .document
            .as_ref()
            .unwrap()
            .table_history(view)
            .unwrap()
            .clone();
        removing.remove_step(1)?;
        assert!(
            crate::steps::next_step(&removing, desktop.open.revision.as_ref().unwrap())
                .unwrap()
                .is_ok()
        );
        // Removing an applied step redoes the applied steps after it.
        desktop.apply_table_action(view, Action::Redo)?;
        assert!(desktop.error);
        desktop.apply_table_action(view, Action::Remove(0))?;
        assert_eq!(desktop.status, "Removed step 1 (Set plot type and axes).");
        assert_eq!(
            (history(&desktop).cursor(), history(&desktop).edits().len()),
            (1, 2)
        );
        assert!(desktop
            .active_table_state()
            .unwrap()
            .settings
            .is_aggregated());

        // Breaking the history removes the sort, leaving nothing to redo.
        desktop.apply_table_action(view, Action::BreakHistory)?;
        assert_eq!(desktop.status, "Removed 1 step after step 1.");
        assert_eq!(history(&desktop).edits().len(), 1);
        assert_eq!(desktop.redo_block(view), None);
        Ok(())
    }

    #[test]
    fn going_back_to_a_step_shows_its_section_inputs_and_view() -> Result<()> {
        use crate::{ingest, model::Config};
        use std::path::Path;

        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("cache");
        let config = Config::load(Path::new("demo/schemas.toml"))?;
        let revision = ingest::scan(Path::new("demo/logs"), &workspace, &config)?;
        let mut doc = Document::new(workspace, revision.id.clone());
        let view = doc.add_table(TableLayout::Full)?;
        doc.select_view(view);
        let mut desktop = Desktop::default();
        desktop.start_document(doc, revision);
        let drafts =
            |desktop: &Desktop| serde_json::to_value(&desktop.open.table_controls.drafts).unwrap();

        // With the plot shown, sort while another section holds unsent input.
        desktop.cycle_view_display(view);
        assert_eq!(desktop.table_display(), ViewDisplay::Plot);
        // The sidebar shows the view's forms, as drawing it does.
        desktop.open.table_controls.select_view(
            desktop.table_version().unwrap(),
            desktop.open.document.as_ref().unwrap(),
        );
        desktop.open.table_controls.drafts.filter_field = "room".into();
        desktop.open.table_controls.drafts.sort_field = "timestamp".into();
        desktop.open.table_controls.drafts.descending = true;
        desktop.apply_table_action(
            view,
            Action::Edit(TableEdit::Sort {
                by: Some(Sort {
                    field: "timestamp".into(),
                    descending: true,
                }),
            }),
        )?;
        // Apply clears only the sort form; the unsent filter input stays.
        assert_eq!(drafts(&desktop)["sort_field"], "");
        assert_eq!(drafts(&desktop)["filter_field"], "room");
        let history = desktop
            .open
            .document
            .as_ref()
            .unwrap()
            .table_history(view)
            .unwrap();
        assert_eq!(history.context(0).unwrap().view, StepView::Plot);

        // Going back reopens Sort with its inputs and shows the plot again;
        // the filter section is at its default.
        desktop.cycle_view_display(view);
        desktop.open.table_controls.section = Some(Section::Columns);
        desktop.apply_table_action(view, Action::Undo)?;
        assert_eq!(desktop.table_display(), ViewDisplay::Plot);
        assert!(desktop.open.table_controls.section == Some(Section::Sort));
        assert_eq!(drafts(&desktop)["sort_field"], "timestamp");
        assert_eq!(drafts(&desktop)["descending"], true);
        assert_eq!(drafts(&desktop)["filter_field"], "");

        // Redoing to the end shows the sort form as right after Apply.
        desktop.apply_table_action(view, Action::Redo)?;
        assert_eq!(drafts(&desktop)["sort_field"], "");
        Ok(())
    }

    #[test]
    fn background_views_keep_their_prepared_tables_within_the_cap() -> Result<()> {
        use crate::{ingest, model::Config, query::ViewIndex};
        use std::path::Path;

        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("cache");
        let config = Config::load(Path::new("demo/schemas.toml"))?;
        let revision = ingest::scan(Path::new("demo/logs"), &workspace, &config)?;
        let mut doc = Document::new(workspace.clone(), revision.id.clone());
        let first = doc.add_table(TableLayout::Full)?;
        let second = doc.add_table(TableLayout::Full)?;
        doc.select_view(first);
        let mut desktop = Desktop::default();
        desktop.start_document(doc, revision);
        assert_eq!(desktop.table_display(), ViewDisplay::Table);
        let select = |desktop: &mut Desktop, view| {
            desktop.open.document.as_mut().unwrap().select_view(view);
            desktop.keep_hidden_views_in_background(ViewDisplay::Table);
        };
        let prepare = |desktop: &mut Desktop| -> Result<()> {
            let version = desktop.table_version().unwrap();
            let state = desktop.active_table_state().unwrap();
            let index = ViewIndex::new(
                &workspace,
                desktop.open.revision.as_ref().unwrap(),
                &state.settings,
            )?;
            desktop.finish_table(version, Ok(index));
            Ok(())
        };
        // A sorted table, so its index has an order to count.
        desktop.apply_table_action(
            first,
            Action::Edit(TableEdit::Sort {
                by: Some(Sort {
                    field: "timestamp".into(),
                    descending: true,
                }),
            }),
        )?;
        prepare(&mut desktop)?;
        assert!(desktop.prepared_for_current_view().is_some());

        // Leaving the view keeps its table in the background, and going back
        // shows it without preparing it again.
        select(&mut desktop, second);
        assert!(desktop.open.prepared_table.is_none());
        assert_eq!(desktop.background.len(), 1);
        let kept = desktop.background.bytes();
        assert!(kept > 960 * 8, "{kept}");
        assert!(!desktop.restore_table_from_background());
        select(&mut desktop, first);
        assert!(desktop.restore_table_from_background());
        assert!(desktop.prepared_for_current_view().is_some());
        assert_eq!(desktop.background.len(), 0);

        // An edit to a background view makes its kept table out of date.
        select(&mut desktop, second);
        desktop.apply_table_action(first, Action::Edit(TableEdit::Sort { by: None }))?;
        select(&mut desktop, first);
        assert!(!desktop.restore_table_from_background());
        assert_eq!(desktop.background.len(), 0);

        // With the cap off, nothing is kept.
        prepare(&mut desktop)?;
        desktop.background.set_limit(0);
        select(&mut desktop, second);
        assert_eq!(desktop.background.len(), 0);
        select(&mut desktop, first);
        assert!(!desktop.restore_table_from_background());
        Ok(())
    }

    #[test]
    fn aggregation_apply_undo_and_redo_restore_table_and_exact_sidebar_inputs() -> Result<()> {
        use crate::{
            ingest,
            model::Config,
            project,
            table_view::{Aggregation, CalendarComponent, CalendarGrouping, Statistic},
        };
        use std::{path::Path, time::Duration};

        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("cache");
        let config = Config::load(Path::new("demo/schemas.toml"))?;
        let revision = ingest::scan(Path::new("demo/logs"), &workspace, &config)?;
        let mut doc = Document::new(workspace, revision.id.clone());
        let view = doc.add_table(TableLayout::Full)?;
        let other = doc.add_table(TableLayout::Full)?;
        doc.select_view(view);
        let mut desktop = Desktop::default();
        desktop.start_document(doc, revision);
        desktop.open.table_controls.select_view(
            desktop.table_version().unwrap(),
            desktop.open.document.as_ref().unwrap(),
        );

        let field = "particle-monitor_PM2.5";
        let spec = Aggregation {
            confidence: 95,
            time_basis: TimeBasis::SourceLocal,
            group_by: vec!["site".into(), "room".into()],
            values: vec![field.into()],
            statistics: vec![Statistic::Median, Statistic::Std],
            time: None,
            calendar: Some(CalendarGrouping {
                field: "timestamp".into(),
                components: vec![CalendarComponent::HourOfDay],
            }),
            completeness: None,
            events: None,
            threshold: None,
            empty_windows: false,
        };
        // The disabled interval controls and another form carry unsent values.
        let mut aggregate =
            serde_json::to_value(aggregate::AggregateControls::from_specification(&spec))?;
        aggregate["amount"] = serde_json::json!(7);
        aggregate["minimum_percent"] = serde_json::json!(85);
        desktop.open.table_controls.drafts = serde_json::from_value(serde_json::json!({
            "aggregate": aggregate,
            "column_edits": {"calculation_name": "draft column", "expression": " 42 "},
            "sort_field": field,
            "descending": true
        }))?;
        let before = serde_json::to_value(&desktop.open.table_controls.drafts)?;
        let ctx = egui::Context::default();
        let applied = spec.clone();
        desktop.start_table_edit(&ctx, "Aggregating table…", move |_, _| {
            Ok(TableEdit::Aggregate {
                specification: applied,
            })
        });
        let result = desktop
            .job
            .take()
            .unwrap()
            .recv_timeout(Duration::from_secs(5))??;
        let Finished::TableEdited(version, history, index) = result else {
            panic!("expected an aggregated table");
        };
        desktop.finish_table_edit(version, history, index);
        assert!(desktop
            .active_table_state()
            .unwrap()
            .settings
            .is_aggregated());
        let after = serde_json::to_value(&desktop.open.table_controls.drafts)?;
        assert_eq!(after["column_edits"], before["column_edits"]);
        assert_eq!(
            after["aggregate"],
            serde_json::to_value(aggregate::AggregateControls::default())?
        );

        // Going back shows the aggregation's own inputs from just before
        // Apply; the other sections' unsent inputs are not part of the step.
        let mut just_aggregate = serde_json::to_value(Drafts::default())?;
        just_aggregate["aggregate"] = before["aggregate"].clone();
        let defaults = serde_json::to_value(Drafts::default())?;
        desktop.apply_table_action(view, Action::Undo)?;
        assert!(!desktop
            .active_table_state()
            .unwrap()
            .settings
            .is_aggregated());
        assert_eq!(
            serde_json::to_value(&desktop.open.table_controls.drafts)?,
            just_aggregate
        );
        assert!(desktop.open.table_controls.section == Some(Section::Aggregate));
        let doc = desktop.open.document.as_mut().unwrap();
        doc.save_table(view, "Hourly", false)?;
        let path = temp.path().join("hourly.swb");
        project::save(&path, doc, desktop.open.revision.as_ref().unwrap())?;
        let (mut saved_doc, _, _workspace) = project::open(&path)?;
        let loaded = saved_doc.load_table("Hourly")?;
        assert_eq!(
            serde_json::to_value(Drafts::from_history(
                saved_doc.table_history(loaded).unwrap()
            ))?,
            just_aggregate
        );

        // Switch away and back before redoing the edit.
        for tab in [other, view] {
            desktop.open.document.as_mut().unwrap().select_view(tab);
            desktop.open.table_controls.select_view(
                desktop.table_version().unwrap(),
                desktop.open.document.as_ref().unwrap(),
            );
        }
        assert_eq!(
            serde_json::to_value(&desktop.open.table_controls.drafts)?,
            just_aggregate
        );
        // Redoing to the end shows the section as right after Apply.
        desktop.apply_table_action(view, Action::Redo)?;
        assert!(desktop
            .active_table_state()
            .unwrap()
            .settings
            .is_aggregated());
        assert_eq!(
            serde_json::to_value(&desktop.open.table_controls.drafts)?,
            defaults
        );

        desktop.apply_table_action(view, Action::Undo)?;
        desktop.apply_table_action(
            view,
            Action::Edit(TableEdit::Sort {
                by: Some(Sort {
                    field: field.into(),
                    descending: true,
                }),
            }),
        )?;
        let drafts = serde_json::to_value(&desktop.open.table_controls.drafts)?;
        assert_eq!(drafts["sort_field"], "");
        assert_eq!(drafts["descending"], false);
        assert_eq!(drafts["aggregate"], before["aggregate"]);
        let history = desktop
            .open
            .document
            .as_ref()
            .unwrap()
            .table_history(view)
            .unwrap();
        // By default the sort replaces the undone aggregation.
        assert_eq!(history.edits().len(), 1);
        assert!(matches!(history.edits()[0], TableEdit::Sort { .. }));
        desktop.apply_table_action(view, Action::Undo)?;
        assert_eq!(
            serde_json::to_value(&desktop.open.table_controls.drafts)?,
            defaults
        );
        assert!(desktop.open.table_controls.section == Some(Section::Sort));

        // An aggregation, applied in the background, replaces an undone step
        // the same way, or is inserted with Insert step.
        let aggregate_in_background = |desktop: &mut Desktop| -> Result<()> {
            let applied = spec.clone();
            desktop.start_table_edit(&ctx, "Aggregating table…", move |_, _| {
                Ok(TableEdit::Aggregate {
                    specification: applied,
                })
            });
            let Finished::TableEdited(version, history, index) = desktop
                .job
                .take()
                .unwrap()
                .recv_timeout(Duration::from_secs(5))??
            else {
                panic!("expected an aggregated table");
            };
            desktop.finish_table_edit(version, history, index);
            Ok(())
        };
        let steps = |desktop: &Desktop| {
            let history = desktop
                .open
                .document
                .as_ref()
                .unwrap()
                .table_history(view)
                .unwrap();
            (history.cursor(), history.edits().len())
        };
        aggregate_in_background(&mut desktop)?;
        assert_eq!(steps(&desktop), (1, 1));
        assert!(
            desktop.status.starts_with("Replaced step 1. "),
            "{}",
            desktop.status
        );
        desktop.apply_table_action(view, Action::Undo)?;
        desktop.insert_steps = true;
        aggregate_in_background(&mut desktop)?;
        assert_eq!(steps(&desktop), (1, 2));
        assert!(
            desktop.status.starts_with("Inserted as step 1. "),
            "{}",
            desktop.status
        );
        desktop.apply_table_action(view, Action::BreakHistory)?;
        desktop.apply_table_action(view, Action::Undo)?;
        desktop.insert_steps = false;

        // With Insert step, the undone step stays after the new one, to be
        // redone on top of it with the sidebar inputs saved with it.
        desktop.apply_table_action(
            view,
            Action::Edit(TableEdit::Aggregate {
                specification: spec.clone(),
            }),
        )?;
        desktop.insert_steps = true;
        desktop.apply_table_action(view, Action::Undo)?;
        desktop.apply_table_action(
            view,
            Action::Edit(TableEdit::Sort {
                by: Some(Sort {
                    field: field.into(),
                    descending: false,
                }),
            }),
        )?;
        assert_eq!(desktop.status, "Inserted as step 1.");
        let history = desktop
            .open
            .document
            .as_ref()
            .unwrap()
            .table_history(view)
            .unwrap();
        assert_eq!((history.cursor(), history.edits().len()), (1, 2));
        assert!(matches!(history.edits()[0], TableEdit::Sort { .. }));
        assert!(matches!(history.edits()[1], TableEdit::Aggregate { .. }));
        assert_eq!(desktop.redo_block(view), None);
        desktop.apply_table_action(view, Action::Redo)?;
        assert!(desktop
            .active_table_state()
            .unwrap()
            .settings
            .is_aggregated());
        Ok(())
    }

    #[test]
    fn superseded_preparation_and_categories_do_not_replace_current_state() {
        let mut desktop = Desktop {
            open: DatasetState {
                document: Some(Document::new(Default::default(), "test".into())),
                ..Default::default()
            },
            ..Desktop::default()
        };
        let old = desktop.table_version().unwrap();
        desktop.table_session += 1;
        let current = desktop.table_version().unwrap();

        desktop.status = "Preparing table…".into();
        desktop.finish_table(old, Err(anyhow::anyhow!("old preparation failed")));
        assert!(desktop.open.prepared_table.is_none());
        assert!(!desktop.error);
        assert!(desktop.status.is_empty());

        desktop.open.table_controls.drafts.filter_field = "sensor".into();
        let categories = vec![Value::Text("UPAS".into())];
        desktop.finish_table_categories(old, "sensor".into(), Ok(categories.clone()));
        desktop.finish_table_categories(current, "identifier".into(), Ok(categories.clone()));
        assert!(desktop.open.table_controls.drafts.categories.is_none());
        desktop.finish_table_categories(current, "sensor".into(), Ok(categories.clone()));
        assert_eq!(
            desktop.open.table_controls.drafts.categories,
            Some(categories)
        );
    }
}
