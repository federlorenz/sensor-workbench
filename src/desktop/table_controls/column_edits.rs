use super::column_picker;
use super::TableVersion;
use crate::desktop::linked_columns::{Pick, Picks};
use crate::{
    dataset::{Condition, FieldKind, Value},
    model::{is_reserved_metadata_name, Revision},
    query::{parse_table_literal, table_field_kind},
    table_view::{
        ColumnCast, ColumnEdit, ColumnKind, MapRule, StepSection, TableSettings, TimeUnit,
        WindowOperation, WINDOW_START,
    },
};
use crate::{
    query::{preview_calculation, table_calculation_kind, CalculationPreview},
    records::ReadCancellation,
};
use anyhow::{ensure, Context, Result};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::sync::{mpsc, Arc};

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct ColumnControls {
    name: String,
    kind: ColumnKind,
    mapping: Mapping,
    calculation_name: String,
    expression: String,
    cast_field: String,
    cast_to: Option<ColumnCast>,
    window: WindowForm,
    pub(super) join: super::join_form::JoinForm,
    pub(super) link: super::link_form::LinkForm,
    pub(super) matching: super::match_form::MatchForm,
    #[serde(skip)]
    assist: CalculationAssist,
}

/// The window step's form.
#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct WindowForm {
    name: String,
    column: String,
    operation: WindowOperation,
    time: String,
    /// The window's length, or the longest gap to bridge, in `unit`s.
    amount: String,
    unit: TimeUnit,
    centred: bool,
    readings: u32,
}

impl Default for WindowForm {
    fn default() -> Self {
        Self {
            name: String::new(),
            column: String::new(),
            operation: WindowOperation::default(),
            time: String::new(),
            amount: String::new(),
            unit: TimeUnit::Hour,
            centred: false,
            readings: 1,
        }
    }
}

/// What the window form offers: the table's columns with their types, and
/// the aggregation's grouping columns if the table is aggregated.
pub(super) struct WindowOptions<'a> {
    pub columns: &'a [(String, FieldKind)],
    pub groups: Option<&'a [String]>,
}

/// What the calculation form works out as you type: whether the
/// expression can be worked out and what it gives, where the cursor was,
/// and a preview being made or made.
#[derive(Default)]
struct CalculationAssist {
    /// The expression and table checked, and what the check found.
    checked: Option<(String, TableVersion, Result<ColumnKind, String>)>,
    /// The expression's cursor, as a character index, to insert columns at.
    cursor: Option<usize>,
    /// The expression editor's id, to move its cursor and focus.
    editor: Option<egui::Id>,
    preview: Option<PreviewJob>,
}

/// A preview of the calculation, being made in the background or made.
struct PreviewJob {
    /// The name, expression and table it was made for.
    made_for: (String, String, TableVersion),
    cancel: Arc<ReadCancellation>,
    result: PreviewState,
}

enum PreviewState {
    Pending(mpsc::Receiver<Result<CalculationPreview>>),
    Done(Result<CalculationPreview, String>),
}

impl Drop for PreviewJob {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// What a form needs to check or preview a step on the table: the table
/// the step would apply to, and the dataset to read it from.
pub(super) struct TableContext<'a> {
    pub revision: &'a Arc<Revision>,
    pub settings: &'a TableSettings,
    /// Changes whenever the table does, so a check made for another table
    /// is made again.
    pub version: TableVersion,
    /// The columns a form offers.
    pub columns: &'a [String],
    pub workspace: &'a std::path::Path,
    /// Kept alive while a preview reads the dataset.
    pub keep_alive: Option<Arc<crate::project::ProjectWorkspace>>,
}

/// How an expression names a column: bare when it is a plain name the
/// parser reads as a column, else `col('…')`.
pub(in crate::desktop) fn column_reference(name: &str) -> String {
    let plain = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !matches!(name, "true" | "false" | "True" | "False");
    if plain {
        name.to_owned()
    } else {
        format!("col('{}')", name.replace('\\', "\\\\").replace('\'', "\\'"))
    }
}

