use super::{Desktop, SourcesSidebar, TABLE_ROW_HEIGHT};
use anyhow::{ensure, Context, Result};
use eframe::egui;
use egui_extras::{Column, TableBuilder};
use sensor_workbench::{
    dataset::{edit_sources, SourceEdit},
    model::{parse_time, time_label, Revision, Source, IDENTIFIER, SENSOR},
    records,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

mod mapping;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Ascending,
    Descending,
}

fn compare_source_cells(
    a: &Option<SourceCell>,
    b: &Option<SourceCell>,
    direction: Direction,
) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a, b) {
        (Some(a), Some(b)) => {
            let order = a.cmp(b);
            if direction == Direction::Ascending {
                order
            } else {
                order.reverse()
            }
        }
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (None, None) => Ordering::Equal,
    }
}

fn source_checkbox(ui: &mut egui::Ui, checked: &mut bool, indeterminate: bool) -> egui::Response {
    ui.scope(|ui| {
        let spacing = ui.spacing_mut();
        spacing.icon_width = 11.0;
        spacing.icon_width_inner = 7.0;
        spacing.interact_size.y = 16.0;
        ui.add(egui::Checkbox::without_text(checked).indeterminate(indeterminate))
    })
    .inner
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum SourceCell {
    Text(String),
    Rows(usize),
    Timestamp(i64),
    Length(i64),
}

impl SourceCell {
    fn label(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Rows(rows) => rows.to_string(),
            Self::Timestamp(time) => time_label(*time),
            Self::Length(millis) => sensor_workbench::duration::display(*millis),
        }
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Field {
    Identifier,
    Sensor,
    Rows,
    Tag(String),
    Start,
    End,
    Length,
    TimeZone,
}

impl Field {
    fn name(&self) -> &str {
        match self {
            Self::Identifier => "identifier",
            Self::Sensor => "Monitor/sensor name",
            Self::Rows => "Rows",
            Self::Tag(name) => name,
            Self::Start => "Start datetime (UTC)",
            Self::End => "End datetime (UTC)",
            Self::Length => "Length",
            Self::TimeZone => "Time zone",
        }
    }

    fn header(&self, localize_time: bool) -> &str {
        match (self, localize_time) {
            (Self::Start, true) => "Start datetime (local)",
            (Self::End, true) => "End datetime (local)",
            _ => self.name(),
        }
    }

    fn value(&self, source: &Source) -> Option<SourceCell> {
        let span = || source.bounds();
        match self {
            Self::Identifier => source.tags.get(IDENTIFIER).cloned().map(SourceCell::Text),
            Self::Sensor => Some(SourceCell::Text(
                source.tags.get(SENSOR).unwrap_or(&source.schema.id).clone(),
            )),
            Self::Rows => Some(SourceCell::Rows(source.shards.iter().map(|s| s.rows).sum())),
            Self::Tag(name) => source
                .tags
                .get(name)
                .filter(|value| !value.is_empty())
                .cloned()
                .map(SourceCell::Text),
            Self::Start => span().map(|(start, _)| SourceCell::Timestamp(start)),
            Self::End => span().map(|(_, end)| SourceCell::Timestamp(end)),
            Self::Length => source.length().map(SourceCell::Length),
            Self::TimeZone => Some(SourceCell::Text(source.time_zone_label())),
        }
    }

    fn initial_width(&self, localize_time: bool) -> f32 {
        match self {
            Self::Identifier => 280.0,
            Self::Sensor => 195.0,
            Self::Rows => 82.0,
            Self::Tag(_) => 120.0,
            Self::Start | Self::End if localize_time => 246.0,
            Self::Start | Self::End => 188.0,
            Self::Length => 132.0,
            Self::TimeZone => 168.0,
        }
    }
}

fn parse_source_literal(field: &Field, input: &str) -> Result<SourceCell> {
    let value = input.trim();
    ensure!(!value.is_empty(), "Enter a value or use Is missing");
    Ok(match field {
        Field::Rows => SourceCell::Rows(value.parse().context("Enter a whole row count")?),
        Field::Length => {
            let seconds: f64 = value.parse().context("Enter a duration in seconds")?;
            let millis = (seconds * 1000.0).round();
            ensure!(
                seconds >= 0.0 && millis.is_finite() && millis < i64::MAX as f64,
                "Enter a finite, non-negative duration in seconds"
            );
            SourceCell::Length(millis as i64)
        }
        Field::Start | Field::End => SourceCell::Timestamp(
            parse_time(value, None, 0).context("Enter a UTC date and time or YYYY-MM-DD")?,
        ),
        _ => SourceCell::Text(input.to_owned()),
    })
}

enum Filter {
    Categories(BTreeSet<Option<SourceCell>>),
    Range {
        min: Option<SourceCell>,
        max: Option<SourceCell>,
        include_missing: bool,
        time_only: bool,
    },
}

impl Filter {
    fn includes(&self, value: Option<SourceCell>) -> bool {
        match self {
            Self::Categories(hidden) => !hidden.contains(&value),
            Self::Range {
                min,
                max,
                include_missing,
                time_only,
            } => {
                let Some(mut value) = value else {
                    return *include_missing;
                };
                if let (true, SourceCell::Timestamp(timestamp)) = (*time_only, &value) {
                    value = SourceCell::Timestamp(timestamp.rem_euclid(86_400_000));
                }
                min.as_ref().is_none_or(|bound| &value >= bound)
                    && max.as_ref().is_none_or(|bound| &value <= bound)
            }
        }
    }
}

#[derive(Clone)]
struct RangeInput {
    min: String,
    max: String,
    include_missing: bool,
    time_only: bool,
}

impl Default for RangeInput {
    fn default() -> Self {
        Self {
            min: String::new(),
            max: String::new(),
            include_missing: true,
            time_only: false,
        }
    }
}

impl RangeInput {
    fn filter(&self, field: &Field) -> Result<Filter> {
        let parse = |input: &str, upper: bool| -> Result<Option<SourceCell>> {
            let input = input.trim();
            if input.is_empty() {
                return Ok(None);
            }
            Ok(Some(match field {
                Field::Rows | Field::Length => parse_source_literal(field, input)?,
                Field::Start | Field::End => SourceCell::Timestamp(
                    sensor_workbench::model::parse_utc_range_bound(input, upper, self.time_only)?,
                ),
                _ => anyhow::bail!("Range filtering is unavailable for this column"),
            }))
        };
        let min = parse(&self.min, false)?;
        let max = parse(&self.max, true)?;
        ensure!(
            !matches!((&min, &max), (Some(min), Some(max)) if min > max),
            "The lower bound must be at or below the upper bound"
        );
        Ok(Filter::Range {
            min,
            max,
            include_missing: self.include_missing,
            time_only: self.time_only,
        })
    }
}

struct ColumnMenu {
    field: Field,
    range: RangeInput,
    edit: Option<ColumnEdit>,
}

enum ColumnEdit {
    Rename(String),
    SetVisible(String),
}

struct CellEditor {
    source: String,
    tag: String,
    value: String,
    focus: bool,
}

enum Dialog {
    Column(ColumnMenu),
    DeleteSources(Vec<String>),
    RemoveTag(String),
}

#[derive(Default)]
pub(super) struct SourcesTable {
    mapping: mapping::Mapping,
    sort: Option<(Field, Direction)>,
    filters: BTreeMap<Field, Filter>,
    ranges: BTreeMap<Field, RangeInput>,
    selected: BTreeSet<String>,
    column_name: String,
    column_kind: Option<sensor_workbench::model::Kind>,
    column_error: Option<String>,
    editor: Option<CellEditor>,
    dialog: Option<Dialog>,
    error: Option<String>,
}

impl SourcesTable {
    pub(super) fn modal_open(&self) -> bool {
        self.dialog.is_some()
    }

    fn open_column(&mut self, field: &Field) {
        self.error = None;
        self.dialog = Some(Dialog::Column(ColumnMenu {
            field: field.clone(),
            range: self.ranges.get(field).cloned().unwrap_or_default(),
            edit: None,
        }));
    }

    pub(super) fn delete_sidebar(&mut self, ui: &mut egui::Ui) {
        ui.label(format!("Selected sources: {}", self.selected.len()));
        ui.weak("Use the checkboxes or Ctrl-click (⌘-click on Mac) to select multiple rows.");
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !self.selected.is_empty(),
                    egui::Button::new("Delete selected sources…"),
                )
                .clicked()
            {
                self.error = None;
                self.dialog = Some(Dialog::DeleteSources(
                    self.selected.iter().cloned().collect(),
                ));
            }
            if ui
                .add_enabled(
                    !self.selected.is_empty(),
                    egui::Button::new("Clear selection"),
                )
                .clicked()
            {
                self.selected.clear();
            }
        });
    }

    fn toggle_source(&mut self, key: &str) {
        if !self.selected.remove(key) {
            self.selected.insert(key.into());
        }
    }

    fn shown(&self, source: &Source) -> bool {
        self.filters
            .iter()
            .all(|(field, filter)| filter.includes(field.value(source)))
    }

    fn reconcile(&mut self, revision: &Revision) {
        let tags: BTreeSet<_> = revision
            .sources
            .iter()
            .flat_map(|source| source.tags.keys())
            .collect();
        let available = |field: &Field| match field {
            Field::Tag(name) => tags.contains(name),
            _ => true,
        };
        self.filters.retain(|field, _| available(field));
        self.ranges.retain(|field, _| available(field));
        if self
            .sort
            .as_ref()
            .is_some_and(|(field, _)| !available(field))
        {
            self.sort = None;
        }
        let keys: BTreeSet<_> = revision
            .sources
            .iter()
            .map(|source| source.key.as_str())
            .collect();
        self.selected.retain(|key| keys.contains(key.as_str()));
    }
}