fn kind_label(kind: ColumnKind) -> &'static str {
    match kind {
        ColumnKind::Text => "text",
        ColumnKind::Number => "numbers",
        ColumnKind::Boolean => "true or false",
        ColumnKind::Duration => "durations",
        ColumnKind::Datetime => "datetimes",
    }
}

impl ColumnControls {
    pub(super) fn retain_fields(&mut self, fields: &[String]) {
        if !fields.contains(&self.mapping.target) {
            self.mapping.target.clear();
        }
        for rule in &mut self.mapping.rules {
            if !fields.contains(&rule.field) {
                rule.field.clear();
            }
        }
        if !fields.contains(&self.cast_field) {
            self.cast_field.clear();
            self.cast_to = None;
        }
    }

    /// Clear every form but the one for this section.
    pub(super) fn keep_only(&mut self, section: StepSection) {
        if section != StepSection::AddColumn {
            self.name.clear();
            self.kind = ColumnKind::default();
        }
        if section != StepSection::MapValues {
            self.mapping = Mapping::default();
        }
        if section != StepSection::CalculateValues {
            self.calculation_name.clear();
            self.expression.clear();
        }
        if section != StepSection::CastValues {
            self.cast_field.clear();
            self.cast_to = None;
        }
    }

    pub(super) fn reset_after(&mut self, edit: &ColumnEdit) {
        match edit {
            ColumnEdit::Add { .. } => {
                self.name.clear();
                self.kind = ColumnKind::default();
            }
            ColumnEdit::Map { .. } => self.mapping = Mapping::default(),
            ColumnEdit::Calculate { .. } => {
                self.calculation_name.clear();
                self.expression.clear();
            }
            ColumnEdit::Cast { .. } => {
                self.cast_field.clear();
                self.cast_to = None;
            }
            ColumnEdit::Window { .. } => self.window = WindowForm::default(),
            ColumnEdit::Join { .. } => self.join.reset(),
            ColumnEdit::Link { .. } => self.link.reset(),
            ColumnEdit::Match { .. } => self.matching.reset(),
        }
    }