impl Desktop {
    pub(super) fn add_column_sidebar(&mut self, ui: &mut egui::Ui) {
        ui.label("Column name");
        if ui
            .text_edit_singleline(&mut self.source_table.column_name)
            .changed()
        {
            self.source_table.column_error = None;
        }
        use sensor_workbench::model::Kind;
        ui.label("Datatype");
        let kind = &mut self.source_table.column_kind;
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(kind, None, "Text");
            ui.selectable_value(kind, Some(Kind::Number), "Number");
            ui.selectable_value(kind, Some(Kind::Datetime), "Datetime");
        });
        if *kind == Some(Kind::Datetime) {
            ui.weak(
                "Enter values as year-month-day, with a time if wanted, such as 2026-05-12 \
                 12:00:12. Without an offset, a value is in its source's time zone.",
            );
        }
        let can_add = !self.source_table.column_name.trim().is_empty()
            && self.document.is_some()
            && self
                .revision
                .as_ref()
                .is_some_and(|revision| !revision.sources.is_empty());
        if ui
            .add_enabled(can_add, egui::Button::new("Add column"))
            .clicked()
        {
            let name = self.source_table.column_name.trim().to_owned();
            let edit = match self.source_table.column_kind.clone() {
                Some(kind) => SourceEdit::AddTypedTag { name: &name, kind },
                None => SourceEdit::AddTag { name: &name },
            };
            match self.apply_source_edit(edit) {
                Ok(()) => {
                    self.source_table.column_name.clear();
                    self.source_table.column_error = None;
                }
                Err(error) => self.source_table.column_error = Some(format!("{error:#}")),
            }
        }
        if let Some(error) = &self.source_table.column_error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
    }

    pub(super) fn sources(&mut self, ui: &mut egui::Ui) {
        let Some(revision) = self.revision.clone() else {
            return;
        };
        if revision.sources.is_empty() {
            ui.label("No sources in this dataset.");
            return;
        }
        let fields: Vec<_> = [
            Field::Identifier,
            Field::Sensor,
            Field::Rows,
            Field::Start,
            Field::End,
            Field::Length,
            Field::TimeZone,
        ]
        .into_iter()
        .chain(revision.ordered_tags().into_iter().map(Field::Tag))
        .collect();
        let tag_info: std::collections::BTreeMap<&str, &str> = revision
            .sources
            .iter()
            .flat_map(|source| source.tag_info.iter())
            .map(|(name, info)| (name.as_str(), info.as_str()))
            .collect();
        let show_checkboxes = self.sources_sidebar == Some(SourcesSidebar::DeleteSources);
        let localize_time = self.localize_source_time;
        let state = &mut self.source_table;
        let mut visible: Vec<_> = revision
            .sources
            .iter()
            .filter(|source| state.shown(source))
            .collect();
        if let Some((field, direction)) = &state.sort {
            let mut keyed: Vec<_> = visible
                .iter()
                .map(|&source| {
                    let key = field.value(source).map(|value| match value {
                        SourceCell::Text(text) => SourceCell::Text(text.to_lowercase()),
                        value => value,
                    });
                    (key, source)
                })
                .collect();
            keyed.sort_by(|(a, _), (b, _)| compare_source_cells(a, b, *direction));
            visible = keyed.into_iter().map(|(_, source)| source).collect();
        }
        let mut commit = None;
        egui::ScrollArea::horizontal()
            .id_salt("sources_x")
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let selected_count = if show_checkboxes {
                    visible.iter().filter(|source| state.selected.contains(&source.key)).count()
                } else {
                    0
                };
                let mut table = TableBuilder::new(ui)
                    .id_salt(("sources_y", show_checkboxes, localize_time))
                    .striped(true)
                    .resizable(true);
                if show_checkboxes {
                    table = table.column(Column::exact(26.0));
                }
                for field in &fields {
                    table = table.column(Column::initial(field.initial_width(localize_time)).clip(true));
                }
                table
                    .header(25.0, |mut header| {
                        if show_checkboxes {
                            header.col(|ui| {
                                let mut all_checked = !visible.is_empty() && selected_count == visible.len();
                                let indeterminate = selected_count > 0 && !all_checked;
                                ui.add_enabled_ui(!visible.is_empty(), |ui| {
                                    if source_checkbox(ui, &mut all_checked, indeterminate)
                                        .on_hover_text("Select or deselect all rows matching the current filters")
                                        .changed()
                                    {
                                        if all_checked {
                                            state.selected.extend(visible.iter().map(|source| source.key.clone()));
                                        } else {
                                            for source in &visible {
                                                state.selected.remove(&source.key);
                                            }
                                        }
                                    }
                                });
                            });
                        }
                        for field in &fields {
                            header.col(|ui| {
                                let arrow = match &state.sort {
                                    Some((active, Direction::Ascending)) if active == field => " ↑",
                                    Some((active, Direction::Descending)) if active == field => {
                                        " ↓"
                                    }
                                    _ => "",
                                };
                                let filter = if state.filters.contains_key(field) {
                                    " •"
                                } else {
                                    ""
                                };
                                let button = egui::Button::new(
                                    egui::RichText::new(format!("{}{arrow}{filter}", field.header(localize_time)))
                                        .strong(),
                                )
                                .frame(false)
                                .truncate();
                                let hint = "Click for filters, sorting and column actions";
                                let hover = match field {
                                    Field::Tag(name) => tag_info
                                        .get(name.as_str())
                                        .map_or_else(|| hint.to_owned(), |info| format!("{info}\n\n{hint}")),
                                    _ => hint.to_owned(),
                                };
                                let response = ui
                                    .add_sized(ui.available_size(), button)
                                    .on_hover_text(hover);
                                if response.clicked() || response.secondary_clicked() {
                                    state.open_column(field);
                                }
                            });
                        }
                    })
                    .body(|body| {
                        body.rows(TABLE_ROW_HEIGHT, visible.len(), |mut row| {
                            let source = visible[row.index()];
                            row.set_selected(state.selected.contains(&source.key));
                            if show_checkboxes {
                                row.col(|ui| {
                                    let mut selected = state.selected.contains(&source.key);
                                    if source_checkbox(ui, &mut selected, false)
                                        .on_hover_text("Select source")
                                        .changed()
                                    {
                                        state.toggle_source(&source.key);
                                    }
                                });
                            }
                            for field in &fields {
                                row.col(|ui| {
                                    let tag = if let Field::Tag(name) = field {
                                        Some(name)
                                    } else {
                                        None
                                    };
                                    if let Some(editor) = state.editor.as_mut().filter(|editor| {
                                        editor.source == source.key && tag == Some(&editor.tag)
                                    }) {
                                        let response = ui.add(
                                            egui::TextEdit::singleline(&mut editor.value)
                                                .return_key(None)
                                                .desired_width(ui.available_width())
                                                .margin(egui::vec2(2.0, 1.0)),
                                        );
                                        if editor.focus {
                                            response.request_focus();
                                            editor.focus = false;
                                        } else if ui
                                            .input(|input| input.key_pressed(egui::Key::Escape))
                                        {
                                            state.editor = None;
                                        } else if ui
                                            .input(|input| input.key_pressed(egui::Key::Enter))
                                            && (response.has_focus() || response.lost_focus())
                                        {
                                            commit = state.editor.take();
                                        } else if response.lost_focus() {
                                            state.editor = None;
                                        }
                                        return;
                                    }
                                    let text = field
                                        .value(source)
                                        .map(|value| match value {
                                            SourceCell::Timestamp(time) if localize_time => source.local_time_label(time),
                                            value => value.label(),
                                        })
                                        .unwrap_or_else(|| "—".into());
                                    let response = ui.add_sized(
                                        ui.available_size(),
                                        egui::Label::new(&text)
                                            .truncate()
                                            .sense(egui::Sense::click()),
                                    );
                                    let modified = ui.input(|input| input.modifiers.command);
                                    if response.clicked() && (modified || show_checkboxes) {
                                        state.toggle_source(&source.key);
                                        state.editor = None;
                                    } else if response.clicked()
                                        || (response.secondary_clicked()
                                            && !state.selected.contains(&source.key))
                                    {
                                        state.selected.clear();
                                        state.selected.insert(source.key.clone());
                                    }
                                    if let (true, Some(tag)) =
                                        (response.clicked() && !modified && !show_checkboxes, tag)
                                    {
                                        state.editor = Some(CellEditor {
                                            source: source.key.clone(),
                                            tag: tag.clone(),
                                            value: source
                                                .tags
                                                .get(tag)
                                                .cloned()
                                                .unwrap_or_default(),
                                            focus: true,
                                        });
                                    }
                                    let hover = if matches!(field, Field::Identifier) {
                                        format!("{text}\n{}", records::source_label(source))
                                    } else if tag.is_some() && !show_checkboxes {
                                        format!(
                                            "{text}\nClick to edit, Enter to save, Esc to cancel"
                                        )
                                    } else {
                                        text
                                    };
                                    response.on_hover_text(hover).context_menu(|ui| {
                                        let selected = state.selected.contains(&source.key)
                                            && state.selected.len() > 1;
                                        let label = if selected {
                                            "Delete selected sources…"
                                        } else {
                                            "Delete source…"
                                        };
                                        if ui.button(label).clicked() {
                                            state.error = None;
                                            let keys = if selected {
                                                state.selected.iter().cloned().collect()
                                            } else {
                                                vec![source.key.clone()]
                                            };
                                            state.dialog = Some(Dialog::DeleteSources(keys));
                                            ui.close_menu();
                                        }
                                    });
                                });
                            }
                        });
                    });
            });
        if visible.is_empty() {
            ui.label("No sources match the filters.");
        }
        if let Some(editor) = commit {
            if let Err(error) = self.apply_source_edit(SourceEdit::SetTag {
                source: &editor.source,
                name: &editor.tag,
                value: &editor.value,
            }) {
                self.show_error(error);
            }
        }
    }

    pub(in crate::desktop) fn apply_source_edit(&mut self, edit: SourceEdit<'_>) -> Result<()> {
        let doc = self
            .document
            .as_mut()
            .context("Open a dataset before editing sources")?;
        let revision = self
            .revision
            .as_ref()
            .context("No source revision is open")?;
        let updated = edit_sources(&doc.workspace, revision, edit)?;
        doc.revision.clone_from(&updated.id);
        self.discard_table_display();
        self.table_session = self.table_session.wrapping_add(1);
        self.source_table.reconcile(&updated);
        self.revision = Some(Arc::new(updated));
        self.status = "Sources updated. Save dataset to keep the changes.".into();
        self.error = false;
        Ok(())
    }
}

impl Desktop {
    pub(super) fn source_table_modal(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.source_table.dialog.take() else {
            return;
        };
        let mut close = false;
        let response = egui::Modal::new(egui::Id::new("source_table_action")).show(ctx, |ui| {
            ui.set_min_width(310.0);
            match &mut dialog {
                Dialog::Column(menu) => {
                    ui.heading(menu.field.name());
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Sort ascending").clicked() {
                            self.source_table.sort =
                                Some((menu.field.clone(), Direction::Ascending));
                            close = true;
                        }
                        if ui.button("Sort descending").clicked() {
                            self.source_table.sort =
                                Some((menu.field.clone(), Direction::Descending));
                            close = true;
                        }
                        if self
                            .source_table
                            .sort
                            .as_ref()
                            .is_some_and(|(field, _)| field == &menu.field)
                            && ui.button("Clear sort").clicked()
                        {
                            self.source_table.sort = None;
                        }
                    });
                    ui.separator();
                    self.source_table
                        .filter_controls(ui, menu, self.revision.as_deref());
                    if let Field::Tag(name) = &menu.field {
                        ui.separator();
                        if let Some(ColumnEdit::Rename(replacement)) = &mut menu.edit {
                            ui.text_edit_singleline(replacement);
                            if ui.button("Apply name").clicked() {
                                let result = self
                                    .apply_source_edit(SourceEdit::RenameTag { name, replacement });
                                self.source_table.error =
                                    result.err().map(|error| format!("{error:#}"));
                                close = self.source_table.error.is_none();
                            }
                        } else if let Some(ColumnEdit::SetVisible(value)) = &mut menu.edit {
                            let revision = self.revision.clone();
                            let sources: Vec<_> = revision
                                .iter()
                                .flat_map(|revision| &revision.sources)
                                .filter(|source| self.source_table.shown(source))
                                .map(|source| source.key.as_str())
                                .collect();
                            ui.label(format!("Matching sources: {}", sources.len()));
                            ui.add(
                                egui::TextEdit::singleline(value)
                                    .hint_text("New value (blank clears the tag)"),
                            );
                            if ui
                                .add_enabled(
                                    !sources.is_empty(),
                                    egui::Button::new("Apply to visible cells"),
                                )
                                .clicked()
                            {
                                let result = self.apply_source_edit(SourceEdit::SetTags {
                                    sources: &sources,
                                    name,
                                    value,
                                });
                                self.source_table.error =
                                    result.err().map(|error| format!("{error:#}"));
                                close = self.source_table.error.is_none();
                            }
                        } else {
                            ui.horizontal(|ui| {
                                if ui.button("Rename column…").clicked() {
                                    menu.edit = Some(ColumnEdit::Rename(name.clone()));
                                }
                                if ui.button("Remove column…").clicked() {
                                    self.source_table.error = None;
                                    self.source_table.dialog =
                                        Some(Dialog::RemoveTag(name.clone()));
                                    close = true;
                                }
                            });
                            if ui.button("Edit visible cells…").clicked() {
                                menu.edit = Some(ColumnEdit::SetVisible(String::new()));
                            }
                        }
                    }
                    if ui.button("Done").clicked() {
                        close = true;
                    }
                }
                Dialog::DeleteSources(keys) => {
                    ui.heading(format!("Delete {} selected source(s)?", keys.len()));
                    ui.label(
                        "All records for the selected sources will be removed from the dataset.",
                    );
                    ui.horizontal(|ui| {
                        if ui.button("Delete selected").clicked() {
                            let sources: Vec<_> = keys.iter().map(String::as_str).collect();
                            let result = self
                                .apply_source_edit(SourceEdit::DeleteSources { sources: &sources });
                            self.source_table.error =
                                result.err().map(|error| format!("{error:#}"));
                            close = self.source_table.error.is_none();
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                }
                Dialog::RemoveTag(name) => {
                    ui.heading("Remove metadata column?");
                    ui.label(format!("Remove {name} from every source in this dataset."));
                    ui.horizontal(|ui| {
                        if ui.button("Remove column").clicked() {
                            let result = self.apply_source_edit(SourceEdit::RemoveTag { name });
                            self.source_table.error =
                                result.err().map(|error| format!("{error:#}"));
                            close = self.source_table.error.is_none();
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                }
            }
            if let Some(error) = &self.source_table.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
        });
        if !close && !response.should_close() {
            self.source_table.dialog = Some(dialog);
        } else {
            self.source_table.error = None;
        }
    }
}

impl SourcesTable {
    fn filter_controls(
        &mut self,
        ui: &mut egui::Ui,
        menu: &mut ColumnMenu,
        revision: Option<&Revision>,
    ) {
        ui.horizontal(|ui| {
            ui.strong("Filter");
            if ui.button("Show all").clicked() {
                self.filters.remove(&menu.field);
                self.ranges.remove(&menu.field);
                menu.range = RangeInput::default();
                self.error = None;
            }
        });
        match menu.field {
            Field::Identifier | Field::Sensor | Field::Tag(_) | Field::TimeZone => {
                let categories: BTreeSet<_> = revision
                    .into_iter()
                    .flat_map(|r| &r.sources)
                    .map(|source| menu.field.value(source))
                    .collect();
                let mut hidden = match self.filters.remove(&menu.field) {
                    Some(Filter::Categories(hidden)) => hidden,
                    _ => BTreeSet::new(),
                };
                if ui.button("Select None").clicked() {
                    hidden.clone_from(&categories);
                }
                egui::ScrollArea::vertical()
                    .max_height(210.0)
                    .show(ui, |ui| {
                        for value in categories {
                            let mut shown = !hidden.contains(&value);
                            let label = value
                                .as_ref()
                                .map(SourceCell::label)
                                .unwrap_or_else(|| "(Missing)".into());
                            if ui.checkbox(&mut shown, label).changed() {
                                if shown {
                                    hidden.remove(&value);
                                } else {
                                    hidden.insert(value);
                                }
                            }
                        }
                    });
                if !hidden.is_empty() {
                    self.filters
                        .insert(menu.field.clone(), Filter::Categories(hidden));
                }
            }
            _ => {
                let hint = match menu.field {
                    Field::Start | Field::End => {
                        if ui
                            .checkbox(&mut menu.range.time_only, "Filter by UTC time of day")
                            .changed()
                        {
                            menu.range.min.clear();
                            menu.range.max.clear();
                        }
                        if menu.range.time_only {
                            "HH:MM or HH:MM:SS"
                        } else {
                            "YYYY-MM-DD or UTC date and time"
                        }
                    }
                    Field::Length => "Duration in seconds",
                    _ => "Whole row count",
                };
                let range = &mut menu.range;
                for (label, value) in [
                    ("From (inclusive)", &mut range.min),
                    ("To (inclusive)", &mut range.max),
                ] {
                    ui.horizontal(|ui| {
                        ui.label(label);
                        ui.add(egui::TextEdit::singleline(value).hint_text(hint));
                    });
                }
                ui.checkbox(&mut range.include_missing, "Include missing values");
                if ui.button("Apply filter").clicked() {
                    match range.filter(&menu.field) {
                        Ok(filter) => {
                            self.error = None;
                            if range.min.trim().is_empty()
                                && range.max.trim().is_empty()
                                && range.include_missing
                            {
                                self.filters.remove(&menu.field);
                                self.ranges.remove(&menu.field);
                            } else {
                                self.filters.insert(menu.field.clone(), filter);
                                self.ranges.insert(menu.field.clone(), range.clone());
                            }
                        }
                        Err(error) => self.error = Some(format!("{error:#}")),
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_filters_validate_and_compare_typed_bounds() -> Result<()> {
        let input = RangeInput {
            min: "9".into(),
            max: "12".into(),
            include_missing: false,
            ..Default::default()
        };
        let filter = input.filter(&Field::Rows)?;
        assert!(filter.includes(Some(SourceCell::Rows(9))));
        assert!(!filter.includes(Some(SourceCell::Rows(8))));
        assert!(!filter.includes(None));
        assert!(input.filter(&Field::Tag("site".into())).is_err());

        let by_date = RangeInput {
            min: "2026-01-05".into(),
            max: "2026-01-05".into(),
            ..Default::default()
        }
        .filter(&Field::Start)?;
        let value =
            |time| Ok::<_, anyhow::Error>(Some(SourceCell::Timestamp(parse_time(time, None, 0)?)));
        assert!(by_date.includes(value("2026-01-05T23:59:59.999Z")?));
        assert!(!by_date.includes(value("2026-01-06T00:00:00Z")?));

        let by_time = RangeInput {
            min: "07:00".into(),
            max: "08:00".into(),
            time_only: true,
            ..Default::default()
        }
        .filter(&Field::End)?;
        assert!(by_time.includes(value("2026-01-06T07:05:00Z")?));
        assert!(!by_time.includes(value("2026-01-05T08:00:01Z")?));
        let by_category =
            Filter::Categories(BTreeSet::from([Some(SourceCell::Text("site-a".into()))]));
        assert!(!by_category.includes(Some(SourceCell::Text("site-a".into()))));
        assert!(by_category.includes(Some(SourceCell::Text("site-b".into()))));
        assert!(
            compare_source_cells(&None, &Some(SourceCell::Rows(1)), Direction::Descending).is_gt()
        );
        Ok(())
    }
}