    pub fn add(&mut self, ui: &mut egui::Ui) -> Option<Result<ColumnEdit>> {
        ui.label("Column name");
        ui.text_edit_singleline(&mut self.name);
        egui::ComboBox::from_id_salt("new_column_type")
            .selected_text(match self.kind {
                ColumnKind::Text => "Text",
                ColumnKind::Number => "Number",
                ColumnKind::Boolean => "Boolean",
                ColumnKind::Duration => "Duration",
                ColumnKind::Datetime => "Datetime",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.kind, ColumnKind::Text, "Text");
                ui.selectable_value(&mut self.kind, ColumnKind::Number, "Number");
                ui.selectable_value(&mut self.kind, ColumnKind::Boolean, "Boolean");
                ui.selectable_value(&mut self.kind, ColumnKind::Datetime, "Datetime");
            });
        ui.weak("New cells start empty.");
        ui.add_enabled(
            !self.name.trim().is_empty(),
            egui::Button::new("Add column"),
        )
        .clicked()
        .then(|| {
            Ok(ColumnEdit::Add {
                name: self.name.trim().into(),
                kind: self.kind,
            })
        })
    }

    /// The rows a preview shows.
    const PREVIEW_ROWS: usize = 10;

    pub fn calculate(
        &mut self,
        ui: &mut egui::Ui,
        picks: &mut Picks<'_>,
        idle: bool,
        table: &TableContext<'_>,
    ) -> Option<(String, String)> {
        ui.label("Output column name");
        ui.text_edit_singleline(&mut self.calculation_name);
        ui.label("Expression");
        let editor = egui::TextEdit::multiline(&mut self.expression)
            .id_salt("calculation_expression")
            .desired_rows(4)
            .desired_width(f32::INFINITY)
            .code_editor()
            .hint_text("col('PM2.5') - mean(col('PM2.5'))")
            .show(ui);
        self.assist.editor = Some(editor.response.id);
        if let Some(range) = editor.cursor_range {
            self.assist.cursor = Some(range.primary.ccursor.index);
        }
        let expression = self.expression.trim().to_owned();
        let check = self.check(table, &expression);
        if let Some(check) = &check {
            match check {
                Ok(kind) => {
                    let green = if ui.visuals().dark_mode {
                        egui::Color32::from_rgb(120, 200, 130)
                    } else {
                        egui::Color32::from_rgb(30, 120, 50)
                    };
                    ui.colored_label(green, format!("✔ Valid · gives {}", kind_label(*kind)))
                }
                Err(error) => ui.colored_label(ui.visuals().error_fg_color, error),
            };
        }
        let there: Vec<_> = table.columns.iter().collect();
        let mut inserted = picks.arrived("the calculation", &there);
        egui::ComboBox::from_id_salt("calculation_insert_column")
            .selected_text("Insert column")
            .show_ui(ui, |ui| {
                let search = super::super::column_search(ui, "calculation_insert_column");
                if picks.elsewhere() {
                    let none = |_: &str| false;
                    let pick = picks.list(ui, "the calculation", &search, &FieldKind::ALL, none);
                    if let Some(Pick::Add(name)) = pick {
                        inserted = Some(name);
                        ui.memory_mut(|memory| memory.close_popup());
                    }
                    return;
                }
                for name in table.columns {
                    if !super::super::column_matches(&search, name, name) {
                        continue;
                    }
                    if ui.selectable_label(false, name).clicked() {
                        inserted = Some(name.clone());
                    }
                }
            })
            .response
            .on_hover_text("Add a column to the expression where the cursor is");
        if let Some(name) = inserted {
            self.insert_at_cursor(ui.ctx(), &column_reference(&name));
        }
        ui.collapsing("Expression syntax", |ui| {
            ui.label("Use column names or col('column name'), numbers, true or false, and 'quoted text'.");
            ui.label("Arithmetic: + - * / % **. Comparisons: == != < <= > >=. Boolean: & | ~.");
            ui.label("Text compares exactly and case-sensitively: col('filter type') == 'PTFE'.");
            ui.label("Math: abs, sqrt, exp, ln, log10, floor, ceil, round, sin, cos, tan.");
            ui.label("Choice: if(condition, value_if_true, value_if_false). Both values must be of one type, such as numbers or text. A missing condition gives a missing result.");
            ui.label("Blanks: is_missing(x) is true where x is missing, e.g. if(is_missing(x), y, x).");
            ui.label("Durations: days(n), hours(n), minutes(n), seconds(n). timestamp - col('start') is a duration; timestamp + hours(2) a datetime; elapsed / hours(1) a number of hours.");
            ui.label("Dates: date(x) gives the day as text, such as 2026-01-05; year, month, day, hour, minute and weekday (1 is Monday) give numbers. They read the time as the table shows it.");
            ui.label("Text: lower(x), upper(x), trim(x), replace(x, '-', ''), extract(x, '[0-9]+'), contains(x, 'a'), and + to join. number(x) reads text as a number; text(x) makes text.");
            ui.label("Table statistics: mean, sum, min, max, count. They use the rows remaining at this step.");
        });
        let valid = matches!(check, Some(Ok(_)));
        let name = self.calculation_name.trim().to_owned();
        let made_for = (name.clone(), expression.clone(), table.version);
        // A preview of another expression, name or table no longer applies.
        if self
            .assist
            .preview
            .as_ref()
            .is_some_and(|job| job.made_for != made_for)
        {
            self.assist.preview = None;
        }
        if ui
            .add_enabled(
                valid && self.assist.preview.is_none(),
                egui::Button::new("Preview"),
            )
            .on_hover_text(format!(
                "Work out the first {} values, and count the missing ones, without adding \
                 the column",
                Self::PREVIEW_ROWS
            ))
            .clicked()
        {
            self.start_preview(table, made_for);
        }
        self.show_preview(ui, &name);
        let calculate = ui
            .add_enabled(
                idle && valid && !name.is_empty(),
                egui::Button::new("Calculate column"),
            )
            .clicked();
        calculate.then_some((name, expression))
    }

    /// Whether the expression can be worked out on this table, and what it
    /// gives; checked again only when the expression or table changes.
    fn check(
        &mut self,
        table: &TableContext<'_>,
        expression: &str,
    ) -> Option<Result<ColumnKind, String>> {
        if expression.is_empty() {
            self.assist.checked = None;
            return None;
        }
        let current = self
            .assist
            .checked
            .as_ref()
            .is_some_and(|(checked, version, _)| {
                checked == expression && *version == table.version
            });
        if !current {
            let result = table_calculation_kind(table.revision, table.settings, expression)
                .map_err(|error| format!("{error:#}"));
            self.assist.checked = Some((expression.to_owned(), table.version, result));
        }
        self.assist
            .checked
            .as_ref()
            .map(|(_, _, result)| result.clone())
    }

    /// Put `text` where the expression's cursor was, or at its end, and
    /// leave the cursor after it.
    fn insert_at_cursor(&mut self, ctx: &egui::Context, text: &str) {
        let chars = self.expression.chars().count();
        let at = self.assist.cursor.unwrap_or(chars).min(chars);
        let byte = self
            .expression
            .char_indices()
            .nth(at)
            .map_or(self.expression.len(), |(index, _)| index);
        self.expression.insert_str(byte, text);
        let after = at + text.chars().count();
        self.assist.cursor = Some(after);
        let Some(id) = self.assist.editor else {
            return;
        };
        if let Some(mut state) = egui::TextEdit::load_state(ctx, id) {
            let cursor = egui::text::CCursor::new(after);
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::one(cursor)));
            state.store(ctx, id);
        }
        ctx.memory_mut(|memory| memory.request_focus(id));
        ctx.request_repaint();
    }

    fn start_preview(
        &mut self,
        table: &TableContext<'_>,
        made_for: (String, String, TableVersion),
    ) {
        let (name, expression, _) = made_for.clone();
        let target = if name.is_empty() {
            "Calculated".to_owned()
        } else {
            name
        };
        let cancel = Arc::new(ReadCancellation::default());
        let (send, receive) = mpsc::channel();
        let revision = Arc::clone(table.revision);
        let settings = table.settings.clone();
        let workspace = table.workspace.to_path_buf();
        let keep_alive = table.keep_alive.clone();
        let token = Arc::clone(&cancel);
        std::thread::spawn(move || {
            let _keep_alive = keep_alive;
            let result = token.run(|| {
                preview_calculation(
                    &workspace,
                    &revision,
                    &settings,
                    &target,
                    &expression,
                    Self::PREVIEW_ROWS,
                )
            });
            let _ = send.send(result);
        });
        self.assist.preview = Some(PreviewJob {
            made_for,
            cancel,
            result: PreviewState::Pending(receive),
        });
    }

    fn show_preview(&mut self, ui: &mut egui::Ui, name: &str) {
        let Some(job) = &mut self.assist.preview else {
            return;
        };
        if let PreviewState::Pending(receive) = &job.result {
            match receive.try_recv() {
                Ok(result) => {
                    job.result = PreviewState::Done(result.map_err(|error| format!("{error:#}")))
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Previewing…");
                    });
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(100));
                    return;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    job.result = PreviewState::Done(Err("The preview stopped.".into()))
                }
            }
        }
        let PreviewState::Done(result) = &job.result else {
            return;
        };
        match result {
            Err(error) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            Ok(preview) => {
                let heading = if name.is_empty() { "Calculated" } else { name };
                egui::ScrollArea::horizontal()
                    .id_salt("calculation_preview_scroll")
                    .show(ui, |ui| {
                        egui::Grid::new("calculation_preview")
                            .striped(true)
                            .num_columns(2)
                            .spacing([12.0, 2.0])
                            .show(ui, |ui| {
                                if let Some(context) = &preview.context {
                                    ui.strong(context);
                                }
                                ui.strong(heading);
                                ui.end_row();
                                for (place, value) in &preview.rows {
                                    if let Some(place) = place {
                                        ui.label(place);
                                    }
                                    if value.is_empty() {
                                        ui.weak("missing");
                                    } else {
                                        ui.label(value);
                                    }
                                    ui.end_row();
                                }
                            });
                    });
                let rows = preview.total;
                ui.weak(match preview.missing {
                    0 => format!("None of the {rows} rows is missing."),
                    missing => format!("{missing} of the {rows} rows are missing."),
                });
            }
        }
    }

    pub fn window(
        &mut self,
        ui: &mut egui::Ui,
        picks: &mut Picks<'_>,
        options: &WindowOptions<'_>,
    ) -> Option<Result<ColumnEdit>> {
        let form = &mut self.window;
        let times: Vec<&String> = options
            .columns
            .iter()
            .filter(|(_, kind)| *kind == FieldKind::Timestamp)
            .map(|(name, _)| name)
            .collect();
        if times.is_empty() {
            ui.weak("This table has no datetime column to put its rows in time order.");
            return None;
        }
        if !times.iter().any(|name| **name == form.time) {
            let preferred = if options.groups.is_some() {
                WINDOW_START
            } else {
                "timestamp"
            };
            form.time = times
                .iter()
                .find(|name| name.as_str() == preferred)
                .unwrap_or(&times[0])
                .to_string();
        }
        ui.label("Output column name");
        ui.text_edit_singleline(&mut form.name);
        ui.label("Work out");
        egui::ComboBox::from_id_salt("window_operation")
            .selected_text(form.operation.label())
            .width(ui.available_width().min(220.0))
            .show_ui(ui, |ui| {
                for operation in WindowOperation::ALL {
                    ui.selectable_value(&mut form.operation, operation, operation.label());
                }
            });
        ui.label("Of column");
        let readable: Vec<&String> = options
            .columns
            .iter()
            .filter(|(_, kind)| crate::query::window_output_kind(form.operation, *kind).is_ok())
            .map(|(name, _)| name)
            .collect();
        if !form.column.is_empty() && !readable.iter().any(|name| **name == form.column) {
            form.column.clear();
        }
        let operation = form.operation;
        let mut accepts = FieldKind::ALL.to_vec();
        accepts.retain(|kind| crate::query::window_output_kind(operation, *kind).is_ok());
        picks.one(
            ui,
            "the calculation over time",
            &accepts,
            &mut form.column,
            readable,
        );
        ui.label("In time order by");
        column_picker(ui, "window_time", &mut form.time, times);
        let running = form.operation.is_running();
        match form.operation {
            WindowOperation::CumulativeSum => {}
            _ => {
                ui.label(if running {
                    "Over the last"
                } else {
                    "Bridging gaps up to"
                });
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut form.amount)
                            .desired_width(60.0)
                            .hint_text(if running { "8" } else { "any" }),
                    );
                    egui::ComboBox::from_id_salt("window_unit")
                        .selected_text(form.unit.label().to_lowercase())
                        .width(90.0)
                        .show_ui(ui, |ui| {
                            for unit in TimeUnit::ALL {
                                ui.selectable_value(
                                    &mut form.unit,
                                    unit,
                                    unit.label().to_lowercase(),
                                );
                            }
                        });
                });
            }
        }
        if running {
            ui.checkbox(&mut form.centred, "Centre the window on each row")
                .on_hover_text(
                    "Take the window from half its length before each row to half after, \
                     rather than ending it at the row",
                );
        }
        if matches!(
            form.operation,
            WindowOperation::Previous | WindowOperation::Next
        ) {
            ui.horizontal(|ui| {
                ui.label(if form.operation == WindowOperation::Previous {
                    "Rows back"
                } else {
                    "Rows ahead"
                });
                ui.add(egui::DragValue::new(&mut form.readings).range(1..=10_000));
            });
        }
        ui.weak(window_explanation(form.operation, options.groups));
        if !ui.button("Add column").clicked() {
            return None;
        }
        Some(form.edit())
    }

    pub fn cast(
        &mut self,
        ui: &mut egui::Ui,
        options: &[(String, &[ColumnCast])],
    ) -> Option<ColumnEdit> {
        if options.is_empty() {
            ui.weak("No text, numeric or duration columns are available to cast.");
            return None;
        }
        if !options.iter().any(|(name, _)| name == &self.cast_field) {
            self.cast_field.clear();
        }
        ui.label("Column to cast");
        if column_picker(
            ui,
            "cast_column",
            &mut self.cast_field,
            options.iter().map(|(name, _)| name),
        ) {
            self.cast_to = None;
        }
        let available: &[ColumnCast] = options
            .iter()
            .find_map(|(name, to)| (name == &self.cast_field).then_some(*to))
            .unwrap_or_default();
        if self.cast_to.is_some_and(|to| !available.contains(&to)) {
            self.cast_to = None;
        }
        ui.label("Cast to");
        ui.add_enabled_ui(!available.is_empty(), |ui| {
            egui::ComboBox::from_id_salt("cast_to")
                .selected_text(self.cast_to.map_or("Choose datatype", ColumnCast::label))
                .show_ui(ui, |ui| {
                    for &to in available {
                        ui.selectable_value(&mut self.cast_to, Some(to), to.label());
                    }
                });
        });
        match self.cast_to {
            Some(ColumnCast::Number) => ui.weak(
                "Text that cannot be parsed as a finite number becomes missing. Durations \
                 become numbers of hours.",
            ),
            Some(ColumnCast::Duration) => ui.weak(
                "Numbers are read as hours. Text such as 2:30:00, 1d 02:00:00 or 90m is read \
                 as written; other text becomes missing.",
            ),
            Some(ColumnCast::Boolean) => ui.weak(
                "Text true, yes, y, t, on or 1 becomes true, and false, no, n, f, off or 0 \
                 false; other text becomes missing. Numbers are false when zero.",
            ),
            Some(ColumnCast::Text) => {
                ui.weak("Durations become text such as 0d 02:30:00; true/false as true or false.")
            }
            Some(ColumnCast::Datetime) => ui.weak(
                "Text such as 2026-05-12 12:00:12 is read on the table's clock; text that is \
                 not a datetime becomes missing.",
            ),
            _ => ui.weak(""),
        };
        let apply = ui.add_enabled(self.cast_to.is_some(), egui::Button::new("Cast values"));
        self.cast_to
            .filter(|_| apply.clicked())
            .map(|to| ColumnEdit::Cast {
                target: self.cast_field.clone(),
                to,
            })
    }

    pub fn map(
        &mut self,
        ui: &mut egui::Ui,
        revision: &Revision,
        settings: &TableSettings,
        fields: &[String],
    ) -> Option<Result<ColumnEdit>> {
        let mapping = &mut self.mapping;
        ui.label("Column to update");
        column_picker(
            ui,
            "map_target",
            &mut mapping.target,
            fields
                .iter()
                .filter(|field| !is_reserved_metadata_name(field)),
        );
        let mut remove = None;
        for (index, rule) in mapping.rules.iter_mut().enumerate() {
            ui.push_id(index, |ui| {
                if index > 0 {
                    ui.horizontal_wrapped(|ui| {
                        ui.selectable_value(&mut rule.or, false, "AND");
                        ui.selectable_value(&mut rule.or, true, "OR");
                        if ui.small_button("Remove").clicked() {
                            remove = Some(index);
                        }
                    });
                }
                column_picker(ui, "map_column", &mut rule.field, fields);
                egui::ComboBox::from_id_salt("map_operator")
                    .selected_text(rule.operator.label())
                    .show_ui(ui, |ui| {
                        for operator in Operator::ALL {
                            ui.selectable_value(&mut rule.operator, operator, operator.label());
                        }
                    });
                match rule.operator {
                    Operator::Missing | Operator::Present => {}
                    Operator::In => {
                        ui.add(
                            egui::TextEdit::multiline(&mut rule.input)
                                .desired_rows(2)
                                .hint_text("One value per line"),
                        );
                    }
                    _ => {
                        ui.add(
                            egui::TextEdit::singleline(&mut rule.input)
                                .hint_text("Value or pattern"),
                        );
                    }
                }
                ui.separator();
            });
        }
        if let Some(index) = remove {
            mapping.rules.remove(index);
        }
        if ui.button("Add condition").clicked() {
            mapping.rules.push(Rule::default());
        }
        ui.label("If true, set value");
        ui.add(egui::TextEdit::singleline(&mut mapping.when_true).hint_text("Blank sets missing"));
        ui.checkbox(&mut mapping.set_otherwise, "Set a value if false");
        if mapping.set_otherwise {
            ui.add(
                egui::TextEdit::singleline(&mut mapping.otherwise).hint_text("Blank sets missing"),
            );
        }
        ui.add_enabled(
            fields.contains(&mapping.target) && !is_reserved_metadata_name(&mapping.target),
            egui::Button::new("Map values"),
        )
        .clicked()
        .then(|| mapping.edit(revision, settings, fields))
    }
}

#[derive(Deserialize, Serialize)]
struct Mapping {
    target: String,
    rules: Vec<Rule>,
    when_true: String,
    set_otherwise: bool,
    otherwise: String,
}

impl Default for Mapping {
    fn default() -> Self {
        Self {
            target: String::new(),
            rules: vec![Rule::default()],
            when_true: String::new(),
            set_otherwise: false,
            otherwise: String::new(),
        }
    }
}

impl Mapping {
    fn edit(
        &self,
        revision: &Revision,
        settings: &TableSettings,
        fields: &[String],
    ) -> Result<ColumnEdit> {
        let kind = table_field_kind(revision, settings, &self.target)?;
        let replacement = |input: &str| {
            if input.trim().is_empty() {
                Ok(Value::Missing)
            } else {
                parse_table_literal(kind, input)
            }
        };
        let rules = self
            .rules
            .iter()
            .map(|rule| {
                ensure!(
                    fields.contains(&rule.field),
                    "Select a column for every condition"
                );
                let kind = table_field_kind(revision, settings, &rule.field)?;
                Ok(MapRule {
                    field: rule.field.clone(),
                    condition: rule.operator.parse(kind, &rule.input)?,
                    or: rule.or,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(ColumnEdit::Map {
            target: self.target.clone(),
            when_true: replacement(&self.when_true)?,
            otherwise: self
                .set_otherwise
                .then(|| replacement(&self.otherwise))
                .transpose()?,
            rules,
        })
    }
}

#[derive(Default, Deserialize, Serialize)]
struct Rule {
    field: String,
    operator: Operator,
    input: String,
    or: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Operator {
    #[default]
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    In,
    Regex,
    Missing,
    Present,
}

impl Operator {
    const ALL: [Self; 10] = [
        Self::Eq,
        Self::Ne,
        Self::Lt,
        Self::Le,
        Self::Gt,
        Self::Ge,
        Self::In,
        Self::Regex,
        Self::Missing,
        Self::Present,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Eq => "==",
            Self::Ne => "!=",
            Self::Lt => "<",
            Self::Le => "<=",
            Self::Gt => ">",
            Self::Ge => ">=",
            Self::In => "Is in list",
            Self::Regex => "Matches regex",
            Self::Missing => "Is missing",
            Self::Present => "Is not missing",
        }
    }

    fn parse(self, kind: FieldKind, input: &str) -> Result<Condition> {
        let value = || parse_table_literal(kind, input);
        Ok(match self {
            Self::Eq => Condition::Eq(value()?),
            Self::Ne => Condition::Ne(value()?),
            Self::Lt => Condition::Lt(value()?),
            Self::Le => Condition::Le(value()?),
            Self::Gt => Condition::Gt(value()?),
            Self::Ge => Condition::Ge(value()?),
            Self::In => {
                let values = input
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .map(|line| parse_table_literal(kind, line))
                    .collect::<Result<Vec<_>>>()?;
                ensure!(!values.is_empty(), "Enter at least one list value");
                Condition::In(values)
            }
            Self::Regex => {
                regex::Regex::new(input).context("Invalid regular expression")?;
                Condition::Regex(input.into())
            }
            Self::Missing => Condition::IsMissing,
            Self::Present => Condition::IsPresent,
        })
    }
}

impl WindowForm {
    fn edit(&self) -> Result<ColumnEdit> {
        let name = self.name.trim();
        ensure!(!name.is_empty(), "Enter a name for the new column");
        ensure!(!self.column.is_empty(), "Choose the column to work along");
        let amount = self.amount.trim();
        let span_ms = if amount.is_empty() || self.operation == WindowOperation::CumulativeSum {
            0
        } else {
            let amount: f64 = amount
                .parse()
                .ok()
                .filter(|amount: &f64| amount.is_finite() && *amount > 0.0)
                .context("Enter the length of time as a number above zero")?;
            (amount * self.unit.milliseconds() as f64).round() as i64
        };
        Ok(ColumnEdit::Window {
            target: name.to_owned(),
            column: self.column.clone(),
            operation: self.operation,
            time: self.time.clone(),
            span_ms,
            centred: self.operation.is_running() && self.centred,
            readings: self.readings.max(1),
        })
    }
}

/// What the chosen step works out, and along which rows.
fn window_explanation(operation: WindowOperation, groups: Option<&[String]>) -> String {
    use WindowOperation as W;
    let what = match operation {
        W::Mean | W::Median | W::Min | W::Max | W::Sum | W::Std => {
            "At each row, the statistic of the values in the window, leaving out missing ones."
        }
        W::Count => "At each row, how many values in the window are set.",
        W::Difference => {
            "At each row, the change from the previous value; for a datetime column, the time \
             since the previous reading."
        }
        W::Rate => "At each row, the change from the previous value, per hour.",
        W::CumulativeSum => "At each row, the sum of the values so far.",
        W::Integral => {
            "At each row, the area under the values so far, in value-hours (such as µg/m³·h), \
             joining readings with straight lines."
        }
        W::Previous => "At each row, the value that many rows earlier.",
        W::Next => "At each row, the value that many rows later.",
    };
    let along = match groups {
        Some([]) => "All rows form one timeline.".to_owned(),
        Some(groups) => format!("Each {} is a timeline of its own.", groups.join(" and ")),
        None => "Each source is a timeline of its own.".to_owned(),
    };
    format!("{what} {along}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inserted_columns_are_named_as_the_parser_reads_them() {
        assert_eq!(column_reference("timestamp"), "timestamp");
        assert_eq!(column_reference("_PM25"), "_PM25");
        assert_eq!(column_reference("PM2.5"), "col('PM2.5')");
        assert_eq!(column_reference("2nd"), "col('2nd')");
        assert_eq!(column_reference("true"), "col('true')");
        assert_eq!(column_reference("O'Brien"), r"col('O\'Brien')");
        assert_eq!(column_reference(r"a\b"), r"col('a\\b')");
    }

    #[test]
    fn columns_go_where_the_cursor_was() {
        let ctx = egui::Context::default();
        let mut controls = ColumnControls {
            expression: "abs() + 1".into(),
            ..ColumnControls::default()
        };
        controls.assist.cursor = Some(4);
        controls.insert_at_cursor(&ctx, "col('PM2.5')");
        assert_eq!(controls.expression, "abs(col('PM2.5')) + 1");
        assert_eq!(controls.assist.cursor, Some(16));
        // With no cursor known, at the end; past the end, at the end.
        controls.assist.cursor = None;
        controls.insert_at_cursor(&ctx, " * x");
        assert_eq!(controls.expression, "abs(col('PM2.5')) + 1 * x");
        controls.expression = "µg + ".into();
        controls.assist.cursor = Some(99);
        controls.insert_at_cursor(&ctx, "y");
        assert_eq!(controls.expression, "µg + y");
        controls.assist.cursor = Some(1);
        controls.insert_at_cursor(&ctx, "z");
        assert_eq!(controls.expression, "µzg + y");
    }

    #[test]
    fn the_window_form_reads_lengths_of_time() {
        let mut form = WindowForm {
            name: " pm_8h ".into(),
            column: "PM2.5".into(),
            time: "timestamp".into(),
            amount: "1.5".into(),
            ..WindowForm::default()
        };
        let ColumnEdit::Window {
            target, span_ms, ..
        } = form.edit().unwrap()
        else {
            panic!("not a window step");
        };
        assert_eq!((target.as_str(), span_ms), ("pm_8h", 5_400_000));
        // An empty gap bridges any; a cumulative sum takes no length.
        form.operation = WindowOperation::Difference;
        form.amount.clear();
        assert!(matches!(
            form.edit().unwrap(),
            ColumnEdit::Window { span_ms: 0, .. }
        ));
        form.amount = "-2".into();
        assert!(form.edit().is_err());
        form.operation = WindowOperation::CumulativeSum;
        assert!(form.edit().is_ok());
        form.name.clear();
        assert!(form.edit().is_err());
    }
}
